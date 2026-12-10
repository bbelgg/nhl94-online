/*
 * genesis_netplay_rb.c -- RNetRbHost for the Genesis runner (see .h).
 *
 * Shape copied from snesrecomp runner/src/netplay/snes_netplay_rb.c; the long
 * comments on WHY the driver does what it does live with the driver in
 * recomp-net (docs/rollback.md).
 *
 * REPLAY SHAPE: INLINE. The driver loads the baseline and runs the whole
 * replay inside one poll_admit through run_tick. Justification, measured by
 * the determinism probe (GENESIS_RB_PROBE, 691 passes x 12 ticks, Linux gcc
 * Release): a replayed Genesis tick costs p50 0.68-0.92 ms / p99 0.87-1.01 ms
 * (S2, S1, S3K), a snapshot save 0.011 ms and a load 0.009 ms p50. A replay
 * bounded by the prediction cap (P <= 16) therefore costs < ~17 ms of CPU,
 * inside one host iteration, and genesis_sim_step returns (the game fiber is
 * suspended between ticks) -- the SNES case, not the N64 one. INCREMENTAL
 * would spread a replay over host iterations and hold presentation for as
 * many frames; nothing here needs that. Both shapes are behaviourally
 * identical on the wire (rb_driver.h).
 *
 * PRESENTATION DURING A REPLAY (NETPLAY.md section 1): the bound runner runs
 * genesis_sim_step with no scanline sink (the VDP still evaluates sprites for its
 * status flags, nothing is presented) and drains audio into sim_step's
 * scratch buffers: replayed ticks re-clock the YM/PSG models, which is
 * simulation, but what they produce is never queued to the device, so the
 * device stream is never rewound. resim_begin/end only bracket that.
 */
#include "genesis_netplay_rb.h"
#include "genesis_netplay.h"

#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "recomp_net/rb_driver.h"
#include "retcomm_rbengine/snap_ring.h"
#include "retcomm_rbengine/mono_ms.h"
#include "rb_state.h"
#include "sim_step.h"

#define RB_MAX_SLOTS   RNET_RB_MAX_SLOTS
#define RB_PAD_MASK    0x0FFFu
#define RB_PSX_NEUTRAL 0xFFFFu

static struct {
    GenesisNetplayRbBindings b;
    RNetRbDriver *drv;
    RbeSnapRing  *snaps;
    uint32_t      snap_depth;
    uint16_t      rows[RB_MAX_SLOTS];
    uint8_t       rows_x[GENESIS_NETPLAY_EXTRA_MAX][GENESIS_NETPLAY_MAX_SLOTS];   /* extra pads, by session slot */
    int           in_resim;
    const char   *config_image;
    uint32_t      replayed_ticks;
    uint64_t      pre_resim_master;   /* live (mispredicted) state at the tip */
    uint32_t      replays, replays_changed;
} g_rb;

/* Cost of ticks, live and replayed (NETPLAY_FIELDS line; rb_sweep reads it). */
#define RB_COST_N 16384
typedef struct { uint32_t us[RB_COST_N]; uint32_t n; uint64_t total; } RbCost;
static RbCost s_cost_live, s_cost_replay, s_cost_save, s_cost_load;
static uint64_t s_replay_us_total;   /* every replayed tick's cost (HUD) */
static void cost_add(RbCost *c, uint32_t us) { c->total++; if (c->n < RB_COST_N) c->us[c->n++] = us; }
static int u32cmp(const void *a, const void *b) { uint32_t x = *(const uint32_t *)a, y = *(const uint32_t *)b; return (x > y) - (x < y); }
static void cost_pct(RbCost *c, uint32_t *p50, uint32_t *p99)
{
    *p50 = *p99 = 0;
    if (!c->n) return;
    qsort(c->us, c->n, sizeof c->us[0], u32cmp);
    *p50 = c->us[c->n / 2];
    *p99 = c->us[(c->n * 99) / 100];
}
void genesis_netplay_rb_note_live_tick_us(uint32_t us) { cost_add(&s_cost_live, us); }

static int rb_env_int(const char *name, const char *generic, int def, int lo, int hi)
{
    const char *v = getenv(name);
    long n;
    char *end;
    if (!v && generic) v = getenv(generic);
    if (!v || !v[0]) return def;
    n = strtol(v, &end, 10);
    if (end == v || *end != '\0' || n < lo || n > hi) return def;
    return (int)n;
}

static RNetRbDriver *rb_drv(void)
{
    if (!g_rb.drv) g_rb.drv = rnet_rb_driver_create();
    return g_rb.drv;
}

/* ---- snapshots: rb_state blobs in rbengine's tick ring ---------------------------- */

static int rb_snap_deserialize(void *ctx, uint32_t tick, const uint8_t *data, size_t len)
{
    (void)ctx; (void)tick;
    return genesis_rb_load(data, len);
}

static const RbeSnapVTable g_snap_vt = { NULL, NULL, rb_snap_deserialize };

