/*
 * INPUT_FWD wire format (wire v9): encode / decode round trip, splitting a
 * long row list over several datagrams, and the decoder refusing malformed
 * bodies (each with a valid checksum, so only the body check can catch it).
 */
#include "protocol/rnet_protocol.h"

#include <stdio.h>
#include <string.h>

static int g_failures;

#define CHECK(cond, msg)                                   \
    do                                                     \
    {                                                      \
        if (!(cond))                                       \
        {                                                  \
            fprintf(stderr, "FAIL: %s (line %d)\n", msg, __LINE__); \
            ++g_failures;                                  \
        }                                                  \
    } while (0)

enum { kMagic = 0x524E4554, kSession = 0x1234 };

static void make_row(RNetWireFrame *f, rnet_u8 seat, rnet_u32 tick, rnet_u16 size)
{
    int i;
    f->tick = tick;
    f->size = size;
    for (i = 0; i < (int)size; ++i)
        f->bytes[i] = (rnet_u8)(seat * 31u + tick * 7u + (unsigned)i);
}

/* Decode `pkt` and compare its rows with rows[0..n). */
static void expect_rows(const rnet_u8 *buf, int len, const rnet_u8 *seats, const RNetWireFrame *rows, int n,
                        rnet_u16 epoch)
{
    RNetDecodedPacket pkt;
    size_t cur = 0;
    rnet_u8 seat, cnt, sz;
    rnet_u32 first;
    const rnet_u8 *bytes;
    int at = 0;
    CHECK(rnet_proto_decode(buf, (size_t)len, kMagic, &pkt) == 0, "decode");
    CHECK(pkt.type == RNET_PKT_INPUT_FWD, "type");
    CHECK(pkt.session_id == kSession, "session");
    CHECK(pkt.local_slot == 0, "sender slot");
    CHECK(pkt.input_epoch == epoch, "epoch");
    CHECK(pkt.fwd_rows == n, "row count");
    while (rnet_proto_input_fwd_block(&pkt, &cur, &seat, &cnt, &sz, &first, &bytes))
    {
        int j;
        for (j = 0; j < (int)cnt; ++j, ++at)
        {
            if (at >= n)
            {
                CHECK(0, "more rows than encoded");
                return;
            }
            CHECK(seat == seats[at], "row seat");
            CHECK(first + (rnet_u32)j == rows[at].tick, "row tick");
            CHECK(sz == rows[at].size, "row size");
            CHECK(memcmp(bytes + (size_t)j * sz, rows[at].bytes, sz) == 0, "row bytes");
        }
    }
    CHECK(at == n, "every row walked");
}

/* A body after the 10-byte header, sealed with a valid checksum. */
static int seal(rnet_u8 *buf, const rnet_u8 *body, int body_len)
{
    rnet_u32 sum;
    int n = 0;
    buf[n++] = 0x54; buf[n++] = 0x45; buf[n++] = 0x4E; buf[n++] = 0x52; /* kMagic LE */
    buf[n++] = RNET_PKT_INPUT_FWD; buf[n++] = 0;
    buf[n++] = 0x34; buf[n++] = 0x12; buf[n++] = 0; buf[n++] = 0;
    memcpy(buf + n, body, (size_t)body_len);
    n += body_len;
    sum = rnet_proto_checksum(buf, (size_t)n);
    buf[n++] = (rnet_u8)sum; buf[n++] = (rnet_u8)(sum >> 8);
    buf[n++] = (rnet_u8)(sum >> 16); buf[n++] = (rnet_u8)(sum >> 24);
    return n;
}

static void test_round_trip(void)
{
    rnet_u8 seats[16];
    RNetWireFrame rows[16];
    rnet_u8 buf[RNET_MAX_PACKET];
    int n = 0, used = 0, len;
    /* seat 1: ticks 10..13, size 4; seat 3: tick 7 size 4, then a gap and
     * tick 9 (two blocks); seat 2: ticks 20..21 size 0 (empty rows). */
    for (rnet_u32 t = 10; t <= 13; ++t) { seats[n] = 1; make_row(&rows[n++], 1, t, 4); }
    seats[n] = 3; make_row(&rows[n++], 3, 7, 4);
    seats[n] = 3; make_row(&rows[n++], 3, 9, 4);
    seats[n] = 2; make_row(&rows[n++], 2, 20, 0);
    seats[n] = 2; make_row(&rows[n++], 2, 21, 0);
    len = rnet_proto_encode_input_fwd(buf, sizeof(buf), kMagic, kSession, 0, 5, seats, rows, n, &used);
    CHECK(len > 0, "encode");
    CHECK(used == n, "all rows fit");
    if (len > 0)
        expect_rows(buf, len, seats, rows, n, 5);
}

