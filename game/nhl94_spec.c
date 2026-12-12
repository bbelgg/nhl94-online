/*
 * nhl94_spec.c — GameSpec for NHL Hockey '94 (Electronic Arts, 1993), USA/EU.
 *
 * ROM layout: flat 1 MB at $000000-$0FFFFF, identity-mapped. Battery SRAM is
 * declared in the cartridge header ("RA" $F8 $20, odd bytes $200001-$203FFF),
 * so the runner maps it from the header and sram_start/sram_end stay 0.
 *
 * Boot/dispatch (from the 68K vector table — see game.toml):
 *   Reset SSP    = $00FFFFF6
 *   EntryPoint   = $00000200  (SetupGame)
 *   VInt  (IRQ6) = $000076B2  (VBlankInt: jumps through the pointer at $FFB03A)
 *   HInt  (IRQ4) = $00015E6C  (ExpReturn: bare RTE)
 *
 * Minimal bring-up spec: the three mandatory entry/interrupt dispatchers plus
 * ROM identity. No fill_frame_record and no per-game TCP commands yet — the
 * WRAM layout is only partially named in the disassembly, and inventing
 * addresses would put unverified per-game literals in shared code
 * (PRINCIPLES #21). Dispatchers route through recomp_call_addr(), which uses
 * the generated dispatch table and falls back to the Tier-3 floor.
 */
#include "game_spec.h"
#include "nhl94_roster_sets.h"
#include "genesis_runtime.h"
#include "genesis_host_mem.h"
#include "nhl94_view.h"
#include "nhl94_seats.h"
#include "nhl94_format.h"
#include "nhl94_mode.h"
#include "nhl94_tags.h"
#include "nhl94_builds.h"
#include "nhl94_ram.h"
#include "nhl94_hooks.h"

#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

/* ---- Entry-point / interrupt dispatchers (canonical org-0 addresses) ---- */
static void nhl94_call_entry_point(void) { recomp_call_addr(0x000200u); }
static void nhl94_call_vblank(void)      { recomp_call_addr(0x0076B2u); }
static void nhl94_call_hblank(void)      { recomp_call_addr(0x015E6Cu); }

/* Save states are refused until this game has a resume point. The runner's
 * quickload replaces WRAM and the 68K registers and then restarts the game
 * fiber at resume_main_loop_pc; with none defined it leaves the fiber parked
 * wherever it was, deep inside NHL 94's nested screen subroutines, so the
 * restored guest stack no longer matches the native call chain and the next
 * return dispatches into garbage (owner report 2026-09-24: gamepad shoulder
 * quickload, interior-label misses to $900000-style addresses). Unlike the
 * Sonic titles there is no flat game-mode dispatcher to re-enter; a correct
 * resume needs a trampoline that re-walks the restored guest stack. Until
 * then both quicksave and quickload print this reason and do nothing. */
/* game.toml game_hook sites: the player-lock sites (nhl94_seats.c) act on
 * the simulation; the view sites (nhl94_view.c) only inside speculative view
 * ticks. */
/* After reset: check the hook contracts against the cartridge (nhl94_hooks.c)
 * before anything patches the image, then map the roster pack. */
/* ---- NHL94_RAMWATCH=1: the game's own writes into our private RAM ----
 * Host-side diagnostic (docs/CUSTOM_ROMS_PLAN.md 2.4 "our reserved RAM"): counts every guest
 * write that lands in the glue's private block. The glue itself writes with glue_poke*, which
 * bypasses this tap, so what is counted is the cartridge's code (complete for interpreted ROMs;
 * recompiled code may write RAM without the tap). Read only; never changes the simulation. */
#define RW_LO 0xFFDE00u      /* a little below the block: shows how far a hack's variables reach */
#define RW_HI 0x1000000u   /* to the top of RAM: the stack shows as the highest span */
extern void (*g_mem_write_trace_fn)(uint32_t byte_address, uint8_t value, uint32_t target_cycle);
static void (*s_rw_prev)(uint32_t, uint8_t, uint32_t);
static uint32_t s_rw_count[RW_HI - RW_LO];
static uint32_t s_rw_frame[RW_HI - RW_LO], s_rw_pc[RW_HI - RW_LO];