static uint64_t rb_now_us(void);
/* Timed: the ring path as the driver uses it (serialize into unpublished capacity,
 * ring store / ring peek + restore), NETPLAY_FIELDS snap_save/snap_load. */
/* Validation (GENESIS_NET_RB_CORRUPT=<seat>:<tick>:<wram offset hex>): on that
 * seat, flip one work-RAM byte every time tick is admitted (live or replayed),
 * so the machine really diverges from everyone else's -- the case the desync
 * detector and the auth repair exist for. A repair that is adopted ends it. */
static void rb_pin_note_capture(uint32_t t);
extern uint8_t g_ram[65536];   /* host_state.h (not self-contained) */
static int s_corrupt_seat = -1, s_corrupt_done;
static uint32_t s_corrupt_tick, s_corrupt_addr;

static void rb_corrupt_parse(void)
{
    const char *v = getenv("GENESIS_NET_RB_CORRUPT");
    unsigned seat = 0, tick = 0, addr = 0;
    s_corrupt_seat = -1;
    s_corrupt_done = 0;
    if (v && sscanf(v, "%u:%u:%x", &seat, &tick, &addr) == 3 &&
        g_rb.b.local_slot && seat == (unsigned)*g_rb.b.local_slot) {
        s_corrupt_seat = (int)seat;
        s_corrupt_tick = tick;
        s_corrupt_addr = addr & 0xffffu;
        fprintf(stderr, "genesis_netplay: VALIDATION: corrupting wram[%04x] at tick %u on this seat\n",
                (unsigned)s_corrupt_addr, (unsigned)s_corrupt_tick);
    }
}

static int h_snap_save(void *c, uint32_t t)
{
    (void)c;
    if (s_corrupt_seat >= 0 && !s_corrupt_done && t == s_corrupt_tick)
        g_ram[s_corrupt_addr] ^= 0x5au;
    if (!g_rb.snaps) return 0;
    uint64_t t0 = rb_now_us();
    int ok = rbe_snap_ring_capture(g_rb.snaps, t, genesis_rb_capture, NULL);
    cost_add(&s_cost_save, (uint32_t)(rb_now_us() - t0));
    if (ok) rb_pin_note_capture(t);
    return ok;
}
static int h_snap_load(void *c, uint32_t t)
{
    (void)c;
    if (!g_rb.snaps) return 0;
    uint64_t t0 = rb_now_us();
    int ok = rbe_snap_ring_load(g_rb.snaps, t, &g_snap_vt);
    cost_add(&s_cost_load, (uint32_t)(rb_now_us() - t0));
    return ok;
}
static int  h_snap_has(void *c, uint32_t t)  { (void)c; return g_rb.snaps ? rbe_snap_ring_has(g_rb.snaps, t) : 0; }
static int  h_snap_oldest(void *c, uint32_t *o)
{
    (void)c;
    if (!g_rb.snaps || rbe_snap_ring_count(g_rb.snaps) == 0) return 0;
    *o = rbe_snap_ring_oldest_tick(g_rb.snaps);
    return 1;
}
static void h_snap_drop_after(void *c, uint32_t t) { (void)c; if (g_rb.snaps) (void)rbe_snap_ring_drop_after(g_rb.snaps, t); }

/* ---- auth desync repair: pinned snapshots (HOST_AUTHORITY_PLAN.md section 5) -------
 * A client reports the digest of the state before tick T = 60k+1 once T is
 * confirmed; the authority compares. To repair a mismatch both need that
 * state after the ring (40 ticks) has moved on, so each pins it. The fiber
 * part of a snapshot holds this process's host addresses: the authority's
 * cannot be loaded here. So each pin also records the fiber's ADDRESS-FREE
 * digest (yield site, resume PC, tail-frame chain), taken when the ring
 * snapshot was captured; a client adopts the authority's other sections over
 * its own pinned state only when both fibers stand at the same place. */
#define RB_PIN_SLOTS 6u
#define RB_PIN_EVERY 60u
typedef struct { uint32_t tick; int valid; uint8_t *blob; size_t len, cap; uint32_t exec; } RbPin;
static RbPin s_pins[RB_PIN_SLOTS];
static uint32_t s_exec_tick[RB_PIN_SLOTS], s_exec_dig[RB_PIN_SLOTS];
static int s_exec_valid[RB_PIN_SLOTS];

static uint32_t rb_exec_digest_now(void)
{
    return genesis_rb_fold32(glue_rb_exec_digest(2166136261u));
}

static void rb_pins_reset(void)
{
    for (unsigned i = 0; i < RB_PIN_SLOTS; i++) { s_pins[i].valid = 0; s_exec_valid[i] = 0; }
}

/* Called right after the ring captured tick t (live machine = state before t). */
static void rb_pin_note_capture(uint32_t t)
{
    if (t % RB_PIN_EVERY != 1u) return;
    unsigned i = (t / RB_PIN_EVERY) % RB_PIN_SLOTS;
    s_exec_tick[i] = t;
    s_exec_dig[i] = rb_exec_digest_now();
    s_exec_valid[i] = 1;
}

