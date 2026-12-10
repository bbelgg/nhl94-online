#ifndef RECOMP_NET_SESSION_H
#define RECOMP_NET_SESSION_H

#include "recomp_net/config.h"
#include "recomp_net/ice.h"
#include "recomp_net/input.h"
#include "recomp_net/rollback.h"
#include "recomp_net/types.h"

#ifdef __cplusplus
extern "C" {
#endif

typedef struct RNetSession RNetSession;

typedef struct RNetHostVTable
{
    /* Fill local pad sample for the given sim tick (called during try_admit). */
    void (*sample_local)(rnet_u32 tick, RNetInputSample *out, void *ctx);
    /* Publish resolved inputs for all slots after admission succeeds. */
    void (*publish)(rnet_u32 tick, const RNetInputSample *by_slot, int slots, void *ctx);
    /* Optional wall/monotonic clock; NULL uses platform monotonic ms. */
    rnet_u64 (*now_ms)(void *ctx);
    /* Emit ICE signaling toward the host lobby (may be NULL for LAN-only). */
    void (*on_signal)(const RNetSignal *msg, void *ctx);
    void *ctx;
} RNetHostVTable;

RNetSession *rnet_session_create(const RNetConfig *cfg, const RNetHostVTable *host);
void rnet_session_destroy(RNetSession *s);

/* Start raw UDP peer session. bind/peer are "host:port" or ":port" / "ip:port".
 * peer may be NULL/empty for host-style LAN: the first valid session packet
 * selects the peer endpoint. */
int rnet_session_start_lan(RNetSession *s, const char *bind_hostport, const char *peer_hostport);

/*
 * Host-as-relay: bind UDP and fan-out delay-sync datagrams to every learned
 * guest seat. Transport role is independent of sim local_slot (lobby owner
 * hubs; guests dial host_endpoint). Use when slot_count >= 3 and the lobby
 * server input relay is not enabled.
 */
int rnet_session_start_lan_hub(RNetSession *s, const char *bind_hostport);

/*
 * Start ICE-backed session (requires RNET_ENABLE_ICE). After create, host must
 * exchange signals via on_signal / rnet_session_push_signal until COMPLETED.
 */
/* One WebSocket to a relay (recomp_net/relay.h): ws:// natively, ws:// or
 * wss:// in a browser build. is_host: this end is the room's hub (seat 0). */
int rnet_session_start_wsrelay(RNetSession *s, const char *url, int is_host);
int rnet_session_start_ice(RNetSession *s, const RNetIceConfig *ice);

/*
 * External datagram carrier (no libjuice, not behind RNET_ENABLE_ICE): the
 * browser's WebRTC DataChannels (recomp_net/dc.h). The links are already open,
 * so the session goes straight to LINKING, as rnet_session_start_wsrelay does.
 * One datagram per send call / recv call, at most RNET_MAX_PACKET bytes; no
 * source byte (the context identifies the peer).
 *   send(ctx, buf, len): >= 0 on success or a shed datagram, -1 on error.
 *   recv(ctx, buf, cap, &out_len): 0 and *out_len set when one was read,
 *     non-zero when nothing is waiting.
 *   backlog(ctx) (optional, may be NULL): bytes accepted by send but not yet
 *     on the wire. It feeds rnet_session_link_congested and the catch-up gate;
 *     on the host the largest over all contexts is reported.
 * Host (rnet_session_start_ext_hub): ctx[i] (i = 1..RNET_HUB_MAX_PEERS-1,
 * non-NULL = that wire slot has a link; ctx[0] is ignored) -- the ICE hub
 * rules apply (per-guest copies, seat checks, guest-to-guest forwarding).
 * Guest (rnet_session_start_ext_peer): the one link to the host.
 * Returns 0 / -1 (a hub needs at least one context).
 */
int rnet_session_start_ext_hub(RNetSession *s,
                               int (*send_fn)(void *, const rnet_u8 *, size_t),
                               int (*recv_fn)(void *, rnet_u8 *, size_t, size_t *),
                               size_t (*backlog)(void *),
                               void *const ctx[RNET_HUB_MAX_PEERS]);
int rnet_session_start_ext_peer(RNetSession *s,
                                int (*send_fn)(void *, const rnet_u8 *, size_t),
                                int (*recv_fn)(void *, rnet_u8 *, size_t, size_t *),
                                size_t (*backlog)(void *), void *ctx);

/*
 * Host-as-relay over ICE: one libjuice agent per guest seat (host answers,
 * guests offer) and the host fans each guest's datagrams out to the other
 * guests. guest_slot_mask bit i (1..RNET_MAX_SLOTS-1) = seat i gets an agent.
 * ice->bind_port is ignored (always 0); there is no TURN/force-relay fallback
 * in hub mode. on_signal delivers RNetSignal with peer_slot = the seat; feed
 * guest signals back with rnet_session_push_signal_from. Returns 0 / -1.
 */
int rnet_session_start_ice_hub(RNetSession *s, const RNetIceConfig *ice, rnet_u32 guest_slot_mask);

/*
 * Handover from the waiting room (recomp_net/host_ice.h): the agents are
 * ALREADY COMPLETED, so nothing is renegotiated. The session takes ownership
 * of every agent on success (destroying them in rnet_session_destroy) and the
 * caller must forget them; on -1 nothing was taken and the caller still owns
 * them. Dead-path timers (ICE attempt / completion / peer-rx) measure from the
 * moment of adoption, not from when the agent connected.
 *
 * rnet_session_start_ice_hub_adopt (HOST): seats[i].slot is the SESSION slot
 * (1..RNET_MAX_SLOTS-1) the agent serves; the hub mask is built from exactly
 * these seats. Fails (-1) if any agent is NULL, duplicated, out of range, or
 * not COMPLETED -- a seat that is not connected never yields a smaller room.
 * rnet_session_adopt_ice_agent (GUEST): the one agent connected to the host.
 */
typedef struct RNetIceAdoptSeat
{
    int slot;
    RNetIceAgent *agent;
} RNetIceAdoptSeat;
int rnet_session_start_ice_hub_adopt(RNetSession *s, const RNetIceAdoptSeat *seats, int n);
int rnet_session_adopt_ice_agent(RNetSession *s, RNetIceAgent *agent);

/* Recv datagrams, poll ICE, send pending INPUT, drive bootstrap. */
void rnet_session_pump(RNetSession *s);

/*
 * Park until a LAN datagram may be readable (or timeout_ms). Prefer this over
 * Sleep/Delay in admit barriers. ICE falls back to sleep.
 * Returns 1 if the socket reported readable, 0 on timeout/unavailable.
 */
int rnet_session_wait_recv(RNetSession *s, int timeout_ms);

/*
 * Returns 1 when gameplay inputs for sim_tick (wire=sim) are present for
 * every remote, their pipelined INPUT_CONFIRM hashes agree, and publish has
 * been called. A fresh local sample and confirmation are prepared at
 * wire=sim+D. Returns 0 to stall, including on input desync.
 */
int rnet_session_try_admit(RNetSession *s, rnet_u32 sim_tick);

/* Call after the host completes one authoritative sim step. */
void rnet_session_advance(RNetSession *s);

/*
 * Returns 1 if an INPUT_CONFIRM hash disagreement was flagged. Optional outs
 * receive the desync sim tick and local/remote hashes.
 */
int rnet_session_input_desync(const RNetSession *s, rnet_u32 *tick, rnet_u32 *local_hash, rnet_u32 *remote_hash);

/** Best-effort BYE so the peer can drop immediately instead of waiting for timeout. */
int rnet_session_send_bye(RNetSession *s);

/**
 * Non-zero if peer sent BYE or no valid UDP for timeout_ms after first RX.
 * Pass ~1500 for a snappy disconnect while still tolerating brief stalls.
 * Pass 0 for BYE-only (no silence timeout) — used during load barriers and
 * while LINKING before HELLO (rematch boot can exceed 15s on one peer).
 * Before any peer RX, LINKING/RUNNING uses a ≥90s link budget (not *10).
 */
int rnet_session_peer_disconnected(const RNetSession *s, rnet_u64 timeout_ms);

/**
 * Stamp last_peer_rx_ms = now without clearing peer_gone.
 * Call after a pump when entering an admit barrier so free-run / heavy dig
 * between vblanks cannot false-trip the RUNNING silence budget. BYE still wins.
 */
void rnet_session_touch_peer_liveness(RNetSession *s);

/*
 * Per-seat liveness (3+ seats). The aggregate calls above answer "has ANY
 * peer left / gone quiet": a BYE from any seat trips them, and any seat's
 * traffic keeps the silence budget fresh -- so in a room of four a seat that
 * went silent never trips a timeout while the other two keep talking. These
 * answer per seat. `slot` is a seat index (0..slot_count-1, not our own);
 * anything else answers "not gone" / RNET_PEER_RX_NEVER. A packet is
 * attributed to the sender slot in its header (which a hub / lobby relay
 * forwards unchanged); START counts as seat 0, DELAY_SYNC (no sender field)
 * counts for no seat. rnet_session_touch_peer_liveness stamps every occupied
 * remote seat that has not sent BYE. Clock: the session clock (host now_ms,
 * else platform monotonic), the same one RNetSessionStats uses.
 */
#define RNET_PEER_RX_NEVER ((rnet_u64)~(rnet_u64)0)
/* 1 when seat `slot` sent BYE. */
int rnet_session_peer_gone(const RNetSession *s, int slot);
/* Bit i = seat i sent BYE. */
rnet_u32 rnet_session_peer_gone_mask(const RNetSession *s);
/* ms since the last valid packet from seat `slot`; RNET_PEER_RX_NEVER if none. */
rnet_u64 rnet_session_peer_rx_age_ms(const RNetSession *s, int slot);
/* rnet_session_peer_disconnected for one seat: 1 on that seat's BYE, or when
 * it has been silent >= timeout_ms after its first packet. Never heard from:
 * 1 only past the same >=90 s link budget. timeout_ms == 0 = BYE only.
 * Unoccupied seats and our own answer 0. */
int rnet_session_peer_slot_disconnected(const RNetSession *s, int slot, rnet_u64 timeout_ms);
/* Bit i = rnet_session_peer_slot_disconnected(s, i, timeout_ms). */
rnet_u32 rnet_session_disconnected_peers(const RNetSession *s, rnet_u64 timeout_ms);

/* Deliver an inbound signaling message from the lobby. */
void rnet_session_push_signal(RNetSession *s, const RNetSignal *msg);
/* Hub mode: route an inbound signal to seat `slot`'s agent. 0 ok, -1 if no such agent. */
int rnet_session_push_signal_from(RNetSession *s, int slot, const RNetSignal *sig);

rnet_u8 rnet_session_committed_delay(const RNetSession *s);

/* Game-path round trip, measured from INPUT acknowledgments (ms, EMA) and
 * its jitter (EMA of the absolute deviation; rises fast, decays slowly).
 * Biased up by at most one peer tick. Returns 0 until the first sample.
 * Measured per remote seat; this returns the WORST seat (largest RTT/2 +
 * jitter), which is what the input delay has to cover -- on a hub host
 * (LAN hub / host-ICE hub) the two worst legs added, since a guest's rows
 * reach another guest through the host. */
int rnet_session_link_rtt(const RNetSession *s, rnet_u32 *rtt_ms, rnet_u32 *jitter_ms,
                          rnet_u32 *samples);
/* The selected ICE pair of an adopted/started agent: slot < 0 = the 1:1 agent
 * (guest -> host, or two-seat ICE), slot >= 1 = the host-ICE hub's agent at
 * that session/wire slot. path = host|srflx|prflx|relay ("relay" = through
 * TURN). Returns 0 when there is no such agent or ICE is not built in. */
int rnet_session_ice_selected(const RNetSession *s, int slot, char *path, size_t path_len,
                              char *local, size_t local_len, char *remote, size_t remote_len);
/* The same for one remote seat (0 when that seat gave no sample yet). */
int rnet_session_link_rtt_slot(const RNetSession *s, int slot, rnet_u32 *rtt_ms,
                               rnet_u32 *jitter_ms, rnet_u32 *samples);
/*
 * Schedule a mid-session input_delay change at a future sim tick and emit
 * DELAY_SYNC. Both peers apply when sim_tick reaches effective_tick.
 * new_delay is clamped to 2..20. Returns 1 on accept, 0 on reject.
 */
int rnet_session_request_delay_change(RNetSession *s, rnet_u8 new_delay);
int rnet_session_local_slot(const RNetSession *s);
/* 1 when this session owns no seat: it simulates every slot from the wire and
 * contributes no input. See RNetConfig.local_slot. */
int rnet_session_is_observer(const RNetSession *s);
rnet_u32 rnet_session_sim_tick(const RNetSession *s);
int rnet_session_is_running(const RNetSession *s);
RNetIceState rnet_session_ice_state(const RNetSession *s);

/* Why try_admit last returned 0 (or OK when last call admitted). */
typedef enum RNetAdmitStall
{
    RNET_ADMIT_OK = 0,
    RNET_ADMIT_NOT_RUNNING,
    RNET_ADMIT_STATE_XFER,
    RNET_ADMIT_SIM_MISMATCH,
    RNET_ADMIT_DESYNC,
    RNET_ADMIT_WAIT_LOCAL_INPUT,
    RNET_ADMIT_WAIT_REMOTE_INPUT,
    RNET_ADMIT_WAIT_CONFIRM
} RNetAdmitStall;

const char *rnet_admit_stall_name(RNetAdmitStall reason);

/*
 * Snapshot for catch-up / diagnostics. Filled by rnet_session_get_stats.
 * ice_* strings are NUL-terminated buffers owned by this struct.
 */
typedef struct RNetSessionStats
{
    rnet_u32 sim_tick;
    rnet_u8 delay;
    rnet_u8 local_slot;
    rnet_u8 slot_count;
    int is_running;
    int peer_gone;
    rnet_u64 last_peer_rx_age_ms;
    rnet_u32 highest_remote_wire;
    int remote_lead; /* highest_remote_wire - sim_tick (can be negative) */
    RNetAdmitStall last_stall;
    rnet_u32 consecutive_stalls;
    rnet_u32 admit_ok_count;
    rnet_u32 stall_streaks; /* completed stall streaks (not barrier spins) */
    rnet_u32 last_admit_wait_ms;
    rnet_u32 max_admit_wait_ms;
    int input_desync;
    rnet_u32 desync_tick;
    rnet_u32 desync_local_hash;
    rnet_u32 desync_remote_hash;
    RNetIceState ice_state;
    char ice_path[16];   /* host|srflx|prflx|relay|lan|pending|failed|unknown */
    char ice_local[96];
    char ice_remote[96];
    rnet_u32 ice_recv_drops; /* datagrams lost to ICE recv-queue overflow (all agents) */
    int state_busy;
    rnet_u8 state_op;
    int state_sender;          /* 1 while local peer is the STATE sender */
    rnet_u32 state_bytes_total; /* active xfer size (0 if idle) */
    rnet_u32 state_bytes_acked; /* sender: SLOWEST receiver's ACK; receiver: contiguity
                                 * (the outbound transfer if any, else the
                                 * lowest-seat inbound one) */
    rnet_u32 packets_rx;
    rnet_u32 input_bundle_sends;
    /* Multi-seat STATE / liveness (appended; bit i = seat i). */
    rnet_u32 state_expect_mask;       /* sender: receivers the transfer waits on */
    rnet_u32 state_done_mask;         /* sender: receivers that ACKed everything */
    rnet_u32 state_rx_mask;           /* source seats with an inbound transfer open */
    rnet_u32 state_probe_expect_mask; /* prober: seats that must answer */
    rnet_u32 state_probe_reply_mask;  /* prober: seats that answered */
    rnet_u32 peer_gone_mask;          /* seats that sent BYE */
    rnet_u64 peer_rx_age_ms[RNET_MAX_SLOTS]; /* per seat; RNET_PEER_RX_NEVER if never */
} RNetSessionStats;

void rnet_session_get_stats(const RNetSession *s, RNetSessionStats *out);

/* Savestate / SRAM transfer ops for rnet_session_state_begin / probe. */
#define RNET_STATE_OP_SAVE 0 /* peer stores file; admit stalls until probe/xfer done */
#define RNET_STATE_OP_LOAD 1 /* stalls admit until guest has blob */
#define RNET_STATE_OP_SRAM 2 /* stalls admit until guest has blob */
#define RNET_STATE_OP_RB_KF 3 /* rollback FMV media keyframe (raw boot_state snap) */
#define RNET_STATE_OP_MENU 6 /* host-authoritative paused snapshot */
#define RNET_STATE_OP_BOOT 4 /* post-BIOS host snap barrier (boot_state blob) */
/* Guest-owned memory card upload. The ONLY peer→host op: a seated guest sends
 * its card to the host before the host's SRAM broadcast, so the host can fold
 * it into the blob every peer receives. `slot` carries the sender's seat.
 * Never probed (the host has nothing to hash it against); begin only. */
#define RNET_STATE_OP_MEMCARD 5

/*
 * Receivers ("expected seats") of a host transfer or probe: every occupied
 * seat except the sender's own (RNetConfig.occupied_mask; 0 = all of
 * [0, slot_count)), or only rnet_session_set_rb_peer_slot's seat while that
 * scoping is on (STATE packets from other seats are filtered there). For
 * MEMCARD (guest→host) the one receiver is seat 0. Observers are never
 * expected. With two seats this is the one guest, and every call below
 * behaves exactly as the single-peer API did. See docs/protocol.md
 * "Multi-seat STATE".
 */

/*
 * Hash probe (host→guest): announce (op, slot, size, crc).
 * - SAVE + size==0: coordinate local save (no INPUT/admit stall — savestate_poll).
 * - LOAD + size==0: post-load ready rendezvous (no INPUT stall — late applier
 *   still needs tip rows; app freezes sim until mutual ready + hard_resync).
 * - BOOT + size==0: post-boot-snap ready rendezvous (same INPUT rules as LOAD).
 * - size!=0: hash announce; stalls until probe_finish or following transfer.
 * The probe is retransmitted (8 ms) until EVERY expected seat has replied; a
 * seat whose reply already landed ignores the retransmits. Returns -1 when a
 * transfer is open, a previous probe still waits on replies, or there is no
 * expected seat.
 */
int rnet_session_state_probe(RNetSession *s, rnet_u8 op, rnet_u8 slot, rnet_u32 total_size,
                             rnet_u32 payload_crc);
/* Host: 1 when EVERY expected seat replied (an N-party barrier);
 * *match_out = 1 only if every one of them already has the identical blob. */
int rnet_session_state_probe_take_reply(RNetSession *s, int *match_out);
/* Host: 1 when seat `slot` (an expected seat) has replied; *match_out = its
 * answer. Does not consume -- replies stay until the next probe/finish. */
int rnet_session_state_probe_take_reply_from(RNetSession *s, int slot, int *match_out);
/* Host: 1 while a host probe is open; masks (bit i = seat i) of the seats it
 * waits on, those that replied, and those that replied "match". */
int rnet_session_state_probe_replies(const RNetSession *s, rnet_u32 *expect_mask,
                                     rnet_u32 *replied_mask, rnet_u32 *match_mask);
/* Guest: 1 if a host probe is waiting for a local hash/coord answer. */
int rnet_session_state_probe_pending(const RNetSession *s, rnet_u8 *op_out, rnet_u8 *slot_out,
                                     rnet_u32 *size_out, rnet_u32 *crc_out);
/* Guest: answer after hashing local file (or finishing coord save). */
int rnet_session_state_probe_reply(RNetSession *s, int match);
/* Clear probe state (host after match-skip, or after starting a transfer). */
void rnet_session_state_probe_finish(RNetSession *s);

/*
 * Host-only (local_slot == 0) chunked blob transfer to every expected seat.
 * Stalls try_admit until EVERY expected seat ACKs the full payload (all ops):
 * the send window follows the slowest receiver, BEGIN is retransmitted until
 * every receiver has acknowledged it, and a receiver whose ACK stalls gets its
 * own retransmission. Prefer probe-first; call begin only on hash miss.
 * payload_crc in BEGIN is verified by each guest before ready.
 * Exception: RNET_STATE_OP_MEMCARD is guest-only (local_slot != 0) and is
 * received by the host alone; other guests drop it. Several guests may upload
 * at once: the host keeps one receive per source seat.
 * Returns -1 while any transfer (outbound or inbound) is open, for an
 * observer, or when there is no expected seat.
 */
int rnet_session_state_begin(RNetSession *s, rnet_u8 op, rnet_u8 slot, const void *data, size_t size);
/* 1 while a probe waits on replies / the app, or any open transfer
 * (outbound or inbound) is incomplete. */
int rnet_session_state_busy(const RNetSession *s);
/* 1 when a transfer is complete and its blob ready for guest apply/store (or
 * host finish). With several open, reports the outbound one first, then the
 * inbound one from the lowest source seat; the next state_finish finishes
 * the one reported. */
int rnet_session_state_take_ready(RNetSession *s, rnet_u8 *op_out, rnet_u8 *slot_out, const void **data_out,
                                  size_t *size_out);
/* take_ready plus *from_out = the transfer's source seat: our own local_slot
 * for our outbound transfer (sender completion), else the uploading seat. */
int rnet_session_state_take_ready_from(RNetSession *s, int *from_out, rnet_u8 *op_out, rnet_u8 *slot_out,
                                       const void **data_out, size_t *size_out);
/* After apply/store: clear the transfer the last take_ready reported (or, if
 * none, the one it would report); with nothing ready it aborts every open
 * transfer, as it always did. hard_resync clears input rings on LOAD. */
void rnet_session_state_finish(RNetSession *s, int hard_resync);
/* Finish (ready) or abort (not ready) one transfer: from_slot == our
 * local_slot = our outbound one, another seat = the inbound one from that
 * seat, RNET_STATE_FROM_ALL = every one. */
#define RNET_STATE_FROM_ALL (-1)
void rnet_session_state_finish_from(RNetSession *s, int from_slot, int hard_resync);
/* Stop waiting on seat `slot` (it left): removes it from the open outbound
 * transfer's receivers and the open host probe's expected seats, which may
 * complete either. Nothing is dropped automatically -- not even on BYE --
 * so a vanished seat stalls the transfer until the host decides. With every
 * seat dropped the transfer is complete and the probe reports all replied
 * with match = 1 (vacuously). Returns 1 if anything changed. */
int rnet_session_state_drop_peer(RNetSession *s, int slot);
/* Sender: 1 and seat `slot`'s contiguous ACK / the blob size, while it is an
 * expected receiver of the open outbound transfer. */
int rnet_session_state_progress(const RNetSession *s, int slot, rnet_u32 *acked_out, rnet_u32 *total_out);
/* Sender: expected receivers that have not yet ACKed the whole blob. */
rnet_u32 rnet_session_state_pending_receivers(const RNetSession *s);
/* Receiver: source seats with an inbound transfer open (ready or not). */
rnet_u32 rnet_session_state_inbound_mask(const RNetSession *s);
/* Post-load resync: clear local + remote rings + confirm, sim_tick → 0.
 * Call once at mutual ready, then prime_delay_inputs on both peers and wait
 * for try_admit (do not drop the app barrier until admit succeeds). */
void rnet_session_hard_resync(RNetSession *s);
/* After hard_resync: seed local delay tip with opaque pad bytes and send so the
 * peer can admit immediately once the ready rendezvous completes. */
void rnet_session_prime_delay_inputs(RNetSession *s, const rnet_u8 *bytes, rnet_u16 size);
/* Suppress INPUT bundle emits (LOAD apply/ready until prime). Admit still runs
 * while savestate_pending so the restore can execute. */
void rnet_session_set_input_send_suppress(RNetSession *s, int suppress);

/*
 * Rollback FRAME_COMMIT helpers (RNET_PKT_RB_FRAME_COMMIT). Delay-sync peers
 * ignore these opcodes. Hosts call send after each sim tick with their master
 * state digest; pump stores the latest peer commit for take_*.
 */
int rnet_session_send_rb_frame_commit(RNetSession *s, rnet_u32 through_tick,
                                      rnet_u32 state_hash);
/* 1 if a peer FRAME_COMMIT is pending; copies and clears it (FIFO). The
 * sender is rnet_session_rb_last_take_from(): with more than two seats a
 * hash chain is kept per peer, and one ring shared by every peer's commits
 * would confirm a tick against whichever peer spoke last. */
/* PSX-Link group scoping: accept rollback episode/state packets only from
 * `slot` (-1 = all, default). Input-plane packets are never filtered. */
void rnet_session_set_rb_peer_slot(RNetSession *s, int slot);
int rnet_session_take_rb_frame_commit(RNetSession *s, rnet_u32 *through_tick,
                                      rnet_u32 *state_hash);

/*
 * GBA Multi transfer barrier (RNET_PKT_SIO_MULTI_XFER): exchange SIOMLT_SEND
 * out-of-band at 0 effective delay. Not pad INPUT — callers must not put Multi
 * words through D-delayed samples while this path is active.
 */
/* confirm_pad: lo=Confirm IRQ watermark, hi=VBlank mod 256. */
int rnet_session_send_sio_multi_xfer(RNetSession *s, rnet_u8 unit_id, rnet_u32 seq,
                                     rnet_u16 send, rnet_u16 confirm_pad);
/* 1 if a peer Multi xfer is pending; copies and clears one queue entry. */
int rnet_session_poll_sio_multi_xfer(RNetSession *s, rnet_u8 *unit_id, rnet_u32 *seq,
                                     rnet_u16 *send, rnet_u16 *confirm_pad);

/*
 * Rollback helpers over the delay-sync tip rings (no try_admit / confirm).
 * prepare_local_tip: sample+store local tip for sim_tick+D and emit INPUT.
 * peek_remote_input: non-destructive read of a remote ring row (wire tick).
 */
int rnet_session_prepare_local_tip(RNetSession *s, rnet_u32 sim_tick);
/* Non-destructive ring peek (local or remote) at a wire tick. */
int rnet_session_peek_input(const RNetSession *s, int slot, rnet_u32 wire_tick,
                            RNetInputSample *out);
int rnet_session_peek_remote_input(const RNetSession *s, int slot, rnet_u32 wire_tick,
                                   RNetInputSample *out);

/*
 * Occupancy schedule (wire version 6): a seat that leaves mid-match becomes
 * CPU for everyone on the same tick.
 *
 * set_seat_loss_policy: 0 (default) = the old rule -- any seat's BYE sets
 * peer_gone and the match ends. Nonzero = a GUEST seat's BYE or `timeout_ms`
 * of silence (while other seats are heard) is turned by the authority (seat 0)
 * into an ABSENT event; peer_gone then means "the authority left". Only the
 * rollback host supports it (the delay-sync path would stall on the seat).
 *
 * Once a seat is absent from wire W, peek_remote_input answers it with a zero
 * row flagged `absent` for every wire >= W, remote_tip reports no tip for it,
 * and its liveness stops counting. The table is append-only; gen() is its
 * length, so a driver sees a change as gen() moving.
 */
void rnet_session_set_seat_loss_policy(RNetSession *s, rnet_u32 drop_timeout_ms);
/* Authority: the host's own network link is evidently fine right now (the
 * caller's evidence: its lobby websocket is alive). Call it every frame; the
 * hint is fresh for one second. The silent-seat rule drops a guest that is
 * silent while OTHER seats are heard -- if everybody is quiet it cannot tell
 * the guests' crash from its own link dying. With this evidence a LONE silent
 * guest (the last remote human, or all guests gone at once) is dropped as well
 * and the host plays on against the CPU. No evidence = the old rule. */
void rnet_session_set_link_ok(RNetSession *s, int ok);
/* 1 when `slot` holds a peer at `wire` (static room occupancy AND the table). */
int rnet_session_occupied_at(const RNetSession *s, int slot, rnet_u32 wire);
/* Seats of the room the table has dropped (state after the whole table). */
rnet_u32 rnet_session_absent_mask(const RNetSession *s);
rnet_u32 rnet_session_occ_gen(const RNetSession *s);
/* Event `index` (0-based, < gen()): 1 and the fields when it exists. */
int rnet_session_occ_event(const RNetSession *s, int index, rnet_u32 *wire, int *slot, int *present);
/* 1 once the table says THIS peer is absent: it was dropped (timed out) and
 * must leave the match -- the others now simulate its seat as CPU. */
int rnet_session_dropped_self(const RNetSession *s);
/* Authority only: drop `slot` now (the pump does this by itself on BYE/silence). */
int rnet_session_declare_seat_drop(RNetSession *s, int slot, const char *reason);
/* Seats the table has absent AT `wire` (the mask a sim consuming that wire
 * sees; rnet_session_absent_mask is the state after the whole table, which
 * differs while an ADD is scheduled for a wire not reached yet). */
rnet_u32 rnet_session_absent_mask_at(const RNetSession *s, rnet_u32 wire);

/*
 * Join in progress (RNetConfig.late_join; docs/DROPIN.md section C).
 *
 * A spectator that replayed the match from tick 0 asks for a free seat with
 * rnet_session_request_seat; the authority (seat 0) answers SEAT_GRANT with
 * the seat and the wire A it is present from, having appended the ADD event
 * to the table. The grant PROMOTES the joiner's session from observer to that
 * seat (is_observer() turns 0, local_slot / wire_slot become the seat); the
 * caller (the runner) sees it through claim_status and promotes its driver.
 *
 * declare_seat_add (authority): schedule `slot` present from a wire ahead of
 * the sealed tip. wire_id = the joiner's wire id (>= slot_count) so its hub
 * identity is re-bound to the seat, -1 for none. The authority then holds a
 * BARRIER until every present seat acked the event (occ_barrier): the driver
 * must not seal ticks whose rows could be consumed at wire A before that.
 */
int rnet_session_declare_seat_add(RNetSession *s, int slot, int wire_id, rnet_u32 *wire_out);
int rnet_session_occ_barrier(const RNetSession *s, rnet_u32 *wire);
int rnet_session_request_seat(RNetSession *s, int want_slot);
/* 0 none, 1 asking, 2 granted (*slot, *wire), 3 refused (*slot = reason). */
int rnet_session_claim_status(const RNetSession *s, int *slot, rnet_u32 *wire);
/* Host hub: move a hub identity (spectator index -> granted seat). */
int rnet_session_hub_rebind(RNetSession *s, int from, int to);
/* Host ICE hub: add a COMPLETED agent for a peer that connected after launch
 * (a late spectator) at hub index `wire_slot`. The session owns it after. */
int rnet_session_hub_add_agent(RNetSession *s, int wire_slot, RNetIceAgent *agent);
/* Authority: the seats a joiner may be given (bit = seat; never set = every open seat).
 * A game with roles keeps joiners out of seats that have none. */
void rnet_session_set_claimable_mask(RNetSession *s, rnet_u32 mask);
/* Observer: the newest wire tick any seat has produced that reached us (the
 * match's live edge as far as we know), 0 when nothing arrived yet. */
rnet_u32 rnet_session_observer_live_tick(const RNetSession *s);
/* Counters: joins agreed / cancelled (authority). */
void rnet_session_late_join_counters(const RNetSession *s, rnet_u32 *added, rnet_u32 *aborted);
/* One remote seat's input tip: the highest wire tick its ring holds. 1 and
 * *tip set for an occupied remote seat, 0 otherwise. RNetSessionStats'
 * highest_remote_wire is the HIGHEST over every remote seat, which is the
 * one tip there is with two seats -- but with more, a seat that stopped
 * sending hides behind the others, and a prediction cap measured against it
 * never trips (the rollback driver uses this per seat). */
int rnet_session_remote_tip(const RNetSession *s, int slot, rnet_u32 *tip);
/* §56 pipeline diagnostics: ms since the remote row for wire_tick arrived
 * (first-wins latch). 0xffffffff if unknown / not yet arrived. Consumption
 * slack at admit = this value; ~0 means rows arrive just-in-time (no cushion
 * in the time domain even when tick-domain lead looks healthy). */
rnet_u32 rnet_session_remote_arrival_age_ms(const RNetSession *s, int slot,
                                            rnet_u32 wire_tick);

/* Force session clock (rollback load / resim). Does not clear rings. */
void rnet_session_set_sim_tick(RNetSession *s, rnet_u32 sim_tick);

/* Clear remote tip rings (and peer-ack watermark). Prefer not to call on
 * Live realign — full wipe → tip=0 → mutual pcap FREEZE (MotK §49b). Kept
 * for hard_resync-style paths that intentionally re-prime. */
void rnet_session_clear_remote_inputs(RNetSession *s);

/*
 * Rollback episode wire (opcodes 20–23, 25). MotK drains via take_* after pump.
 * Seal-row take copies up to RNET_RB_SEAL_ROWS_CHUNK_MAX frames (rollback.h);
 * send truncates a larger chunk to that bound.
 *
 * RB_SYNC op codes (the wire byte historically called "initiator"):
 *   NACK  — follower refuses/cannot follow. target_tick carries the
 *           follower's confirmed frontier (0 = unknown) so the initiator can
 *           demote its watermark to a mutually provable tick.
 *   BEGIN — initiator opens or tip-extends an episode.
 *   ABORT — sender tore its episode down. mismatch_tick carries the shared
 *           RNET_RB_ABORT_CLASS_* cooldown class, load_tick the sender's
 *           realign tick (0 = none). Receiver mirrors teardown + cooldown so
 *           both peers re-arm on the same schedule.
 *   COMMIT — sender committed its episode (tip-hold or legacy) and left it.
 *           load_tick carries the committed tick, epoch_id the episode. This
 *           is distinct from RESOLVED: RESOLVED is a hash-confirm WATERMARK
 *           that also rises on live-play interval confirms, so it cannot
 *           prove "peer committed and left the episode" — conflating the two
 *           made the tip-extend abandon fire on stale watermarks and fork
 *           the cores (MotK 2026-08-02 soak, tick 768).
 */
#define RNET_RB_SYNC_OP_NACK 0u
#define RNET_RB_SYNC_OP_BEGIN 1u
#define RNET_RB_SYNC_OP_ABORT 2u
#define RNET_RB_SYNC_OP_COMMIT 3u
/* Peer identity, sent at session start. mismatch_tick carries a build
 * fingerprint and load_tick a content/mod fingerprint; both are opaque to this
 * library and compared only for equality. target_tick carries the seats whose
 * identity the sender already holds (bit i = seat i, its own included; 0 from
 * a peer that predates the field), so a receiver missing from it answers
 * again. The episode driver refuses a match on a content difference and
 * leaves a build difference to the boot digest (rb_driver.h). Re-sent at most
 * every 100 ms for the first 90 ticks. Additive on purpose -- a peer that
 * predates it ignores an unknown op, and a host that never sends one simply
 * gets no explanation. */
#define RNET_RB_SYNC_OP_IDENT 4u
/* Coordinated stop (rb_driver.h, rnet_rb_driver_request_quiesce): "I will
 * open no further episode, and I have none open". mismatch_tick is 1 when the
 * sender already holds the receiver's own QUIESCE (so the receiver need not
 * wait for it), load_tick the sender's sim tick; epoch_id is 0. Re-sent while
 * the sender drains, because it is one datagram on a link that may drop it.
 * Additive like IDENT: a peer that predates it ignores an unknown op, and the
 * sender's drain then ends on its bound rather than hanging. */
#define RNET_RB_SYNC_OP_QUIESCE 5u
/* Request the named seat's FRAME_COMMIT for mismatch_tick (RB_SYNC a).
 * Needed when one UDP commit is lost and the hash-chain frontier has only
 * its local half. No episode or input row is changed by this request. */
#define RNET_RB_SYNC_OP_FRAME_COMMIT_REQUEST 6u
/* Immutable execution startup barrier (startup_profiles.h). Reserved by the
 * session; never forwarded to the episode driver's RB_SYNC receive queue. */
#define RNET_RB_SYNC_OP_PROFILE_OFFER 7u
#define RNET_RB_SYNC_OP_PROFILE_ACK 8u

/* RB_SYNC flags (BEGIN): initiator-authoritative episode attributes the
 * follower must adopt verbatim so both peers run the same episode shape. */
#define RNET_RB_SYNC_FLAG_LIGHT_TIP 0x01u /* light-tip class (skip ready-ACK RTT) */
#define RNET_RB_SYNC_FLAG_REREPLAY 0x02u  /* tip-extend requires re-replay from load */
#define RNET_RB_SYNC_FLAG_MEDIA_KF 0x04u  /* FMV media keyframe episode (§97) */
/* NACK only: c is the earliest unsettled input tick. The next load must be
 * <= c; retrying the refused load cannot repair that prefix. */
#define RNET_RB_SYNC_FLAG_PREFIX 0x08u

/* Shared cooldown classes carried by ABORT (mismatch_tick field). */
#define RNET_RB_ABORT_CLASS_REALIGN 0u  /* clean realign heal: no cooldown */
#define RNET_RB_ABORT_CLASS_ABORT 1u    /* generic episode failure */
#define RNET_RB_ABORT_CLASS_STORM 2u    /* repeated aborts: long cooldown */
#define RNET_RB_ABORT_CLASS_NO_SNAP 3u  /* no usable snap: longest cooldown */

int rnet_session_send_rb_sync(RNetSession *s, rnet_u32 epoch_id, rnet_u32 mismatch_tick,
                              rnet_u32 load_tick, rnet_u32 target_tick,
                              rnet_u8 corrected_slot, rnet_u8 op, rnet_u8 flags);
int rnet_session_take_rb_sync(RNetSession *s, rnet_u32 *epoch_id, rnet_u32 *mismatch_tick,
                              rnet_u32 *load_tick, rnet_u32 *target_tick,
                              rnet_u8 *corrected_slot, rnet_u8 *op, rnet_u8 *flags);

/* Host-authoritative timing (wire v7; rb_driver auth mode). The session keeps
 * the substitution ring and the sealed watermark; the driver decides. */
void rnet_session_auth_reset(RNetSession *s);
/* Authority: record a substitution / advance the sealed watermark (next = first
 * unsealed tick) / broadcast a SEAL covering [from, next-1]. */
void rnet_session_auth_put_sub(RNetSession *s, int slot, rnet_u32 tick, const RNetRbFrame *row);
void rnet_session_auth_set_next(RNetSession *s, rnet_u32 next);
/* A SEAL carries at most RNET_AUTH_SUB_MAX substitutions, so it may end
 * before next-1: *through_out (optional) is the last tick it covered. */
int rnet_session_auth_send_seal(RNetSession *s, rnet_u32 auth_sim, rnet_u32 from, const rnet_s8 *lead,
                                rnet_u32 *through_out);
/* The link already has more queued than it is sending (relay send backlog
 * over the catch-up limit): optional traffic should wait. */
int rnet_session_link_congested(const RNetSession *s);

/* Auth repair: a targeted, barrier-free blob transfer from the session
 * authority (local_slot 0) to ONE seat -- e.g. a ~160 KB emulator snapshot --
 * while every other seat keeps playing. Independent of the STATE_* transfer
 * (never sets state_busy / stalls admit), paced (<= ~200 chunks/s, bursts of
 * 16, nothing new while rnet_session_link_congested) and driven by the normal
 * rnet_session_pump. Wire: RNET_PKT_REPAIR_*. */
/* Authority only: start sending `len` bytes (copied; len <= 512 KiB) to seat
 * `target` (not itself, not an observer). tick and tag are opaque values
 * delivered with the blob. One transfer in flight per target; returns 1
 * started, 0 refused (not authority, busy, bad args). */
int rnet_session_auth_repair_send(RNetSession *s, int target, rnet_u32 tick, rnet_u32 tag, const void *data,
                                  rnet_u32 len);
/* Authority: 0 = nothing for target, 1 = in flight, 2 = the target
 * acknowledged all of it (reading 2 clears it back to 0). */
int rnet_session_auth_repair_status(RNetSession *s, int target);
/* Authority: abandon a transfer (e.g. the seat left). */
void rnet_session_auth_repair_cancel(RNetSession *s, int target);
/* Client: 1 when a complete, CRC-verified blob addressed to THIS seat is
 * ready; pointers stay valid until release. */
int rnet_session_auth_repair_take(RNetSession *s, rnet_u32 *tick, rnet_u32 *tag, const void **data,
                                  rnet_u32 *len);
void rnet_session_auth_repair_release(RNetSession *s);
/* 0 = never heard; 1 = next known; 2 = next and a digest (dtick, digest). */
int rnet_session_auth_peer(const RNetSession *s, int slot, rnet_u32 *next, rnet_u32 *dtick, rnet_u32 *digest);
/* Everyone: first unsealed tick held; whether (slot, tick) was substituted. */
rnet_u32 rnet_session_auth_next(const RNetSession *s);
int rnet_session_auth_sub(const RNetSession *s, int slot, rnet_u32 tick, RNetRbFrame *out);
/* Client: the authority's last SEAL (its sim tick, per-seat arrival lead). */
/* Auth mode, own_delay: change this seat's input delay (ticks, <= 20). */
void rnet_session_set_local_delay(RNetSession *s, rnet_u8 delay);
int rnet_session_auth_info(const RNetSession *s, rnet_u32 *auth_sim, rnet_s8 *lead);
/* Client: how many of our own rows adopted SEALs substituted (we were late). */
rnet_u32 rnet_session_auth_own_subs(const RNetSession *s);
/* Client -> authority: our watermark plus one digest (dtick 0xffffffff = none). */
int rnet_session_auth_send_ack(RNetSession *s, rnet_u32 dtick, rnet_u32 digest);

int rnet_session_send_rb_seal_rows(RNetSession *s, rnet_u32 epoch_id, rnet_u32 mismatch_tick,
                                   rnet_u32 target_tick, rnet_u8 slot, rnet_u32 row_begin,
                                   const RNetRbFrame *rows, rnet_u16 row_count);
int rnet_session_take_rb_seal_rows(RNetSession *s, rnet_u32 *epoch_id, rnet_u32 *mismatch_tick,
                                   rnet_u32 *target_tick, rnet_u8 *slot, rnet_u32 *row_begin,
                                   RNetRbFrame *rows, rnet_u16 *row_count);

int rnet_session_send_rb_baseline(RNetSession *s, rnet_u32 epoch_id, rnet_u32 load_tick,
                                  rnet_u32 digest_master, rnet_u32 digest_a, rnet_u32 digest_b,
                                  rnet_u32 digest_c);
int rnet_session_take_rb_baseline(RNetSession *s, rnet_u32 *epoch_id, rnet_u32 *load_tick,
                                  rnet_u32 *digest_master, rnet_u32 *digest_a, rnet_u32 *digest_b,
                                  rnet_u32 *digest_c);

int rnet_session_send_rb_post(RNetSession *s, rnet_u32 epoch_id, rnet_u32 target_tick,
                              rnet_u32 digest_master, rnet_u32 input_digest, rnet_u8 match);
int rnet_session_take_rb_post(RNetSession *s, rnet_u32 *epoch_id, rnet_u32 *target_tick,
                              rnet_u32 *digest_master, rnet_u32 *input_digest, rnet_u8 *match);

/*
 * Mod-set negotiation. The host publishes the exact set every peer must run
 * and each peer answers whether it can honour it; the match may not start
 * until it has. Mods patch guest memory, so a peer that cannot reproduce the
 * host's set is running a different game -- better refused at the door than
 * discovered desyncing in the third round.
 *
 * Only the most recent of each is kept. These are handshake messages, not a
 * stream: an older set is never the one to act on, and queueing them would
 * only let a stale set win a race against the current one.
 */
int rnet_session_send_modset(RNetSession *s, const char *text);
/* Input forwarding (RNetConfig.input_forward, wire v9). Authority: INPUT_FWD
 * packets sent, rows in them, rows forwarded for the first time, between-frame
 * kicks, the most bytes a kick held for the frame's pump. Guest: INPUT_FWD
 * packets and rows received. Returns 1 when the room forwards, else 0 (out
 * zeroed). */
typedef struct RNetInputFwdStats
{
    rnet_u32 packets;
    rnet_u32 rows;
    rnet_u32 new_rows;
    rnet_u32 kicks;
    rnet_u32 held_max;
    rnet_u32 rx_packets;
    rnet_u32 rx_rows;
} RNetInputFwdStats;
int rnet_session_input_fwd_stats(const RNetSession *s, RNetInputFwdStats *out);
/* Forwarding authority: take in the INPUT that has arrived and forward it
 * now, between frames (no other packet is handled: those wait for the next
 * pump). The browser relay link does this by itself on every message; a
 * polled link (native) forwards once per pump unless the host calls this. */
void rnet_session_input_fwd_kick(RNetSession *s);

/* Nonzero once a peer's HELLO carried another wire version (RNET_WIRE_VERSION
 * in src/protocol): that peer's version, or -1 for a peer that predates the
 * field. The session never links with it; a host can say why it stalled. */
int rnet_session_peer_wire_version_mismatch(const RNetSession *s);

/* Spectator catch-up (wire version 3).
 *
 * observer_refused: nonzero once a seat refused this spectator -- reason
 * RNET_OBS_REFUSE_LATE_JOIN (1): it asked to start a match already past
 * RNET_OBS_JOIN_MAX_TICK; RNET_OBS_REFUSE_ROWS_GONE (2): a row it needs aged
 * out of that seat's history (it fell more than the history behind). Either
 * way it cannot continue without a state transfer the stack does not have;
 * the host should end the spectator's match and show why. `tick` is the
 * authority's tick (1) or the row asked for (2), `oldest` the oldest row the
 * seat still holds (2).
 *
 * observer_counters: catch-up requests this spectator sent; rows and
 * transfer chunks this seat served to spectators. */
int rnet_session_observer_refused(const RNetSession *s, rnet_u8 *reason, rnet_u32 *tick,
                                  rnet_u32 *oldest);
void rnet_session_observer_counters(const RNetSession *s, rnet_u32 *catchups_sent,
                                    rnet_u32 *rows_served, rnet_u32 *chunks_served);
/* 1 and fills `out` when a set has arrived since the last take, else 0. */
int rnet_session_take_modset(RNetSession *s, char *out, rnet_u32 cap);
int rnet_session_send_modset_ack(RNetSession *s, rnet_u8 status,
                                 const char *reason);
/* 1 and fills status/reason when an ack has arrived since the last take.
 * Latest-only PER SEAT, lowest seat first: with more than two seats every
 * guest answers, and one slot for all of them let a second answer overwrite
 * the first. rnet_session_rb_last_take_from() names the seat that answered. */
int rnet_session_take_modset_ack(RNetSession *s, rnet_u8 *status, char *reason,
                                 rnet_u32 cap);

/* Sender slot (packet header) of the rb_* message most recently returned by
 * take_rb_sync / take_rb_seal_rows / take_rb_baseline / take_rb_post /
 * take_rb_frame_commit / take_modset_ack / take_rb_resolved, or -1 before any. Call it right after the take it describes. With two seats there
 * is one peer and this is redundant; with more, an episode needs a BASELINE
 * and a POST from EVERY peer, and without the sender the first reply to
 * arrive would answer for all of them. */
int rnet_session_rb_last_take_from(const RNetSession *s);
/* Episode-control datagrams refused because their receive queue was full
 * (each refusal is also logged). Non-zero means the host let rb_* messages
 * pile up between drains -- a long inline replay is the usual cause. */
rnet_u32 rnet_session_rb_ctrl_dropped(const RNetSession *s);

int rnet_session_send_rb_resolved(RNetSession *s, rnet_u32 resolved_through);
/* One entry per sender (its highest advert since the last take);
 * rnet_session_rb_last_take_from() names the seat. A receiver with more than
 * one peer keeps a frontier per seat and trusts only the lowest. */
int rnet_session_take_rb_resolved(RNetSession *s, rnet_u32 *resolved_through);

#ifdef __cplusplus
}
#endif

#endif /* RECOMP_NET_SESSION_H */