static void rw_tap(uint32_t a, uint8_t v, uint32_t cyc)
{
    a &= 0xFFFFFFu;
    if (a >= RW_LO && a < RW_HI && g_frame_count >= 2) {   /* not the boot-time clear of all RAM */
        uint32_t i = a - RW_LO;
        if (!s_rw_count[i]++) { s_rw_frame[i] = (uint32_t)g_frame_count; s_rw_pc[i] = g_cpu.PC & 0xFFFFFFu; }
    }
    if (s_rw_prev) s_rw_prev(a, v, cyc);
}

static void rw_report(void)
{
    int any = 0;
    for (uint32_t i = 0; i < RW_HI - RW_LO;) {
        if (!s_rw_count[i]) { i++; continue; }
        uint32_t j = i, n = 0;
        while (j < RW_HI - RW_LO && s_rw_count[j]) n += s_rw_count[j++];
        fprintf(stderr, "nhl94_ramwatch: game wrote $%06X-$%06X (%u writes; first at frame %u, PC $%06X)%s\n",
                RW_LO + i, RW_LO + j - 1, n, s_rw_frame[i], s_rw_pc[i],
                RW_LO + j > NHL94_PRIVATE_RAM_LO && RW_LO + i <= NHL94_PRIVATE_RAM_HI ? "  <-- inside our block" : "");
        any = 1;
        i = j;
    }
    fprintf(stderr, "nhl94_ramwatch: %s\n", any ? "done" : "no game writes from $FFDE00 up");
}

static void rw_install(void)
{
    static int done;
    const char *e = getenv("NHL94_RAMWATCH");
    if (done || !e || *e != '1') return;
    done = 1;
    s_rw_prev = g_mem_write_trace_fn;
    g_mem_write_trace_fn = rw_tap;
    atexit(rw_report);
}

static void nhl94_post_reset(void)
{
    rw_install();
    nhl94_hooks_startup();
    nhl94_rs_apply();
}

static int nhl94_instruction_hook(uint32_t pc)
{
    int mine = 0;
    /* A site whose contract fails on this cartridge, or whose features are all
     * unavailable, lets the game's own code run (nhl94_hooks.c). */
    if (!nhl94_hook_enabled(pc)) return 0;
    /* After the stack resets (game.toml): drop the dead native frames. */
    if (pc == 0x0076C0u || pc == 0x00787Eu || pc == 0x017306u)
        return genesis_guest_stack_reset(pc);
    /* Per-player builds (nhl94_builds.c; no-ops unless the guest block is latched). The latch
     * runs BEFORE the format hook, which returns first for this pc. */
    if (pc == NHL94_ROM_RESTORETEAMS_R) nhl94_builds_latch();
    int r = nhl94_builds_instruction_hook(pc, &mine);
    if (mine) return r;
    /* 4v4 format sites (nhl94_format.c; no-ops unless guest FMT = 4). */
    r = nhl94_format_instruction_hook(pc, &mine);
    if (mine) return r;
    r = nhl94_seats_instruction_hook(pc, &mine);
    if (mine) return r;
    return nhl94_view_instruction_hook(pc);
}

static int nhl94_handle_arg(const char *key, const char *val)
{
    int r = nhl94_format_handle_arg(key, val);
    if (r) { nhl94_seats_reload(); return r; }   /* seat roles depend on the format */
    r = nhl94_builds_handle_arg(key, val);
    if (r) return r;
    return nhl94_seats_handle_arg(key, val);
}

