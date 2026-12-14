//! Match relay over WebSocket, for players that cannot (browsers) or would
//! rather not (strict NATs) reach the room's host directly.
//!
//! This is a deliberate exception to "the server relays nothing" (see
//! docs/HOW_IT_WORKS.md): a room opts in with `match_caps.relay_via =
//! "server"`. Each seated player asks the lobby for a ticket (`relay_ticket`)
//! after `launch`, then opens `GET /relay?t=<ticket>` (WebSocket). Every
//! binary message is one recomp-net datagram:
//!
//!   client -> relay : <datagram>
//!   relay -> client : <src wire slot u8><datagram>
//!
//! Fan-out is the host hub's (recomp-net rnet_transport.c), done here so the
//! host uploads each datagram once: the host's datagrams go to every other
//! member; a guest's go to the host and, unless host-only, to the other
//! guests. In a server-hosted room (input forwarding, recomp-net wire v9) a
//! guest's INPUT is host-only too: the authority sends every seat's rows on in
//! one INPUT_FWD, so each guest's input is not copied to every other guest. Before anything is relayed a guest's datagram must pass the hub's
//! admission check: a valid trailing checksum, the seat its body names is the
//! ticket's seat, and not a type only the host may send.
//!
//! The relay keeps nothing: no buffering beyond a small per-connection queue
//! (datagram semantics; a slow reader loses datagrams, the protocol resends
//! what matters) and nothing on disk.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use futures_util::{SinkExt, StreamExt};
use rand::RngCore;
use serde::Deserialize;
use tokio::sync::mpsc;

use crate::AppState;

/// Per-connection outbound queue, in datagrams. At 60 ticks/s and a dozen
/// datagram kinds this is a couple of seconds; past it the reader is not
/// keeping up and dropping is the honest thing.
const OUT_QUEUE: usize = 2048;
/// A ticket outlives any match; the lobby drops it with the room anyway.
const TICKET_TTL: Duration = Duration::from_secs(6 * 3600);
/// Largest datagram recomp-net sends (RNET_MAX_PACKET).
const MAX_DATAGRAM: usize = 1200;
/// recomp-net header: magic(4) type(2) session(4), then the body whose first
/// byte names the sender's seat; checksum(4) last.
const HEADER_LEN: usize = 10;
const MIN_PACKET: usize = 14;
const PKT_START: u16 = 3;
const PKT_DELAY_SYNC: u16 = 5;
const PKT_AUTH_SEAL: u16 = 34;
const PKT_AUTH_ACK: u16 = 35;
const PKT_INPUT: u16 = 4;
const PKT_INPUT_FWD: u16 = 39;

/// The holder of a server-hosted room's authority ticket (wire slot 0). Never
/// a lobby player id: those are UUIDs.
const AUTHORITY: &str = "";

#[derive(Clone, Debug)]
struct Ticket {
    lobby_id: String,
    session_id: u32,
    slot: u8,
    is_host: bool,
    /// The room forwards input (server-hosted): see `relays_to_guests`.
    input_fwd: bool,
    /// The lobby player the ticket was minted for (`AUTHORITY` for the
    /// server's own authority). A seat that changes hands gets a new ticket.
    player_id: String,
    expires: Instant,
}

struct Member {
    /// Generation, so a reconnect replaces the old connection and the old
    /// one's exit does not remove the new one.
    gen: u64,
    tx: mpsc::Sender<Vec<u8>>,
    player_id: String,
}

#[derive(Default)]
struct Room {
    /// Connected members by wire slot.
    members: HashMap<u8, Member>,
    host_slot: Option<u8>,
    /// Set by any member's ticket: guest INPUT goes to the host only.
    input_fwd: bool,
}

#[derive(Default)]
struct Inner {
    tickets: HashMap<String, Ticket>,
    /// Keyed by (lobby, session): a restarted match is a new room.
    rooms: HashMap<(String, u32), Room>,
    next_gen: u64,
    relayed: u64,
    rejected: u64,
}

#[derive(Clone, Default)]
pub struct RelayHub {
    inner: Arc<Mutex<Inner>>,
}

