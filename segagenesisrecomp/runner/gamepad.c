/*
 * gamepad.c — SDL_GameController integration for the shared runner.
 *
 * See gamepad.h for the public API. We use SDL_GameController so a single code
 * path covers XInput (Xbox pads on Windows), HID (PS / Switch Pro), and SDL's
 * controller database.
 *
 * Two controllers by default; games may opt into up to six logical players in plug
 * order. Each player's button mask is resolved through g_input_map's rebindable
 * per-player bindings (set in the launcher), plus an always-on left-analog-stick
 * -> d-pad convenience. The quicksave / quickload / turbo shortcuts live on
 * player 0's shoulder / Back buttons, but only while player 0 is a 3-button pad
 * (6-button mode hands those buttons to Y / Z / Mode).
 */

#include "gamepad.h"
#include "input_map.h"
#include <recomp_input.h>

#include <SDL2/SDL.h>
#include <stdio.h>

static SDL_GameController *s_pad[INPUT_MAX_PLAYERS];
static SDL_JoystickID s_pad_jid[INPUT_MAX_PLAYERS] = { -1, -1, -1, -1, -1, -1 };
static unsigned s_player_limit = 2;

/* Edge-triggered shoulder latches (consumed by main loop once per press). */
static int s_pending_save = 0;
static int s_pending_load = 0;
static int s_pending_rewind;
static int shortcut_button(int configured,int original)
{
    if(!g_input_map.shortcuts.enabled || !(g_input_map.p[0].device&INPUT_DEV_GAMEPAD))return -1;
    if(configured==INPUT_SHORTCUT_ORIGINAL)
        return g_input_map.p[0].pad_type==PAD_6BUTTON?-1:original;
    return configured>=0&&configured<SDL_CONTROLLER_BUTTON_MAX?configured:-1;
}

#if !defined(__EMSCRIPTEN__)
/* SDL only treats a joystick as a game controller when it has a mapping for
 * the device's GUID, and the GUID differs per OS (driver/bus are part of it).
 * A pad that works on Windows can therefore be skipped on macOS/Linux. Two
 * remedies, both native-only (the browser port maps every pad as "Standard
 * Gamepad" already):
 *   1. load a community gamecontrollerdb.txt when one sits next to the game
 *      (or at $GENESIS_GAMECONTROLLERDB) — SDL itself also honours
 *      SDL_GAMECONTROLLERCONFIG / SDL_GAMECONTROLLERCONFIG_FILE;
 *   2. give any remaining pad-like joystick a generic positional mapping so
 *      it is at least detected; its buttons can then be rebound. */
static int load_mapping_db_file(const char *path)
{
    if (!path || !*path) return 0;
    SDL_RWops *rw = SDL_RWFromFile(path, "rb");
    if (!rw) return 0;
    int n = SDL_GameControllerAddMappingsFromRW(rw, 1);
    if (n >= 0) fprintf(stderr, "[gamepad] %d mappings from %s\n", n, path);
    else fprintf(stderr, "[gamepad] mappings %s: %s\n", path, SDL_GetError());
    return 1;
}

static void load_mapping_db_once(void)
{
    static int loaded;
    if (loaded) return;
    loaded = 1;
    int found = 0;
    char *base = SDL_GetBasePath();
    if (base) {
        size_t len = SDL_strlen(base) + sizeof "gamecontrollerdb.txt";
        char *path = (char *)SDL_malloc(len);
        if (path) {
            SDL_snprintf(path, len, "%sgamecontrollerdb.txt", base);
            found = load_mapping_db_file(path);
            SDL_free(path);
        }
        SDL_free(base);
    }
    if (!found) load_mapping_db_file("gamecontrollerdb.txt");   /* the folder the game runs from */
    load_mapping_db_file(SDL_getenv("GENESIS_GAMECONTROLLERDB"));
}

