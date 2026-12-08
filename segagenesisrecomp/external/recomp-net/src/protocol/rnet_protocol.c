#include "rnet_protocol.h"

#include <string.h>

static void write_u16(rnet_u8 **cursor, rnet_u16 v)
{
    (*cursor)[0] = (rnet_u8)(v & 0xFFu);
    (*cursor)[1] = (rnet_u8)((v >> 8) & 0xFFu);
    *cursor += 2;
}

static void write_u32(rnet_u8 **cursor, rnet_u32 v)
{
    (*cursor)[0] = (rnet_u8)(v & 0xFFu);
    (*cursor)[1] = (rnet_u8)((v >> 8) & 0xFFu);
    (*cursor)[2] = (rnet_u8)((v >> 16) & 0xFFu);
    (*cursor)[3] = (rnet_u8)((v >> 24) & 0xFFu);
    *cursor += 4;
}

static rnet_u16 read_u16(const rnet_u8 **cursor)
{
    rnet_u16 v = (rnet_u16)(*cursor)[0] | ((rnet_u16)(*cursor)[1] << 8);
    *cursor += 2;
    return v;
}

static rnet_u32 read_u32(const rnet_u8 **cursor)
{
    rnet_u32 v = (rnet_u32)(*cursor)[0] | ((rnet_u32)(*cursor)[1] << 8) | ((rnet_u32)(*cursor)[2] << 16) |
                 ((rnet_u32)(*cursor)[3] << 24);
    *cursor += 4;
    return v;
}

rnet_u32 rnet_proto_checksum(const rnet_u8 *data, size_t len)
{
    rnet_u32 sum = 0x811c9dc5u;
    size_t i;
    for (i = 0; i < len; ++i)
    {
        sum ^= data[i];
        sum *= 0x01000193u;
    }
    return sum;
}

static int finish_packet(rnet_u8 *out, rnet_u8 *cursor, size_t cap)
{
    size_t body = (size_t)(cursor - out);
    rnet_u32 csum;
    if (body + 4 > cap)
    {
        return -1;
    }
    csum = rnet_proto_checksum(out, body);
    write_u32(&cursor, csum);
    return (int)(cursor - out);
}

int rnet_proto_is_rb_control(rnet_u16 type)
{
    return type == RNET_PKT_RB_SYNC || type == RNET_PKT_RB_SEAL_ROWS ||
           type == RNET_PKT_RB_BASELINE || type == RNET_PKT_RB_POST ||
           type == RNET_PKT_RB_FRAME_COMMIT || type == RNET_PKT_RB_RESOLVED;
}

int rnet_proto_tag_rb_epoch(rnet_u8 *buf, size_t size, size_t cap, rnet_u16 epoch)
{
    rnet_u8 *c;
    if (size < 14 || size + 2 > cap) return -1;
    c = buf + size - 4;
    write_u16(&c, epoch);
    return finish_packet(buf, c, cap);
}

int rnet_proto_encode_hello(rnet_u8 *out, size_t cap, rnet_u32 magic, rnet_u32 session_id, rnet_u8 local_slot,
                            rnet_u8 slot_count, rnet_u8 delay)
{
    rnet_u8 *c = out;
    if (cap < 20)
    {
        return -1;
    }
    write_u32(&c, magic);
    write_u16(&c, RNET_PKT_HELLO);
    write_u32(&c, session_id);
    *c++ = local_slot;
    *c++ = slot_count;
    *c++ = delay;
    *c++ = (rnet_u8)RNET_WIRE_VERSION;
    return finish_packet(out, c, cap);
}

int rnet_proto_encode_ready(rnet_u8 *out, size_t cap, rnet_u32 magic, rnet_u32 session_id, rnet_u8 local_slot)
{
    rnet_u8 *c = out;
    if (cap < 16)
    {
        return -1;
    }
    write_u32(&c, magic);
    write_u16(&c, RNET_PKT_READY);
    write_u32(&c, session_id);
    *c++ = local_slot;
    *c++ = 0;
    *c++ = 0;
    *c++ = 0;
    return finish_packet(out, c, cap);
}

int rnet_proto_encode_start(rnet_u8 *out, size_t cap, rnet_u32 magic, rnet_u32 session_id, rnet_u32 start_tick)
{
    rnet_u8 *c = out;
    if (cap < 20)
    {
        return -1;
    }
    write_u32(&c, magic);
    write_u16(&c, RNET_PKT_START);
    write_u32(&c, session_id);
    write_u32(&c, start_tick);
    return finish_packet(out, c, cap);
}

int rnet_proto_encode_input(rnet_u8 *out, size_t cap, rnet_u32 magic, rnet_u32 session_id, rnet_u8 local_slot,
                            rnet_u16 input_epoch, rnet_u32 ack_tick, const RNetWireFrame *frames,
                            int frame_count)
{
    rnet_u8 *c = out;
    int i;
    if (frame_count < 1 || frame_count > RNET_MAX_BUNDLE || frames == NULL)
    {
        return -1;
    }
    if (cap < 32)
    {
        return -1;
    }
    write_u32(&c, magic);
    write_u16(&c, RNET_PKT_INPUT);
    write_u32(&c, session_id);
    *c++ = local_slot;
    *c++ = (rnet_u8)frame_count;
    *c++ = (rnet_u8)(input_epoch & 0xFFu);
    *c++ = (rnet_u8)((input_epoch >> 8) & 0xFFu);
    write_u32(&c, ack_tick);
    for (i = 0; i < frame_count; ++i)
    {
        rnet_u16 sz = frames[i].size;
        if (sz > RNET_INPUT_MAX)
        {
            return -1;
        }
        if ((size_t)(c - out) + 4 + 2 + sz + 4 > cap)
        {
            return -1;
        }
        write_u32(&c, frames[i].tick);
        write_u16(&c, sz);
        if (sz > 0)
        {
            memcpy(c, frames[i].bytes, sz);
            c += sz;
        }
    }
    return finish_packet(out, c, cap);
}

