#ifndef RECOMP_NET_RELAY_H
#define RECOMP_NET_RELAY_H

/*
 * Relay link: one WebSocket per player to a relay on a server, carrying the
 * match's datagrams. It exists for browsers, which have no UDP and should not
 * need NAT traversal to reach a host that is itself a browser tab; desktop
 * builds can use it too (plain ws://), which is how browsers and desktops
 * share a room.
 *
 * Wire (binary WebSocket messages, one datagram each):
 *   client -> relay : <datagram>
 *   relay -> client : <src slot u8><datagram>
 * The relay knows each connection's wire slot (from its ticket) and fans out
 * like the host hub does: the host's datagrams go to every other member; a
 * guest's go to the host and, unless host-only (AUTH_ACK), to the other
 * guests. It applies the hub's admission check (checksum, the seat a body
 * names, host-only types) before relaying anything. Text messages are relay
 * notices (JSON) and are ignored here.
 *
 * URL: ws://host:port/path?... natively (no TLS: use a plain port or a local
 * tunnel); in a browser build ws:// or wss:// (the browser's own WebSocket).
 * Nothing blocks: rnet_relay_pump moves bytes, the rest only touches buffers.
 */

#include "recomp_net/types.h"

#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct RNetRelay RNetRelay;

typedef enum RNetRelayState
{
    RNET_RELAY_CONNECTING = 0,
    RNET_RELAY_OPEN = 1,
    RNET_RELAY_CLOSED = -1
} RNetRelayState;

RNetRelay *rnet_relay_open(const char *url);
void rnet_relay_close(RNetRelay *r);
RNetRelayState rnet_relay_state(const RNetRelay *r);
/* A short reason once CLOSED ("" before). */
const char *rnet_relay_error(const RNetRelay *r);
/* Move bytes both ways. Cheap when idle; call every frame and before recv. */
void rnet_relay_pump(RNetRelay *r);
/* Browser only: call fn(arg) after each datagram is queued (from the
 * WebSocket's message event, i.e. between the host's frames), so a host can
 * act on it without waiting for its next frame. 0 set; -1 natively, where the
 * link is polled. fn NULL clears it. */
int rnet_relay_set_rx_notify(RNetRelay *r, void (*fn)(void *), void *arg);
/* Queue one datagram. 0 queued, -1 dropped (not open or send buffer full:
 * datagram semantics, the protocol above resends what matters). */
int rnet_relay_send(RNetRelay *r, const void *buf, size_t len);
/* One datagram: its length (> 0), 0 when none is waiting, -1 once closed and
 * drained. *src_slot is the sender's wire slot. */
int rnet_relay_recv(RNetRelay *r, int *src_slot, void *buf, size_t cap);
/* Bytes queued for the wire but not yet sent (the browser's bufferedAmount,
 * or our own TX buffer natively). A growing backlog means we are sending
 * faster than the uplink carries: optional traffic should back off. */
size_t rnet_relay_backlog(const RNetRelay *r);
/* Counters for summaries. */
void rnet_relay_stats(const RNetRelay *r, rnet_u64 *sent, rnet_u64 *recvd, rnet_u64 *dropped);

#ifdef __cplusplus
}
#endif

#endif /* RECOMP_NET_RELAY_H */