/* Wheels, flight sticks, guitars etc. must not take a player slot. */
static int pad_like_type(SDL_JoystickType t)
{
    return t == SDL_JOYSTICK_TYPE_UNKNOWN || t == SDL_JOYSTICK_TYPE_GAMECONTROLLER ||
           t == SDL_JOYSTICK_TYPE_ARCADE_STICK || t == SDL_JOYSTICK_TYPE_ARCADE_PAD;
}

static void map_add(char *buf, size_t cap, const char *field, char kind, int idx, int count)
{
    if (idx >= count) return;
    size_t at = SDL_strlen(buf);
    if (at < cap) SDL_snprintf(buf + at, cap - at, "%s:%c%d,", field, kind, idx);
}

/* Adds a generic mapping for an unmapped, pad-like joystick. Returns 1 when
 * the joystick is a game controller afterwards. */
static int add_fallback_mapping(int joystick_index)
{
    char guid[64], name[128], map[768];
    SDL_JoystickGetGUIDString(SDL_JoystickGetDeviceGUID(joystick_index), guid, sizeof guid);
    const char *raw = SDL_JoystickNameForIndex(joystick_index);
    SDL_strlcpy(name, raw && *raw ? raw : "Unknown pad", sizeof name);
    for (char *p = name; *p; ++p) if (*p == ',') *p = ' ';

    SDL_JoystickType type = SDL_JoystickGetDeviceType(joystick_index);
    SDL_Joystick *j = SDL_JoystickOpen(joystick_index);
    if (!j) {
        fprintf(stderr, "[gamepad] ignored \"%s\" (%s): %s\n", name, guid, SDL_GetError());
        return 0;
    }
    int nb = SDL_JoystickNumButtons(j), na = SDL_JoystickNumAxes(j), nh = SDL_JoystickNumHats(j);
    SDL_JoystickClose(j);
    if (!pad_like_type(type) || nb < 2 || (na < 2 && nh < 1)) {
        fprintf(stderr, "[gamepad] ignored \"%s\" (%s): not a gamepad (type %d, %d buttons, "
                "%d axes, %d hats)\n", name, guid, (int)type, nb, na, nh);
        return 0;
    }

    SDL_snprintf(map, sizeof map, "%s,%s,", guid, name);
    /* Common generic-HID layouts: 10+ buttons is usually face x4, L1/R1,
     * L2/R2, Select, Start, stick clicks; 8-9 buttons drop the triggers.
     * Smaller pads get face/shoulder buttons in order and Start last. */
    static const char *const face[] = { "a", "b", "x", "y", "leftshoulder", "rightshoulder" };
    if (nb >= 10) {
        for (int i = 0; i < 6; i++) map_add(map, sizeof map, face[i], 'b', i, nb);
        map_add(map, sizeof map, "lefttrigger", 'b', 6, nb);
        map_add(map, sizeof map, "righttrigger", 'b', 7, nb);
        map_add(map, sizeof map, "back", 'b', 8, nb);
        map_add(map, sizeof map, "start", 'b', 9, nb);
        map_add(map, sizeof map, "leftstick", 'b', 10, nb);
        map_add(map, sizeof map, "rightstick", 'b', 11, nb);
    } else if (nb >= 8) {
        for (int i = 0; i < 6; i++) map_add(map, sizeof map, face[i], 'b', i, nb);
        map_add(map, sizeof map, "back", 'b', 6, nb);
        map_add(map, sizeof map, "start", 'b', 7, nb);
    } else {
        for (int i = 0; i < nb - 1 && i < 6; i++) map_add(map, sizeof map, face[i], 'b', i, nb);
        map_add(map, sizeof map, "start", 'b', nb - 1, nb);
    }
    map_add(map, sizeof map, "leftx", 'a', 0, na);
    map_add(map, sizeof map, "lefty", 'a', 1, na);
    map_add(map, sizeof map, "rightx", 'a', 2, na);
    map_add(map, sizeof map, "righty", 'a', 3, na);
    if (nh >= 1) {
        size_t at = SDL_strlen(map);
        SDL_snprintf(map + at, sizeof map - at, "dpup:h0.1,dpright:h0.2,dpdown:h0.4,dpleft:h0.8,");
    }

    if (SDL_GameControllerAddMapping(map) < 0) {
        fprintf(stderr, "[gamepad] ignored \"%s\" (%s): mapping refused: %s\n",
                name, guid, SDL_GetError());
        return 0;
    }
    if (!SDL_IsGameController(joystick_index)) return 0;   /* e.g. SDL_GAMECONTROLLER_IGNORE_DEVICES */
    fprintf(stderr, "[gamepad] \"%s\" (%s) has no SDL mapping; using a generic one "
            "(%d buttons, %d axes, %d hats). Rebind its buttons if they are off, or put a "
            "gamecontrollerdb.txt next to the game.\n", name, guid, nb, na, nh);
    return 1;
}
#endif