int rnet_proto_encode_input_fwd(rnet_u8 *out, size_t cap, rnet_u32 magic, rnet_u32 session_id,
                                rnet_u8 local_slot, rnet_u16 input_epoch, const rnet_u8 *seats,
                                const RNetWireFrame *frames, int count, int *used)
{
    rnet_u8 *c = out;
    rnet_u8 *nblocks;
    int i = 0;
    int blocks = 0;
    if (used != NULL)
        *used = 0;
    if (out == NULL || seats == NULL || frames == NULL || count < 1 || cap > RNET_MAX_PACKET ||
        cap < 10u + 4u + 7u + 4u)
        return -1;
    write_u32(&c, magic);
    write_u16(&c, RNET_PKT_INPUT_FWD);
    write_u32(&c, session_id);
    *c++ = local_slot;
    write_u16(&c, input_epoch);
    nblocks = c++;
    while (i < count && blocks < 255)
    {
        /* A block: one seat, consecutive ticks, one row size; as many rows as
         * still fit before the checksum. */
        rnet_u16 sz = frames[i].size;
        size_t room = cap - (size_t)(c - out);
        rnet_u8 *block = c;
        int n = 0;
        if (sz > RNET_INPUT_MAX || room < 7u + 4u + sz)
            break;
        room -= 7u + 4u;
        *c++ = seats[i];
        *c++ = 0; /* count, below */
        *c++ = (rnet_u8)sz;
        write_u32(&c, frames[i].tick);
        do
        {
            memcpy(c, frames[i + n].bytes, sz);
            c += sz;
            room -= sz;
            ++n;
        } while (i + n < count && n < 255 && seats[i + n] == seats[i] && frames[i + n].size == sz &&
                 frames[i + n].tick == frames[i + n - 1].tick + 1u && room >= sz);
        block[1] = (rnet_u8)n;
        i += n;
        ++blocks;
    }
    if (i == 0)
        return -1;
    *nblocks = (rnet_u8)blocks;
    if (used != NULL)
        *used = i;
    return finish_packet(out, c, cap);
}

int rnet_proto_input_fwd_block(const RNetDecodedPacket *pkt, size_t *cursor, rnet_u8 *seat,
                               rnet_u8 *count, rnet_u8 *size, rnet_u32 *first_tick, const rnet_u8 **bytes)
{
    const rnet_u8 *c;
    size_t at;
    if (pkt == NULL || cursor == NULL || pkt->type != RNET_PKT_INPUT_FWD)
        return 0;
    at = *cursor;
    if (at + 7u > pkt->fwd_len)
        return 0;
    c = pkt->fwd_blocks + at;
    *seat = c[0];
    *count = c[1];
    *size = c[2];
    c += 3;
    *first_tick = read_u32(&c);
    *bytes = c;
    *cursor = at + 7u + (size_t)(*count) * (size_t)(*size);
    return 1;
}

int rnet_proto_encode_input_acks(rnet_u8 *out, size_t cap, rnet_u32 magic, rnet_u32 session_id,
                                 rnet_u8 local_slot, rnet_u16 input_epoch, rnet_u32 ack_tick,
                                 const RNetWireFrame *frames, int frame_count,
                                 const rnet_u32 *acks, rnet_u8 ack_count)
{
    int len;
    rnet_u8 *c;
    rnet_u8 i;
    if (acks == NULL || ack_count < 3 || ack_count > RNET_MAX_SLOTS)
        return -1;
    len = rnet_proto_encode_input(out, cap, magic, session_id, local_slot,
                                  input_epoch, ack_tick, frames, frame_count);
    if (len < 0 || (size_t)len + 1u + 4u * ack_count > cap)
        return -1;
    c = out + len - 4; /* replace the old checksum with the extension */
    *c++ = ack_count;
    for (i = 0; i < ack_count; ++i)
        write_u32(&c, acks[i]);
    return finish_packet(out, c, cap);
}

int rnet_proto_encode_delay_sync(rnet_u8 *out, size_t cap, rnet_u32 magic, rnet_u32 session_id, rnet_u8 new_delay,
                                 rnet_u32 effective_tick)
{
    rnet_u8 *c = out;
    if (cap < 24)
    {
        return -1;
    }
    write_u32(&c, magic);
    write_u16(&c, RNET_PKT_DELAY_SYNC);
    write_u32(&c, session_id);
    *c++ = new_delay;
    *c++ = 0;
    *c++ = 0;
    *c++ = 0;
    write_u32(&c, effective_tick);
    return finish_packet(out, c, cap);
}

int rnet_proto_encode_input_confirm(rnet_u8 *out, size_t cap, rnet_u32 magic, rnet_u32 session_id, rnet_u8 local_slot,
                                    rnet_u16 input_epoch, rnet_u32 sim_tick, rnet_u32 input_hash)
{
    rnet_u8 *c = out;
    if (cap < 28)
    {
        return -1;
    }
    write_u32(&c, magic);
    write_u16(&c, RNET_PKT_INPUT_CONFIRM);
    write_u32(&c, session_id);
    *c++ = local_slot;
    *c++ = (rnet_u8)(input_epoch & 0xFFu);
    *c++ = (rnet_u8)((input_epoch >> 8) & 0xFFu);
    *c++ = 0;
    write_u32(&c, sim_tick);
    write_u32(&c, input_hash);
    return finish_packet(out, c, cap);
}

int rnet_proto_encode_bye(rnet_u8 *out, size_t cap, rnet_u32 magic, rnet_u32 session_id, rnet_u8 local_slot)
{
    rnet_u8 *c = out;
    if (cap < 16)
    {
        return -1;
    }
    write_u32(&c, magic);
    write_u16(&c, RNET_PKT_BYE);
    write_u32(&c, session_id);
    *c++ = local_slot;
    *c++ = 0;
    *c++ = 0;
    *c++ = 0;
    return finish_packet(out, c, cap);
}

int rnet_proto_encode_state_begin(rnet_u8 *out, size_t cap, rnet_u32 magic, rnet_u32 session_id, rnet_u8 local_slot,
                                  rnet_u8 op, rnet_u8 slot, rnet_u32 xfer_id, rnet_u32 total_size,
                                  rnet_u32 payload_crc)
{
    rnet_u8 *c = out;
    if (cap < 32)
    {
        return -1;
    }
    write_u32(&c, magic);
    write_u16(&c, RNET_PKT_STATE_BEGIN);
    write_u32(&c, session_id);
    *c++ = local_slot;
    *c++ = op;
    *c++ = slot;
    *c++ = 0;
    write_u32(&c, xfer_id);
    write_u32(&c, total_size);
    write_u32(&c, payload_crc);
    return finish_packet(out, c, cap);
}

int rnet_proto_encode_state_chunk(rnet_u8 *out, size_t cap, rnet_u32 magic, rnet_u32 session_id, rnet_u8 local_slot,
                                  rnet_u32 xfer_id, rnet_u32 offset, const rnet_u8 *data, rnet_u16 size)
{
    rnet_u8 *c = out;
    if (data == NULL || size == 0 || size > RNET_STATE_CHUNK_MAX)
    {
        return -1;
    }
    if (cap < 28u + (size_t)size)
    {
        return -1;
    }
    write_u32(&c, magic);
    write_u16(&c, RNET_PKT_STATE_CHUNK);
    write_u32(&c, session_id);
    *c++ = local_slot;
    *c++ = 0;
    *c++ = 0;
    *c++ = 0;
    write_u32(&c, xfer_id);
    write_u32(&c, offset);
    write_u16(&c, size);
    write_u16(&c, 0);
    memcpy(c, data, size);
    c += size;
    return finish_packet(out, c, cap);
}

