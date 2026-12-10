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
static int nhl94_instruction_hook(uint32_t pc)
{
    int mine = 0;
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

    .on_post_reset          = nhl94_rs_apply,   /* roster pack (nhl94_roster_sets.c) */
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