/* Several local people (GENESIS_LOCAL_PLAYERS=2..4, input_map.h): controllers go
 * only to persons 0..people-1, and only to one whose device includes the gamepad. At
 * start GENESIS_LOCAL_PADS names each person's pad by its rank in SDL's device
 * order; a pad that arrives later, or comes back, goes to the first eligible
 * person without one -- never to a person whose named pad is present (that pad
 * is theirs, even if someone else holds it). Without it nothing below runs. */
static SDL_JoystickID s_named_jid[INPUT_LOCAL_MAX] = { -1, -1, -1, -1 };

static int local_eligible(int person)
{
    return person >= 0 && person < input_local_players() && (unsigned)person < s_player_limit &&
           (g_input_map.p[person].device & INPUT_DEV_GAMEPAD);
}

static int local_named_present(int person)
{
    return s_named_jid[person] >= 0 && SDL_JoystickFromInstanceID(s_named_jid[person]) != NULL;
}

static int local_free_person(void)
{
    for (int p = 0; p < input_local_players(); p++)
        if (local_eligible(p) && !s_pad[p] && !local_named_present(p)) return p;
    return -1;
}

static int pad_usable(int joystick_index)
{
    if (SDL_IsGameController(joystick_index)) return 1;
#if !defined(__EMSCRIPTEN__)
    return add_fallback_mapping(joystick_index);
#else
    return 0;
#endif
}

static void open_pad_slot(int joystick_index, int slot);

/* The start-up pass of several local people: each eligible person with a fixed
 * rank gets the usable pad of that rank. Leftovers follow through
 * open_pad_index (first eligible person without one). */
static void local_assign_ranked(int count)
{
    int rank = 0;
    for (int p = 0; p < INPUT_LOCAL_MAX; p++) s_named_jid[p] = -1;
    for (int i = 0; i < count; i++) {
        if (!pad_usable(i)) continue;
        for (int p = 0; p < input_local_players(); p++) {
            if (!local_eligible(p) || input_local_pad_rank(p) != rank) continue;
            s_named_jid[p] = SDL_JoystickGetDeviceInstanceID(i);
            if (!s_pad[p]) open_pad_slot(i, p);
        }
        rank++;
    }
}

static void open_pad_index(int joystick_index)
{
    if (!SDL_IsGameController(joystick_index)) {
#if !defined(__EMSCRIPTEN__)
        if (!add_fallback_mapping(joystick_index)) return;
#else
        return;
#endif
    }

    /* Preserve other assignments on disconnect; fill the first empty slot. */
    int slot = -1;
    if (input_local_players() > 1) slot = local_free_person();
    else
    for (unsigned i = 0; i < s_player_limit; i++) if (!s_pad[i]) { slot = (int)i; break; }
    if (slot < 0) return;
    open_pad_slot(joystick_index, slot);
}

