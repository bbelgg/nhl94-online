/*
 * input_map.h — per-player Genesis controller binding model.
 *
 * Replaces the hardcoded keyboard switch in main.c and the fixed gamepad map in
 * gamepad.c with a rebindable, per-player table covering all 12 logical Genesis
 * buttons (3-button: U/D/L/R/A/B/C/Start; 6-button adds X/Y/Z/Mode). The launcher
 * edits this table; the runner consumes it; app_config persists it to settings.ini.
 *
 * One module so both input paths (the GenesisButton input_requested_cb used by
 * the oracle, and the own-backend per-frame pad push to machine_set_pad) agree on
 * a single source of truth. Defaults reproduce today's mapping exactly, so a user
 * who never opens the launcher / never writes settings.ini sees no change.
 */
#ifndef RUNNER_INPUT_MAP_H
#define RUNNER_INPUT_MAP_H

#include <stdint.h>
#include "clowncommon.h"   /* cc_bool */

#ifdef __cplusplus
extern "C" {
#endif

/* Logical Genesis buttons, in a stable order used for arrays + UI rows. */
typedef enum GenesisButton {
    GB_UP = 0, GB_DOWN, GB_LEFT, GB_RIGHT,
    GB_A, GB_B, GB_C, GB_START,
    GB_X, GB_Y, GB_Z, GB_MODE,
    GB_COUNT
} GenesisButton;

/* Device source for a player. The value IS a bitmask: bit0 = keyboard live,
 * bit1 = gamepad live. So BOTH (3) ORs keyboard + gamepad like today's P1. */
typedef enum InputDevice {
    INPUT_DEV_NONE     = 0,
    INPUT_DEV_KEYBOARD = 1,
    INPUT_DEV_GAMEPAD  = 2,
    INPUT_DEV_BOTH     = 3,
} InputDevice;

/* Pad protocol exposed on the controller port. PAD_3BUTTON_EXTRAS: the port is 3-button (the
 * bus, the session's port types and the gamepad shortcuts are as for PAD_3BUTTON), but the
 * person's X/Y/Z/Mode are still read into their pad word, for a game's own glue that gives them a
 * meaning (the NHL '94 web page on hacks with a Y button). */
typedef enum PadType { PAD_3BUTTON = 0, PAD_6BUTTON = 1, PAD_3BUTTON_EXTRAS = 2 } PadType;

/* A gamepad binding: an SDL_GameController button, or an axis + direction. */
typedef enum GamepadBindKind {
    GP_BIND_NONE = 0, GP_BIND_BUTTON = 1, GP_BIND_AXIS = 2
} GamepadBindKind;

typedef struct GamepadBind {
    int kind;       /* GamepadBindKind */
    int code;       /* SDL_GameControllerButton or SDL_GameControllerAxis */
    int axis_dir;   /* -1 / +1 for GP_BIND_AXIS, else 0 */
} GamepadBind;

typedef struct PlayerInput {
    int         device;            /* InputDevice */
    int         pad_type;          /* PadType */
    int         deadzone_pct;      /* 0..100 (stick analog deadzone) */
    int         key[GB_COUNT];     /* SDL_Scancode per button (0 = unbound) */
    GamepadBind pad[GB_COUNT];     /* gamepad binding per button */
} PlayerInput;

/* The person's X/Y/Z/Mode reach their pad word (6-button, or 3-button with extras). */
static inline int input_pad_reads_extras(const PlayerInput *pi)
{
    return pi->pad_type == PAD_6BUTTON || pi->pad_type == PAD_3BUTTON_EXTRAS;
}

enum { INPUT_MAX_PLAYERS = 6 };
enum { INPUT_SHORTCUT_ORIGINAL=-2,INPUT_SHORTCUT_NONE=-1 };
typedef struct InputShortcuts {
    int enabled,save_button,load_button,rewind_button,selector;
} InputShortcuts;
typedef struct InputMap {
    /* Host logical players; the Genesis bus still exposes two physical ports. */
    PlayerInput p[INPUT_MAX_PLAYERS];
    InputShortcuts shortcuts;
} InputMap;

/* The single live instance the runner + launcher read/write. */
extern InputMap g_input_map;

/* Populate g_input_map with the default mapping (today's behaviour: P1 keyboard
 * arrows/Z/X/C/Return + first gamepad, P2 disabled). Call once at startup before
 * app_config_load() (which overrides any fields present in settings.ini). */
void input_map_init_defaults(void);
const char *input_shortcut_button_id(int code);
const char *input_shortcut_button_label(int code);
int input_shortcut_button_code(const char *id); /* -3 for invalid input */

/* Keyboard contribution for a player: a GPAD_* bit mask of currently-held bound
 * keys (reads SDL_GetKeyboardState). Does NOT apply device gating. */
uint16_t input_map_key_mask(int player);

/* Full, device-gated pressed mask for a player in GPAD_* bit layout, combining
 * keyboard (input_map_key_mask) and that player's gamepad (gamepad_player_mask).
 * This is what gets pushed to machine_set_pad() / queried by input_requested_cb. */
uint16_t input_current_mask(int player);

/* Host UI capture suppresses gameplay reads without clearing physical held
 * state. Keep UI navigation on its own event/raw-device path. */
void input_set_gameplay_blocked(int blocked);
int input_gameplay_blocked(void);
/* Compatible with the runtime menu's visibility notification. */
void input_gameplay_capture_changed(void *context, int open);

/* Map a GenesisButton to its GPAD_* hardware bit (genesis_bus.h layout). */
uint16_t input_button_bit(GenesisButton b);

/* Stable human label for a button ("Up", "A", "Mode", ...) — used by the launcher
 * binding table and by app_config keys. */
const char *input_button_name(GenesisButton b);

/* Up to four people at this computer (GENESIS_LOCAL_PLAYERS=2..4). Person i
 * uses [input.p<i+1>], whatever logical player it plays. Unset or 1 = exactly the
 * historical behaviour: nothing below is consulted.
 *   GENESIS_LOCAL_PADS="1,0,-,2" per person, the rank (0-based) of that person's
 *                             controller in SDL's device order at start; "-" or
 *                             a missing entry = none fixed
 *   GENESIS_LOCAL_PORTS="0,2,1,3" OFFLINE only: the logical player each person
 *                             plays (default "0,1,2,3"); ignored online (the seat
 *                             plan, GENESIS_NET_SLOT_PORTS2..4, says who plays what).
 *                             A field that is not 0..11 takes its default; if the
 *                             people's players are then not all different, the
 *                             whole list is refused (a message on stderr) and the
 *                             default "0,1,2,3" is used. */
enum { INPUT_LOCAL_MAX = 4 };
void input_local_configure(int players, const char *pads, const char *ports);
void input_local_from_env(void);
int  input_local_players(void);            /* 1..INPUT_LOCAL_MAX */
int  input_local_pad_rank(int person);     /* -1 = no fixed pad */
int  input_local_port(int person);         /* offline logical player of a person */

/* Whether a player currently contributes input (device != NONE). */
cc_bool input_player_enabled(int player);
/* True when a configured local device exists, not just when buttons are held. */
cc_bool input_player_connected(int player);

#ifdef __cplusplus
}
#endif

#endif /* RUNNER_INPUT_MAP_H */