static int h_snap_pin(void *c, uint32_t t)
{
    (void)c;
    size_t n = 0;
    unsigned i = (t / RB_PIN_EVERY) % RB_PIN_SLOTS;
    const uint8_t *src = g_rb.snaps ? rbe_snap_ring_peek(g_rb.snaps, t, &n) : NULL;
    if (!src || !n || !s_exec_valid[i] || s_exec_tick[i] != t) return 0;
    RbPin *p = &s_pins[i];
    if (p->cap < n) {
        uint8_t *nb = (uint8_t *)realloc(p->blob, n);
        if (!nb) return 0;
        p->blob = nb; p->cap = n;
    }
    memcpy(p->blob, src, n);
    p->len = n; p->tick = t; p->exec = s_exec_dig[i]; p->valid = 1;
    return 1;
}

static int h_snap_export(void *c, uint32_t t, const void **data, size_t *len, uint32_t *exec)
{
    (void)c;
    const RbPin *p = &s_pins[(t / RB_PIN_EVERY) % RB_PIN_SLOTS];
    if (!p->valid || p->tick != t) return 0;
    *data = p->blob; *len = p->len; *exec = p->exec;
    return 1;
}

static int h_snap_adopt(void *c, uint32_t t, uint32_t exec, const void *data, size_t len)
{
    (void)c;
    const RbPin *p = &s_pins[(t / RB_PIN_EVERY) % RB_PIN_SLOTS];
    if (!p->valid || p->tick != t) {
        fprintf(stderr, "genesis_netplay: repair at tick %u refused: no pinned state of our own\n", (unsigned)t);
        return 0;
    }
    if (p->exec != exec) {
        fprintf(stderr, "genesis_netplay: repair at tick %u refused: our game fiber stands elsewhere "
                        "(exec %08x, authority %08x)\n", (unsigned)t, (unsigned)p->exec, (unsigned)exec);
        return 0;
    }
    /* Ours first (the fiber is valid only in this process), then theirs over
     * every portable section. Both come from the same build (the lobby checks
     * the build identity), so the layouts agree. */
    if (!genesis_rb_load(p->blob, p->len)) return 0;
    s_corrupt_done = 1;
    if (!genesis_rb_load_portable(data, len)) {
        /* A malformed blob may have stopped part-way: put our own state at t
         * back whole. The driver replays from it to the tip. */
        fprintf(stderr, "genesis_netplay: repair at tick %u: the authority's state did not load; "
                        "kept our own\n", (unsigned)t);
        return genesis_rb_load(p->blob, p->len) ? -1 : 0;
    }
    return 1;
}

/* ---- one tick --------------------------------------------------------------------- */

static uint32_t s_last_tick;   /* the tick last published (live or replay) */

static int rb_has_x(int k, int slot);
static uint8_t rb_x_get(const RNetRbFrame *f, int k);

static void h_publish(void *ctx, uint32_t tick, const RNetRbFrame *rows, int slots, int replay)
{
    (void)ctx; (void)replay;
    s_last_tick = tick;
    uint32_t absent = 0;
    for (int i = 0; i < RB_MAX_SLOTS; i++) g_rb.rows[i] = 0;
    memset(g_rb.rows_x, 0, sizeof g_rb.rows_x);
    for (int i = 0; i < slots && i < RB_MAX_SLOTS; i++) {
        /* A dropped seat's row carries RNET_RB_ROW_ABSENT (h_decode); the pad
         * itself is zero. The flag goes to the sim as a cleared human_mask bit. */
        g_rb.rows[i] = (uint16_t)(rows[i].buttons & RB_PAD_MASK);
        /* The extra people's pads ride in stick_x / stick_y / rx (signed: through
         * uint8_t). Only a seat that has that person may carry one. */
        for (int k = 0; k < GENESIS_NETPLAY_EXTRA_MAX && i < GENESIS_NETPLAY_MAX_SLOTS; k++)
            if (rb_has_x(k, i)) g_rb.rows_x[k][i] = rb_x_get(&rows[i], k);
        if (rows[i].buttons & RNET_RB_ROW_ABSENT) {
            absent |= 1u << i;
            g_rb.rows[i] = 0;
            for (int k = 0; k < GENESIS_NETPLAY_EXTRA_MAX && i < GENESIS_NETPLAY_MAX_SLOTS; k++)
                g_rb.rows_x[k][i] = 0;
        }
    }
    if (g_rb.b.publish) g_rb.b.publish(tick, g_rb.rows, g_rb.rows_x, slots, absent);
}

#include <SDL2/SDL.h>
static uint64_t rb_now_us(void)
{
    const uint64_t ticks = SDL_GetPerformanceCounter();
    const uint64_t frequency = SDL_GetPerformanceFrequency();
    return (ticks / frequency) * 1000000u +
           (ticks % frequency) * 1000000u / frequency;
}