int rnet_proto_encode_state_ack(rnet_u8 *out, size_t cap, rnet_u32 magic, rnet_u32 session_id, rnet_u8 local_slot,
                                rnet_u32 xfer_id, rnet_u32 ack_bytes)
{
    rnet_u8 *c = out;
    if (cap < 24)
    {
        return -1;
    }
    write_u32(&c, magic);
    write_u16(&c, RNET_PKT_STATE_ACK);
    write_u32(&c, session_id);
    *c++ = local_slot;
    *c++ = 0;
    *c++ = 0;
    *c++ = 0;
    write_u32(&c, xfer_id);
    write_u32(&c, ack_bytes);
    return finish_packet(out, c, cap);
}

int rnet_proto_encode_state_probe(rnet_u8 *out, size_t cap, rnet_u32 magic, rnet_u32 session_id, rnet_u8 local_slot,
                                  rnet_u8 op, rnet_u8 slot, rnet_u32 total_size, rnet_u32 payload_crc)
{
    return rnet_proto_encode_state_probe_ex(out, cap, magic, session_id, local_slot, op, slot,
                                            total_size, payload_crc, 0u);
}

int rnet_proto_encode_state_probe_ex(rnet_u8 *out, size_t cap, rnet_u32 magic, rnet_u32 session_id,
                                     rnet_u8 local_slot, rnet_u8 op, rnet_u8 slot, rnet_u32 total_size,
                                     rnet_u32 payload_crc, rnet_u16 replied_mask)
{
    rnet_u8 *c = out;
    if (cap < 29)
    {
        return -1;
    }
    write_u32(&c, magic);
    write_u16(&c, RNET_PKT_STATE_PROBE);
    write_u32(&c, session_id);
    *c++ = local_slot;
    *c++ = op;
    *c++ = slot;
    *c++ = (rnet_u8)(replied_mask & 0xFFu); /* was pad (always 0): 0 = every receiver answers */
    write_u32(&c, total_size);
    write_u32(&c, payload_crc);
    /* Wire version 5: seats 8..15 of the replied mask (rooms of up to 16). */
    *c++ = (rnet_u8)((replied_mask >> 8) & 0xFFu);
    return finish_packet(out, c, cap);
}

int rnet_proto_encode_state_probe_reply(rnet_u8 *out, size_t cap, rnet_u32 magic, rnet_u32 session_id,
                                        rnet_u8 local_slot, rnet_u8 op, rnet_u8 slot, rnet_u8 match,
                                        rnet_u32 total_size, rnet_u32 payload_crc)
{
    rnet_u8 *c = out;
    if (cap < 28)
    {
        return -1;
    }
    write_u32(&c, magic);
    write_u16(&c, RNET_PKT_STATE_PROBE_REPLY);
    write_u32(&c, session_id);
    *c++ = local_slot;
    *c++ = op;
    *c++ = slot;
    *c++ = match ? 1 : 0;
    write_u32(&c, total_size);
    write_u32(&c, payload_crc);
    return finish_packet(out, c, cap);
}

int rnet_proto_encode_state_probe_done(rnet_u8 *out, size_t cap, rnet_u32 magic, rnet_u32 session_id,
                                       rnet_u8 local_slot, rnet_u8 op, rnet_u8 slot,
                                       rnet_u32 total_size, rnet_u32 payload_crc)
{
    rnet_u8 *c = out;
    if (cap < 28)
    {
        return -1;
    }
    write_u32(&c, magic);
    write_u16(&c, RNET_PKT_STATE_PROBE_DONE);
    write_u32(&c, session_id);
    *c++ = local_slot;
    *c++ = op;
    *c++ = slot;
    *c++ = 0;
    write_u32(&c, total_size);
    write_u32(&c, payload_crc);
    return finish_packet(out, c, cap);
}

/* ---- Rollback control packets (reserved range; rollback-mode only) ---- */

int rnet_proto_encode_sio_multi_xfer(rnet_u8 *out, size_t cap, rnet_u32 magic, rnet_u32 session_id,
                                     rnet_u8 local_slot, rnet_u8 unit_id, rnet_u32 seq, rnet_u16 send,
                                     rnet_u16 confirm_pad)
{
    rnet_u8 *c = out;
    if (cap < 24)
    {
        return -1;
    }
    write_u32(&c, magic);
    write_u16(&c, RNET_PKT_SIO_MULTI_XFER);
    write_u32(&c, session_id);
    *c++ = local_slot;
    *c++ = unit_id;
    write_u32(&c, seq);
    write_u16(&c, send);
    write_u16(&c, confirm_pad); /* lo=confirm IRQ, hi=vblank mod 256 */
    return finish_packet(out, c, cap);
}

int rnet_proto_encode_rb_sync(rnet_u8 *out, size_t cap, rnet_u32 magic, rnet_u32 session_id, rnet_u8 local_slot,
                              rnet_u32 epoch_id, rnet_u32 mismatch_tick, rnet_u32 load_tick, rnet_u32 target_tick,
                              rnet_u8 corrected_slot, rnet_u8 initiator, rnet_u8 flags)
{
    rnet_u8 *c = out;
    if (cap < 36)
    {
        return -1;
    }
    write_u32(&c, magic);
    write_u16(&c, RNET_PKT_RB_SYNC);
    write_u32(&c, session_id);
    *c++ = local_slot;
    *c++ = corrected_slot;
    *c++ = initiator;
    *c++ = flags;
    write_u32(&c, epoch_id);
    write_u32(&c, mismatch_tick);
    write_u32(&c, load_tick);
    write_u32(&c, target_tick);
    return finish_packet(out, c, cap);
}

static void write_rb_frame(rnet_u8 **cursor, const RNetRbWireFrame *f)
{
    write_u16(cursor, f->buttons);
    (*cursor)[0] = (rnet_u8)f->stick_x;
    (*cursor)[1] = (rnet_u8)f->stick_y;
    (*cursor)[2] = f->source;
    (*cursor)[3] = f->is_predicted;
    (*cursor)[4] = f->is_valid;
    (*cursor)[5] = f->rx;
    (*cursor)[6] = f->ry;
    *cursor += 7;
}

static void read_rb_frame(const rnet_u8 **cursor, RNetRbWireFrame *f)
{
    f->buttons = read_u16(cursor);
    f->stick_x = (rnet_s8)(*cursor)[0];
    f->stick_y = (rnet_s8)(*cursor)[1];
    f->source = (*cursor)[2];
    f->is_predicted = (*cursor)[3];
    f->is_valid = (*cursor)[4];
    f->rx = (*cursor)[5];
    f->ry = (*cursor)[6];
    *cursor += 7;
}