static void test_split(void)
{
    /* 11 seats x 32 rows x 32 bytes: far more than one datagram. */
    static rnet_u8 seats[11 * 32];
    static RNetWireFrame rows[11 * 32];
    rnet_u8 buf[RNET_MAX_PACKET];
    int n = 0, off = 0, packets = 0;
    for (int k = 1; k <= 11; ++k)
        for (rnet_u32 t = 100; t < 132; ++t)
        {
            seats[n] = (rnet_u8)k;
            make_row(&rows[n++], (rnet_u8)k, t, RNET_INPUT_MAX);
        }
    while (off < n)
    {
        int used = 0;
        int len = rnet_proto_encode_input_fwd(buf, sizeof(buf), kMagic, kSession, 0, 1, seats + off, rows + off,
                                              n - off, &used);
        CHECK(len > 0 && len <= RNET_MAX_PACKET, "split encode fits a datagram");
        CHECK(used >= 1, "split progress");
        if (len <= 0 || used < 1)
            return;
        expect_rows(buf, len, seats + off, rows + off, used, 1);
        off += used;
        ++packets;
    }
    CHECK(packets > 1, "split over several datagrams");
    /* A tiny cap still carries one row; a cap too small for any row fails. */
    {
        int used = 0;
        CHECK(rnet_proto_encode_input_fwd(buf, 10 + 4 + 7 + 4 + 4, kMagic, kSession, 0, 1, seats, rows, n, &used) < 0,
              "cap below one row refused");
        CHECK(rnet_proto_encode_input_fwd(buf, 10 + 4 + 7 + RNET_INPUT_MAX + 4, kMagic, kSession, 0, 1, seats, rows,
                                          n, &used) > 0 && used == 1,
              "cap of one row");
    }
}

static void test_reject(void)
{
    rnet_u8 buf[RNET_MAX_PACKET + 64];
    RNetDecodedPacket pkt;
    /* slot 0, epoch 1, 1 block: seat 2, count 2, size 2, tick 5, 4 bytes */
    const rnet_u8 good[] = {0, 1, 0, 1, 2, 2, 2, 5, 0, 0, 0, 0xa, 0xb, 0xc, 0xd};
    rnet_u8 bad[sizeof(good) + 1];
    int len = seal(buf, good, (int)sizeof(good));
    CHECK(rnet_proto_decode(buf, (size_t)len, kMagic, &pkt) == 0 && pkt.fwd_rows == 2, "hand-built body decodes");

    memcpy(bad, good, sizeof(good));
    len = seal(buf, bad, (int)sizeof(good) - 1); /* truncated row bytes */
    CHECK(rnet_proto_decode(buf, (size_t)len, kMagic, &pkt) != 0, "truncated rows refused");

    memcpy(bad, good, sizeof(good));
    bad[sizeof(good)] = 0xee; /* a trailing byte */
    len = seal(buf, bad, (int)sizeof(good) + 1);
    CHECK(rnet_proto_decode(buf, (size_t)len, kMagic, &pkt) != 0, "trailing bytes refused");

    memcpy(bad, good, sizeof(good));
    bad[4] = RNET_MAX_SLOTS; /* seat out of range */
    len = seal(buf, bad, (int)sizeof(good));
    CHECK(rnet_proto_decode(buf, (size_t)len, kMagic, &pkt) != 0, "seat out of range refused");

    memcpy(bad, good, sizeof(good));
    bad[5] = 0; /* empty block */
    len = seal(buf, bad, (int)sizeof(good));
    CHECK(rnet_proto_decode(buf, (size_t)len, kMagic, &pkt) != 0, "empty block refused");

    memcpy(bad, good, sizeof(good));
    bad[6] = RNET_INPUT_MAX + 1; /* row wider than any input */
    len = seal(buf, bad, (int)sizeof(good));
    CHECK(rnet_proto_decode(buf, (size_t)len, kMagic, &pkt) != 0, "oversize row refused");

    memcpy(bad, good, sizeof(good));
    bad[3] = 0; /* no blocks */
    len = seal(buf, bad, 4);
    CHECK(rnet_proto_decode(buf, (size_t)len, kMagic, &pkt) != 0, "no blocks refused");

    memcpy(bad, good, sizeof(good));
    bad[3] = 2; /* says two blocks, holds one */
    len = seal(buf, bad, (int)sizeof(good));
    CHECK(rnet_proto_decode(buf, (size_t)len, kMagic, &pkt) != 0, "missing block refused");
}

int main(void)
{
    test_round_trip();
    test_split();
    test_reject();
    if (g_failures)
    {
        fprintf(stderr, "%d failure(s)\n", g_failures);
        return 1;
    }
    printf("input_fwd_test: OK\n");
    return 0;
}
