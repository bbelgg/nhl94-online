#ifndef RECOMP_NET_DC_H
#define RECOMP_NET_DC_H

/*
 * Browser WebRTC DataChannel links (W2: direct connections between browsers).
 *
 * The page negotiates the channels and hands the OPEN ones to the module
 * before it starts, in globalThis.nhl94Boot.direct.channels = { "<wire slot>":
 * RTCDataChannel, ... }: the host gets one entry per guest wire slot, a guest
 * exactly one, "0" (the host). Each channel message is exactly one raw
 * recomp-net datagram (<= RNET_MAX_PACKET bytes, no source byte: the channel
 * names the slot). String messages are ignored.
 *
 * rnet_dc_send / rnet_dc_recv / rnet_dc_backlog have the shapes
 * rnet_session_start_ext_hub / _ext_peer take, with rnet_dc_link(slot) as the
 * per-slot context. A channel that closes is silence: sends are shed, recv
 * finds nothing, and the session's own drop rule decides what that means.
 *
 * Emscripten builds only (rn/src/relay/rnet_dc.js is the JS half; link it with
 * --js-library). Everywhere else every call fails: rnet_dc_open returns -1.
 * Single-threaded: call from the thread that runs the page's JS (the browser
 * build has no pthreads).
 */

#include "recomp_net/types.h"

#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Receive-queue cap per channel, bytes (each datagram counts 2 + its length,
 * like the relay's queue); more arriving than that is dropped. */
#define RNET_DC_RX_CAP (256u * 1024u)
/* Send is shed (datagram semantics) while a channel's bufferedAmount is above
 * this: a stalled link would otherwise queue without bound in the browser. */
#define RNET_DC_TX_CAP (512u * 1024u)

/* Attach to every channel in globalThis.nhl94Boot.direct.channels (sets
 * binaryType = "arraybuffer", starts queueing messages). Writes the wire slots
 * found, ascending, to slots[0..cap) and returns how many (0 = none usable),
 * or -1 when this build has no DataChannels or the page handed none over.
 * Calling it again re-attaches fresh state. */
int rnet_dc_open(int *slots, int cap);
/* Context for one wire slot after rnet_dc_open; NULL if that slot has no
 * channel. Valid until rnet_dc_close. */
void *rnet_dc_link(int slot);
/* 1 open, 0 not yet open / unknown, -1 closed (or errored). */
int rnet_dc_state(int slot);
/* One datagram out. >= 0 on success or when shed/lost (closed, buffer above
 * RNET_DC_TX_CAP): datagram semantics; -1 only for a bad argument. */
int rnet_dc_send(void *link, const rnet_u8 *buf, size_t len);
/* One datagram in: 0 and *out_len set when one was read; non-zero when none
 * is waiting (also for a closed channel). A datagram longer than cap is
 * dropped. */
int rnet_dc_recv(void *link, rnet_u8 *buf, size_t cap, size_t *out_len);
/* The channel's bufferedAmount (0 when closed). */
size_t rnet_dc_backlog(void *link);
/* Drop the JS-side handlers and queues (does not close the channels: the
 * page owns them). */
void rnet_dc_close(void);

#ifdef __cplusplus
}
#endif

#endif /* RECOMP_NET_DC_H */