/* GENESIS_NET_TIMELINE_EVERY=n: every n-th tick's digest, printed once that
 * tick is CONFIRMED (every peer's hash chain has it), as the value its last
 * run -- live or replayed -- left. "TIMELINE t=<tick> d=<master>". Two peers'
 * lines must agree tick for tick; a rematch that did not boot cold shows up
 * here first (rb_lobby.sh compares matches). */
#define RB_TL_N 512
static struct { uint32_t tick; uint32_t d; uint8_t used; } s_tl[RB_TL_N];
static uint32_t s_tl_every = (uint32_t)-1, s_tl_printed;
static void timeline_record(uint32_t tick)
{
    if (s_tl_every == (uint32_t)-1) {
        const char *e = getenv("GENESIS_NET_TIMELINE_EVERY");
        s_tl_every = e && e[0] ? (uint32_t)atoi(e) : 0;
    }
    if (!s_tl_every || tick % s_tl_every) return;
    GenesisRbDigest d;
    genesis_rb_digest(&d);
    s_tl[(tick / s_tl_every) % RB_TL_N].tick = tick;
    s_tl[(tick / s_tl_every) % RB_TL_N].d = genesis_rb_fold32(d.master);
    s_tl[(tick / s_tl_every) % RB_TL_N].used = 1;
}
static void timeline_flush(void)
{
    if (!s_tl_every || !g_rb.drv) return;
    uint32_t conf = rnet_rb_driver_confirmed_through(g_rb.drv);
    for (uint32_t t = s_tl_printed + s_tl_every; t <= conf; t += s_tl_every) {
        unsigned i = (t / s_tl_every) % RB_TL_N;
        if (s_tl[i].used && s_tl[i].tick == t)
            fprintf(stderr, "TIMELINE t=%u d=%08x\n", (unsigned)t, (unsigned)s_tl[i].d);
        s_tl_printed = t;
    }
}

static int h_run_tick(void *ctx, uint32_t tick)
{
    (void)ctx;
    if (!g_rb.b.run_tick) return 0;
    uint64_t t0 = rb_now_us();
    g_rb.b.run_tick();
    {
        uint32_t us = (uint32_t)(rb_now_us() - t0);
        cost_add(&s_cost_replay, us);
        s_replay_us_total += us;
    }
    g_rb.replayed_ticks++;
    timeline_record(tick + 1u);   /* the state after tick = before tick+1 */
    return 1;
}

/* Whether a correction was guest-visible: the live (mispredicted) state at
 * the tip, before the rewind, against the replayed state at the same tip. */
static void h_resim_begin(void *ctx)
{
    GenesisRbDigest d;
    (void)ctx;
    g_rb.in_resim = 1;
    genesis_rb_digest(&d);
    g_rb.pre_resim_master = d.master;
}
static void h_resim_end(void *ctx)
{
    GenesisRbDigest d;
    (void)ctx;
    g_rb.in_resim = 0;
    genesis_rb_digest(&d);
    g_rb.replays++;
    if (d.master != g_rb.pre_resim_master) g_rb.replays_changed++;
}

/* ---- digests ---------------------------------------------------------------------- */

static uint32_t h_digest_master(void *ctx)
{
    GenesisRbDigest d;
    (void)ctx;
    genesis_rb_digest(&d);
    return genesis_rb_fold32(d.master);
}

/* The three wire partitions: work RAM, the sound side (YM/PSG models, the
 * event queue, the Z80 and the bus it shares), and the VDP. Everything else
 * (cpu, sched, exec, input, game) is in the master only; the boot line and
 * fork logs print all twelve locally. */
static void h_digest_parts(void *ctx, RNetRbDigestParts *out)
{
    GenesisRbDigest d;
    uint64_t audio = 0xcbf29ce484222325ull;
    (void)ctx;
    genesis_rb_digest(&d);
    const int sound[] = { GENESIS_RB_PART_FM, GENESIS_RB_PART_PSG, GENESIS_RB_PART_EVQ,
                          GENESIS_RB_PART_Z80, GENESIS_RB_PART_BUS };
    for (unsigned i = 0; i < sizeof sound / sizeof sound[0]; i++) {
        audio ^= d.part[sound[i]];
        audio *= 0x100000001b3ull;
    }
    out->master = genesis_rb_fold32(d.master);
    out->part[0] = genesis_rb_fold32(d.part[GENESIS_RB_PART_RAM]);
    out->part[1] = genesis_rb_fold32(audio);
    out->part[2] = genesis_rb_fold32(d.part[GENESIS_RB_PART_VDP]);
}

/* ---- pads ------------------------------------------------------------------------- */

/* The extra people's pads (SLOT_PORTS2..4) ride in RNetRbFrame.stick_x /
 * stick_y / rx = person 1 / 2 / 3 = row bytes 2 / 3 / 1, only for a seat that
 * has that person; anything there for another seat, or on an absent row, is
 * dropped here and in h_sanitize so every peer reads the same row. The
 * sticks are signed bytes: 0x80 (Start) is stored as -128 and read back
 * through uint8_t. A seat with a person 3 has no X/Y/Z/Mode for person 0:
 * byte 1 is rx, and `buttons` is byte 0 alone. */
