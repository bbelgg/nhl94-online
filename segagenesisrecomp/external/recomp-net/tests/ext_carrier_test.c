/*
 * External datagram carrier (rnet_session_start_ext_hub / _ext_peer): the
 * browser's WebRTC DataChannels, here an in-memory fake with the same shape
 * (one datagram per send / recv, a backlog query, a channel that can close).
 *
 * 1. transport: a hub and three guests. The host's datagram reaches every
 *    guest once; a guest's datagram reaches the host and (unless host-only)
 *    the other guests, never itself; a datagram naming another seat, a
 *    host-only type from a guest, or a bad checksum is dropped and never
 *    relayed; the backlog is the largest over the channels; a closed channel
 *    is silence both ways and nothing crashes.
 * 2. session: four sessions (host + three guests) play 300 ticks over the
 *    carrier, every published row is the row its owner sampled, the host's
 *    link_congested follows the backlog hook.
 * 3. SEAL order: SEALs delivered newest first (the carrier may reorder) leave
 *    the guest with the same sealed range and substitutions, and its idea of
 *    the authority's clock never moves backwards.
 */
#include "recomp_net/recomp_net.h"
#include "protocol/rnet_protocol.h"
#include "transport/rnet_transport.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#define MAGIC 0x4E48u
#define SID 0x5678u
#define QCAP 4096

typedef struct Pkt
{
    rnet_u8 d[RNET_MAX_PACKET];
    size_t n;
} Pkt;

typedef struct Q
{
    Pkt *p;
    int head, count;
} Q;

typedef struct Link
{
    Q down; /* host -> guest */
    Q up;   /* guest -> host */
    int closed;
    size_t backlog;
    int sent_down, sent_up;
} Link;

typedef struct End
{
    Link *l;
    int host_side;
} End;

static int g_failures;

static void expect(int cond, const char *msg)
{
    if (!cond)
    {
        fprintf(stderr, "FAIL: %s\n", msg);
        g_failures++;
    }
}

static void q_init(Q *q)
{
    q->p = (Pkt *)calloc(QCAP, sizeof(Pkt));
    q->head = q->count = 0;
}

static void link_init(Link *l)
{
    memset(l, 0, sizeof(*l));
    q_init(&l->down);
    q_init(&l->up);
}

static int fake_send(void *ctx, const rnet_u8 *buf, size_t len)
{
    End *e = (End *)ctx;
    Q *q = e->host_side ? &e->l->down : &e->l->up;
    if (len == 0 || len > RNET_MAX_PACKET)
        return -1;
    if (e->l->closed || q->count >= QCAP)
        return 0; /* shed: datagram semantics */
    {
        Pkt *p = &q->p[(q->head + q->count) % QCAP];
        memcpy(p->d, buf, len);
        p->n = len;
        q->count++;
    }
    if (e->host_side)
        e->l->sent_down++;
    else
        e->l->sent_up++;
    return (int)len;
}

static int fake_recv(void *ctx, rnet_u8 *buf, size_t cap, size_t *out_len)
{
    End *e = (End *)ctx;
    Q *q = e->host_side ? &e->l->up : &e->l->down; /* what the other end sent */
    *out_len = 0;
    if (e->l->closed || q->count == 0)
        return 1;
    {
        Pkt *p = &q->p[q->head];
        if (p->n > cap)
        {
            q->head = (q->head + 1) % QCAP;
            q->count--;
            return 1;
        }
        memcpy(buf, p->d, p->n);
        *out_len = p->n;
        q->head = (q->head + 1) % QCAP;
        q->count--;
    }
    return 0;
}

static size_t fake_backlog(void *ctx)
{
    return ((End *)ctx)->l->backlog;
}

/* Datagrams a guest end can read right now. */
static int drain_guest(RNetTransport *t)
{
    rnet_u8 buf[RNET_MAX_PACKET];
    int n = 0;
    while (rnet_transport_recv(t, buf, sizeof(buf)) > 0)
        n++;
    return n;
}