impl RelayHub {
    /// The state, whatever a panicking holder left behind: one bad frame
    /// must not take every room's relay (and the lobby tick) down with it.
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Mint (or re-issue) a human's ticket for one seat of a started match.
    /// `input_fwd`: the room's authority forwards every seat's input
    /// (server-hosted rooms), so a guest's INPUT goes to the host only.
    ///
    /// None when the seat is not this player's to have: slot 0 / the host
    /// role of a server-hosted session (the authority's, `mint_authority`),
    /// or a seat whose live ticket has the other role. A seat that changed
    /// hands gets a NEW ticket, and the previous holder's ticket and
    /// connection for it end.
    pub fn mint(
        &self,
        lobby_id: &str,
        session_id: u32,
        slot: u8,
        is_host: bool,
        input_fwd: bool,
        player_id: &str,
    ) -> Option<String> {
        if player_id == AUTHORITY || (input_fwd && (slot == 0 || is_host)) {
            return None;
        }
        self.mint_for(lobby_id, session_id, slot, is_host, input_fwd, player_id)
    }

    /// The ticket of a server-hosted room's authority: wire slot 0, the host.
    pub fn mint_authority(&self, lobby_id: &str, session_id: u32) -> String {
        self.mint_for(lobby_id, session_id, 0, true, true, AUTHORITY)
            .expect("slot 0 of a server-hosted session is only ever the authority's")
    }

    fn mint_for(
        &self,
        lobby_id: &str,
        session_id: u32,
        slot: u8,
        is_host: bool,
        input_fwd: bool,
        player_id: &str,
    ) -> Option<String> {
        let mut g = self.lock();
        let now = Instant::now();
        g.tickets.retain(|_, t| t.expires > now);
        /* One live ticket per seat of a session: its holder asking again gets
         * it back; anybody else gets the seat only in the same role. */
        let held = g
            .tickets
            .iter()
            .find(|(_, t)| t.lobby_id == lobby_id && t.session_id == session_id && t.slot == slot)
            .map(|(tok, t)| (tok.clone(), t.player_id.clone(), t.is_host));
        if let Some((tok, holder, held_host)) = held {
            if held_host != is_host || holder == AUTHORITY {
                return None;
            }
            if holder == player_id {
                return Some(tok);
            }
            g.tickets.remove(&tok);
            if let Some(room) = g.rooms.get_mut(&(lobby_id.to_string(), session_id)) {
                room.members.retain(|s, m| !(*s == slot && m.player_id == holder));
            }
        }
        let mut raw = [0u8; 18];
        rand::thread_rng().fill_bytes(&mut raw);
        let tok = hex::encode(raw);
        g.tickets.insert(
            tok.clone(),
            Ticket {
                lobby_id: lobby_id.to_string(),
                session_id,
                slot,
                is_host,
                input_fwd,
                player_id: player_id.to_string(),
                expires: now + TICKET_TTL,
            },
        );
        Some(tok)
    }

    /// The lobby is gone: its tickets stop working and its connections close.
    pub fn drop_lobby(&self, lobby_id: &str) {
        let mut g = self.lock();
        g.tickets.retain(|_, t| t.lobby_id != lobby_id);
        /* Dropping the senders ends each connection's writer, which closes
         * the socket; the reader then finds the room gone. */
        g.rooms.retain(|(l, _), _| l != lobby_id);
    }

    /// A player left the room, was removed, or changed seats: its tickets
    /// die and its relay connections close (every session of the room).
    pub fn drop_player(&self, lobby_id: &str, player_id: &str) {
        let mut g = self.lock();
        g.tickets.retain(|_, t| !(t.lobby_id == lobby_id && t.player_id == player_id));
        for ((l, _), room) in g.rooms.iter_mut() {
            if l == lobby_id {
                room.members.retain(|_, m| m.player_id != player_id);
            }
        }
    }

    /// The room started a new match: the previous sessions' tickets and
    /// connections end.
    pub fn retire_sessions(&self, lobby_id: &str, keep_session: u32) {
        let mut g = self.lock();
        g.tickets
            .retain(|_, t| !(t.lobby_id == lobby_id && t.session_id != keep_session));
        g.rooms.retain(|(l, s), _| !(l == lobby_id && *s != keep_session));
    }

