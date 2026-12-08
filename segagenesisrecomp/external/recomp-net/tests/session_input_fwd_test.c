/*
 * Input forwarding (RNetConfig.input_forward, wire v9).
 *
 * Four real UDP peers over loopback behind a LAN hub: the authority (seat 0,
 * the hub) and three guests. With forwarding the hub copies no guest INPUT to
 * the other guests, so a guest can only admit a tick once the authority's
 * INPUT_FWD brought it the other seats' rows. Checks: every seat reaches the
 * target tick; every row every seat published is the row its owner sampled;
 * the authority forwarded (and a guest received) rows; per-seat liveness on a
 * guest stays fresh for the other guests (it hears them through the
 * authority).
 *
 *   session_input_fwd_test           forward on each pump
 *   session_input_fwd_test kick      also kick between "frames"
 *                                    (rnet_session_input_fwd_kick)
 *   session_input_fwd_test loss      10 % receive loss (RNET_SIM_LOSS_PCT):
 *                                    the full-window resends carry the gaps
 */
#include "recomp_net/recomp_net.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

enum { kSeats = 4, kTarget = 400, kDelay = 2 };

typedef struct TestCtx
{
    rnet_u8 slot;
    rnet_u32 published;
    rnet_u32 bad_rows;
} TestCtx;

static int g_failures;

static void fail(const char *m)
{
    fprintf(stderr, "FAIL: %s\n", m);
    ++g_failures;
}

/* Row of `slot` for wire tick `tick`: 3 bytes nobody else could produce. */
static void sample_local(rnet_u32 tick, RNetInputSample *out, void *opaque)
{
    const TestCtx *ctx = (const TestCtx *)opaque;
    memset(out, 0, sizeof(*out));
    out->tick = tick;
    out->size = 3;
    out->bytes[0] = (rnet_u8)(0xa0u + ctx->slot);
    out->bytes[1] = (rnet_u8)tick;
    out->bytes[2] = (rnet_u8)(tick >> 8);
    out->valid = 1;
}

/* First seat to publish a tick records its rows; every other seat must
 * publish the same ones. */
static rnet_u32 g_rows[kTarget + 256][kSeats];
static rnet_u8 g_have[kTarget + 256];

static void publish(rnet_u32 tick, const RNetInputSample *by_slot, int slots, void *opaque)
{
    TestCtx *ctx = (TestCtx *)opaque;
    int k;
    ctx->published++;
    for (k = 0; k < slots && k < kSeats; ++k)
    {
        const RNetInputSample *r = &by_slot[k];
        rnet_u32 packed = (rnet_u32)r->size << 24 | (rnet_u32)r->bytes[0] << 16 | (rnet_u32)r->bytes[1] << 8 |
                          r->bytes[2];
        int bad = 0;
        /* The input-delay prefix is neutral; after it, tick T plays the row
         * its owner sampled at T - D. */
        if (tick >= kDelay)
        {
            rnet_u32 at = tick - kDelay;
            bad = r->size != 3 || r->bytes[0] != (rnet_u8)(0xa0u + k) || r->bytes[1] != (rnet_u8)at ||
                  r->bytes[2] != (rnet_u8)(at >> 8);
        }
        if (tick < kTarget + 256)
        {
            if (!(g_have[tick] & (1u << k)))
            {
                g_rows[tick][k] = packed;
                g_have[tick] |= (rnet_u8)(1u << k);
            }
            else if (g_rows[tick][k] != packed)
                bad = 1;
        }
        if (bad && ctx->bad_rows++ < 5)
            fprintf(stderr, "seat %u published a wrong row for seat %d at tick %u (size %u, %02x %02x %02x)\n",
                    (unsigned)ctx->slot, k, (unsigned)tick, (unsigned)r->size, r->bytes[0], r->bytes[1],
                    r->bytes[2]);
    }
}

static void pause_ms(long ms)
{
    struct timespec ts;
    ts.tv_sec = ms / 1000;
    ts.tv_nsec = (ms % 1000) * 1000000L;
    nanosleep(&ts, NULL);
}

static RNetSession *g_s[kSeats];

