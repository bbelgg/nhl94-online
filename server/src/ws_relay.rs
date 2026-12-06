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
//! guests. Before anything is relayed a guest's datagram must pass the hub's
//! admission check: a valid trailing checksum, the seat its body names is the
//! ticket's seat, and not a type only the host may send.
//!
//! The relay keeps nothing: no buffering beyond a small per-connection queue
//! (datagram semantics; a slow reader loses datagrams, the protocol resends
//! what matters) and nothing on disk.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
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

#[derive(Clone, Debug)]
struct Ticket {
    lobby_id: String,
    session_id: u32,
    slot: u8,
    is_host: bool,
    expires: Instant,
}

#[derive(Default)]
struct Room {
    /// Connected members by wire slot, with a generation so a reconnect
    /// replaces the old connection and the old one's exit does not remove the
    /// new one.
    members: HashMap<u8, (u64, mpsc::Sender<Vec<u8>>)>,
    host_slot: Option<u8>,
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
    /// Mint (or re-issue) the ticket for one seat of a started match.
    pub fn mint(&self, lobby_id: &str, session_id: u32, slot: u8, is_host: bool) -> String {
        let mut g = self.inner.lock().unwrap();
        let now = Instant::now();
        g.tickets.retain(|_, t| t.expires > now);
        /* One live ticket per seat of a session: asking again returns it. */
        if let Some((tok, _)) = g.tickets.iter().find(|(_, t)| {
            t.lobby_id == lobby_id && t.session_id == session_id && t.slot == slot
        }) {
            return tok.clone();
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
                expires: now + TICKET_TTL,
            },
        );
        tok
    }

    /// The lobby is gone: its tickets stop working and its connections close.
    pub fn drop_lobby(&self, lobby_id: &str) {
        let mut g = self.inner.lock().unwrap();
        g.tickets.retain(|_, t| t.lobby_id != lobby_id);
        /* Dropping the senders ends each connection's writer, which closes
         * the socket; the reader then finds the room gone. */
        g.rooms.retain(|(l, _), _| l != lobby_id);
    }

    /// A member left the room: its ticket dies and its connection closes.
    pub fn drop_member(&self, lobby_id: &str, slot: u8) {
        let mut g = self.inner.lock().unwrap();
        g.tickets.retain(|_, t| !(t.lobby_id == lobby_id && t.slot == slot));
        for ((l, _), room) in g.rooms.iter_mut() {
            if l == lobby_id {
                room.members.remove(&slot);
            }
        }
    }

    /// (slot, is_host, session) a live ticket was minted for. Tests only.
    #[cfg(test)]
    pub(crate) fn ticket_info(&self, tok: &str) -> Option<(u8, bool, u32)> {
        let g = self.inner.lock().unwrap();
        g.tickets.get(tok).map(|t| (t.slot, t.is_host, t.session_id))
    }

    pub fn stats(&self) -> (u64, u64, usize) {
        let g = self.inner.lock().unwrap();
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

fn pkt_type(buf: &[u8]) -> u16 {
    u16::from_le_bytes([buf[4], buf[5]])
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
    if t == PKT_START || t == PKT_DELAY_SYNC || t == PKT_AUTH_SEAL {
        return false;
    }
    buf[HEADER_LEN] == slot
}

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
        let g = state.ws_relay.inner.lock().unwrap();
        g.tickets.get(&q.t).filter(|t| t.expires > Instant::now()).cloned()
    };
    let Some(ticket) = ticket else {
        return (StatusCode::FORBIDDEN, "unknown or expired relay ticket").into_response();
    };
    let hub = state.ws_relay.clone();
    ws.max_message_size(MAX_DATAGRAM + 16)
        .on_upgrade(move |socket| relay_socket(socket, ticket, hub))
        .into_response()
}

async fn relay_socket(socket: WebSocket, ticket: Ticket, hub: RelayHub) {
    let (mut sink, mut stream) = socket.split();
    let (tx, mut rx) = mpsc::channel::<Vec<u8>>(OUT_QUEUE);
    let key = (ticket.lobby_id.clone(), ticket.session_id);
    let gen = {
        let mut g = hub.inner.lock().unwrap();
        g.next_gen += 1;
        let gen = g.next_gen;
        let room = g.rooms.entry(key.clone()).or_default();
        if ticket.is_host {
            room.host_slot = Some(ticket.slot);
        }
        room.members.insert(ticket.slot, (gen, tx));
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
    while let Some(Ok(msg)) = stream.next().await {
        let data = match msg {
            Message::Binary(b) => b,
            Message::Close(_) => break,
            _ => continue, /* text, ping, pong: nothing to relay */
        };
        let mut g = hub.inner.lock().unwrap();
        let Some(room) = g.rooms.get(&key) else {
            break; /* the lobby was dropped */
        };
        if room.members.get(&slot).map(|(g2, _)| *g2) != Some(gen) {
            break; /* replaced by a newer connection for this seat */
        }
        let from_host = room.host_slot == Some(slot);
        if !from_host && !guest_may_send(&data, slot) {
            drop(room);
            g.rejected += 1;
            continue;
        }
        let to_guests = from_host || pkt_type(&data) != PKT_AUTH_ACK;
        let mut out = Vec::with_capacity(data.len() + 1);
        out.push(slot);
        out.extend_from_slice(&data);
        let mut n = 0u64;
        for (dst, (_, s)) in room.members.iter() {
            if *dst == slot {
                continue;
            }
            let is_host = room.host_slot == Some(*dst);
            if !is_host && !to_guests {
                continue;
            }
            /* Full queue: that reader is behind; lose the datagram. */
            if s.try_send(out.clone()).is_ok() {
                n += 1;
            }
        }
        g.relayed += n;
    }

    {
        let mut g = hub.inner.lock().unwrap();
        if let Some(room) = g.rooms.get_mut(&key) {
            if room.members.get(&slot).map(|(g2, _)| *g2) == Some(gen) {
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
        let mut bad = packet(1, 3);
        bad[11] ^= 1;
        assert!(!guest_may_send(&bad, 3), "checksum");
    }

    #[test]
    fn tickets_reissue_and_drop() {
        let h = RelayHub::default();
        let a = h.mint("L", 9, 2, false);
        assert_eq!(a, h.mint("L", 9, 2, false));
        assert_ne!(a, h.mint("L", 9, 3, false));
        h.drop_lobby("L");
        assert!(h.inner.lock().unwrap().tickets.is_empty());
    }
}