static void open_pad_slot(int joystick_index, int slot)
{
    SDL_GameController *c = SDL_GameControllerOpen(joystick_index);
    if (!c) {
        fprintf(stderr, "[gamepad] SDL_GameControllerOpen(%d): %s\n",
                joystick_index, SDL_GetError());
        return;
    }
    /* Don't open the same physical device twice (event + initial scan race). */
    SDL_JoystickID jid = SDL_JoystickInstanceID(SDL_GameControllerGetJoystick(c));
    for (int i = 0; i < INPUT_MAX_PLAYERS; i++) {
        if (s_pad[i] && s_pad_jid[i] == jid) { SDL_GameControllerClose(c); return; }
    }
    s_pad[slot]     = c;
    s_pad_jid[slot] = jid;
    fprintf(stderr, "[gamepad] P%d: %s\n", slot + 1, SDL_GameControllerName(c));
}

static void close_pad_by_jid(SDL_JoystickID jid)
{
    for (int i = 0; i < INPUT_MAX_PLAYERS; i++) {
        if (s_pad[i] && s_pad_jid[i] == jid) {
            fprintf(stderr, "[gamepad] P%d removed: %s\n", i + 1,
                    SDL_GameControllerName(s_pad[i]));
            SDL_GameControllerClose(s_pad[i]);
            s_pad[i]     = NULL;
            s_pad_jid[i] = -1;
            if (i == 0) s_pending_save=s_pending_load=s_pending_rewind=0;
        }
    }
}

void gamepad_init(void)
{
    gamepad_init_players(2);
}

void gamepad_init_players(unsigned logical_players)
{
    s_player_limit = logical_players ? logical_players : 2;
    if (s_player_limit > INPUT_MAX_PLAYERS) s_player_limit = INPUT_MAX_PLAYERS;
    /* Walk the already-attached joysticks so pads plugged in before the window
     * opened still work without waiting for a re-plug. */
    int n = SDL_NumJoysticks();
#if !defined(__EMSCRIPTEN__)
    load_mapping_db_once();
    if (input_local_players() > 1) local_assign_ranked(n);
    /* Known pads first, so a generically mapped device never takes P1 from one. */
    for (int i = 0; i < n; i++) if (SDL_IsGameController(i)) open_pad_index(i);
#else
    if (input_local_players() > 1) local_assign_ranked(n);
#endif
    for (int i = 0; i < n; i++) open_pad_index(i);
}

void gamepad_shutdown(void)
{
    for (int i = 0; i < INPUT_MAX_PLAYERS; i++) {
        if (s_pad[i]) SDL_GameControllerClose(s_pad[i]);
        s_pad[i]     = NULL;
        s_pad_jid[i] = -1;
    }
    s_pending_save = 0;
    s_pending_load = 0;
    s_pending_rewind=0;
    for (int p = 0; p < INPUT_LOCAL_MAX; p++) s_named_jid[p] = -1;
    s_player_limit = 2;
}

void gamepad_handle_event(const SDL_Event *ev)
{
    if (!ev) return;
    if (gamepad_cancels_quickload(ev)) s_pending_load = 0;
    switch (ev->type) {
        case SDL_CONTROLLERDEVICEADDED:
            /* cdevice.which is a joystick index here (not an instance id). */
            open_pad_index(ev->cdevice.which);
            break;
#if !defined(__EMSCRIPTEN__)
        case SDL_JOYDEVICEADDED:
            /* Only unmapped joysticks need this; mapped ones also arrive as
             * CONTROLLERDEVICEADDED and open_pad_index ignores repeats. */
            if (!SDL_IsGameController(ev->jdevice.which)) open_pad_index(ev->jdevice.which);
            break;
#endif
        case SDL_CONTROLLERDEVICEREMOVED:
            /* cdevice.which is an instance id on REMOVED. */
            close_pad_by_jid((SDL_JoystickID)ev->cdevice.which);
            /* Several local people: a spare pad already plugged in takes the place
             * of the one that left (first eligible person without one). */
            if (input_local_players() > 1)
                for (int i = 0, n = SDL_NumJoysticks(); i < n; i++) open_pad_index(i);
            break;
        case SDL_CONTROLLERBUTTONDOWN:
            /* Quicksave / quickload taps from player 1's shoulders — only when
             * P1 is a 3-button pad (6-button uses LB/RB for Y/Z). */
            if (s_pad[0] && ev->cbutton.which == s_pad_jid[0]) {
                const InputShortcuts *s=&g_input_map.shortcuts;
                if (ev->cbutton.button == shortcut_button(s->save_button,SDL_CONTROLLER_BUTTON_LEFTSHOULDER))
                    s_pending_save = 1;
                else if (ev->cbutton.button == shortcut_button(s->load_button,SDL_CONTROLLER_BUTTON_RIGHTSHOULDER) &&
                         (s->load_button!=INPUT_SHORTCUT_ORIGINAL || !SDL_GameControllerGetButton(s_pad[0], SDL_CONTROLLER_BUTTON_BACK)))
                    s_pending_load = 1;
                else if(ev->cbutton.button==shortcut_button(s->rewind_button,-1))s_pending_rewind=1;
            }
            break;
        default:
            break;
    }
}