int rnet_proto_encode_rb_seal_rows(rnet_u8 *out, size_t cap, rnet_u32 magic, rnet_u32 session_id,
                                   rnet_u8 local_slot, rnet_u32 epoch_id, rnet_u32 mismatch_tick,
                                   rnet_u32 target_tick, rnet_u8 slot, rnet_u32 row_begin,
                                   const RNetRbWireFrame *rows, rnet_u16 row_count)
{
    rnet_u8 *c = out;
    rnet_u16 i;

    if ((rows == NULL) && (row_count != 0u))
    {
        return -1;
    }
    if (row_count > RNET_RB_SEAL_ROWS_CHUNK_MAX)
    {
        row_count = RNET_RB_SEAL_ROWS_CHUNK_MAX;
    }
    write_u32(&c, magic);
    write_u16(&c, RNET_PKT_RB_SEAL_ROWS);
    write_u32(&c, session_id);
    *c++ = local_slot;
    *c++ = slot;
    write_u16(&c, row_count);
    write_u32(&c, epoch_id);
    write_u32(&c, mismatch_tick);
    write_u32(&c, target_tick);
    write_u32(&c, row_begin);
    for (i = 0u; i < row_count; ++i)
    {
        write_rb_frame(&c, &rows[i]);
    }
    return finish_packet(out, c, cap);
}

int rnet_proto_encode_rb_baseline(rnet_u8 *out, size_t cap, rnet_u32 magic, rnet_u32 session_id,
                                  rnet_u8 local_slot, rnet_u32 epoch_id, rnet_u32 load_tick,
                                  rnet_u32 digest_master, rnet_u32 digest_a, rnet_u32 digest_b, rnet_u32 digest_c)
{
    rnet_u8 *c = out;
    if (cap < 40)
    {
        return -1;
    }
    write_u32(&c, magic);
    write_u16(&c, RNET_PKT_RB_BASELINE);
    write_u32(&c, session_id);
    *c++ = local_slot;
    *c++ = 0;
    write_u32(&c, epoch_id);
    write_u32(&c, load_tick);
    write_u32(&c, digest_master);
    write_u32(&c, digest_a);
    write_u32(&c, digest_b);
    write_u32(&c, digest_c);
    return finish_packet(out, c, cap);
}

int rnet_proto_encode_rb_post(rnet_u8 *out, size_t cap, rnet_u32 magic, rnet_u32 session_id, rnet_u8 local_slot,
                              rnet_u32 epoch_id, rnet_u32 target_tick, rnet_u32 digest_master,
                              rnet_u32 input_digest, rnet_u8 match)
{
    rnet_u8 *c = out;
    if (cap < 32)
    {
        return -1;
    }
    write_u32(&c, magic);
    write_u16(&c, RNET_PKT_RB_POST);
    write_u32(&c, session_id);
    *c++ = local_slot;
    *c++ = match ? 1 : 0;
    write_u32(&c, epoch_id);
    write_u32(&c, target_tick);
    write_u32(&c, digest_master);
    write_u32(&c, input_digest);
    return finish_packet(out, c, cap);
}

int rnet_proto_encode_rb_frame_commit(rnet_u8 *out, size_t cap, rnet_u32 magic, rnet_u32 session_id,
                                      rnet_u8 local_slot, rnet_u32 through_tick, rnet_u32 state_hash)
{
    rnet_u8 *c = out;
    if (cap < 24)
    {
        return -1;
    }
    write_u32(&c, magic);
    write_u16(&c, RNET_PKT_RB_FRAME_COMMIT);
    write_u32(&c, session_id);
    *c++ = local_slot;
    *c++ = 0;
    write_u32(&c, through_tick);
    write_u32(&c, state_hash);
    return finish_packet(out, c, cap);
}

static size_t clamped_len(const char *v, size_t cap)
{
    size_t n = 0;
    if (v == NULL)
    {
        return 0;
    }
    while ((n < cap) && (v[n] != '\0'))
    {
        n++;
    }
    return n;
}

int rnet_proto_encode_modset(rnet_u8 *out, size_t cap, rnet_u32 magic,
                             rnet_u32 session_id, rnet_u8 local_slot,
                             const char *text)
{
    rnet_u8 *c = out;
    size_t n = clamped_len(text, RNET_MODSET_TEXT_MAX);
    if (cap < (18 + n))
    {
        return -1;
    }
    write_u32(&c, magic);
    write_u16(&c, RNET_PKT_MODSET);
    write_u32(&c, session_id);
    *c++ = local_slot;
    *c++ = 0;
    write_u16(&c, (rnet_u16)n);
    if (n > 0u)
    {
        memcpy(c, text, n);
        c += n;
    }
    return finish_packet(out, c, cap);
}

int rnet_proto_encode_modset_ack(rnet_u8 *out, size_t cap, rnet_u32 magic,
                                 rnet_u32 session_id, rnet_u8 local_slot,
                                 rnet_u8 status, const char *reason)
{
    rnet_u8 *c = out;
    size_t n = clamped_len(reason, RNET_MODSET_REASON_MAX);
    if (cap < (18 + n))
    {
        return -1;
    }
    write_u32(&c, magic);
    write_u16(&c, RNET_PKT_MODSET_ACK);
    write_u32(&c, session_id);
    *c++ = local_slot;
    *c++ = status;
    write_u16(&c, (rnet_u16)n);
    if (n > 0u)
    {
        memcpy(c, reason, n);
        c += n;
    }
    return finish_packet(out, c, cap);
}

int rnet_proto_encode_rb_resolved(rnet_u8 *out, size_t cap, rnet_u32 magic, rnet_u32 session_id,
                                  rnet_u8 local_slot, rnet_u32 resolved_through)
{
    rnet_u8 *c = out;
    if (cap < 20)
    {
        return -1;
    }
    write_u32(&c, magic);
    write_u16(&c, RNET_PKT_RB_RESOLVED);
    write_u32(&c, session_id);
    *c++ = local_slot;
    *c++ = 0;
    write_u32(&c, resolved_through);
    return finish_packet(out, c, cap);
}

int rnet_proto_encode_obs_catchup(rnet_u8 *out, size_t cap, rnet_u32 magic, rnet_u32 session_id,
                                  rnet_u8 local_slot, rnet_u16 input_epoch, rnet_u8 flags,
                                  rnet_u32 host_xfer_done, rnet_u16 commit0_mask,
                                  const rnet_u32 *need, rnet_u8 need_count)
{
    rnet_u8 *c = out;
    rnet_u8 i;
    if (need_count > RNET_MAX_SLOTS || (need_count > 0 && need == NULL) ||
        cap < (size_t)(10 + 10 + 4u * need_count + 1 + 4))
    {
        return -1;
    }
    write_u32(&c, magic);
    write_u16(&c, RNET_PKT_OBS_CATCHUP);
    write_u32(&c, session_id);
    *c++ = local_slot;
    *c++ = flags;
    write_u16(&c, input_epoch);
    write_u32(&c, host_xfer_done);
    *c++ = (rnet_u8)(commit0_mask & 0xFFu);
    *c++ = need_count;
    for (i = 0; i < need_count; ++i)
    {
        write_u32(&c, need[i]);
    }
    /* Wire version 5: seats 8..15 of the commit-0 mask. */
    *c++ = (rnet_u8)((commit0_mask >> 8) & 0xFFu);
    return finish_packet(out, c, cap);
}