static int rb_has_x(int k, int slot)
{
    return slot >= 0 && slot < 32 && (g_rb.b.extra_mask[k] & (1u << slot));
}

static uint8_t rb_x_get(const RNetRbFrame *f, int k)
{
    return k == 0 ? (uint8_t)f->stick_x : k == 1 ? (uint8_t)f->stick_y : f->rx;
}

/* A person this seat does not have reads as 0. */
static void rb_x_set(RNetRbFrame *f, int slot, int k, uint8_t v)
{
    if (!rb_has_x(k, slot)) v = 0;
    if (k == 0) f->stick_x = (int8_t)v;
    else if (k == 1) f->stick_y = (int8_t)v;
    else f->rx = v;
}

static void h_decode(void *ctx, int slot, const RNetInputSample *in, RNetRbFrame *out)
{
    static const int byte_of[GENESIS_NETPLAY_EXTRA_MAX] = { 2, 3, 1 };
    (void)ctx;
    out->buttons = (uint16_t)((in->bytes[0] | ((uint16_t)in->bytes[1] << 8)) & RB_PAD_MASK);
    if (rb_has_x(2, slot)) out->buttons &= 0x00FFu;
    out->stick_x = out->stick_y = 0;
    out->rx = 0;
    for (int k = 0; k < GENESIS_NETPLAY_EXTRA_MAX; k++) {
        int b = byte_of[k];
        /* byte 1's low nibble is person 0's X/Y/Z/Mode, not a stray */
        unsigned raw = in->size > b ? in->bytes[b] & (k == 2 && !rb_has_x(2, slot) ? 0xF0u : 0xFFu) : 0;
        if (in->size > b) rb_x_set(out, slot, k, in->bytes[b]);
        if (raw && !rb_has_x(k, slot) && !in->absent) {
            static int dbg = -1, said[RB_MAX_SLOTS][GENESIS_NETPLAY_EXTRA_MAX];
            if (dbg < 0) dbg = getenv("GENESIS_NET_DEBUG_STAGE") != NULL;
            if (dbg && slot >= 0 && slot < RB_MAX_SLOTS && !said[slot][k]++)
                fprintf(stderr, "[stray] slot=%d byte%d=%02x dropped (no person %d there)\n", slot, b,
                        (unsigned)in->bytes[b], k + 1);
        }
    }
    /* A seat the occupancy schedule dropped (recomp-net OCC_EVENT): the row is
     * zero, flagged, so it differs from every human row and the sim sees it. */
    if (in->absent) {
        out->buttons = (uint16_t)(RNET_RB_ROW_ABSENT);
        out->stick_x = out->stick_y = 0;
        out->rx = 0;
    }
    out->analog = 0;
}

static void h_sanitize(void *ctx, int slot, RNetRbFrame *f)
{
    (void)ctx;
    if (f->buttons == RB_PSX_NEUTRAL) f->buttons = 0;   /* foreign neutral -> ours */
    f->buttons &= (uint16_t)((rb_has_x(2, slot) ? 0x00FFu : RB_PAD_MASK) | RNET_RB_ROW_ABSENT);   /* keeps the dropped-seat flag */
    if (f->buttons & RNET_RB_ROW_ABSENT) {
        f->stick_x = f->stick_y = 0;
        f->rx = 0;
    } else {
        /* keeps the extra pads of the people this seat has */
        for (int k = 0; k < GENESIS_NETPLAY_EXTRA_MAX; k++) rb_x_set(f, slot, k, rb_x_get(f, k));
    }
    f->analog = 0;
}

static void h_neutral(void *ctx, int slot, RNetRbFrame *out)
{
    (void)ctx; (void)slot;
    out->buttons = 0;   /* active high: nothing pressed */
}

/* ---- session control ---------------------------------------------------------------- */

static void h_boot_digest_noted(void *ctx)
{
    GenesisRbDigest d;
    (void)ctx;
    genesis_rb_digest(&d);
    fprintf(stderr, "genesis_netplay: RB boot parts master=%08x", genesis_rb_fold32(d.master));
    for (int p = 0; p < GENESIS_RB_PART_COUNT; p++)
        fprintf(stderr, " %s=%08x", genesis_rb_part_name(p), genesis_rb_fold32(d.part[p]));
    fprintf(stderr, "\ngenesis_netplay: RB boot taken at sim_tick=%u\n", genesis_sim_tick_count());
}

extern void genesis_netplay_request_return_to_lobby(void);
static void h_return_to_lobby(void *ctx) { (void)ctx; genesis_netplay_request_return_to_lobby(); }
static uint32_t h_now_ms(void *ctx) { (void)ctx; return rbe_mono_ms(); }

/* ---- config seal via the mod-set handshake ----------------------------------------- */