enum { kGuests = 3 };

static void test_transport(void)
{
    RNetTransport host, guest[kGuests];
    Link link[kGuests + 1];
    End hend[kGuests + 1], gend[kGuests + 1];
    void *ctx[RNET_HUB_MAX_PEERS];
    rnet_u8 pkt[RNET_MAX_PACKET];
    int n, i;

    memset(ctx, 0, sizeof(ctx));
    for (i = 1; i <= kGuests; ++i)
    {
        link_init(&link[i]);
        hend[i].l = gend[i].l = &link[i];
        hend[i].host_side = 1;
        gend[i].host_side = 0;
        ctx[i] = &hend[i];
    }
    rnet_transport_init(&host);
    for (i = 0; i < kGuests; ++i)
        rnet_transport_init(&guest[i]);

    {
        void *none[RNET_HUB_MAX_PEERS];
        memset(none, 0, sizeof(none));
        none[0] = &hend[1]; /* wire slot 0 is the host itself: never a guest */
        expect(rnet_transport_start_ext_hub(&host, fake_send, fake_recv, fake_backlog, none) != 0,
               "a hub with no guest channel does not start");
    }
    expect(rnet_transport_start_ext_hub(&host, fake_send, fake_recv, fake_backlog, ctx) == 0, "hub starts");
    for (i = 0; i < kGuests; ++i)
        expect(rnet_transport_start_ext_peer(&guest[i], fake_send, fake_recv, fake_backlog, &gend[i + 1]) == 0,
               "guest starts");
    expect(rnet_transport_start_ext_peer(&guest[0], fake_send, fake_recv, fake_backlog, NULL) != 0,
           "a guest without a channel does not start");
    expect(rnet_transport_start_ext_peer(&guest[0], fake_send, fake_recv, fake_backlog, &gend[1]) == 0,
           "guest restarts");

    /* Host -> every guest, once each. */
    n = rnet_proto_encode_delay_sync(pkt, sizeof(pkt), MAGIC, SID, 120, 0);
    expect(rnet_transport_send(&host, pkt, (size_t)n) == n, "host send reports the length");
    for (i = 0; i < kGuests; ++i)
        expect(drain_guest(&guest[i]) == 1, "each guest gets the host's datagram once");

    /* Guest 1 -> host, forwarded to guests 2 and 3, not echoed. */
    n = rnet_proto_encode_ready(pkt, sizeof(pkt), MAGIC, SID, 1);
    expect(rnet_transport_send(&guest[0], pkt, (size_t)n) == n, "guest send reports the length");
    expect(drain_guest(&host) == 1, "the host receives guest 1's datagram");
    expect(drain_guest(&guest[0]) == 0, "the sender gets no echo");
    expect(drain_guest(&guest[1]) == 1, "guest 2 gets guest 1's datagram");
    expect(drain_guest(&guest[2]) == 1, "guest 3 gets guest 1's datagram");

    /* A guest speaking as another seat, or as the host: dropped, not relayed. */
    n = rnet_proto_encode_ready(pkt, sizeof(pkt), MAGIC, SID, 2);
    rnet_transport_send(&guest[0], pkt, (size_t)n);
    n = rnet_proto_encode_ready(pkt, sizeof(pkt), MAGIC, SID, 0);
    rnet_transport_send(&guest[0], pkt, (size_t)n);
    expect(drain_guest(&host) == 0, "a datagram naming another seat is dropped");
    expect(drain_guest(&guest[1]) == 0 && drain_guest(&guest[2]) == 0, "...and not relayed");

    /* Host-only types from a guest. */
    n = rnet_proto_encode_start(pkt, sizeof(pkt), MAGIC, SID, 0);
    rnet_transport_send(&guest[1], pkt, (size_t)n);
    expect(drain_guest(&host) == 0 && drain_guest(&guest[0]) == 0 && drain_guest(&guest[2]) == 0,
           "START from a guest is dropped and not relayed");

    /* A broken checksum. */
    n = rnet_proto_encode_ready(pkt, sizeof(pkt), MAGIC, SID, 2);
    pkt[n - 1] ^= 0xffu;
    rnet_transport_send(&guest[1], pkt, (size_t)n);
    expect(drain_guest(&host) == 0 && drain_guest(&guest[0]) == 0, "a bad checksum is dropped");

    /* AUTH_ACK is for the host alone: delivered to it, not fanned out. */
    n = rnet_proto_encode_auth_ack(pkt, sizeof(pkt), MAGIC, SID, 3, 10, 0xffffffffu, 0);
    rnet_transport_send(&guest[2], pkt, (size_t)n);
    expect(drain_guest(&host) == 1, "AUTH_ACK reaches the host");
    expect(drain_guest(&guest[0]) == 0 && drain_guest(&guest[1]) == 0, "AUTH_ACK is not forwarded");

    /* Backlog: the largest over the channels (host), the one channel (guest). */
    expect(rnet_transport_tx_backlog(&host) == 0u, "no backlog at rest");
    link[2].backlog = 5000;
    expect(rnet_transport_tx_backlog(&host) == 5000u, "host backlog is channel 2's");
    link[3].backlog = 70000;
    expect(rnet_transport_tx_backlog(&host) == 70000u, "host backlog is the largest");
    expect(rnet_transport_tx_backlog(&guest[0]) == 0u, "guest 1's own backlog is 0");
    expect(rnet_transport_tx_backlog(&guest[2]) == 70000u, "guest 3 reports its channel");
    link[2].backlog = link[3].backlog = 0;

    /* A closed channel is silence; the rest carry on. */
    link[3].closed = 1;
    n = rnet_proto_encode_delay_sync(pkt, sizeof(pkt), MAGIC, SID, 121, 0);
    expect(rnet_transport_send(&host, pkt, (size_t)n) >= 0, "host send survives a closed channel");
    expect(drain_guest(&guest[0]) == 1 && drain_guest(&guest[1]) == 1, "open channels still get it");
    expect(drain_guest(&guest[2]) == 0, "the closed channel gets nothing");
    n = rnet_proto_encode_ready(pkt, sizeof(pkt), MAGIC, SID, 3);
    rnet_transport_send(&guest[2], pkt, (size_t)n);
    expect(drain_guest(&host) == 0, "nothing arrives from the closed channel");
    n = rnet_proto_encode_ready(pkt, sizeof(pkt), MAGIC, SID, 1);
    rnet_transport_send(&guest[0], pkt, (size_t)n);
    expect(drain_guest(&host) == 1 && drain_guest(&guest[1]) == 1, "the other seats still talk");
    expect(drain_guest(&guest[2]) == 0, "...and the closed seat is not sent to");
    expect(rnet_transport_tx_backlog(&host) == 0u, "a closed channel reports no backlog");

    rnet_transport_shutdown(&host);
    for (i = 0; i < kGuests; ++i)
        rnet_transport_shutdown(&guest[i]);
}

