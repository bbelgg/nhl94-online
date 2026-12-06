/*
 * Auth repair: a targeted, barrier-free blob transfer from the authority
 * (seat 0) to ONE seat (RNET_PKT_REPAIR_*).
 *
 * Three real UDP peers over loopback behind a LAN hub. The authority sends a
 * 160 KB random blob to seat 2 while all three seats keep admitting/advancing
 * the match. Checks: seat 2 gets exactly the bytes/tick/tag; seat 1 never sees
 * a blob; the STATE barrier (rnet_session_state_busy) is idle on every seat
 * the whole time and seats 1/2 keep advancing (nobody is stalled); status()
 * goes 1 -> 2 -> 0; a second transfer works after the first.
 *
 * `session_auth_repair_test loss` sets RNET_SIM_LOSS_PCT (the transport's
 * receive-side netsim) so BEGIN/CHUNK/ACK are dropped and the retransmit and
 * hole-bitmap paths have to carry the blob through.
 */
#include "recomp_net/recomp_net.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

enum { kSeats = 3, kBlob = 160 * 1024 };

typedef struct TestCtx { rnet_u8 slot; } TestCtx;
static int g_failures;

static void fail(const char *m)
{
    fprintf(stderr, "FAIL: %s\n", m);
    ++g_failures;
}

static void sample_local(rnet_u32 tick, RNetInputSample *out, void *opaque)
{
    const TestCtx *ctx = (const TestCtx *)opaque;
    memset(out, 0, sizeof(*out));
    out->size = 2;
    out->bytes[0] = ctx->slot;
    out->bytes[1] = (rnet_u8)tick;
    out->valid = 1;
}

static void publish(rnet_u32 tick, const RNetInputSample *by_slot, int slots, void *opaque)
{
    (void)tick; (void)by_slot; (void)slots; (void)opaque;
}

static void pause_ms(long ms)
{
    struct timespec ts;
    ts.tv_sec = ms / 1000;
    ts.tv_nsec = (ms % 1000) * 1000000L;
    nanosleep(&ts, NULL);
}

static RNetSession *g_s[kSeats];
static int g_barrier_seen;

/* One host iteration for every seat: pump, then admit/advance like a game. */
static void step(void)
{
    int i;
    for (i = 0; i < kSeats; ++i)
    {
        rnet_session_pump(g_s[i]);
        if (rnet_session_try_admit(g_s[i], rnet_session_sim_tick(g_s[i])))
            rnet_session_advance(g_s[i]);
        if (rnet_session_state_busy(g_s[i]))
            g_barrier_seen = 1;
    }
}

static unsigned long long now_ms(void)
{
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (unsigned long long)ts.tv_sec * 1000ull + (unsigned long long)ts.tv_nsec / 1000000ull;
}

/* Run one transfer to seat 2 and check it. */
static void run_transfer(const rnet_u8 *blob, rnet_u32 tick, rnet_u32 tag, int expect_loss)
{
    const void *data = NULL;
    rnet_u32 rt = 0, rg = 0, rl = 0, t1_before, t2_before;
    int i, got2 = 0, st, saw_in_flight = 0, saw_done = 0;
    unsigned long long t0;

    if (rnet_session_auth_repair_status(g_s[0], 2) != 0)
        fail("status not 0 before send");
    if (rnet_session_auth_repair_send(g_s[1], 2, tick, tag, blob, kBlob) != 0)
        fail("a non-authority seat started a repair");
    if (rnet_session_auth_repair_send(g_s[0], 0, tick, tag, blob, kBlob) != 0)
        fail("authority sent to itself");
    if (rnet_session_auth_repair_send(g_s[0], 3, tick, tag, blob, kBlob) != 0)
        fail("authority sent to a seat that does not exist");
    if (rnet_session_auth_repair_send(g_s[0], 2, tick, tag, blob, 512u * 1024u + 1u) != 0)
        fail("oversize blob accepted");
    if (rnet_session_auth_repair_send(g_s[0], 2, tick, tag, blob, kBlob) != 1)
    {
        fail("authority refused a valid repair");
        return;
    }
    if (rnet_session_auth_repair_send(g_s[0], 2, tick, tag, blob, kBlob) != 0)
        fail("second transfer to a busy target accepted");
    if (rnet_session_auth_repair_status(g_s[0], 2) != 1)
        fail("status not 1 right after send");
    if (rnet_session_auth_repair_status(g_s[0], 1) != 0)
        fail("status for the other seat not 0");

    t1_before = rnet_session_sim_tick(g_s[1]);
    t2_before = rnet_session_sim_tick(g_s[2]);
    t0 = now_ms();
    for (i = 0; i < (expect_loss ? 60000 : 20000) && !(got2 && saw_done); ++i)
    {
        step();
        if (rnet_session_auth_repair_take(g_s[1], NULL, NULL, NULL, NULL))
        {
            fail("seat 1 was handed a blob addressed to seat 2");
            rnet_session_auth_repair_release(g_s[1]);
        }
        if (rnet_session_auth_repair_take(g_s[0], NULL, NULL, NULL, NULL))
            fail("authority was handed a blob");
        if (!got2 && rnet_session_auth_repair_take(g_s[2], &rt, &rg, &data, &rl))
        {
            got2 = 1;
            if (rl != kBlob || memcmp(data, blob, kBlob) != 0)
                fail("seat 2 blob bytes differ");
            if (rt != tick || rg != tag)
                fail("seat 2 tick/tag differ");
            printf("  seat 2 complete after %llu ms\n", now_ms() - t0);
        }
        if (!saw_done)
        {
            st = rnet_session_auth_repair_status(g_s[0], 2);
            if (st == 1)
                saw_in_flight = 1;
            else if (st == 2)
                saw_done = 1;
        }
        pause_ms(1);
    }
    if (!got2)
        fail("seat 2 never received the blob");
    if (!saw_in_flight)
        fail("status never reported 1 (in flight)");
    if (!saw_done)
        fail("status never reached 2 (acknowledged)");
    if (rnet_session_auth_repair_status(g_s[0], 2) != 0)
        fail("status did not clear back to 0 after reading 2");
    if (!rnet_session_auth_repair_take(g_s[2], NULL, NULL, &data, &rl) || rl != kBlob)
        fail("take() not repeatable until release");
    rnet_session_auth_repair_release(g_s[2]);
    if (rnet_session_auth_repair_take(g_s[2], NULL, NULL, NULL, NULL))
        fail("take() still 1 after release (re-delivery)");
    /* nobody was held by it */
    if (rnet_session_sim_tick(g_s[1]) <= t1_before || rnet_session_sim_tick(g_s[2]) <= t2_before)
        fail("a seat did not advance during the transfer (stalled)");
    if (g_barrier_seen)
        fail("the STATE barrier (state_busy) was raised during the transfer");
}