static int modset_check(const char *want, char *reason, uint32_t cap)
{
    if (g_rb.config_image && want && !strcmp(want, g_rb.config_image)) return 0;
    snprintf(reason, cap, "session configuration differs from the host's");
    return 1;
}

void genesis_netplay_rb_set_config_image(const char *text)
{
    g_rb.config_image = text;
    rnet_rb_driver_set_modset(rb_drv(), text, modset_check, NULL);
}

void genesis_netplay_rb_set_identity(uint32_t build_fp, uint32_t content_fp)
{
    rnet_rb_driver_set_identity(rb_drv(), build_fp, content_fp);
    fprintf(stderr, "genesis_netplay: identity build=%08x content=%08x\n",
            (unsigned)build_fp, (unsigned)content_fp);
}

/* ---- coordinated stop (SIGUSR1) ------------------------------------------------------ */

static volatile sig_atomic_t s_quiesce_signalled;
#if !defined(_WIN32)
static void rb_on_sigusr1(int sig) { (void)sig; s_quiesce_signalled = 1; }
#endif
static void rb_install_quiesce_signal(void)
{
#if !defined(_WIN32)
    struct sigaction sa;
    memset(&sa, 0, sizeof sa);
    sa.sa_handler = rb_on_sigusr1;
    sigemptyset(&sa.sa_mask);
    sa.sa_flags = SA_RESTART;
    sigaction(SIGUSR1, &sa, NULL);
#endif
}

int genesis_netplay_rb_draining(void)
{
    return g_rb.drv && rnet_rb_driver_quiesce_state(g_rb.drv) == RNET_RB_QUIESCE_DRAINING;
}

void genesis_netplay_rb_request_quiesce(void)
{
    if (g_rb.drv && rnet_rb_driver_quiesce_state(g_rb.drv) == RNET_RB_QUIESCE_NONE) {
        fprintf(stderr, "genesis_netplay: quiesce requested — draining rollback\n");
        rnet_rb_driver_request_quiesce(g_rb.drv);
    }
}

int genesis_netplay_rb_quiesced(void)
{
    if (!g_rb.drv) return 0;
    RNetRbQuiesce q = rnet_rb_driver_quiesce_state(g_rb.drv);
    return q == RNET_RB_QUIESCE_DRAINED || q == RNET_RB_QUIESCE_TIMED_OUT;
}

/* ---- lifecycle ------------------------------------------------------------------------- */

void genesis_netplay_rb_bind(const GenesisNetplayRbBindings *b)
{
    if (!b) { memset(&g_rb.b, 0, sizeof g_rb.b); return; }
    g_rb.b = *b;
}