/* ── session level ──────────────────────────────────────────────────────── */

enum { kSeats = 4, kTarget = 300, kDelay = 2 };

typedef struct TestCtx
{
    rnet_u8 slot;
    rnet_u32 published;
    rnet_u32 bad_rows;
} TestCtx;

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

static void publish(rnet_u32 tick, const RNetInputSample *by_slot, int slots, void *opaque)
{
    TestCtx *ctx = (TestCtx *)opaque;
    int k;
    ctx->published++;
    if (tick < kDelay)
        return;
    for (k = 0; k < slots && k < kSeats; ++k)
    {
        const RNetInputSample *r = &by_slot[k];
        rnet_u32 at = tick - kDelay;
        if (r->size != 3 || r->bytes[0] != (rnet_u8)(0xa0u + k) || r->bytes[1] != (rnet_u8)at ||
            r->bytes[2] != (rnet_u8)(at >> 8))
            ctx->bad_rows++;
    }
}

static void pause_ms(long ms)
{
    struct timespec ts;
    ts.tv_sec = ms / 1000;
    ts.tv_nsec = (ms % 1000) * 1000000L;
    nanosleep(&ts, NULL);
}

static RNetSession *make_session(int slot, int seats, TestCtx *ctx, RNetHostVTable *vt, RNetConfig *cfg)
{
    memset(ctx, 0, sizeof(*ctx));
    ctx->slot = (rnet_u8)slot;
    rnet_config_init_defaults(cfg);
    cfg->local_slot = (rnet_u8)slot;
    cfg->slot_count = (rnet_u8)seats;
    cfg->session_id = 0x45585421u;
    cfg->input_delay = kDelay;
    memset(vt, 0, sizeof(*vt));
    vt->sample_local = sample_local;
    vt->publish = publish;
    vt->ctx = ctx;
    return rnet_session_create(cfg, vt);
}