int rnet_proto_encode_obs_refuse(rnet_u8 *out, size_t cap, rnet_u32 magic, rnet_u32 session_id,
                                 rnet_u8 local_slot, rnet_u8 target_slot, rnet_u8 reason,
                                 rnet_u32 tick, rnet_u32 oldest)
{
    rnet_u8 *c = out;
    if (cap < 26)
    {
        return -1;
    }
    write_u32(&c, magic);
    write_u16(&c, RNET_PKT_OBS_REFUSE);
    write_u32(&c, session_id);
    *c++ = local_slot;
    *c++ = target_slot;
    *c++ = reason;
    *c++ = 0;
    write_u32(&c, tick);
    write_u32(&c, oldest);
    return finish_packet(out, c, cap);
}

int rnet_proto_encode_occ_event(rnet_u8 *out, size_t cap, rnet_u32 magic, rnet_u32 session_id,
                                rnet_u8 local_slot, const RNetOccWire *ev, rnet_u8 count)
{
    rnet_u8 *c = out;
    rnet_u8 i;
    if (count > RNET_OCC_MAX || (count > 0 && ev == NULL) || cap < (size_t)(10 + 2 + 8u * count + 4))
    {
        return -1;
    }
    write_u32(&c, magic);
    write_u16(&c, RNET_PKT_OCC_EVENT);
    write_u32(&c, session_id);
    *c++ = local_slot;
    *c++ = count;
    for (i = 0; i < count; ++i)
    {
        write_u32(&c, ev[i].wire);
        *c++ = ev[i].slot;
        *c++ = ev[i].present ? 1u : 0u;
        write_u16(&c, ev[i].gen);
    }
    return finish_packet(out, c, cap);
}

int rnet_proto_encode_auth_seal(rnet_u8 *out, size_t cap, rnet_u32 magic, rnet_u32 session_id,
                                rnet_u8 local_slot, rnet_u32 auth_sim, rnet_u32 through, rnet_u32 from,
                                const rnet_s8 *lead, rnet_u8 sub_count, const rnet_u32 *sub_tick,
                                const rnet_u8 *sub_slot, const RNetRbWireFrame *sub_row)
{
    rnet_u8 *c = out;
    rnet_u8 i;
    if (sub_count > RNET_AUTH_SUB_MAX || (sub_count > 0 && (!sub_tick || !sub_slot || !sub_row)) ||
        cap < (size_t)(10 + 2 + 12 + RNET_AUTH_SEATS + 1 + (4 + 1 + RNET_RB_SEAL_ROWS_WIRE_FRAME_BYTES) * sub_count + 4))
    {
        return -1;
    }
    write_u32(&c, magic);
    write_u16(&c, RNET_PKT_AUTH_SEAL);
    write_u32(&c, session_id);
    *c++ = local_slot;
    *c++ = 0;
    write_u32(&c, auth_sim);
    write_u32(&c, through);
    write_u32(&c, from);
    for (i = 0; i < RNET_AUTH_SEATS; ++i)
        *c++ = lead ? (rnet_u8)lead[i] : 0u;
    *c++ = sub_count;
    for (i = 0; i < sub_count; ++i)
    {
        write_u32(&c, sub_tick[i]);
        *c++ = sub_slot[i];
        write_rb_frame(&c, &sub_row[i]);
    }
    return finish_packet(out, c, cap);
}

int rnet_proto_encode_auth_ack(rnet_u8 *out, size_t cap, rnet_u32 magic, rnet_u32 session_id,
                               rnet_u8 local_slot, rnet_u32 held, rnet_u32 dtick, rnet_u32 digest)
{
    rnet_u8 *c = out;
    if (cap < 10 + 2 + 12 + 4)
    {
        return -1;
    }
    write_u32(&c, magic);
    write_u16(&c, RNET_PKT_AUTH_ACK);
    write_u32(&c, session_id);
    *c++ = local_slot;
    *c++ = 0;
    write_u32(&c, held);
    write_u32(&c, dtick);
    write_u32(&c, digest);
    return finish_packet(out, c, cap);
}

rnet_u32 rnet_proto_crc32(const rnet_u8 *data, size_t len)
{
    static rnet_u32 table[256];
    static int ready;
    rnet_u32 crc = 0xffffffffu;
    size_t i;
    if (!ready)
    {
        rnet_u32 n, k;
        for (n = 0; n < 256u; ++n)
        {
            rnet_u32 c = n;
            for (k = 0; k < 8u; ++k)
                c = (c & 1u) ? (0xedb88320u ^ (c >> 1)) : (c >> 1);
            table[n] = c;
        }
        ready = 1; /* benign race: every thread computes the same table */
    }
    for (i = 0; i < len; ++i)
        crc = table[(crc ^ data[i]) & 0xffu] ^ (crc >> 8);
    return crc ^ 0xffffffffu;
}

int rnet_proto_encode_repair_begin(rnet_u8 *out, size_t cap, rnet_u32 magic, rnet_u32 session_id,
                                   rnet_u8 local_slot, rnet_u8 target, rnet_u32 id, rnet_u32 total,
                                   rnet_u32 crc, rnet_u32 tick, rnet_u32 tag)
{
    rnet_u8 *c = out;
    if (cap < 10 + 2 + 20 + 4)
        return -1;
    write_u32(&c, magic);
    write_u16(&c, RNET_PKT_REPAIR_BEGIN);
    write_u32(&c, session_id);
    *c++ = local_slot;
    *c++ = target;
    write_u32(&c, id);
    write_u32(&c, total);
    write_u32(&c, crc);
    write_u32(&c, tick);
    write_u32(&c, tag);
    return finish_packet(out, c, cap);
}

int rnet_proto_encode_repair_chunk(rnet_u8 *out, size_t cap, rnet_u32 magic, rnet_u32 session_id,
                                   rnet_u8 local_slot, rnet_u8 target, rnet_u32 id, rnet_u32 offset,
                                   const rnet_u8 *data, rnet_u16 size)
{
    rnet_u8 *c = out;
    if (data == NULL || size == 0 || size > RNET_STATE_CHUNK_MAX || cap < 10u + 2u + 10u + 2u + size + 4u)
        return -1;
    write_u32(&c, magic);
    write_u16(&c, RNET_PKT_REPAIR_CHUNK);
    write_u32(&c, session_id);
    *c++ = local_slot;
    *c++ = target;
    write_u32(&c, id);
    write_u32(&c, offset);
    write_u16(&c, size);
    memcpy(c, data, size);
    c += size;
    return finish_packet(out, c, cap);
}