int genesis_netplay_rb_start(void)
{
    RNetRbDriverConfig cfg;
    RNetRbHost host;
    RNetRbDriver *drv = rb_drv();

    genesis_netplay_rb_shutdown();
    {
        GenesisNetplayRbBindings keep = g_rb.b;
        const char *img = g_rb.config_image;
        memset(&g_rb, 0, sizeof g_rb);
        g_rb.b = keep;
        g_rb.drv = drv;
        g_rb.config_image = img;
    }
    if (!drv || !g_rb.b.session || !g_rb.b.run_tick) {
        fprintf(stderr, "genesis_netplay: RB start refused — %s\n",
                !drv ? "no driver" : "bindings missing (bind before start)");
        return 0;
    }
    /* Depth floor 16 (snesrecomp measured 8 losing episodes to NACKs at
     * 200 ms). Every tick is snapshotted (interval 1), so depth is ticks. */
    g_rb.snap_depth = (uint32_t)rb_env_int("GENESIS_RB_SNAP_DEPTH", "RNET_RB_SNAP_DEPTH",
                                           (int)RBE_SNAP_RING_DEFAULT_DEPTH, 16, 240);
    g_rb.snaps = rbe_snap_ring_create(g_rb.snap_depth);
    if (!g_rb.snaps) return 0;

    memset(&cfg, 0, sizeof cfg);
    cfg.session = g_rb.b.session;
    cfg.local_slot = g_rb.b.local_slot;
    cfg.slot_count = g_rb.b.slot_count;
    cfg.input_delay = g_rb.b.input_delay;
    cfg.input_prediction = g_rb.b.input_prediction;
    cfg.occupied_mask = g_rb.b.occupied_mask;
    cfg.replay_mode = RNET_RB_REPLAY_INLINE;
    cfg.part_names[0] = "ram";
    cfg.part_names[1] = "sound";
    cfg.part_names[2] = "vdp";
    cfg.snap_depth = g_rb.snap_depth;
    cfg.log_prefix = "genesis_netplay";
    cfg.env_alias = "GENESIS_RB";
    /* FORCE_MISPREDICT must flip bits the guest reads: START (title, menus)
     * and B (jump in gameplay). The driver's historical 0x0040 is GPAD_A,
     * also read, but START is what an attract/title scene samples. */
    cfg.inject_flip_bits = 0x0090u;
    {
        const char *m = getenv("GENESIS_NET_MODE");
        if (m && !strcmp(m, "auth")) {
            cfg.auth_mode = 1;
            /* A substituted row keeps the d-pad, releases A/B/C/START/XYZ/MODE:
             * repeating a press would repeat a shot, pass or check. */
            cfg.auth_hold_mask = 0x000Fu;
            /* ...and so do the extra pads (stick_x / stick_y / rx): their d-pad
             * is held, their buttons released, exactly as for the first. */
            cfg.auth_hold_stick_x_mask = 0x0Fu;
            cfg.auth_hold_stick_y_mask = 0x0Fu;
            cfg.auth_hold_rx_mask = 0x0Fu;
            /* Per-seat input delay: picked from this seat's link unless
             * GENESIS_NET_DELAY pins it. */
            {
                const char *pin = getenv("GENESIS_NET_DELAY");
                cfg.auth_delay_auto = !(pin && pin[0]);
            }
        }
    }

    memset(&host, 0, sizeof host);
    host.snap_save = h_snap_save;
    host.snap_load = h_snap_load;
    host.snap_has = h_snap_has;
    host.snap_oldest = h_snap_oldest;
    host.snap_drop_after = h_snap_drop_after;
    host.snap_pin = h_snap_pin;
    host.snap_export = h_snap_export;
    host.snap_adopt = h_snap_adopt;
    rb_pins_reset();
    rb_corrupt_parse();
    host.publish = h_publish;
    host.run_tick = h_run_tick;
    host.resim_begin = h_resim_begin;
    host.resim_end = h_resim_end;
    host.digest_master = h_digest_master;
    host.digest_parts = h_digest_parts;
    host.decode_sample = h_decode;
    host.sanitize_row = h_sanitize;
    host.neutral_row = h_neutral;
    host.boot_digest_noted = h_boot_digest_noted;
    host.request_return_to_lobby = h_return_to_lobby;
    host.now_ms = h_now_ms;

    if (!rnet_rb_driver_start(drv, &cfg, &host)) {
        rbe_snap_ring_destroy(g_rb.snaps);
        g_rb.snaps = NULL;
        return 0;
    }
    s_quiesce_signalled = 0;
    rb_install_quiesce_signal();
    memset(s_tl, 0, sizeof s_tl);
    s_tl_printed = 0;
    s_last_tick = 0;
    memset(&s_cost_live, 0, sizeof s_cost_live);
    memset(&s_cost_replay, 0, sizeof s_cost_replay);
    s_replay_us_total = 0;
    memset(&s_cost_save, 0, sizeof s_cost_save);
    memset(&s_cost_load, 0, sizeof s_cost_load);
    return 1;
}

void genesis_netplay_rb_shutdown(void)
{
    if (g_rb.drv) rnet_rb_driver_shutdown(g_rb.drv);
    if (g_rb.snaps) { rbe_snap_ring_destroy(g_rb.snaps); g_rb.snaps = NULL; }
    g_rb.in_resim = 0;
}

int genesis_netplay_rb_poll_admit(void)
{
    if (s_quiesce_signalled && g_rb.drv &&
        rnet_rb_driver_quiesce_state(g_rb.drv) == RNET_RB_QUIESCE_NONE) {
        fprintf(stderr, "genesis_netplay: SIGUSR1 — draining rollback, then exiting\n");
        rnet_rb_driver_request_quiesce(g_rb.drv);
    }
    /* INLINE: a replay runs inside this call; only LIVE comes back. */
    int live = g_rb.drv && rnet_rb_driver_poll_admit(g_rb.drv) == RNET_RB_ADMIT_LIVE;
    /* A stall that lasts is said once per 2 s, with the driver's tag. */
    static uint32_t since, said;
    if (live) {
        since = 0;
    } else if (g_rb.drv) {
        uint32_t now = rbe_mono_ms();
        if (!since) since = now;
        if (now - since >= 2000u && now - said >= 2000u) {
            const char *tag = rnet_rb_driver_stall_tag(g_rb.drv);
            said = now;
            char tips[96] = "";
            if (g_rb.b.session && *g_rb.b.session) {
                size_t n = 0;
                int seats = g_rb.b.slot_count ? *g_rb.b.slot_count : 2;
                for (int i = 0; i < seats && n < sizeof tips; i++) {
                    uint32_t tip = 0;
                    int have = rnet_session_remote_tip(*g_rb.b.session, i, &tip);
                    n += (size_t)snprintf(tips + n, sizeof tips - n, " s%d=%s%u", i,
                                          have ? "" : "-", (unsigned)tip);
                }
            }
            fprintf(stderr, "genesis_netplay: stalled %u ms at sim=%u (%s) remote tips:%s\n",
                    (unsigned)(now - since), (unsigned)rnet_rb_driver_sim_tick(g_rb.drv),
                    tag ? tag : "?", tips);
        }
    }
    return live;
}

int genesis_netplay_rb_promote(void)
{
    return g_rb.drv && rnet_rb_driver_promote_observer(g_rb.drv);
}