static void test_session(void)
{
    RNetConfig cfg[kSeats];
    RNetHostVTable vt[kSeats];
    TestCtx ctx[kSeats];
    RNetSession *s[kSeats];
    Link link[kSeats];
    End hend[kSeats], gend[kSeats];
    void *hctx[RNET_HUB_MAX_PEERS];
    int i, k, all;

    memset(hctx, 0, sizeof(hctx));
    for (i = 1; i < kSeats; ++i)
    {
        link_init(&link[i]);
        hend[i].l = gend[i].l = &link[i];
        hend[i].host_side = 1;
        gend[i].host_side = 0;
        hctx[i] = &hend[i];
    }
    for (i = 0; i < kSeats; ++i)
    {
        s[i] = make_session(i, kSeats, &ctx[i], &vt[i], &cfg[i]);
        if (!s[i])
        {
            expect(0, "session create");
            return;
        }
    }
    expect(rnet_session_start_ext_hub(s[0], fake_send, fake_recv, fake_backlog, hctx) == 0, "session hub start");
    for (i = 1; i < kSeats; ++i)
        expect(rnet_session_start_ext_peer(s[i], fake_send, fake_recv, fake_backlog, &gend[i]) == 0,
               "session guest start");
    expect(rnet_session_start_ext_hub(NULL, fake_send, fake_recv, NULL, hctx) != 0, "NULL session refused");
    expect(!rnet_session_link_congested(s[0]) && !rnet_session_link_congested(s[1]), "not congested at rest");
    link[2].backlog = 64u * 1024u;
    expect(rnet_session_link_congested(s[0]), "host congested when a channel's backlog is high");
    expect(!rnet_session_link_congested(s[1]), "guest 1 unaffected by channel 2");
    expect(rnet_session_link_congested(s[2]), "guest 2 congested by its own channel");
    link[2].backlog = 0;

    for (i = 0; i < 60000; ++i)
    {
        for (k = 0; k < kSeats; ++k)
        {
            rnet_session_pump(s[k]);
            if (rnet_session_try_admit(s[k], rnet_session_sim_tick(s[k])))
                rnet_session_advance(s[k]);
        }
        all = 1;
        for (k = 0; k < kSeats; ++k)
            if (rnet_session_sim_tick(s[k]) < kTarget)
                all = 0;
        if (all)
            break;
        pause_ms(1);
    }
    for (k = 0; k < kSeats; ++k)
    {
        if (rnet_session_sim_tick(s[k]) < kTarget)
        {
            fprintf(stderr, "seat %d stopped at tick %u\n", k, (unsigned)rnet_session_sim_tick(s[k]));
            expect(0, "a seat did not reach the target tick");
        }
        expect(ctx[k].published >= kTarget / 2, "a seat published too few ticks");
        expect(ctx[k].bad_rows == 0, "a seat published a row its owner did not sample");
    }
    for (i = 1; i < kSeats; ++i)
        expect(link[i].sent_down > 0 && link[i].sent_up > 0, "traffic flowed both ways on every channel");
    /* Guest-to-guest rows travel through the hub: each guest also heard the others. */
    expect(rnet_session_peer_rx_age_ms(s[1], 2) < 2000u && rnet_session_peer_rx_age_ms(s[1], 3) < 2000u,
           "guest 1 hears guests 2 and 3");
    for (i = 0; i < kSeats; ++i)
        rnet_session_destroy(s[i]);
}

