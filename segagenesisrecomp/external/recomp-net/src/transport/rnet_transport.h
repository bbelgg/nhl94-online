#ifndef RNET_TRANSPORT_INTERNAL_H
#define RNET_TRANSPORT_INTERNAL_H

#include "recomp_net/config.h"
#include "recomp_net/transport.h"
#include "recomp_net/types.h"
#include "platform/rnet_platform.h"
#include "rnet_netsim.h"

#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct RNetTransport RNetTransport;

struct RNetTransport
{
    RNetTransportMode mode;
    rnet_socket sock;
    struct sockaddr_in peer;
    struct sockaddr_in pending_peer;
    int peer_known;
    int pending_peer_known;
    int accept_first_peer;
    /* Host-as-relay: fan-out to every learned seat (slot 0 only). */
    int hub_mode;
    int hub_slot_known[RNET_HUB_MAX_PEERS];
    struct sockaddr_in hub_slot_addr[RNET_HUB_MAX_PEERS];
    /* ICE callbacks filled by ice module when mode == ICE. */
    int (*ice_send)(void *ice_ctx, const rnet_u8 *buf, size_t len);
    int (*ice_recv)(void *ice_ctx, rnet_u8 *buf, size_t cap, size_t *out_len);
    void *ice_ctx;
    /* Optional (external carriers, e.g. browser DataChannels): bytes accepted
     * by ice_send for one context but not yet on the wire. NULL = unknown. */
    size_t (*ice_backlog)(void *ice_ctx);
    /* RNET_TRANSPORT_ICE_HUB: one agent per guest seat. ice_send/ice_recv are
     * shared; the per-seat context is hub_ice_ctx[slot] (NULL = no agent). */
    void *hub_ice_ctx[RNET_HUB_MAX_PEERS]; /* by wire slot: seats and spectators */
    int hub_rr; /* round-robin recv cursor */
    /* Test-only link simulator; NULL unless RNET_SIM_LATENCY_MS is set.
     * Probed once on first receive rather than at init, because init runs
     * before the process has finished reading its own configuration. */
    RNetNetSim *netsim;
    int netsim_probed;
    /* RNET_TRANSPORT_WSRELAY: the link; hub_mode marks the host's end. */
    struct RNetRelay *relay;
    /* Input forwarding (RNetConfig.input_forward): the hub delivers a guest's
     * INPUT to its own process only; the authority forwards the rows. */
    int hub_input_host_only;
};

void rnet_transport_init(RNetTransport *t);
void rnet_transport_shutdown(RNetTransport *t);
int rnet_transport_start_lan(RNetTransport *t, const char *bind_hostport, const char *peer_hostport);
/* ICE hub: per-seat agent contexts (non-NULL = seat has an agent), shared
 * send/recv callbacks. Source seat == agent index. */
int rnet_transport_start_ice_hub(RNetTransport *t,
                                 int (*send_fn)(void *, const rnet_u8 *, size_t),
                                 int (*recv_fn)(void *, rnet_u8 *, size_t, size_t *),
                                 void *const ctx[RNET_HUB_MAX_PEERS]);
/* External carrier (no libjuice): the same hub, plus an optional per-context
 * backlog query that rnet_transport_tx_backlog reports (largest over the
 * contexts). `backlog` may be NULL. */
int rnet_transport_start_ext_hub(RNetTransport *t,
                                 int (*send_fn)(void *, const rnet_u8 *, size_t),
                                 int (*recv_fn)(void *, rnet_u8 *, size_t, size_t *),
                                 size_t (*backlog)(void *),
                                 void *const ctx[RNET_HUB_MAX_PEERS]);
/* External carrier, guest side: one send/recv pair on one context. */
int rnet_transport_start_ext_peer(RNetTransport *t,
                                  int (*send_fn)(void *, const rnet_u8 *, size_t),
                                  int (*recv_fn)(void *, rnet_u8 *, size_t, size_t *),
                                  size_t (*backlog)(void *), void *ctx);
/* Bind-only LAN hub for host-as-relay (multi-seat fan-out). */
int rnet_transport_start_lan_hub(RNetTransport *t, const char *bind_hostport);
/* Join in progress (host side): move a hub identity (`from` -> `to`: a
 * spectator's index becomes the seat it was granted), and add an agent for a
 * peer that connected after the hub started. */
int rnet_transport_hub_rebind(RNetTransport *t, int from, int to);
int rnet_transport_hub_add_ctx(RNetTransport *t, int slot, void *ctx);
/* Relay link (recomp_net/relay.h). The relay fans out, so the host's end
 * relays nothing itself; it still checks who a guest's datagram speaks for. */
int rnet_transport_start_wsrelay(RNetTransport *t, const char *url, int is_host);
int rnet_transport_send(RNetTransport *t, const rnet_u8 *buf, size_t len);
/* Bytes accepted by send but still waiting for the wire (relay, or an
 * external carrier with a backlog hook; 0 for datagram modes, whose
 * kernel/ICE queues are not ours to see). */
size_t rnet_transport_tx_backlog(const RNetTransport *t);
/* Returns bytes read, 0 if would-block/empty, -1 on hard error. */
int rnet_transport_recv(RNetTransport *t, rnet_u8 *buf, size_t cap);
/* Accept the source of the most recently received LAN datagram. */
void rnet_transport_accept_pending_peer(RNetTransport *t);
/* Hub: stop copying guests' INPUT to the other guests (input forwarding). */
void rnet_transport_set_input_host_only(RNetTransport *t, int on);
/* Call fn(arg) whenever a datagram arrives, between the host's frames (the
 * browser relay link: its socket callback). 0 set, -1 this link has no such
 * event (it is polled: native sockets, ICE). fn NULL clears it. */
int rnet_transport_set_rx_notify(RNetTransport *t, void (*fn)(void *), void *arg);

#ifdef __cplusplus
}
#endif

#endif /* RNET_TRANSPORT_INTERNAL_H */