/* Smooth play: CPU headroom in play (docs/SMOOTH_PLAY_PLAN.md lever B).
 * While the game's on-ice VBlank handler is installed, main-program 68000
 * time runs `n` times faster than the native clock; the game still waits for
 * the real VBlank, so speed and physics stay the same and only frames that
 * overran stop overrunning. Menus keep native timing. n = 2 with Smooth play
 * on (the default, nhl94_mode.c), 1 (exact native timing) with it off;
 * NHL94_CPU_HEADROOM=<1..8> overrides both. It changes the simulation (H/V
 * counter reads land elsewhere), so online it rides in the session image
 * ("nhl94.cpu=<n>", written only when n > 1) and a guest runs the host's. */
#define NHL94_SMOOTH_HEADROOM 2u
static int s_headroom_env = -1;                 /* -1 not read, 0 unset, else 1..8 */
static unsigned s_headroom_adopted;             /* 0 = none: the local choice */
static unsigned headroom_local(void)
{
    if (s_headroom_env < 0) {
        const char *e = getenv("NHL94_CPU_HEADROOM");
        long v = e && *e ? strtol(e, NULL, 10) : 0;
        s_headroom_env = v >= 1 && v <= 8 ? (int)v : 0;
        if (e && *e && !s_headroom_env)
            fprintf(stderr, "nhl94: NHL94_CPU_HEADROOM=%s ignored (1..8)\n", e);
    }
    if (s_headroom_env) return (unsigned)s_headroom_env;
    return nhl94_mode_smooth() ? NHL94_SMOOTH_HEADROOM : 1u;
}
static unsigned nhl94_main_cpu_divisor(void)
{
    unsigned h = s_headroom_adopted ? s_headroom_adopted : headroom_local();
    if (h <= 1) return 1;
    uint32_t vb = ((uint32_t)glue_peek16(NHL94_VBINT) << 16) | glue_peek16(NHL94_VBINT + 2);
    return vb == NHL94_VBINT_GAME ? h : 1u;
}

/* The format (6v6 / 4v4) rides inside the seats value ("4v4", "4v4,<list>",
 * "*4<letters>"), so a build without 4v4 refuses a 4v4 host: nhl94_seats.c
 * parse_seats, docs/FOUR_ON_FOUR_PLAN.md section 5. */
static void nhl94_netplay_config_image(char *out, size_t cap)
{
    /* The headroom first: the seats image fits itself into what is left of
     * the room's GenesisSessionConfig.game (compact form when needed). */
    unsigned h = headroom_local();
    size_t l = out ? strnlen(out, cap) : 0;
    if (out && h > 1 && l < cap)
        snprintf(out + l, cap - l, "%snhl94.cpu=%u", l ? ";" : "", h);
    nhl94_rs_config_image(out, cap);    /* another season's rosters: every peer must have the pack */
    nhl94_seats_config_image(out, cap);
}

/* The host's image for the session (the guest adopts it), or this build's
 * own image to end the adoption. */
static int nhl94_netplay_config_adopt(const char *line)
{
    const char *k = line ? strstr(line, "nhl94.cpu=") : NULL;
    unsigned h = 1;
    if (k) {
        long v = strtol(k + strlen("nhl94.cpu="), NULL, 10);
        if (v < 1 || v > 8) return 1;                 /* cannot run it: refuse */
        h = (unsigned)v;
    }
    if (nhl94_rs_adopt(line)) return 1;              /* another roster pack, or none: refuse */
    if (nhl94_seats_adopt(line)) return 1;
    s_headroom_adopted = h == headroom_local() ? 0u : h;   /* our own value: keep following the setting */
    return 0;
}

/* A hack or expansion of NHL 94 (2-4 MB league ROMs and 1 MB patches) runs
 * interpreted (docs/CUSTOM_ROMS_PLAN.md). Accept it when it is recognisably
 * this game: the original's reset vector and console header, a 1-4 MB image,
 * and every core hook contract intact (the guest stack resets the game cannot
 * run without). Features whose hook sites the cartridge changed are switched
 * off at reset (nhl94_hooks.c) and named here. Pure function of the bytes. */