/* ── SEAL order ─────────────────────────────────────────────────────────── */

static void put_sub(RNetSession *a, int slot, rnet_u32 tick)
{
    RNetRbFrame f;
    memset(&f, 0, sizeof(f));
    f.tick = tick;
    f.buttons = (uint16_t)(0x100u + tick);
    /* the extra pads of a seat with several people (stick_x / stick_y / rx) ride the SEAL too */
    f.stick_x = (int8_t)0x80;
    f.stick_y = (int8_t)(0x90u + tick);
    f.rx = (rnet_u8)(0xA0u + tick);
    f.is_valid = 1;
    rnet_session_auth_put_sub(a, slot, tick, &f);
}

/* Move every datagram the authority queued for seat 1 into `out`, in order. */
static int take_all(Link *l, Pkt *out, int cap)
{
    int n = 0;
    while (l->down.count > 0 && n < cap)
    {
        out[n++] = l->down.p[l->down.head];
        l->down.head = (l->down.head + 1) % QCAP;
        l->down.count--;
    }
    return n;
}

static void inject(Link *l, const Pkt *p)
{
    l->down.p[(l->down.head + l->down.count) % QCAP] = *p;
    l->down.count++;
}

static void pump_n(RNetSession *s, int n)
{
    int i;
    for (i = 0; i < n; ++i)
        rnet_session_pump(s);
}