int main(int argc, char **argv)
{
    RNetConfig cfg[kSeats];
    RNetHostVTable vt[kSeats];
    TestCtx ctx[kSeats];
    char bind[kSeats][64];
    unsigned base_port = 26000u + ((unsigned)getpid() % 6000u) * 4u;
    const char *mode = argc > 1 ? argv[1] : "";
    int kick = strcmp(mode, "kick") == 0;
    int loss = strcmp(mode, "loss") == 0;
    RNetInputFwdStats st0, st1;
    int i, k, all;

    if (loss)
        setenv("RNET_SIM_LOSS_PCT", "10", 1);
    memset(ctx, 0, sizeof(ctx));
    for (i = 0; i < kSeats; ++i)
    {
        ctx[i].slot = (rnet_u8)i;
        rnet_config_init_defaults(&cfg[i]);
        cfg[i].local_slot = (rnet_u8)i;
        cfg[i].slot_count = kSeats;
        cfg[i].session_id = 0x46574421u ^ (unsigned)getpid();
        cfg[i].input_forward = 1;
        cfg[i].input_delay = kDelay;
        memset(&vt[i], 0, sizeof(vt[i]));
        vt[i].sample_local = sample_local;
        vt[i].publish = publish;
        vt[i].ctx = &ctx[i];
        g_s[i] = rnet_session_create(&cfg[i], &vt[i]);
        snprintf(bind[i], sizeof(bind[i]), "127.0.0.1:%u", base_port + (unsigned)i);
        if (!g_s[i])
        {
            fail("session create");
            return 1;
        }
    }
    if (rnet_session_start_lan_hub(g_s[0], bind[0]) != 0)
    {
        fail("LAN hub start");
        return 1;
    }
    for (i = 1; i < kSeats; ++i)
        if (rnet_session_start_lan(g_s[i], bind[i], bind[0]) != 0)
        {
            fail("LAN guest start");
            return 1;
        }

    /* Lockstep like a game: each seat pumps, then admits and advances; the
     * kick variant also forwards between the authority's frames. */
    for (i = 0; i < 60000; ++i)
    {
        for (k = 0; k < kSeats; ++k)
        {
            rnet_session_pump(g_s[k]);
            if (rnet_session_try_admit(g_s[k], rnet_session_sim_tick(g_s[k])))
                rnet_session_advance(g_s[k]);
            if (kick && k == 1)
                rnet_session_input_fwd_kick(g_s[0]);
        }
        all = 1;
        for (k = 0; k < kSeats; ++k)
            if (rnet_session_sim_tick(g_s[k]) < kTarget)
                all = 0;
        if (all)
            break;
        pause_ms(1);
    }
    for (k = 0; k < kSeats; ++k)
    {
        if (rnet_session_sim_tick(g_s[k]) < kTarget)
        {
            fprintf(stderr, "seat %d stopped at tick %u\n", k, (unsigned)rnet_session_sim_tick(g_s[k]));
            fail("a seat did not reach the target tick");
        }
        if (ctx[k].published < kTarget / 2)
            fail("a seat published too few ticks");
        if (ctx[k].bad_rows)
            fail("a seat published a row its owner did not sample");
    }

    if (!rnet_session_input_fwd_stats(g_s[0], &st0) || st0.packets == 0 || st0.rows == 0)
        fail("the authority forwarded nothing");
    if (!rnet_session_input_fwd_stats(g_s[1], &st1) || st1.rx_packets == 0 || st1.rx_rows == 0)
        fail("guest 1 received no INPUT_FWD");
    if (st1.packets != 0)
        fail("a guest forwarded");
    /* Every guest row reached two other guests, all through the authority. */
    if (st0.new_rows < (rnet_u32)(kSeats - 1) * (kTarget / 2))
        fail("the authority forwarded too few distinct rows");
    if (kick && st0.kicks == 0)
        fail("no kick ran");
    if (rnet_session_peer_rx_age_ms(g_s[1], 2) > 2000u || rnet_session_peer_rx_age_ms(g_s[1], 3) > 2000u)
        fail("guest 1 thinks another guest went silent");
    printf("  authority: %u packets, %u rows (%u new), %u kicks, held max %u B; guest 1: %u packets, %u rows\n",
           (unsigned)st0.packets, (unsigned)st0.rows, (unsigned)st0.new_rows, (unsigned)st0.kicks,
           (unsigned)st0.held_max, (unsigned)st1.rx_packets, (unsigned)st1.rx_rows);

    for (i = 0; i < kSeats; ++i)
        rnet_session_destroy(g_s[i]);
    if (g_failures)
    {
        fprintf(stderr, "%d failure(s)\n", g_failures);
        return 1;
    }
    printf("session_input_fwd_test%s%s: OK\n", *mode ? " " : "", mode);
    return 0;
}