static uint32_t be32_at(const uint8_t *p) {
    return (uint32_t)p[0] << 24 | (uint32_t)p[1] << 16 | (uint32_t)p[2] << 8 | p[3];
}
/* The battery save of any other cartridge is its own file: NHL94-<CRC32 of the image>.srm (the
 * web build mounts every cartridge as NHL94.bin, so the ROM file name cannot tell them apart and a
 * hack must never load or overwrite the original's save). The original keeps <rom name>.srm. */
static const char *nhl94_sram_filename(void)
{
    static char name[32];
    if (!genesis_rom_interpreted()) return NULL;
    snprintf(name, sizeof name, "NHL94-%08X.srm", nhl94_crc32(g_rom, g_rom_loaded_len));
    return name;
}

static int nhl94_accept_interpreted_rom(const uint8_t *rom, uint32_t len, char *why, size_t cap)
{
    if (len < 0x100000u || len > 0x400000u || (len & 1u)) {
        snprintf(why, cap, "An NHL 94 hack is 1-4 MB; this file is %u bytes.", (unsigned)len);
        return 0;
    }
    if (be32_at(rom + 0) != 0x00FFFFF6u || be32_at(rom + 4) != 0x000200u ||
        memcmp(rom + 0x100, "SEGA", 4) != 0) {
        snprintf(why, cap, "It does not start like NHL 94 (reset vector or console header differ).");
        return 0;
    }
    uint32_t avail = nhl94_hooks_verify(rom, len);
    if (!(avail & NHL94_F_CORE)) {
        snprintf(why, cap, "It changes code the game needs (%s).", nhl94_feature_reason(NHL94_F_CORE));
        return 0;
    }
    size_t n = 0;
    why[0] = 0;
    for (uint32_t f = NHL94_F_VIEW; f <= NHL94_F_BUILDS && n < cap; f <<= 1)
        if (!(avail & f))
            n += (size_t)snprintf(why + n, cap - n, "%s%s", n ? ", " : "", nhl94_feature_name(f));
    if (n && n < cap) snprintf(why + n, cap - n, " off");
    return 1;
}

static const char *nhl94_state_unavailable(void) {
    return "NHL 94 has no save-state resume point yet (quicksave/quickload disabled)";
}