static void test_seal_order(void)
{
    RNetConfig cfg[2];
    RNetHostVTable vt[2];
    TestCtx ctx[2];
    RNetSession *a, *g;
    Link link;
    End hend, gend;
    void *hctx[RNET_HUB_MAX_PEERS];
    rnet_s8 lead[RNET_AUTH_SEATS];
    Pkt held[16];
    RNetRbFrame row;
    rnet_u32 sim = 0;
    int n, i;

    link_init(&link);
    hend.l = gend.l = &link;
    hend.host_side = 1;
    gend.host_side = 0;
    memset(hctx, 0, sizeof(hctx));
    hctx[1] = &hend;
    a = make_session(0, 2, &ctx[0], &vt[0], &cfg[0]);
    g = make_session(1, 2, &ctx[1], &vt[1], &cfg[1]);
    if (!a || !g || rnet_session_start_ext_hub(a, fake_send, fake_recv, NULL, hctx) != 0 ||
        rnet_session_start_ext_peer(g, fake_send, fake_recv, NULL, &gend) != 0)
    {
        expect(0, "seal-order sessions start");
        return;
    }
    memset(lead, 0, sizeof(lead));
    rnet_session_auth_reset(a);
    rnet_session_auth_reset(g);
    /* Drop whatever the sessions said while linking (HELLO etc). */
    take_all(&link, held, 16);

    /* Two cumulative SEALs: [0,14] (sim 100), then [10,29] (sim 110) which
     * repeats tick 10 and adds tick 20. */
    put_sub(a, 1, 10);
    put_sub(a, 1, 20);
    rnet_session_auth_set_next(a, 15);
    lead[1] = 3;
    expect(rnet_session_auth_send_seal(a, 100, 0, lead, NULL) == 1, "SEAL 1 sent");
    rnet_session_auth_set_next(a, 30);
    lead[1] = 5;
    expect(rnet_session_auth_send_seal(a, 110, 10, lead, NULL) == 1, "SEAL 2 sent");
    n = take_all(&link, held, 16);
    expect(n == 2, "two SEAL datagrams captured");
    if (n != 2)
        return;
    /* Newest first. */
    inject(&link, &held[1]);
    pump_n(g, 3);
    expect(rnet_session_auth_next(g) == 0u || rnet_session_auth_next(g) == 30u,
           "SEAL 2 either waits for a gap or is adopted");
    inject(&link, &held[0]);
    pump_n(g, 3);
    if (rnet_session_auth_next(g) != 30u)
    {
        /* SEAL 2 started at 10, past the empty frontier 0: it waited, SEAL 1
         * filled the gap; a resend (redundancy) then closes it. */
        inject(&link, &held[1]);
        pump_n(g, 3);
    }
    expect(rnet_session_auth_next(g) == 30u, "the sealed range reaches 29 whatever the order");
    expect(rnet_session_auth_sub(g, 1, 10, &row) && row.buttons == 0x10au, "substitution at 10 held");
    expect(row.stick_x == (int8_t)0x80 && row.stick_y == (int8_t)0x9au && row.rx == 0xaau,
           "the SEAL carries stick_x, stick_y and rx of a substitute");
    expect(rnet_session_auth_sub(g, 1, 20, &row) && row.buttons == 0x114u, "substitution at 20 held");
    expect(!rnet_session_auth_sub(g, 1, 11, &row), "no substitution invented at 11");
    {
        rnet_s8 gl[RNET_AUTH_SEATS];
        expect(rnet_session_auth_info(g, &sim, gl) && sim == 110u, "authority clock is the newest reading");
        expect(gl[1] == 5, "arrival lead is the newest reading");
    }

    /* A stale SEAL after the range moved on: no new range, and the clock stays. */
    inject(&link, &held[0]);
    pump_n(g, 3);
    {
        rnet_s8 gl[RNET_AUTH_SEATS];
        expect(rnet_session_auth_next(g) == 30u, "a stale SEAL does not move the frontier");
        expect(rnet_session_auth_info(g, &sim, gl) && sim == 110u, "a stale SEAL does not move the clock back");
        expect(gl[1] == 5, "a stale SEAL does not restore old leads");
    }

    /* A SEAL past the frontier (a gap) waits; the one that reaches back closes it. */
    put_sub(a, 1, 40);
    rnet_session_auth_set_next(a, 50);
    lead[1] = 6;
    expect(rnet_session_auth_send_seal(a, 120, 40, lead, NULL) == 1, "SEAL 3 sent");
    expect(rnet_session_auth_send_seal(a, 121, 30, lead, NULL) == 1, "SEAL 4 sent");
    n = take_all(&link, held, 16);
    expect(n == 2, "two more SEAL datagrams captured");
    if (n == 2)
    {
        inject(&link, &held[0]);
        pump_n(g, 3);
        expect(rnet_session_auth_next(g) == 30u, "a SEAL with a gap before it is not adopted");
        expect(!rnet_session_auth_sub(g, 1, 40, &row), "its substitutions are not stored early");
        inject(&link, &held[1]);
        pump_n(g, 3);
        expect(rnet_session_auth_next(g) == 50u, "the SEAL that reaches the frontier is adopted");
        expect(rnet_session_auth_sub(g, 1, 40, &row) && row.buttons == 0x128u, "substitution at 40 held");
        inject(&link, &held[0]);
        pump_n(g, 3);
        expect(rnet_session_auth_next(g) == 50u, "the late duplicate changes nothing");
        expect(rnet_session_auth_info(g, &sim, NULL) && sim == 121u, "clock follows the newest SEAL");
    }
    (void)i;
    rnet_session_destroy(a);
    rnet_session_destroy(g);
}

int main(void)
{
    test_transport();
    test_session();
    test_seal_order();
    if (g_failures)
    {
        fprintf(stderr, "ext_carrier_test: %d failure(s)\n", g_failures);
        return 1;
    }
    printf("ext_carrier_test: ok\n");
    return 0;
}