int rnet_proto_encode_repair_ack(rnet_u8 *out, size_t cap, rnet_u32 magic, rnet_u32 session_id,
                                 rnet_u8 local_slot, rnet_u8 target, rnet_u32 id, rnet_u32 watermark,
                                 rnet_u32 holes)
{
    rnet_u8 *c = out;
    if (cap < 10 + 2 + 12 + 4)
        return -1;
    write_u32(&c, magic);
    write_u16(&c, RNET_PKT_REPAIR_ACK);
    write_u32(&c, session_id);
    *c++ = local_slot;
    *c++ = target;
    write_u32(&c, id);
    write_u32(&c, watermark);
    write_u32(&c, holes);
    return finish_packet(out, c, cap);
}

int rnet_proto_encode_occ_ack(rnet_u8 *out, size_t cap, rnet_u32 magic, rnet_u32 session_id,
                              rnet_u8 local_slot, rnet_u16 gen)
{
    rnet_u8 *c = out;
    if (cap < 18)
    {
        return -1;
    }
    write_u32(&c, magic);
    write_u16(&c, RNET_PKT_OCC_ACK);
    write_u32(&c, session_id);
    *c++ = local_slot;
    *c++ = 0;
    write_u16(&c, gen);
    return finish_packet(out, c, cap);
}

int rnet_proto_encode_seat_claim(rnet_u8 *out, size_t cap, rnet_u32 magic, rnet_u32 session_id,
                                 rnet_u8 local_slot, rnet_u8 want_slot, rnet_u32 sim_tick)
{
    rnet_u8 *c = out;
    if (cap < 24)
    {
        return -1;
    }
    write_u32(&c, magic);
    write_u16(&c, RNET_PKT_SEAT_CLAIM);
    write_u32(&c, session_id);
    *c++ = local_slot;
    *c++ = want_slot;
    write_u32(&c, sim_tick);
    return finish_packet(out, c, cap);
}

int rnet_proto_encode_seat_grant(rnet_u8 *out, size_t cap, rnet_u32 magic, rnet_u32 session_id,
                                 rnet_u8 local_slot, rnet_u8 target_wire, rnet_u8 slot,
                                 rnet_u8 reason, rnet_u32 wire, rnet_u16 gen, rnet_u8 delay)
{
    rnet_u8 *c = out;
    if (cap < 30)
    {
        return -1;
    }
    write_u32(&c, magic);
    write_u16(&c, RNET_PKT_SEAT_GRANT);
    write_u32(&c, session_id);
    *c++ = local_slot;
    *c++ = target_wire;
    *c++ = slot;
    *c++ = reason;
    write_u32(&c, wire);
    write_u16(&c, gen);
    *c++ = delay;
    return finish_packet(out, c, cap);
}