const GameSpec g_game_spec = {
    .display_name           = "NHL Hockey '94",
    /* Up to 12 seats (6v6) reach the game (nhl94_seats.c: the game's own
     * four controller structures plus virtual pads for seats 5..12); the
     * engine clamps this to what it carries (GENESIS_SIM_MAX_PLAYERS,
     * INPUT_MAX_PLAYERS, the lobby's room size). */
    .logical_players        = NHL94_SEATS_MAX,
    /* The seat list changes the simulation: every peer must match it. */
    .netplay_config_image   = nhl94_netplay_config_image,
    .netplay_config_adopt   = nhl94_netplay_config_adopt,
    /* Launcher: Mods > Control mode (Classic / Position lock + seat roles),
     * persisted in nhl94-control.ini (nhl94_mode.c). */
    .load_settings          = nhl94_mode_load,
    .mods                   = nhl94_mode_mods,
    .short_name             = "NHL94",

    /* USA/EU cartridge dump: 1 MB, CRC32 9438F5DD, serial GM T-50656 -00. */
    .expected_rom_crc32     = 0x9438F5DDu,
    .expected_rom_size      = 0x100000u,
    /* Hacks and expansions of it run interpreted. */
    .accept_interpreted_rom = nhl94_accept_interpreted_rom,
    .sram_filename          = nhl94_sram_filename,

    /* The engine's interpreter floor is unconditional (upstream 2026-12):
     * a dispatch miss runs correctly on the interpreter and is reported in
     * dispatch_misses.toml / floor_coverage.toml; the gate requires it empty. */

    /* NHL 94's V-blank routines drive the Z80 sound driver through a
     * request/acknowledge handshake in Z80 RAM ($A00096/97) and busy-wait
     * for the reply. Delivered atomically the scheduler cannot step the Z80
     * during the handler, so the wait never ends (instruction watchdog).
     * Interleaved delivery runs the handler on the game fiber and lets its
     * bus accesses yield to the scheduler, as on hardware. */
    .vint_interleave_default = 1,

    /* Header-declared SRAM; sram_start/end intentionally 0 (see file header). */

    .call_entry_point       = nhl94_call_entry_point,
    .call_vblank            = nhl94_call_vblank,
    .call_hblank            = nhl94_call_hblank,
    .resume_main_loop_pc    = 0u,
    .save_resume_pc         = NULL,
    .state_unavailable_reason = nhl94_state_unavailable,
    .dispatch_main_loop_pc  = 0u,
    .call_periodic          = NULL,

    .on_post_reset          = nhl94_post_reset, /* hook contracts, then the roster pack */
    .on_frame_pre           = NULL,
    .on_frame_post          = NULL,
    .on_hblank              = NULL,

    /* --seats <list>: player lock seats (same syntax as NHL94_SEATS). */
    .handle_arg             = nhl94_handle_arg,
    .arg_usage              = "--seats home:C,away:G  per-skater human control (docs/PLAYER_LOCK.md)\n"
                              "  --format 6v6|4v4       4v4 = G, C, LW, LD per team (docs/FOUR_ON_FOUR_PLAN.md)\n"
                              "  --builds off|home:C=LA:Gretzky,away:G=TOR:Potvin,S=..  real-player builds (docs/BUILDS.md)",
    .dispatch_override      = NULL,
    /* game_hook sites (game.toml): per-player camera views (nhl94_view.c,
     * speculative view ticks only) and the player lock (nhl94_seats.c). */
    .instruction_hook       = nhl94_instruction_hook,
    .main_cpu_divisor       = nhl94_main_cpu_divisor,

    .fill_frame_record      = NULL,
    .frame_record_version   = 0u,

    .commands               = NULL,
    .command_count          = 0,

    /* Speculative per-player views (runner/multiview.h). The game builds a
     * frame's display list in one tick and the next vblank uploads it, so
     * a view needs two ticks to show its own camera (nhl94_view.c). */
    .view_prepare           = nhl94_view_prepare,
    .view_user              = NULL,
    .view_ticks             = 2,
    /* The view's frame is complete in the VDP after the first tick's vblank
     * (DumpSprites); logic writes only RAM and HInt is a bare RTE, so the
     * displaying tick is a CPU-free draw (GENESIS_VIEW_RASTER=0: full tick). */
    .view_display_raster    = 1,
    .view_display_needs_tick = nhl94_view_display_needs_tick,   /* held, fading pictures */
    .view_interp_edit       = nhl94_view_interp_edit,
    .view_interp_overlay    = nhl94_view_interp_overlay,
    .view_ready             = nhl94_view_ready,
    .view_default_count     = nhl94_view_default_count,

    /* Name tags of the humans on the ice, drawn onto the presented frames
     * (nhl94_tags.c; presentation only). */
    .present_overlay        = nhl94_view_present_overlay,
    .netplay_seat_label     = nhl94_seats_label,
    /* Waiting-room build picker (nhl94_builds.c). */
    .lobby_pick_current     = nhl94_builds_lobby_current,
    .lobby_pick_query       = nhl94_builds_lobby_query,
    .lobby_pick_set         = nhl94_builds_lobby_set,
    .pacer_catchup_default  = 1,   /* rollback netplay: hitches are caught up */
    .hv_counter_line_phase  = 1,   /* fatigue rolls on $C00008's H byte */
    /* Zoomed position-lock view: extra columns / rows (nhl94_view.c). */
    .view_geometry          = nhl94_view_geometry,
    /* Two or more people at this computer: the other team's d-pad turned in the
     * shared view (nhl94_view.c). */
    .local_pad_filter       = nhl94_local_pad_filter,
};