    /// Connected humans of one match (a session of a lobby) other than
    /// `except`: the authority's connection does not count.
    pub fn others_connected(&self, lobby_id: &str, session_id: u32, except: &str) -> usize {
        let g = self.lock();
        g.rooms
            .get(&(lobby_id.to_string(), session_id))
            .map_or(0, |room| {
                room.members
                    .values()
                    .filter(|m| m.player_id != AUTHORITY && m.player_id != except)
                    .count()
            })
    }

    /// Connected members per lobby (every session of it), for the lobby's
    /// match budget: a room counts as running while anybody relays.
    pub fn members_by_lobby(&self) -> HashMap<String, usize> {
        let g = self.lock();
        let mut out: HashMap<String, usize> = HashMap::new();
        for ((l, _), room) in g.rooms.iter() {
            *out.entry(l.clone()).or_insert(0) += room.members.len();
        }
        out
    }

    /// (slot, is_host, session) a live ticket was minted for. Tests only.
    #[cfg(test)]
    pub(crate) fn ticket_info(&self, tok: &str) -> Option<(u8, bool, u32)> {
        let g = self.lock();
        g.tickets.get(tok).map(|t| (t.slot, t.is_host, t.session_id))
    }

    pub fn stats(&self) -> (u64, u64, usize) {
        let g = self.lock();
        (g.relayed, g.rejected, g.rooms.values().map(|r| r.members.len()).sum())
    }
}