/* Deadzone (SDL axis units) for a player's analog sticks, from the launcher. */
static int player_deadzone(int player)
{
    int pct = g_input_map.p[player].deadzone_pct;
    if (pct < 0) pct = 0; else if (pct > 100) pct = 100;
    return pct * 32767 / 100;
}

static int bind_held(SDL_GameController *c, const GamepadBind *bind, int deadzone)
{
    if (!c) return 0;
    ri_device snapshot = {0};
    uint32_t binding = 0;
    if (bind->kind == GP_BIND_BUTTON && (unsigned)bind->code < 32) {
        if (SDL_GameControllerGetButton(c, (SDL_GameControllerButton)bind->code))
            snapshot.buttons = 1u << bind->code;
        binding = RI_BUTTON(bind->code);
    } else if (bind->kind == GP_BIND_AXIS && (unsigned)bind->code < RI_MAX_AXES) {
        snapshot.axes[bind->code] = SDL_GameControllerGetAxis(c, (SDL_GameControllerAxis)bind->code);
        binding = RI_AXIS(bind->code, bind->axis_dir >= 0);
    }
    return ri_binding_held(&snapshot, binding, deadzone);
}

uint16_t gamepad_player_mask(int player)
{
    if (player < 0 || player >= INPUT_MAX_PLAYERS) return 0;
    SDL_GameController *c = s_pad[player];
    if (!c) return 0;

    const PlayerInput *pi = &g_input_map.p[player];
    const int dz = player_deadzone(player);
    uint16_t m = 0;

    for (int b = 0; b < GB_COUNT; b++) {
        /* In 3-button mode the X/Y/Z/Mode binds are inert (not with extras: input_map.h). */
        if (!input_pad_reads_extras(pi) && b >= GB_X) continue;
        if(!player && g_input_map.shortcuts.enabled && pi->pad[b].kind==GP_BIND_BUTTON &&
           (pi->pad[b].code==g_input_map.shortcuts.save_button ||
            pi->pad[b].code==g_input_map.shortcuts.load_button ||
            pi->pad[b].code==g_input_map.shortcuts.rewind_button))continue;
        if (bind_held(c, &pi->pad[b], dz))
            m |= input_button_bit((GenesisButton)b);
    }

    /* Always-on convenience: left analog stick -> d-pad directions. */
    int lx = SDL_GameControllerGetAxis(c, SDL_CONTROLLER_AXIS_LEFTX);
    int ly = SDL_GameControllerGetAxis(c, SDL_CONTROLLER_AXIS_LEFTY);
    if (lx < -dz) m |= input_button_bit(GB_LEFT);
    if (lx >  dz) m |= input_button_bit(GB_RIGHT);
    if (ly < -dz) m |= input_button_bit(GB_UP);
    if (ly >  dz) m |= input_button_bit(GB_DOWN);

    return m;
}

int gamepad_player_connected(int player)
{
    return player >= 0 && player < INPUT_MAX_PLAYERS && s_pad[player] &&
        SDL_GameControllerGetAttached(s_pad[player]);
}