int main(int argc, char **argv)
{
    RNetConfig cfg[kSeats];
    RNetHostVTable vt[kSeats];
    TestCtx ctx[kSeats] = {{0}, {1}, {2}};
    char bind[kSeats][64];
    unsigned base_port = 20000u + ((unsigned)getpid() % 6000u) * 3u;
    int loss = argc > 1 && strcmp(argv[1], "loss") == 0;
    rnet_u8 *blob;
    int i;
    unsigned seed = 12345u;

    if (loss)
        setenv("RNET_SIM_LOSS_PCT", "10", 1);

    for (i = 0; i < kSeats; ++i)
    {
        rnet_config_init_defaults(&cfg[i]);
        cfg[i].local_slot = (rnet_u8)i;
        cfg[i].slot_count = kSeats;
        cfg[i].session_id = 0x52504152u ^ (unsigned)getpid();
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
    if (rnet_session_start_lan_hub(g_s[0], bind[0]) != 0 || rnet_session_start_lan(g_s[1], bind[1], bind[0]) != 0 ||
        rnet_session_start_lan(g_s[2], bind[2], bind[0]) != 0)
    {
        fail("LAN hub start");
        return 1;
    }
    for (i = 0; i < 5000; ++i)
    {
        step();
        if (rnet_session_is_running(g_s[0]) && rnet_session_is_running(g_s[1]) && rnet_session_is_running(g_s[2]))
            break;
        pause_ms(1);
    }
    if (i == 5000)
    {
        fail("seats did not reach running");
        return 1;
    }

    blob = (rnet_u8 *)malloc(kBlob);
    for (i = 0; i < kBlob; ++i)
    {
        seed = seed * 1664525u + 1013904223u;
        blob[i] = (rnet_u8)(seed >> 24);
    }
    run_transfer(blob, 0x01020304u, 0xCAFEF00Du, loss);

    /* A second transfer (new id) with different content works after the first
     * was released, and a cancel frees the target for another send. */
    for (i = 0; i < kBlob; ++i)
        blob[i] ^= 0x5a;
    run_transfer(blob, 77u, 9u, loss);
    if (rnet_session_auth_repair_send(g_s[0], 1, 1u, 2u, blob, 3000) != 1)
        fail("send to seat 1");
    rnet_session_auth_repair_cancel(g_s[0], 1);
    if (rnet_session_auth_repair_status(g_s[0], 1) != 0)
        fail("cancel did not clear status");

    free(blob);
    for (i = 0; i < kSeats; ++i)
        rnet_session_destroy(g_s[i]);
    if (g_failures)
    {
        fprintf(stderr, "%d failure(s)\n", g_failures);
        return 1;
    }
    printf("session_auth_repair_test%s: OK\n", loss ? " (loss)" : "");
    return 0;
}