void genesis_netplay_rb_finish_frame(void)
{
    if (!g_rb.drv) return;
    timeline_record(s_last_tick + 1u);
    rnet_rb_driver_finish_frame(g_rb.drv);
    timeline_flush();
}
int  genesis_netplay_rb_in_resim(void) { return g_rb.in_resim; }
uint32_t genesis_netplay_rb_corrections(void) { return g_rb.replays; }
uint32_t genesis_netplay_rb_sim_tick(void) { return g_rb.drv ? rnet_rb_driver_sim_tick(g_rb.drv) : 0; }
const char *genesis_netplay_rb_refusal(void) { return g_rb.drv ? rnet_rb_driver_refusal(g_rb.drv) : NULL; }

int genesis_netplay_rb_last_fork(uint32_t *tick, const char **partition,
                                 uint32_t *mine, uint32_t *theirs)
{
    if (!g_rb.drv || !rnet_rb_driver_last_fork(g_rb.drv, tick, partition)) return 0;
    rnet_rb_driver_fork_digests(g_rb.drv, mine, theirs);
    return 1;
}

void genesis_netplay_rb_print_summary(void)
{
    uint32_t l50, l99, r50, r99;
    if (!g_rb.drv) return;
    cost_pct(&s_cost_live, &l50, &l99);
    cost_pct(&s_cost_replay, &r50, &r99);
    uint32_t s50, s99, d50, d99;
    cost_pct(&s_cost_save, &s50, &s99);
    cost_pct(&s_cost_load, &d50, &d99);
    fprintf(stderr, "NETPLAY_FIELDS live=%llu live_us p50=%u p99=%u replay=%llu replay_us p50=%u p99=%u "
                    "snap_save=%llu save_us p50=%u p99=%u snap_load=%llu load_us p50=%u p99=%u\n",
            (unsigned long long)s_cost_live.total, l50, l99,
            (unsigned long long)s_cost_replay.total, r50, r99,
            (unsigned long long)s_cost_save.total, s50, s99,
            (unsigned long long)s_cost_load.total, d50, d99);
    fprintf(stderr, "NETPLAY_DRIVER sim=%u episodes=%u invents=%u promotes=%u resim_ticks=%llu "
                    "replayed=%u replays=%u replays_changed=%u desyncs=%u rtt_ms=%u confirmed=%u refusal=%s\n",
            (unsigned)rnet_rb_driver_sim_tick(g_rb.drv),
            (unsigned)rnet_rb_driver_episode_count(g_rb.drv),
            (unsigned)rnet_rb_driver_invent_count(g_rb.drv),
            (unsigned)rnet_rb_driver_promote_count(g_rb.drv),
            (unsigned long long)rnet_rb_driver_resim_ticks(g_rb.drv),
            (unsigned)g_rb.replayed_ticks, (unsigned)g_rb.replays, (unsigned)g_rb.replays_changed,
            (unsigned)rnet_rb_driver_desync_count(g_rb.drv),
            (unsigned)rnet_rb_driver_rtt_estimate_ms(g_rb.drv),
            (unsigned)rnet_rb_driver_confirmed_through(g_rb.drv),
            rnet_rb_driver_refusal(g_rb.drv) ? rnet_rb_driver_refusal(g_rb.drv) : "none");
}

int genesis_netplay_rb_pace_take(void)
{
    return g_rb.drv ? rnet_rb_driver_pace_take(g_rb.drv) : 0;
}

int genesis_netplay_rb_rate_ppm(void)
{
    return g_rb.drv ? rnet_rb_driver_rate_ppm(g_rb.drv) : 0;
}

void genesis_netplay_rb_set_clock_skew_q8(int q8)
{
    if (g_rb.drv) rnet_rb_driver_set_clock_skew_q8(g_rb.drv, (int32_t)q8);
}

int genesis_netplay_rb_hud_stats(GenesisNetHudStats *out, int reset_window)
{
    RNetRbHudStats st;
    if (!g_rb.drv || !rnet_rb_driver_hud_stats(g_rb.drv, &st, reset_window))
        return 0;
    out->auth = st.auth;
    out->authority = st.authority;
    out->rtt_ms = st.rtt_ms;
    out->jitter_ms = st.jitter_ms;
    out->delay = st.delay;
    out->H = st.H;
    out->P = st.P;
    out->slack = st.slack;
    out->rate_ppm = st.rate_ppm;
    out->rollbacks = st.rollbacks;
    out->depth_win_max = st.depth_win_max;
    out->depth_sum = st.depth_sum;
    out->resim_ticks = st.resim_ticks;
    out->replay_us = s_replay_us_total;
    out->subs_own = st.subs_own;
    out->subs_total = st.subs_total;
    out->holds = st.holds;
    out->bursts = st.bursts;
    out->burst_ticks = st.burst_ticks;
    out->resyncs = st.resyncs;
    out->desyncs = st.desyncs;
    return 1;
}