fn fnv1a(data: &[u8]) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in data {
        h ^= *b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

/// The datagram's type; 0 (no type) for anything too short to carry one.
/// Callers check the length first; this never indexes past the end anyway.
fn pkt_type(buf: &[u8]) -> u16 {
    buf.get(4..6).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
}

/// The hub's admission check for a guest's datagram (rnet_transport.c
/// hub_packet_from).
fn guest_may_send(buf: &[u8], slot: u8) -> bool {
    let n = buf.len();
    if n < MIN_PACKET + 1 || n > MAX_DATAGRAM {
        return false;
    }
    let tail = u32::from_le_bytes([buf[n - 4], buf[n - 3], buf[n - 2], buf[n - 1]]);
    if fnv1a(&buf[..n - 4]) != tail {
        return false;
    }
    let t = pkt_type(buf);
    if t == PKT_START || t == PKT_DELAY_SYNC || t == PKT_AUTH_SEAL || t == PKT_INPUT_FWD {
        return false;
    }
    buf[HEADER_LEN] == slot
}

/// Whether a datagram goes to the other guests too, or to the host only. The
/// host's go to everyone. A guest's AUTH_ACK is for the authority alone; so is
/// its INPUT in a room that forwards input (the authority's INPUT_FWD carries
/// every seat's rows: one datagram to each guest instead of every guest's
/// INPUT to every other guest).
fn relays_to_guests(from_host: bool, input_fwd: bool, ty: u16) -> bool {
    from_host || !(ty == PKT_AUTH_ACK || (input_fwd && ty == PKT_INPUT))
}

/// Relay frames one connection may send per second, and its burst.
const RELAY_FRAMES_PER_SEC: u64 = 1200;
const RELAY_FRAME_BURST: u32 = 2400;

#[derive(Deserialize)]
struct RelayQuery {
    t: String,
}

pub fn relay_router() -> Router<AppState> {
    Router::new().route("/relay", get(relay_upgrade))
}

async fn relay_upgrade(
    ws: WebSocketUpgrade,
    Query(q): Query<RelayQuery>,
    State(state): State<AppState>,
) -> Response {
    let ticket = {
        let g = state.ws_relay.lock();
        g.tickets.get(&q.t).filter(|t| t.expires > Instant::now()).cloned()
    };
    let Some(ticket) = ticket else {
        return (StatusCode::FORBIDDEN, "unknown or expired relay ticket").into_response();
    };
    let hub = state.ws_relay.clone();
    /* A frame is refused at the size of one datagram, not after buffering
     * the 16 MB tungstenite would otherwise accept. */
    ws.max_message_size(MAX_DATAGRAM + 16)
        .max_frame_size(MAX_DATAGRAM + 16)
        .on_upgrade(move |socket| relay_socket(socket, ticket, hub))
        .into_response()
}

async fn relay_socket(socket: WebSocket, ticket: Ticket, hub: RelayHub) {
    let (mut sink, mut stream) = socket.split();
    let (tx, mut rx) = mpsc::channel::<Vec<u8>>(OUT_QUEUE);
    let key = (ticket.lobby_id.clone(), ticket.session_id);
    let gen = {
        let mut g = hub.lock();
        g.next_gen += 1;
        let gen = g.next_gen;
        let room = g.rooms.entry(key.clone()).or_default();
        if ticket.is_host {
            room.host_slot = Some(ticket.slot);
        }
        if ticket.input_fwd {
            room.input_fwd = true;
        }
        room.members.insert(
            ticket.slot,
            Member { gen, tx, player_id: ticket.player_id.clone() },
        );
        gen
    };
    tracing::info!(
        lobby = %ticket.lobby_id, session = ticket.session_id, slot = ticket.slot,
        host = ticket.is_host, "relay: member connected"
    );

    let writer = tokio::spawn(async move {
        while let Some(m) = rx.recv().await {
            if sink.send(Message::Binary(m.into())).await.is_err() {
                break;
            }
        }
        let _ = sink.close().await;
    });

    let slot = ticket.slot;
    /* Per-connection frame budget, checked before the hub lock that every
     * room shares: a flooding member loses its own excess frames and cannot
     * hold the lock for the other rooms. Far above any real sender (a 60 Hz
     * match plus catch-up bursts). */
    let mut budget = RELAY_FRAME_BURST;
    let mut refill_at = Instant::now();
    while let Some(Ok(msg)) = stream.next().await {
        let data = match msg {
            Message::Binary(b) => b,
            Message::Close(_) => break,
            _ => continue, /* text, ping, pong: nothing to relay */
        };
        if !(MIN_PACKET..=MAX_DATAGRAM).contains(&data.len()) {
            continue; /* not a whole datagram: never take the lock for it */
        }
        let now = Instant::now();
        let refill = (now.duration_since(refill_at).as_millis() as u64 * RELAY_FRAMES_PER_SEC / 1000) as u32;
        if refill > 0 {
            budget = budget.saturating_add(refill).min(RELAY_FRAME_BURST);
            refill_at = now;
        }
        if budget == 0 {
            continue;
        }
        budget -= 1;
        let mut g = hub.lock();
        let Some(room) = g.rooms.get(&key) else {
            break; /* the lobby was dropped */
        };
        if room.members.get(&slot).map(|m| m.gen) != Some(gen) {
            break; /* replaced by a newer connection, or dropped */
        }
        let from_host = room.host_slot == Some(slot);
        /* Every sender, the host too: nothing below reads a byte of a frame
         * that is not a whole recomp-net datagram. */
        let whole = (MIN_PACKET..=MAX_DATAGRAM).contains(&data.len());
        if !whole || (!from_host && !guest_may_send(&data, slot)) {
            g.rejected += 1;
            continue;
        }
        let to_guests = relays_to_guests(from_host, room.input_fwd, pkt_type(&data));
        let mut out = Vec::with_capacity(data.len() + 1);
        out.push(slot);
        out.extend_from_slice(&data);
        let mut n = 0u64;
        for (dst, m) in room.members.iter() {
            if *dst == slot {
                continue;
            }
            let is_host = room.host_slot == Some(*dst);
            if !is_host && !to_guests {
                continue;
            }
            /* Full queue: that reader is behind; lose the datagram. */
            if m.tx.try_send(out.clone()).is_ok() {
                n += 1;
            }
        }
        g.relayed += n;
    }

    {
        let mut g = hub.lock();
        if let Some(room) = g.rooms.get_mut(&key) {
            if room.members.get(&slot).map(|m| m.gen) == Some(gen) {
                room.members.remove(&slot);
            }
            if room.members.is_empty() {
                g.rooms.remove(&key);
            }
        }
    }
    writer.abort();
    tracing::info!(lobby = %ticket.lobby_id, slot = ticket.slot, "relay: member left");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(ty: u16, slot: u8) -> Vec<u8> {
        let mut p = vec![0x52, 0x4e, 0x45, 0x54];
        p.extend_from_slice(&ty.to_le_bytes());
        p.extend_from_slice(&7u32.to_le_bytes());
        p.push(slot);
        p.extend_from_slice(&[1, 2, 3]);
        let c = fnv1a(&p);
        p.extend_from_slice(&c.to_le_bytes());
        p
    }

    #[test]
    fn guest_admission() {
        assert!(guest_may_send(&packet(1, 3), 3));
        assert!(!guest_may_send(&packet(1, 4), 3), "names another seat");
        assert!(!guest_may_send(&packet(PKT_START, 3), 3), "host-only type");
        assert!(!guest_may_send(&packet(PKT_AUTH_SEAL, 3), 3), "host-only type");
        assert!(!guest_may_send(&packet(PKT_INPUT_FWD, 3), 3), "host-only type");
        let mut bad = packet(1, 3);
        bad[11] ^= 1;
        assert!(!guest_may_send(&bad, 3), "checksum");
    }

    #[test]
    fn guest_input_routing() {
        /* Player-hosted room: a guest's INPUT reaches the other guests. */
        assert!(relays_to_guests(false, false, PKT_INPUT));
        /* Server-hosted (forwarding): only the host gets it. */
        assert!(!relays_to_guests(false, true, PKT_INPUT));
        /* AUTH_ACK is host-only either way; other packets go to everyone. */
        assert!(!relays_to_guests(false, false, PKT_AUTH_ACK));
        assert!(relays_to_guests(false, true, 1));
        /* The host's datagrams always reach every guest. */
        assert!(relays_to_guests(true, true, PKT_INPUT));
        assert!(relays_to_guests(true, true, PKT_INPUT_FWD));
    }

    #[test]
    fn tickets_reissue_and_drop() {
        let h = RelayHub::default();
        let a = h.mint("L", 9, 2, false, false, "p1").unwrap();
        assert_eq!(Some(a.clone()), h.mint("L", 9, 2, false, false, "p1"));
        assert_ne!(Some(a.clone()), h.mint("L", 9, 3, false, false, "p1"));
        h.drop_lobby("L");
        assert!(h.lock().tickets.is_empty());
    }

    #[test]
    fn a_seat_that_changes_hands_gets_a_new_ticket() {
        let h = RelayHub::default();
        let a = h.mint("L", 9, 2, false, false, "p1").unwrap();
        let b = h.mint("L", 9, 2, false, false, "p2").unwrap();
        assert_ne!(a, b);
        assert!(h.ticket_info(&a).is_none(), "the old holder's ticket died");
        /* Same seat, other role: refused, not handed over. */
        assert!(h.mint("L", 9, 2, true, false, "p3").is_none());
        h.drop_player("L", "p2");
        assert!(h.ticket_info(&b).is_none());
    }

    #[test]
    fn the_authority_seat_is_never_a_humans() {
        let h = RelayHub::default();
        let auth = h.mint_authority("L", 9);
        assert_eq!(h.ticket_info(&auth), Some((0, true, 9)));
        assert!(h.mint("L", 9, 0, true, true, "p1").is_none());
        assert!(h.mint("L", 9, 0, false, true, "p1").is_none());
        assert!(h.mint("L", 9, 3, true, true, "p1").is_none());
        assert!(h.mint("L", 9, 3, false, true, "").is_none());
        assert!(h.mint("L", 9, 3, false, true, "p1").is_some());
        /* A new match ends the old session's tickets. */
        h.retire_sessions("L", 10);
        assert!(h.ticket_info(&auth).is_none());
    }

    #[test]
    fn a_short_frame_has_no_type_and_does_not_panic() {
        assert_eq!(pkt_type(&[]), 0);
        assert_eq!(pkt_type(&[1, 2, 3, 4, 5]), 0);
        assert!(!guest_may_send(&[1], 1));
    }
}