int rnet_proto_decode(const rnet_u8 *data, size_t len, rnet_u32 expect_magic, RNetDecodedPacket *out)
{
    const rnet_u8 *c;
    const rnet_u8 *end;
    rnet_u32 magic;
    rnet_u32 csum;
    rnet_u32 expect;
    int i;

    if ((data == NULL) || (out == NULL) || (len < 10))
    {
        return -1;
    }
    memset(out, 0, sizeof(*out));
    end = data + len;
    c = data;
    magic = read_u32(&c);
    if (magic != expect_magic)
    {
        return -1;
    }
    out->type = read_u16(&c);
    out->session_id = read_u32(&c);

    /* Verify trailing checksum. */
    if (len < 4)
    {
        return -1;
    }
    {
        const rnet_u8 *tail = data + len - 4;
        expect = (rnet_u32)tail[0] | ((rnet_u32)tail[1] << 8) | ((rnet_u32)tail[2] << 16) | ((rnet_u32)tail[3] << 24);
        csum = rnet_proto_checksum(data, len - 4);
        if (csum != expect)
        {
            return -1;
        }
        end = tail;
    }

    switch (out->type)
    {
    case RNET_PKT_HELLO:
        if ((size_t)(end - c) < 4)
        {
            return -1;
        }
        out->local_slot = *c++;
        out->slot_count = *c++;
        out->delay = *c++;
        out->wire_version = *c++;
        break;
    case RNET_PKT_READY:
        if ((size_t)(end - c) < 4)
        {
            return -1;
        }
        out->local_slot = *c++;
        c += 3;
        break;
    case RNET_PKT_START:
        if ((size_t)(end - c) < 4)
        {
            return -1;
        }
        out->start_tick = read_u32(&c);
        break;
    case RNET_PKT_INPUT_FWD:
    {
        /* Validate every block now, so the session can walk them blindly. */
        const rnet_u8 *b0;
        int nb, b;
        if ((size_t)(end - c) < 4)
            return -1;
        out->local_slot = *c++;
        out->input_epoch = read_u16(&c);
        nb = *c++;
        if (nb < 1)
            return -1;
        b0 = c;
        for (b = 0; b < nb; ++b)
        {
            rnet_u8 seat, n, sz;
            if ((size_t)(end - c) < 7)
                return -1;
            seat = c[0];
            n = c[1];
            sz = c[2];
            c += 7;
            if (seat >= RNET_MAX_SLOTS || n < 1 || sz > RNET_INPUT_MAX || (size_t)(end - c) < (size_t)n * sz)
                return -1;
            c += (size_t)n * sz;
            out->fwd_rows = (rnet_u16)(out->fwd_rows + n);
        }
        if (c != end || (size_t)(c - b0) > sizeof(out->fwd_blocks))
            return -1;
        out->fwd_block_count = (rnet_u8)nb;
        out->fwd_len = (rnet_u16)(c - b0);
        memcpy(out->fwd_blocks, b0, out->fwd_len);
        break;
    }
    case RNET_PKT_INPUT:
        if ((size_t)(end - c) < 8)
        {
            return -1;
        }
        out->local_slot = *c++;
        out->frame_count = (int)(*c++);
        out->input_epoch = (rnet_u16)(*c++);
        out->input_epoch |= (rnet_u16)((rnet_u16)(*c++) << 8);
        out->ack_tick = read_u32(&c);
        if (out->frame_count < 1 || out->frame_count > RNET_MAX_BUNDLE)
        {
            return -1;
        }
        for (i = 0; i < out->frame_count; ++i)
        {
            rnet_u16 sz;
            if ((size_t)(end - c) < 6)
            {
                return -1;
            }
            out->frames[i].tick = read_u32(&c);
            sz = read_u16(&c);
            if (sz > RNET_INPUT_MAX || (size_t)(end - c) < sz)
            {
                return -1;
            }
            out->frames[i].size = sz;
            if (sz > 0)
            {
                memcpy(out->frames[i].bytes, c, sz);
                c += sz;
            }
        }
        if (c != end)
        {
            out->ack_count = *c++;
            if (out->ack_count < 3 || out->ack_count > RNET_MAX_SLOTS ||
                (size_t)(end - c) != 4u * out->ack_count)
                return -1;
            for (i = 0; i < out->ack_count; ++i)
                out->acks[i] = read_u32(&c);
        }
        break;
    case RNET_PKT_DELAY_SYNC:
        if ((size_t)(end - c) < 8)
        {
            return -1;
        }
        out->new_delay = *c++;
        c += 3;
        out->effective_tick = read_u32(&c);
        break;
    case RNET_PKT_INPUT_CONFIRM:
        if ((size_t)(end - c) < 12)
        {
            return -1;
        }
        out->local_slot = *c++;
        out->input_epoch = (rnet_u16)(*c++);
        out->input_epoch |= (rnet_u16)((rnet_u16)(*c++) << 8);
        c += 1;
        out->confirm_sim_tick = read_u32(&c);
        out->confirm_hash = read_u32(&c);
        break;
    case RNET_PKT_BYE:
        if ((size_t)(end - c) < 4)
        {
            return -1;
        }
        out->local_slot = *c++;
        c += 3;
        break;
    case RNET_PKT_STATE_BEGIN:
        if ((size_t)(end - c) < 16)
        {
            return -1;
        }
        out->local_slot = *c++;
        out->state_op = *c++;
        out->state_slot = *c++;
        c++;
        out->state_xfer_id = read_u32(&c);
        out->state_total_size = read_u32(&c);
        out->state_payload_crc = read_u32(&c);
        break;
    case RNET_PKT_STATE_CHUNK:
        if ((size_t)(end - c) < 16)
        {
            return -1;
        }
        out->local_slot = *c++;
        c += 3;
        out->state_xfer_id = read_u32(&c);
        out->state_offset = read_u32(&c);
        out->state_chunk_size = read_u16(&c);
        (void)read_u16(&c);
        if (out->state_chunk_size == 0 || out->state_chunk_size > RNET_STATE_CHUNK_MAX ||
            (size_t)(end - c) < out->state_chunk_size)
        {
            return -1;
        }
        memcpy(out->state_chunk, c, out->state_chunk_size);
        c += out->state_chunk_size;
        break;
    case RNET_PKT_STATE_ACK:
        if ((size_t)(end - c) < 12)
        {
            return -1;
        }
        out->local_slot = *c++;
        c += 3;
        out->state_xfer_id = read_u32(&c);
        out->state_ack_bytes = read_u32(&c);
        break;
    case RNET_PKT_STATE_PROBE:
        if ((size_t)(end - c) < 12)
        {
            return -1;
        }
        out->local_slot = *c++;
        out->state_op = *c++;
        out->state_slot = *c++;
        out->state_probe_replied = *c++;
        out->state_total_size = read_u32(&c);
        out->state_payload_crc = read_u32(&c);
        if (c < end)
            out->state_probe_replied |= (rnet_u16)((rnet_u16)(*c++) << 8);
        break;
    case RNET_PKT_STATE_PROBE_REPLY:
        /* match + echoed size/crc (binds reply to one probe generation). */
        if ((size_t)(end - c) < 12)
        {
            return -1;
        }
        out->local_slot = *c++;
        out->state_op = *c++;
        out->state_slot = *c++;
        out->state_probe_match = *c++;
        out->state_total_size = read_u32(&c);
        out->state_payload_crc = read_u32(&c);
        break;
    case RNET_PKT_STATE_PROBE_DONE:
        if ((size_t)(end - c) < 12)
        {
            return -1;
        }
        out->local_slot = *c++;
        out->state_op = *c++;
        out->state_slot = *c++;
        c++;
        out->state_total_size = read_u32(&c);
        out->state_payload_crc = read_u32(&c);
        break;
    case RNET_PKT_SIO_MULTI_XFER:
        if ((size_t)(end - c) < 10)
        {
            return -1;
        }
        out->local_slot = *c++;
        out->sio_unit_id = *c++;
        out->sio_xfer_seq = read_u32(&c);
        out->sio_send = read_u16(&c);
        {
            rnet_u16 pad = read_u16(&c);
            out->sio_confirm = (rnet_u8)(pad & 0xFFu);
            out->sio_vblank = (rnet_u8)((pad >> 8) & 0xFFu);
        }
        break;
    case RNET_PKT_RB_SYNC:
        if ((size_t)(end - c) < 20)
        {
            return -1;
        }
        out->local_slot = *c++;
        out->rb_corrected_slot = *c++;
        out->rb_initiator = *c++;
        out->rb_flags = *c++;
        out->rb_epoch_id = read_u32(&c);
        out->rb_mismatch_tick = read_u32(&c);
        out->rb_load_tick = read_u32(&c);
        out->rb_target_tick = read_u32(&c);
        break;
    case RNET_PKT_RB_SEAL_ROWS:
    {
        rnet_u16 i;
        if ((size_t)(end - c) < 20)
        {
            return -1;
        }
        out->local_slot = *c++;
        out->rb_slot = *c++;
        out->rb_row_count = read_u16(&c);
        out->rb_epoch_id = read_u32(&c);
        out->rb_mismatch_tick = read_u32(&c);
        out->rb_target_tick = read_u32(&c);
        out->rb_row_begin = read_u32(&c);
        if (out->rb_row_count > RNET_RB_SEAL_ROWS_CHUNK_MAX)
        {
            return -1;
        }
        if ((size_t)(end - c) <
            ((size_t)out->rb_row_count * RNET_RB_SEAL_ROWS_WIRE_FRAME_BYTES))
        {
            return -1;
        }
        for (i = 0u; i < out->rb_row_count; ++i)
        {
            read_rb_frame(&c, &out->rb_rows[i]);
        }
        break;
    }
    case RNET_PKT_RB_BASELINE:
        if ((size_t)(end - c) < 26)
        {
            return -1;
        }
        out->local_slot = *c++;
        (void)*c++;
        out->rb_epoch_id = read_u32(&c);
        out->rb_load_tick = read_u32(&c);
        out->rb_digest_master = read_u32(&c);
        out->rb_digest_a = read_u32(&c);
        out->rb_digest_b = read_u32(&c);
        out->rb_digest_c = read_u32(&c);
        break;
    case RNET_PKT_RB_POST:
        if ((size_t)(end - c) < 18)
        {
            return -1;
        }
        out->local_slot = *c++;
        out->rb_match = *c++;
        out->rb_epoch_id = read_u32(&c);
        out->rb_target_tick = read_u32(&c);
        out->rb_digest_master = read_u32(&c);
        out->rb_input_digest = read_u32(&c);
        break;
    case RNET_PKT_RB_FRAME_COMMIT:
        if ((size_t)(end - c) < 10)
        {
            return -1;
        }
        out->local_slot = *c++;
        (void)*c++;
        out->rb_through_tick = read_u32(&c);
        out->rb_state_hash = read_u32(&c);
        break;
    case RNET_PKT_MODSET:
    case RNET_PKT_MODSET_ACK:
    {
        rnet_u16 n;
        char *dst;
        size_t dst_cap;
        if ((size_t)(end - c) < 4)
        {
            return -1;
        }
        out->local_slot = *c++;
        out->modset_status = *c++;
        n = read_u16(&c);
        dst = (out->type == RNET_PKT_MODSET) ? out->modset_text
                                             : out->modset_reason;
        dst_cap = (out->type == RNET_PKT_MODSET) ? RNET_MODSET_TEXT_MAX
                                                 : RNET_MODSET_REASON_MAX;
        /* A body longer than the field is a malformed or hostile packet, not
         * something to truncate into: a truncated set compares equal to any
         * set sharing its prefix. */
        if (((size_t)n >= dst_cap) || ((size_t)(end - c) < (size_t)n))
        {
            return -1;
        }
        if (n > 0u)
        {
            memcpy(dst, c, (size_t)n);
            c += n;
        }
        dst[n] = '\0';
        out->modset_len = n;
        break;
    }
    case RNET_PKT_RB_RESOLVED:
        if ((size_t)(end - c) < 6)
        {
            return -1;
        }
        out->local_slot = *c++;
        (void)*c++;
        out->rb_resolved_through = read_u32(&c);
        break;
    case RNET_PKT_OBS_CATCHUP:
        if ((size_t)(end - c) < 10)
        {
            return -1;
        }
        out->local_slot = *c++;
        out->obs_flags = *c++;
        out->input_epoch = read_u16(&c);
        out->obs_host_xfer_done = read_u32(&c);
        out->obs_commit0_mask = *c++;
        out->ack_count = *c++;
        if (out->ack_count > RNET_MAX_SLOTS || (size_t)(end - c) != 4u * out->ack_count + 1u)
        {
            return -1;
        }
        for (i = 0; i < out->ack_count; ++i)
        {
            out->acks[i] = read_u32(&c);
        }
        out->obs_commit0_mask |= (rnet_u16)((rnet_u16)(*c++) << 8);
        break;
    case RNET_PKT_OBS_REFUSE:
        if ((size_t)(end - c) < 12)
        {
            return -1;
        }
        out->local_slot = *c++;
        out->obs_target_slot = *c++;
        out->obs_reason = *c++;
        (void)*c++;
        out->obs_tick = read_u32(&c);
        out->obs_oldest = read_u32(&c);
        break;
    case RNET_PKT_OCC_EVENT:
        if ((size_t)(end - c) < 2)
        {
            return -1;
        }
        out->local_slot = *c++;
        out->occ_count = *c++;
        if (out->occ_count > RNET_OCC_MAX || (size_t)(end - c) != 8u * out->occ_count)
        {
            return -1;
        }
        for (i = 0; i < out->occ_count; ++i)
        {
            out->occ[i].wire = read_u32(&c);
            out->occ[i].slot = *c++;
            out->occ[i].present = *c++ ? 1u : 0u;
            out->occ[i].gen = read_u16(&c);
        }
        break;
    case RNET_PKT_AUTH_SEAL:
        if ((size_t)(end - c) < 2 + 12 + RNET_AUTH_SEATS + 1)
        {
            return -1;
        }
        out->local_slot = *c++;
        (void)*c++;
        out->auth_sim = read_u32(&c);
        out->auth_through = read_u32(&c);
        out->auth_from = read_u32(&c);
        for (i = 0; i < RNET_AUTH_SEATS; ++i)
            out->auth_lead[i] = (rnet_s8)*c++;
        out->auth_sub_count = *c++;
        if (out->auth_sub_count > RNET_AUTH_SUB_MAX ||
            (size_t)(end - c) != (4u + 1u + RNET_RB_SEAL_ROWS_WIRE_FRAME_BYTES) * out->auth_sub_count)
        {
            return -1;
        }
        for (i = 0; i < out->auth_sub_count; ++i)
        {
            out->auth_sub_tick[i] = read_u32(&c);
            out->auth_sub_slot[i] = *c++;
            read_rb_frame(&c, &out->auth_sub_row[i]);
        }
        break;
    case RNET_PKT_AUTH_ACK:
        if ((size_t)(end - c) != 14)
        {
            return -1;
        }
        out->local_slot = *c++;
        (void)*c++;
        out->auth_through = read_u32(&c);
        out->auth_dtick = read_u32(&c);
        out->auth_digest = read_u32(&c);
        break;
    case RNET_PKT_REPAIR_BEGIN:
        if ((size_t)(end - c) != 22)
            return -1;
        out->local_slot = *c++;
        out->rep_target = *c++;
        out->rep_id = read_u32(&c);
        out->rep_total = read_u32(&c);
        out->rep_crc = read_u32(&c);
        out->rep_tick = read_u32(&c);
        out->rep_tag = read_u32(&c);
        break;
    case RNET_PKT_REPAIR_CHUNK:
        if ((size_t)(end - c) < 12)
            return -1;
        out->local_slot = *c++;
        out->rep_target = *c++;
        out->rep_id = read_u32(&c);
        out->rep_offset = read_u32(&c);
        out->rep_size = read_u16(&c);
        if (out->rep_size == 0 || out->rep_size > RNET_STATE_CHUNK_MAX ||
            (size_t)(end - c) != out->rep_size)
            return -1;
        memcpy(out->state_chunk, c, out->rep_size);
        c += out->rep_size;
        break;
    case RNET_PKT_REPAIR_ACK:
        if ((size_t)(end - c) != 14)
            return -1;
        out->local_slot = *c++;
        out->rep_target = *c++;
        out->rep_id = read_u32(&c);
        out->rep_offset = read_u32(&c);
        out->rep_holes = read_u32(&c);
        break;
    case RNET_PKT_OCC_ACK:
        if ((size_t)(end - c) != 4)
        {
            return -1;
        }
        out->local_slot = *c++;
        (void)*c++;
        out->occ_ack_gen = read_u16(&c);
        break;
    case RNET_PKT_SEAT_CLAIM:
        if ((size_t)(end - c) != 6)
        {
            return -1;
        }
        out->local_slot = *c++;
        out->claim_want_slot = *c++;
        out->obs_tick = read_u32(&c);
        break;
    case RNET_PKT_SEAT_GRANT:
        if ((size_t)(end - c) != 11)
        {
            return -1;
        }
        out->local_slot = *c++;
        out->obs_target_slot = *c++;
        out->grant_slot = *c++;
        out->obs_reason = *c++;
        out->grant_wire = read_u32(&c);
        out->occ_ack_gen = read_u16(&c);
        out->new_delay = *c++;
        break;
    default:
        return -1;
    }
    if (rnet_proto_is_rb_control(out->type)) {
        /* Legacy packets are generation zero. A post-load session rejects them. */
        if (end - c == 2) out->input_epoch = read_u16(&c);
        else if (end != c) return -1;
    }
    return 0;
}