int gamepad_turbo_held(void)
{
    /* Player 1's Back/View button, 3-button mode only (6-button uses it for Mode). */
    if (!s_pad[0] || g_input_map.p[0].pad_type == PAD_6BUTTON) return 0;
    return SDL_GameControllerGetButton(s_pad[0], SDL_CONTROLLER_BUTTON_BACK);
}

uint32_t gamepad_overlay_mask(void)
{
    SDL_GameController *c = s_pad[0];
    if (!c) return 0;
    static const struct { SDL_GameControllerButton button; uint32_t bit; } map[] = {
        { SDL_CONTROLLER_BUTTON_BACK, GP_OVERLAY_BACK },
        { SDL_CONTROLLER_BUTTON_RIGHTSTICK, GP_OVERLAY_R3 },
        { SDL_CONTROLLER_BUTTON_RIGHTSHOULDER, GP_OVERLAY_RB },
        { SDL_CONTROLLER_BUTTON_DPAD_UP, GP_OVERLAY_UP },
        { SDL_CONTROLLER_BUTTON_DPAD_DOWN, GP_OVERLAY_DOWN },
        { SDL_CONTROLLER_BUTTON_DPAD_LEFT, GP_OVERLAY_LEFT },
        { SDL_CONTROLLER_BUTTON_DPAD_RIGHT, GP_OVERLAY_RIGHT },
        { SDL_CONTROLLER_BUTTON_A, GP_OVERLAY_A },
        { SDL_CONTROLLER_BUTTON_B, GP_OVERLAY_B },
        { SDL_CONTROLLER_BUTTON_X, GP_OVERLAY_X }
    };
    uint32_t mask = 0;
    for (unsigned i = 0; i < sizeof map / sizeof map[0]; ++i)
        if (SDL_GameControllerGetButton(c, map[i].button)) mask |= map[i].bit;
    return mask;
}

int gamepad_consume_quicksave(void)
{
    if (!s_pending_save) return 0;
    s_pending_save = 0;
    return g_input_map.shortcuts.enabled;   /* slot 1 */
}

int gamepad_consume_quickload(void)
{
    if (!s_pending_load) return 0;
    s_pending_load = 0;
    return g_input_map.shortcuts.enabled;   /* slot 1 */
}
int gamepad_consume_rewind(void)
{int pending=s_pending_rewind;s_pending_rewind=0;return pending&&g_input_map.shortcuts.enabled;}

int gamepad_quickload_held(void)
{
    int b=shortcut_button(g_input_map.shortcuts.load_button,SDL_CONTROLLER_BUTTON_RIGHTSHOULDER);
    return gamepad_player_connected(0) && b>=0 &&
        (g_input_map.shortcuts.load_button!=INPUT_SHORTCUT_ORIGINAL ||
         !SDL_GameControllerGetButton(s_pad[0], SDL_CONTROLLER_BUTTON_BACK)) &&
        SDL_GameControllerGetButton(s_pad[0],(SDL_GameControllerButton)b);
}

int gamepad_cancels_quickload(const SDL_Event *ev)
{
    if (!ev || !s_pad[0]) return 0;
    if (ev->type == SDL_CONTROLLERDEVICEREMOVED)
        return ev->cdevice.which == s_pad_jid[0];
    if (ev->type != SDL_CONTROLLERBUTTONDOWN && ev->type != SDL_CONTROLLERBUTTONUP)
        return 0;
    return ev->cbutton.which == s_pad_jid[0] &&
        ((ev->type == SDL_CONTROLLERBUTTONUP &&
          ev->cbutton.button == shortcut_button(g_input_map.shortcuts.load_button,SDL_CONTROLLER_BUTTON_RIGHTSHOULDER)) ||
         (ev->type == SDL_CONTROLLERBUTTONDOWN &&
          g_input_map.shortcuts.load_button==INPUT_SHORTCUT_ORIGINAL && ev->cbutton.button == SDL_CONTROLLER_BUTTON_BACK));
}
