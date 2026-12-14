//! WebSocket lobby protocol for recomp-net hosts (MotK / psxrecomp client).
//!
//! Wire format matches the client contract documented in `docs/WS_LOBBY.md`
//! (JSON text frames, `"op"` field).

use axum::extract::connect_info::ConnectInfo;
use axum::http::HeaderMap;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use futures_util::{SinkExt, StreamExt};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::{broadcast, Mutex};
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::capacity::{self, CapacityConfig, MatchKind, Measured, Usage};
use crate::moderation;
use crate::metrics;
use crate::AppState;

/// Player seats per room. 12: NHL 94's position lock (6 a side); the client
/// wire carries 16 (12 seats + MAX_SPECTATORS) since protocol v5.
const MAX_SLOTS: usize = 12;
/// Rooms open at once. A waiting room costs nothing but its entry here; the
/// CPU and memory budget is the running matches (capacity.rs). A
/// `create` past it is refused with `lobby_limit`; automatch requeues.
const MAX_LOBBIES: usize = 64;
/* Matches running at once are no longer a fixed count: `start` asks the CPU
 * and memory budget in capacity.rs (`start_refusal`), against what is
 * running and what the machine measures. A start that does not fit is
 * refused with `game_limit` (the room stays open, so its host can press Play
 * again when there is room), or with `server_host_busy` when the server
 * cannot run the room's authority but the room would fit hosted by its
 * leader; automatch requeues with the reason. */

/// How long the room leader has to answer a `lead_request` before the lead
/// passes to the asker anyway (an away leader must not hold a room hostage).
const LEAD_ANSWER: std::time::Duration = std::time::Duration::from_secs(30);
/// A declined asker may ask again after this.
const LEAD_RETRY: std::time::Duration = std::time::Duration::from_secs(60);
/// A removed (kicked) player may not join the same room again for this long.
const KICK_BLOCK: std::time::Duration = std::time::Duration::from_secs(120);

/// Spectator seats a host may open, on top of the player seats.
///
/// Spectators are a SEPARATE pool, not a slice of `max_slots`: a full
/// room can still be watched. The relay's own ceiling was raised to
/// MAX_SLOTS + MAX_SPECTATORS so a full room plus a full gallery still fits.
const MAX_SPECTATORS: usize = 4;

/// Seat indices are one namespace on the wire so `slot` / `from_slot` /
/// `to_slot` keep their existing shape: below the base is a player seat,
/// at or above it is `index - base` in the spectator pool.
///
/// A number, rather than a second pair of fields, because every seat-carrying
/// message already has an int and older servers reject an out-of-range one --
/// which is exactly the right answer from a server that has no spectators.
const SPECTATOR_SLOT_BASE: usize = 64;

fn is_spectator_seat(seat: usize) -> bool {
    seat >= SPECTATOR_SLOT_BASE
}

fn spectator_seat(index: usize) -> usize {
    SPECTATOR_SLOT_BASE + index
}

#[derive(Clone)]
struct Slot {
    player_id: String,
    display_name: String,
    ready: bool,
    /// Peer-advertised BIOS capability (opaque JSON from set_ready).
    bios_offer: Option<Value>,
    /// Peer installed-package catalog (opaque JSON from set_ready).
    mod_offer: Option<Value>,
    /// Peer memory-card offer (opaque JSON from set_ready): whether the peer
    /// has a card and opted in to bring it. Read on seat 1 by the host.
    memcard_offer: Option<Value>,
    /// Country (alpha-2) from GeoIP on the peer's IP; "" when unknown.
    country: String,
    /// Waiting-room ICE path report: "direct" | "relay" | "fail".
    ice_path: Option<String>,
    ice_path_at: Option<Instant>,
    /// Set on a local player (a second person at the owner's computer): the
    /// owner's player_id. A local player is a seat, not a connection: it has
    /// its own generated id that no client can hold, and every rule about
    /// connections (leading, relay tickets, path reports, the gallery) skips it.
    local_of: Option<String>,
}

/// Path reports older than this are ignored (fail closed: no match).
#[derive(Clone)]
struct Lobby {
    lobby_id: String,
    name: String,
    game_name: String,
    /// Release / build pin (semver or tag). Peers must match to join.
    game_version: String,
    /// TOC fingerprint (lowercase hex SHA-256). Empty = legacy host (no check).
    disc_fp: String,
    host_player_id: String,
    #[allow(dead_code)]
    host_bind: String,
    host_endpoint: String,
    /// Private RFC1918 UDP endpoints for same-LAN list RTT (no loopback).
    lan_endpoints: Vec<String>,
    guest_endpoint: String,
    password_hash: Option<[u8; 32]>,
    password_salt: Option<[u8; 16]>,
    max_slots: usize,
    session_id: u32,
    slots: Vec<Option<Slot>>,
    /// Host opt-in. False leaves `spectators` empty, so a joiner can never
    /// land in the gallery of a host who did not ask for one.
    allow_spectators: bool,
    /// The gallery. Seated like players and told everything players are told,
    /// but outside `player_count`, outside `all_ready`, and -- at the relay --
    /// unable to have a packet forwarded to anyone.
    spectators: Vec<Option<Slot>>,
    /* Host-authoritative sim-affecting settings (opaque JSON object). */
    match_caps: Option<Value>,
    /// The seat that runs the match's relay hub when that is NOT the host:
    /// an automatch room has no host, so the server records which matched
    /// player offered and was chosen to relay. Empty = the host relays.
    relay_host_player_id: String,
    /// True after a successful `start` until the lobby is destroyed.
    started: bool,
    /// Host opt-in (`create` late_join): players may join the room while its
    /// match runs. The joiner is always seated in the gallery (the match's
    /// seats are the launch's), is handed the launch again (`late: true`),
    /// and may send ICE signals like a player -- the host answers its agent
    /// during the match and the joiner replays the match, then claims a free
    /// seat through the match's own protocol (recomp-net SEAT_CLAIM). A server
    /// that predates this simply never lets a started room be joined.
    late_join: bool,
    /// A match is running right now: set by `start`, cleared and set again by
    /// the host's `match_state` (the server cannot see a match end).
    in_match: bool,
    /// The players (lobby player ids, local players' owners included) the
    /// current match was launched with. Only they get relay tickets: someone
    /// who sat down in a free seat of a running server-hosted match waits for
    /// the next one (`handle_join`), it has no wire slot in this one.
    match_players: Vec<(String, usize)>,
    /// This room's match counts against the server's capacity: reserved by
    /// `start`, released when the host says the match ended (`match_state`),
    /// when its server-hosted authority exits, or with the room. The web page
    /// never returns to the room after a match (leaving reloads the page), so
    /// for it the room's departure is the end of the match. (A room whose
    /// relay still has members, or whose authority still runs, counts as
    /// running whatever this says: see `capacity_usage`.)
    playing: bool,
    /// When the current match started (`start`); None before the first.
    started_at: Option<Instant>,
    /// How the current match was started (its cost), fixed at `start`: caps
    /// changed while it runs do not change what it costs (`capacity_usage`).
    run_kind: Option<MatchKind>,
    /// The current match was admitted as a direct room (`match_caps.direct`,
    /// W2): `run_kind` is `Ice` (cost 0) although the room started with
    /// `relay_via: "server"`, so relay tickets stay available as a fallback.
    /// `lobby_tick` promotes `run_kind` to `Relay` once anyone connects to
    /// the room's relay; this flag stays set for the whole match.
    direct_run: bool,
    /// Why the last `start` was refused by the budget (`capacity::Refusal`).
    refused_why: Option<&'static str>,
    /// A member asked to lead the room (`lead_request`) and the leader has
    /// until the deadline to answer; no answer passes the lead.
    lead_request: Option<LeadRequest>,
    /// Askers the leader declined, until they may ask again.
    lead_declined: HashMap<String, Instant>,
    /// Open seat-swap asks: asker -> (asker's seat, asked seat, expiry). A
    /// `seat_swap_answer` acts only on one of these, so nobody can answer an
    /// ask that was never made (that moved any player anywhere).
    swap_asks: HashMap<String, (usize, usize, Instant)>,
    /// Players the leader removed, until they may join again.
    kicked: HashMap<String, Instant>,
    /// Wrong passwords by joiner (`kick_keys`-style keys): how many, and
    /// when the window of `PASSWORD_WINDOW` started.
    pw_failures: HashMap<String, (u32, Instant)>,
    /// Since when this playing room's relay has had nobody on it
    /// (`RELAY_IDLE_RELEASE`); None while somebody is.
    relay_idle_since: Option<Instant>,
    /// The last launch message sent for this room (players' table, caps,
    /// session id), kept so a late joiner can be handed the same match.
    last_launch: Option<Value>,
    /// Built by the server for a matched pair. Its host is a sentinel nobody
    /// holds, so it has no host to inherit a departure and no business in the
    /// browser -- both of which need saying rather than inferring from an
    /// empty `host_player_id`.
    automatch: bool,
}

#[derive(Clone, Debug)]
struct LeadRequest {
    player_id: String,
    name: String,
    deadline: Instant,
}

/// Token bucket: a burst of `burst` messages, refilled at `per_sec`. One
/// shape for every per-connection rate cap (ops, chat, signals, reports).
#[derive(Clone, Copy, Debug)]
struct Bucket {
    burst: f64,
    per_sec: f64,
    tokens: f64,
    last: Option<Instant>,
}

/// A sender's `signal` / `probe_signal` / `mod_signal` traffic: a burst of
/// `SIGNAL_BURST`, refilled at `SIGNAL_PER_SEC`. ICE gathers a handful of
/// candidates at once, so a burst is normal; a sustained flood is not.
type SignalBucket = Bucket;

const SIGNAL_BURST: f64 = 60.0;
const SIGNAL_PER_SEC: f64 = 60.0;
/// `signal.text` cap in bytes (an SDP blob or a candidate line).
const SIGNAL_TEXT_MAX: usize = 4096;
/// The `signal` types the ICE exchange uses (inclusive). Spectators are
/// not seated players and may not send these.
const ICE_SIGNAL_TYPES: std::ops::RangeInclusive<i32> = 130..=136;
/// The `signal` types the browser-to-browser WebRTC exchange uses (W2): 150
/// offer, 151 answer, 152 close. Seated players only, to ONE player (never
/// broadcast), in a player-hosted room, and the host (seat 0) must be one end.
const WEBRTC_SIGNAL_TYPES: std::ops::RangeInclusive<i32> = 150..=152;
/// `probe_signal` types: an ICE agent's own description (RNetSignalType
/// LOCAL_SDP..SET_CONTROLLING), which the receiver turns into REMOTE_*.
const PROBE_SIGNAL_TYPES: std::ops::RangeInclusive<i32> = 1..=6;
/// How long after a browser's last probe signal the host may still answer it.
const PROBE_GRANT_TTL: std::time::Duration = std::time::Duration::from_secs(20);
/// Rooms one browser may be probing at once.
const PROBE_GRANTS_PER_CLIENT: usize = 32;

/// Every op but the signal ones (which have `SignalBucket`), per connection.
/// Past it a message is dropped (`rate_limited`, at most once a second).
const OP_BURST: f64 = 40.0;
const OP_PER_SEC: f64 = 20.0;
/// Messages dropped in a row (none let through between them) before the
/// connection is closed: a client that only floods.
const OP_FLOOD_CLOSE: u32 = 200;
/// `chat` and `server_chat` together.
const CHAT_BURST: f64 = 5.0;
const CHAT_PER_SEC: f64 = 1.0;
/// `desync_report`: a diagnostic a match sends rarely.
const DESYNC_BURST: f64 = 3.0;
const DESYNC_PER_SEC: f64 = 1.0 / 30.0;
/// Largest lobby WebSocket message / frame. The largest legitimate ones are a
/// `set_match_caps` / `start` (caps <= 4096 bytes serialized), a `set_ready`
/// with its offers (<= ~3 KB), a `signal` (text <= 4096 bytes, more once
/// JSON-escaped) and a full `set_blocks` (256 ids, ~10 KB).
const LOBBY_MAX_MESSAGE: usize = 32 * 1024;
/// Wrong room passwords one connection (or address) may try per room per
/// `PASSWORD_WINDOW` before `too_many_attempts`.
const PASSWORD_TRIES: u32 = 5;
const PASSWORD_WINDOW: std::time::Duration = std::time::Duration::from_secs(60);
/// Minimum time between two `start`s of one room (`too_soon`).
const START_COOLDOWN: std::time::Duration = std::time::Duration::from_secs(10);
/// A relay-carried match (server- or leader-hosted) with nobody connected to
/// its relay for this long is over: its `playing` place (and a server-hosted
/// room's authority) is released.
const RELAY_IDLE_RELEASE: std::time::Duration = std::time::Duration::from_secs(60);
/// Server-hosted authority logs kept in `NHL94_HOST_LOG_DIR` (newest first).
const HOST_LOGS_KEPT: usize = 50;
/// State changes within this window share one room-list broadcast.
const LIST_COALESCE: std::time::Duration = std::time::Duration::from_millis(150);
/// Longest id-like string (`lobby_id`, `to_player_id`, ...) a client may send;
/// every real one is a UUID. Longer is treated as absent.
const ID_MAX_BYTES: usize = 64;
/// `game_version`: a release tag / build pin, e.g. "web-5" or "1.2.0+0badf00d".
const GAME_VERSION_MAX: usize = 48;
/// `mod_xfer_fail.error`, shown to the host.
const XFER_ERROR_MAX_CHARS: usize = 200;

impl Default for SignalBucket {
    fn default() -> Self {
        Self::new(SIGNAL_BURST, SIGNAL_PER_SEC)
    }
}

impl Bucket {
    const fn new(burst: f64, per_sec: f64) -> Self {
        Self { burst, per_sec, tokens: burst, last: None }
    }

    /// Take one token at `now`; `false` means over the rate cap.
    fn allow(&mut self, now: Instant) -> bool {
        if let Some(last) = self.last {
            let dt = now.saturating_duration_since(last).as_secs_f64();
            self.tokens = (self.tokens + dt * self.per_sec).min(self.burst);
        }
        self.last = Some(now);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

/// Per-connection rate caps kept on the client row (the handlers that need
/// them hold the hub lock already).
#[derive(Clone, Copy, Debug)]
struct ClientBuckets {
    chat: Bucket,
    desync: Bucket,
}

impl Default for ClientBuckets {
    fn default() -> Self {
        Self {
            chat: Bucket::new(CHAT_BURST, CHAT_PER_SEC),
            desync: Bucket::new(DESYNC_BURST, DESYNC_PER_SEC),
        }
    }
}

/// The per-connection cap over every op (`handle_socket`): a verdict per
/// message.
struct OpLimiter {
    bucket: Bucket,
    /// The signal ops' own cap here, charged before any handler looks at
    /// them: the handlers' signal buckets are charged only after their
    /// checks, so a refused signal used to cost nothing at all. Above the
    /// handlers' rate, so it only stops what they would never let through.
    signal: Bucket,
    /// When the last `rate_limited` went out (at most one a second).
    told_at: Option<Instant>,
    /// Messages dropped since the last one let through.
    dropped_in_a_row: u32,
}

#[derive(Debug, PartialEq, Eq)]
enum OpVerdict {
    Allow,
    /// Dropped; `true`: tell the client (`rate_limited`).
    Drop(bool),
    /// A sustained flood: close the connection.
    Close,
}

impl Default for OpLimiter {
    fn default() -> Self {
        Self {
            bucket: Bucket::new(OP_BURST, OP_PER_SEC),
            signal: Bucket::new(SIGNAL_BURST * 2.0, SIGNAL_PER_SEC * 1.5),
            told_at: None,
            dropped_in_a_row: 0,
        }
    }
}

impl OpLimiter {
    fn check(&mut self, op: &str, now: Instant) -> OpVerdict {
        /* The signal ops have their own, larger, bucket (ICE bursts). */
        let allowed = if matches!(op, "signal" | "probe_signal" | "mod_signal") {
            self.signal.allow(now)
        } else {
            self.bucket.allow(now)
        };
        if allowed {
            self.dropped_in_a_row = 0;
            return OpVerdict::Allow;
        }
        self.dropped_in_a_row += 1;
        if self.dropped_in_a_row >= OP_FLOOD_CLOSE {
            return OpVerdict::Close;
        }
        let tell = self
            .told_at
            .is_none_or(|t| now.saturating_duration_since(t) >= std::time::Duration::from_secs(1));
        if tell {
            self.told_at = Some(now);
        }
        OpVerdict::Drop(tell)
    }
}

/// Connection and room caps (`LOBBY_MAX_CONNS`, `LOBBY_MAX_CONNS_PER_IP`,
/// `LOBBY_MAX_ROOMS_PER_IP`; 0 = no cap). Per-address caps skip loopback,
/// which is the reverse proxy when `TRUST_PROXY_HEADER` is off (and local
/// tests): counting every player as one address would lock everybody out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LobbyLimits {
    pub max_conns: usize,
    pub max_conns_per_ip: usize,
    pub max_rooms_per_ip: usize,
}

impl Default for LobbyLimits {
    fn default() -> Self {
        Self { max_conns: 1000, max_conns_per_ip: 8, max_rooms_per_ip: 2 }
    }
}

/// The key per-address caps and bans count by: an IPv4 address as is, an
/// IPv6 address by its /64 (one home or one server gets a whole /64, so
/// counting single v6 addresses was no limit at all).
fn ip_key(peer_ip: &str) -> String {
    match peer_ip.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V6(v6)) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return v4.to_string();
            }
            let seg = v6.segments();
            format!("{:x}:{:x}:{:x}:{:x}::/64", seg[0], seg[1], seg[2], seg[3])
        }
        Ok(ip) => ip.to_string(),
        Err(_) => peer_ip.to_string(),
    }
}

/// Whether per-address caps apply to this address (see `LobbyLimits`).
fn ip_capped(peer_ip: &str) -> bool {
    peer_ip
        .parse::<std::net::IpAddr>()
        .map_or(true, |ip| !ip.is_loopback())
}

struct ClientMeta {
    player_id: String,
    display_name: String,
    /// The signed-in account, when there is one.
    ///
    /// Attached BESIDE the connection's ephemeral `player_id`, never replacing
    /// it. That is the whole compatibility trick: every lobby, seat, signal and
    /// relay path still keys on the id it always did, and only the code that
    /// cares about identity -- naming, and later reports and bans -- looks
    /// here. `None` is a guest, which is exactly the behaviour this server has
    /// always had.
    account: Option<crate::identity::Player>,
    /// TCP source IP as seen by the lobby (LAN vs WAN / hairpin signal).
    peer_ip: String,
    /// ISO 3166-1 alpha-2 from GeoIP on peer_ip; "" when unknown / private.
    country: String,
    /// The title this client is browsing for, from its `list` requests.
    /// Scopes the players-online list and the per-game server chat.
    game_name: String,
    lobby_id: Option<String>,
    /// Password-ok join waiting on missing mods (not seated).
    pending_mod_lobby: Option<String>,
    /// Accounts this client has blocked, as opaque account ids.
    ///
    /// Held on the CONNECTION rather than only on an automatch ticket,
    /// because a block has to do three jobs and only one of them involves
    /// queueing: the matchmaker must not pair the two, the blocked player must
    /// not see the blocker's room, and they must not be able to join it. The
    /// last two apply while nobody is queueing at all.
    ///
    /// The list is the client's own; the server keeps it for the life of the
    /// connection and never persists it. It is only meaningful for a
    /// signed-in client, since a block names an account.
    blocks: std::collections::HashSet<String>,
    /// Round trip as this client measured it and reported it; -1 until it
    /// does. The server runs no probe endpoint any more, so this is purely
    /// client-reported. Kept on the CONNECTION, not the ticket, so a client
    /// that measures before it queues does not have to measure again.
    probe_rtt_ms: i32,
    /// Per-sender token bucket for `signal` (see `SignalBucket`).
    signal_bucket: SignalBucket,
    /// Chat and desync-report caps (`ClientBuckets`).
    buckets: ClientBuckets,
    /// The last time this player did something themselves (`touch_active`):
    /// a room leader idle for long is shown as such, so the others know to
    /// ask for the lead.
    last_active: Instant,
    tx: broadcast::Sender<String>,
}

/// One chat line the server relayed, kept just long enough to be reportable.
///
/// Chat is not persisted (see `handle_chat`), and this does not change that.
/// These live in a bounded in-memory ring and are forgotten as they scroll
/// off; a line reaches the database only if somebody reports it, and then only
/// that line and a few before it.
///
/// The ring exists so a report can name a MESSAGE and the server can write
/// down what it actually relayed. A report that carried its own copy of the
/// text would let a reporter fabricate one, which is the difference between a
/// moderation record and an accusation.
#[derive(Clone)]
struct ChatLine {
    id: String,
    /// Account of the sender. Empty for a signed-out connection, which is why
    /// such a line cannot be reported: there is nobody to attribute it to.
    from_account: String,
    from_name: String,
    text: String,
    /// "lobby" | "server"
    scope: String,
    /// Empty for server chat.
    lobby_id: String,
    game_name: String,
}

/// How many relayed lines stay reportable.
///
/// Generous enough that somebody can read a line, decide, and still find it --
/// which takes longer than people assume during an argument -- and bounded so
/// a busy server cannot be made to hold chat indefinitely. At 240 chars a line
/// the whole ring is a few hundred KB.
const CHAT_RING_MAX: usize = 1000;

/// Preceding lines stored with a report.
const CHAT_CONTEXT_LINES: usize = 6;

struct HubInner {
    /// Mirror of `WsLobbyHub::require_login`, so list builders that only see
    /// the locked state can leave unauthenticated clients out of it.
    require_login: bool,
    clients: HashMap<String, ClientMeta>,
    lobbies: HashMap<String, Lobby>,
    next_session: u32,
    /// Recently relayed chat, oldest first. See `ChatLine`.
    chat_ring: VecDeque<ChatLine>,
    /// Source of message ids. Process-local and never reused within a run; a
    /// restart empties the ring, so an id from a previous process simply finds
    /// nothing and the report is refused rather than misattributed.
    next_chat_id: u64,
    /// Open room-list latency probes: (browser, lobby) -> when the browser
    /// last signalled that room's host. A host may answer only a browser
    /// that probed it within `PROBE_GRANT_TTL`. See `handle_probe_signal`.
    probe_grants: HashMap<(String, String), Instant>,
    /// The headless match authority this server spawned for a server-hosted
    /// room, by lobby id. At most one per room (`spawn_host_child` stops the
    /// old one first); `destroy_lobby` stops it. Kept outside `Lobby` because
    /// `Lobby` is `Clone` and a child is not.
    host_children: HashMap<String, HostChild>,
    /// The match budget (capacity.rs) and the latest sample of what runs:
    /// the machine's measured CPU and memory, and each room's connected relay
    /// members. Refreshed by `capacity_tick`.
    cap: CapacityConfig,
    /// Mirror of `WsLobbyHub::server_host`, for the capacity in the list.
    server_host: bool,
    measured: Option<Measured>,
    relay_members: HashMap<String, usize>,
}

/// A running (or just exited) server-hosted room's child. The process itself
/// is owned by `task`, which waits on it and logs its exit; `kill` asks that
/// task to kill and reap it. One owner means kill-vs-exit cannot race on the
/// `Child`.
struct HostChild {
    kill: tokio::sync::oneshot::Sender<()>,
    task: tokio::task::JoinHandle<()>,
}

#[derive(Clone, Default)]
pub struct WsLobbyHub {
    inner: Arc<Mutex<HubInner>>,
    /// GeoIP country reader (None = flags off). Shared, read-only.
    geoip: Arc<Option<maxminddb::Reader<Vec<u8>>>>,
    /// `DISCORD_REQUIRED`: a connection with no signed-in account may do
    /// nothing but `hello` / `ping`, is sent no lobby or player data, and is
    /// dropped if it has not signed in within `LOGIN_GRACE`.
    require_login: bool,
    /// Server-hosted rooms can run here (`Config::server_host_available`).
    /// Held on the hub, like `require_login`, so `create` / `set_match_caps`
    /// (which only see the hub) can gate on it and `welcome` can advertise it.
    server_host: bool,
    /// Connection and room caps (`Config::lobby_limits`).
    limits: LobbyLimits,
    /// A room-list broadcast is scheduled (`broadcast_list` coalesces).
    list_pending: Arc<AtomicBool>,
}

/// How long a fresh connection has to present a valid session when
/// `DISCORD_REQUIRED` is on.
const LOGIN_GRACE: std::time::Duration = std::time::Duration::from_secs(15);

impl HubInner {
    /// Record a relayed line and hand back its id, which goes out with the
    /// message so a client can later report exactly this one.
    fn remember_chat(
        &mut self,
        from_account: &str,
        from_name: &str,
        text: &str,
        scope: &str,
        lobby_id: &str,
        game_name: &str,
    ) -> String {
        let id = format!("{:x}", self.next_chat_id);
        self.next_chat_id += 1;
        self.chat_ring.push_back(ChatLine {
            id: id.clone(),
            from_account: from_account.to_string(),
            from_name: from_name.to_string(),
            text: text.to_string(),
            scope: scope.to_string(),
            lobby_id: lobby_id.to_string(),
            game_name: game_name.to_string(),
        });
        while self.chat_ring.len() > CHAT_RING_MAX {
            self.chat_ring.pop_front();
        }
        id
    }

    /// The reported line, plus the lines before it from the same room.
    ///
    /// Same room only: pulling context across rooms would put unrelated
    /// people's chat into a moderation record about someone else, which is
    /// both useless and a privacy cost with nothing to show for it.
    fn chat_with_context(&self, message_id: &str) -> Option<(ChatLine, String)> {
        let at = self.chat_ring.iter().position(|l| l.id == message_id)?;
        let line = self.chat_ring[at].clone();
        let start = at.saturating_sub(CHAT_CONTEXT_LINES);
        let context = self
            .chat_ring
            .iter()
            .take(at)
            .skip(start)
            .filter(|l| l.scope == line.scope && l.lobby_id == line.lobby_id)
            .map(|l| format!("{}: {}", l.from_name, l.text))
            .collect::<Vec<_>>()
            .join("\n");
        Some((line, context))
    }
}

impl Default for HubInner {
    fn default() -> Self {
        Self {
            require_login: false,
            clients: HashMap::new(),
            lobbies: HashMap::new(),
            chat_ring: VecDeque::new(),
            next_chat_id: 1,
            next_session: 1,
            probe_grants: HashMap::new(),
            host_children: HashMap::new(),
            cap: CapacityConfig::default(),
            server_host: false,
            measured: None,
            relay_members: HashMap::new(),
        }
    }
}

impl WsLobbyHub {
    pub fn new() -> Self {
        Self::default()
    }

    /// Require every connection to be signed in to a Discord account.
    pub fn with_server_host(mut self, available: bool) -> Self {
        self.server_host = available;
        self.inner
            .try_lock()
            .expect("hub is not shared yet at construction")
            .server_host = available;
        self
    }

    /// Connection and room caps (`Config::lobby_limits` in production).
    pub fn with_limits(mut self, limits: LobbyLimits) -> Self {
        self.limits = limits;
        self
    }

    /// The match budget (`CapacityConfig::from_env` in production).
    pub fn with_capacity(self, cap: CapacityConfig) -> Self {
        self.inner.try_lock().expect("hub is not shared yet at construction").cap = cap;
        self
    }

    pub fn with_require_login(mut self, required: bool) -> Self {
        self.require_login = required;
        self.inner
            .try_lock()
            .expect("hub is not shared yet at construction")
            .require_login = required;
        self
    }

    /// A hub that resolves each client's country from a MaxMind Country
    /// database. A missing or unreadable file is logged and flags stay off;
    /// nothing else about the lobby depends on it.
    pub fn with_geoip(path: Option<&str>) -> Self {
        let mut hub = Self::default();
        match path {
            Some(p) => match maxminddb::Reader::open_readfile(p) {
                Ok(r) => {
                    info!(path = p, "GeoIP country database loaded; flags on");
                    hub.geoip = Arc::new(Some(r));
                }
                Err(e) => warn!(path = p, error = %e, "GeoIP database not loaded; no flags"),
            },
            /* Not an error, and no longer "no flags": the built-in table is
             * compiled in and covers every deployment with nothing to
             * install. GEOIP_DB_PATH is an accuracy upgrade, not a
             * prerequisite. */
            None => {
                let (v4, v6) = crate::ip_country::range_counts();
                info!(
                    ipv4_ranges = v4,
                    ipv6_ranges = v6,
                    "GEOIP_DB_PATH not set; using the built-in RIR country table"
                );
            }
        }
        hub
    }

    /// Country (alpha-2, upper case) for a peer IP, or "" when the lookup
    /// cannot say: a private / loopback address, an unparsable one, or an
    /// address no table covers.
    ///
    /// The built-in RIR table always answers; GEOIP_DB_PATH adds MaxMind on
    /// top and takes precedence where it has a record.
    pub fn country_for(&self, ip: &str) -> String {
        let Ok(addr) = ip.trim().parse::<std::net::IpAddr>() else {
            debug!(ip, "geoip: unparsable peer address; no flag");
            return String::new();
        };
        /* Answered FIRST, before either table, so both paths obey it. A
         * private address has no country in any database, and this is the
         * usual reason flags are missing -- in testing, and in production
         * behind a reverse proxy, where every peer arrives as the proxy's
         * loopback address. */
        let private = match addr {
            std::net::IpAddr::V4(v4) => {
                v4.is_private() || v4.is_loopback() || v4.is_link_local() || v4.is_unspecified()
            }
            std::net::IpAddr::V6(v6) => {
                v6.is_loopback()
                    || v6.is_unspecified()
                    || (v6.segments()[0] & 0xfe00) == 0xfc00
                    || (v6.segments()[0] & 0xffc0) == 0xfe80
            }
        };
        if private {
            debug!(ip, "geoip: private/loopback peer address; no flag");
            return String::new();
        }
        let Some(reader) = self.geoip.as_ref() else {
            /* No MaxMind configured: the built-in table answers, so a
             * deployment that installs nothing still shows flags. */
            return builtin_country(addr);
        };
        /* MaxMind is configured, so it wins -- it is the more accurate answer
         * and the operator asked for it. The built-in table still backs it up
         * where the database has no record, so adding MaxMind can only ever
         * improve coverage, never reduce it. */
        let from_db = match reader.lookup(addr) {
            Ok(found) => match found.decode::<maxminddb::geoip2::Country>() {
                Ok(Some(c)) => c
                    .country
                    .iso_code
                    .map(|s| s.to_ascii_uppercase())
                    .unwrap_or_default(),
                _ => String::new(),
            },
            Err(_) => String::new(),
        };
        if !from_db.is_empty() {
            return from_db;
        }
        debug!(ip, "geoip: no MaxMind record; falling back to the built-in table");
        builtin_country(addr)
    }

    pub async fn client_count(&self) -> usize {
        self.inner.lock().await.clients.len()
    }

    pub async fn lobby_count(&self) -> usize {
        self.inner.lock().await.lobbies.len()
    }

    /// Lobbies that have completed at least one `start` (in-match / rematch).
    pub async fn match_count(&self) -> usize {
        self.inner
            .lock()
            .await
            .lobbies
            .values()
            .filter(|l| l.started)
            .count()
    }

    /// Live lobby counts keyed by `game_name` (for `/stats` only).
    pub async fn counts_by_game(&self) -> BTreeMap<String, usize> {
        let g = self.inner.lock().await;
        let mut out = BTreeMap::new();
        for lobby in g.lobbies.values() {
            *out.entry(lobby.game_name.clone()).or_insert(0) += 1;
        }
        out
    }

    /// Live in-match lobby counts keyed by `game_name` (for `/stats` only).
    pub async fn match_counts_by_game(&self) -> BTreeMap<String, usize> {
        let g = self.inner.lock().await;
        let mut out = BTreeMap::new();
        for lobby in g.lobbies.values().filter(|l| l.started) {
            *out.entry(lobby.game_name.clone()).or_insert(0) += 1;
        }
        out
    }
}

pub fn ws_router() -> Router<AppState> {
    Router::new()
        .route("/", get(ws_upgrade))
        .route("/ws", get(ws_upgrade))
}

/// The client address to attribute this connection to.
///
/// The TCP peer, unless the server is explicitly configured to sit behind a
/// reverse proxy -- in which case the first entry of `X-Forwarded-For` is the
/// original client and the TCP peer is the proxy. Gated on config and never
/// on the header's presence: the header is trivially spoofable by anyone
/// reaching the server directly, so honouring it unasked would let a client
/// pick its own flag. Even when configured, only a loopback peer (the proxy on
/// this machine) is believed: the port can also be open to clients that dial
/// it directly (desktop builds), and their header is theirs to forge.
fn client_ip_for(headers: &HeaderMap, addr: &SocketAddr, trust_proxy: bool) -> String {
    if trust_proxy && addr.ip().is_loopback() {
        if let Some(fwd) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
            /* The right-most entry: the one our own proxy wrote. Our nginx
             * overwrites the header with $remote_addr (one entry); were it
             * ever changed to append, the left-most would be whatever the
             * client sent, and a client could pick its address (caps, bans).
             * Only an address: anything else would be stored, logged and
             * compared as this client's address. */
            let first = fwd.rsplit(',').next().unwrap_or("").trim();
            if let Ok(ip) = first.parse::<std::net::IpAddr>() {
                return ip.to_string();
            }
        }
    }
    addr.ip().to_string()
}

async fn ws_upgrade(
    ws: WebSocketUpgrade,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    State(state): State<AppState>,
) -> impl IntoResponse {
    let peer_ip = client_ip_for(&headers, &addr, state.config.trust_proxy_header);
    ws.max_message_size(LOBBY_MAX_MESSAGE)
        .max_frame_size(LOBBY_MAX_MESSAGE)
        .on_upgrade(move |socket| handle_socket(socket, peer_ip, state))
}

#[derive(Debug, Deserialize)]
struct InMsg {
    op: String,
    #[serde(default)]
    display_name: Option<String>,
    /// Our own session JWT, from POST /auth/discord/poll. OPTIONAL, and its
    /// absence is the whole compatibility story: a client that has never heard
    /// of Discord simply does not send it and is a guest, exactly as before.
    #[serde(default)]
    session: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    game_name: Option<String>,
    /// Release version / build pin for this game (create / join / list filter).
    #[serde(default)]
    game_version: Option<String>,
    /// Disc TOC fingerprint (create / join). Lowercase hex SHA-256, 64 chars.
    #[serde(default)]
    disc_fp: Option<String>,
    /// `rom_ticket`: "upload" (the leader) or "download" (a member).
    #[serde(default)]
    want: Option<String>,
    #[serde(default)]
    password: Option<String>,
    #[serde(default)]
    max_slots: Option<u32>,
    /// create: open a spectator gallery (default off).
    allow_spectators: Option<bool>,
    /// create: the room can be joined while its match runs (default off).
    #[serde(default)]
    late_join: Option<bool>,
    /// match_state: a match is running (true) / the room is back in the
    /// waiting room (false). Host only.
    #[serde(default)]
    running: Option<bool>,
    #[serde(default)]
    host_bind: Option<String>,
    /// Host STUN advertise update (`set_host_endpoint`).
    #[serde(default)]
    host_endpoint: Option<String>,
    /// automatch `queue`: this client can run host-as-relay over ICE.
    #[serde(default)]
    ice_relay: Option<bool>,
    /// Optional LAN UDP endpoints alongside `set_host_endpoint`.
    #[serde(default)]
    lan_endpoints: Option<Vec<String>>,
    #[serde(default)]
    guest_bind: Option<String>,
    #[serde(default)]
    lobby_id: Option<String>,
    #[serde(default)]
    to_player_id: Option<String>,
    #[serde(default)]
    r#type: Option<i32>,
    #[serde(default)]
    flag: Option<i32>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    ready: Option<bool>,
    /// Peer BIOS capability advertise (attached to set_ready).
    #[serde(default)]
    bios_offer: Option<Value>,
    /// Peer installed-package catalog (attached to set_ready).
    #[serde(default)]
    mod_offer: Option<Value>,
    /// Peer memory-card offer (attached to set_ready).
    #[serde(default)]
    memcard_offer: Option<Value>,
    /// Host sim settings blob (aspect, turbo_loads, bios_hle, input_delay, …).
    #[serde(default)]
    match_caps: Option<Value>,
    #[serde(default)]
    slot: Option<usize>,
    /// Host slot move: source index (paired with `to_slot`).
    #[serde(default)]
    from_slot: Option<usize>,
    /// Seat self-service: target seat of a `seat_move` / `seat_swap_request`.
    #[serde(default)]
    target_slot: Option<usize>,
    /// Seat swap verdict (`seat_swap_answer`).
    #[serde(default)]
    accept: Option<bool>,
    /// Seat swap: the player who asked (echoed back on the answer).
    #[serde(default)]
    asker_player_id: Option<String>,
    /// Host slot move: destination index (paired with `from_slot` or `slot`).
    #[serde(default)]
    to_slot: Option<usize>,
    /// Waiting-room ICE path: `direct` | `relay` | `fail` (`path_report`).
    #[serde(default)]
    path: Option<String>,
    /// `path_report` only: the ICE candidate type in use ("host" | "srflx" |
    /// "prflx" | "relay"). Logged, never acted on.
    #[serde(default)]
    ice: Option<String>,
    #[serde(default)]
    error: Option<String>,
    /* ---- automatch ---- */
    /// Titles this ticket will accept, in the client's preference order. A
    /// launcher that knows one game sends one entry; the server must not
    /// assume that.
    #[serde(default)]
    titles: Option<Vec<InTitle>>,
    /// Which queue, when the client already picked one.
    #[serde(default)]
    ruleset_id: Option<String>,
    /// The client asserting it will boot vanilla -- its own verdict, kept as
    /// a first gate. It is no longer the only thing the server has: see
    /// `mod_exempt`, which carries the evidence the verdict was computed from
    /// so the server can apply the allowlist itself.
    #[serde(default)]
    mods_enabled: Option<bool>,
    /// Every cosmetic exemption the ticket relies on, as `id@version#sha256`.
    ///
    /// A mod that only changes what a machine draws may be run by one player
    /// alone; one that touches the simulation may not. Which is which is the
    /// ruleset's call, so the client declares what it is relying on and the
    /// server checks it against `match_caps.mod_cosmetic_allow`. Absent or
    /// empty means "none claimed", which is what every client older than this
    /// field sends and is exactly as safe as before.
    #[serde(default)]
    mod_exempt: Option<Vec<String>>,
    /* `desync_report` only. The client sends mod_exempt as a STRING here
     * rather than the array the ticket uses, because a report is one flat row
     * and the ';'-joined form is what goes in the column. */
    #[serde(default)]
    tick: Option<i64>,
    #[serde(default)]
    partition: Option<String>,
    #[serde(default)]
    mine: Option<String>,
    #[serde(default)]
    theirs: Option<String>,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    mod_exempt_text: Option<String>,
    /* `chat_report`: which line, why, and an optional sentence for a human.
     * The TEXT is never taken from the client -- the server looks up what it
     * relayed under this id. */
    #[serde(default)]
    mid: Option<String>,
    /* Several messages at once: harassment is usually a burst, and making
     * somebody file six reports to describe one incident produces six rows
     * that each look minor. `mid` remains accepted so an older client still
     * reports. */
    #[serde(default)]
    mids: Option<Vec<String>>,
    /// `set_blocks`: opaque account ids this client will not be matched with,
    /// shown, or joined by.
    accounts: Option<Vec<String>>,
    #[serde(default)]
    game: Option<String>,
    #[serde(default)]
    platform: Option<String>,
    #[serde(default)]
    server: Option<String>,
    #[serde(default)]
    lobby: Option<String>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    note: Option<String>,
    /// Echoed on `automatch_accept` so a late answer to a lapsed offer is
    /// recognisably late rather than applied to the next one.
    #[serde(default)]
    match_id: Option<String>,
    /// Round trip in milliseconds, measured and reported by the client.
    /// Accepted on `automatch_rtt` and on `automatch_queue`.
    #[serde(default)]
    rtt_ms: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
struct InTitle {
    #[serde(default)]
    game_name: String,
    #[serde(default)]
    game_version: String,
    #[serde(default)]
    disc_fp: String,
    #[serde(default)]
    ruleset_id: String,
    #[serde(default)]
    max_slots: Option<usize>,
}

/* ---- client-supplied display strings ------------------------------------
 * Every name a client sends is rebroadcast to its peers -- `display_name`
 * becomes chat's `from` and the seat/players-online rows, `name` is the room
 * title in `lobby_list`, `game_name` scopes both. They used to be assigned
 * raw, at three separate sites (`hello`, `create`, `join`), while a chat LINE
 * three functions away was capped, control-stripped and filtered. One gate,
 * applied once at the deserialization boundary, is what stops the next
 * handler from forgetting: see sanitize_in_place below. */

/// The name gate lives in `names` so the Discord login path shares it rather
/// than growing a second copy. Re-exported here under the names this file has
/// always used.
fn sanitize_name(s: Option<String>) -> Option<String> {
    crate::names::sanitize(s)
}

/// A name that trips the word list is REFUSED, not masked. See `names`.
fn name_is_refused(name: &str) -> bool {
    crate::names::is_refused(name)
}

/// A password is VALIDATED, never rewritten.
///
/// Sanitizing one is worse than refusing it: silently dropping a character
/// leaves the host with a password that is not the one they typed, and both
/// sides then disagree about a secret. Nothing here is ever shown to a peer
/// (only `has_password`, and the value itself is salted and hashed), so the
/// filter has no business in it -- this only rejects what no honest client
/// can produce.
const PASSWORD_MAX_BYTES: usize = 128;

fn password_is_invalid(pw: &str) -> bool {
    pw.len() > PASSWORD_MAX_BYTES || pw.chars().any(|c| c.is_control())
}

impl InMsg {
    /// The gate: every client-supplied string is cleaned or refused HERE, once,
    /// before any handler runs.
    ///
    /// `Some(code)` refuses the whole message -- the caller answers with that
    /// error and dispatches nothing, so a bad name cannot ride in on a
    /// `create` or a `join` only to be refused after the room exists.
    fn sanitize_in_place(&mut self) -> Option<&'static str> {
        self.display_name = sanitize_name(self.display_name.take());
        self.name = sanitize_name(self.name.take());
        /* A title is a SCOPING KEY, not prose: clients filter the lobby list
         * and the server chat by string equality on it. Masking or refusing it
         * would silently split one game into two sets of rooms that cannot see
         * each other, so it gets the hygiene pass and nothing more. */
        self.game_name = sanitize_name(self.game_name.take());

        if matches!(self.display_name.as_deref(), Some(n) if name_is_refused(n)) {
            return Some("name_rejected");
        }
        if matches!(self.name.as_deref(), Some(n) if name_is_refused(n)) {
            return Some("lobby_name_rejected");
        }
        if matches!(self.password.as_deref(), Some(pw) if password_is_invalid(pw)) {
            return Some("password_invalid");
        }
        /* The version is a scoping key shown in the public room list: a
         * release tag, never prose. Refused, not rewritten: two clients must
         * not end up "matching" on what was left of two different strings. */
        let versions = self
            .game_version
            .iter()
            .chain(self.titles.iter().flatten().map(|t| &t.game_version));
        if versions.into_iter().any(|v| !game_version_is_valid(v)) {
            return Some("bad_game_version");
        }
        if let Some(titles) = self.titles.as_mut() {
            titles.truncate(8);
        }
        /* Ids are UUIDs: anything longer is nobody's, so it is absent. */
        for id in [
            &mut self.lobby_id,
            &mut self.to_player_id,
            &mut self.asker_player_id,
            &mut self.match_id,
            &mut self.mid,
            &mut self.ruleset_id,
        ] {
            if id.as_ref().is_some_and(|s| s.len() > ID_MAX_BYTES) {
                *id = None;
            }
        }
        if let Some(mids) = self.mids.as_mut() {
            mids.retain(|m| m.len() <= ID_MAX_BYTES);
        }
        None
    }
}

/// A `game_version` a client may send: empty (read as "dev"), or a short
/// release tag of `[0-9A-Za-z._+-]`.
fn game_version_is_valid(v: &str) -> bool {
    let v = v.trim();
    v.len() <= GAME_VERSION_MAX
        && v.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'-'))
}

fn sanitize_match_caps(caps: Option<Value>) -> Option<Value> {
    let Some(v) = caps else {
        return None;
    };
    if !v.is_object() {
        return None;
    }
    let mut v = v;
    /* Every online match is carried by the host over ICE. A host that did not
     * ask for it (an older launcher with the opt-in left off, a saved
     * setting) or asked for the forwarded-port relay is put on it here, so
     * the caps the room is told -- and the guests build their ICE agents
     * from -- say so. Done before the size check: it only ever adds the two
     * short keys. */
    if let Some(o) = v.as_object_mut() {
        /* "server": the room asked for this server's WebSocket relay
         * (ws_relay.rs) -- browsers cannot speak ICE to a desktop host. Kept
         * as asked; everything else is put on the host's ICE hub. */
        let via_server = o.get("relay_via").and_then(|x| x.as_str()) == Some("server");
        /* "host": who is the match authority. Only "server" (this server
         * spawns a headless game process) and "player" (the creator's own
         * client, today's behaviour) mean anything; every other value, or a
         * non-string, is dropped so a stray key cannot reach the launch. */
        let host = o.get("host").and_then(|x| x.as_str()).map(str::to_owned);
        o.remove("host");
        let server_hosted = host.as_deref() == Some("server");
        if let Some(h) = host.filter(|h| h == "server" || h == "player") {
            o.insert("host".into(), Value::from(h));
        }
        /* A server-hosted room has nobody a guest could dial or ICE-connect
         * to: its authority is only reachable through this server's relay. */
        let via_server = via_server || server_hosted;
        o.insert("relay".into(), Value::from("host"));
        o.insert("relay_via".into(), Value::from(if via_server { "server" } else { "ice" }));
        /* "direct": the host's page decided every guest has a browser-to-browser
         * link (W2). Normalised to the number 1 (true or 1 asked for it),
         * otherwise removed; meaningless in a server-hosted room. */
        let direct = match o.remove("direct") {
            Some(Value::Bool(b)) => b,
            Some(Value::Number(n)) => n.as_i64() == Some(1) || n.as_f64() == Some(1.0),
            _ => false,
        };
        if direct && !server_hosted {
            o.insert("direct".into(), Value::from(1));
        }
        /* "local_players": how many local players each member may add
         * (further people at the same computer). Clamped to 3; 0, absent or
         * anything else is none and the key is removed. */
        let local = match o.remove("local_players") {
            Some(Value::Bool(b)) => i64::from(b),
            Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
            _ => 0,
        };
        if local >= 1 {
            o.insert("local_players".into(), Value::from(local.min(MAX_LOCAL_PLAYERS as i64)));
        }
    }
    let s = v.to_string();
    if s.len() > 4096 {
        return None;
    }
    Some(v)
}

fn sanitize_bios_offer(offer: Option<Value>) -> Option<Value> {
    let Some(v) = offer else {
        return None;
    };
    if !v.is_object() {
        return None;
    }
    let s = v.to_string();
    if s.len() > 512 {
        return None;
    }
    Some(v)
}

fn sanitize_memcard_offer(offer: Option<Value>) -> Option<Value> {
    let Some(v) = offer else {
        return None;
    };
    if !v.is_object() {
        return None;
    }
    let s = v.to_string();
    if s.len() > 256 {
        return None;
    }
    Some(v)
}

fn sanitize_mod_offer(offer: Option<Value>) -> Option<Value> {
    let Some(v) = offer else {
        return None;
    };
    if !v.is_object() {
        return None;
    }
    let s = v.to_string();
    if s.len() > 2048 {
        return None;
    }
    Some(v)
}

/// Whether match caps ask for a server-hosted room (`"host": "server"`).
/// `sanitize_match_caps` has already reduced the key to "server" / "player".
fn caps_server_host(caps: &Option<Value>) -> bool {
    caps.as_ref().and_then(|c| c.get("host")).and_then(|v| v.as_str()) == Some("server")
}

/// The custom ROM caps name (`nhl94.rom.sha`, rom_cache.rs), when they name a
/// valid SHA-256. The room's own is `room_rom_sha`.
fn caps_rom_sha(caps: &Option<Value>) -> Option<String> {
    let sha = caps.as_ref()?.get("nhl94")?.get("rom")?.get("sha")?.as_str()?;
    crate::rom_cache::is_sha(sha).then(|| sha.to_string())
}

/// The room's custom ROM: what its caps name, and only when that is also the
/// room's disc fingerprint (the image every member joined with).
fn room_rom_sha(l: &Lobby) -> Option<String> {
    caps_rom_sha(&l.match_caps).filter(|sha| *sha == l.disc_fp)
}

/// The room list's view of a custom ROM room: its SHA-256 (the fingerprint a
/// joiner must bring), a display name and the size, so a page can offer to
/// fetch it before joining. None for a room on the original image.
fn room_rom_row(l: &Lobby) -> Option<Value> {
    let sha = room_rom_sha(l)?;
    let rom = l.match_caps.as_ref()?.get("nhl94")?.get("rom")?;
    /* Shown to everybody in the room list: the same rules as room names. */
    let name = crate::names::sanitize(rom.get("name").and_then(|v| v.as_str()).map(|s| s.chars().take(40).collect()))
        .filter(|n| !crate::names::is_refused(n))
        .unwrap_or_default();
    let size = rom
        .get("size")
        .and_then(|v| v.as_u64())
        .filter(|n| (crate::rom_cache::ROM_MIN as u64..=crate::rom_cache::ROM_MAX as u64).contains(n))
        .unwrap_or(0);
    Some(json!({ "sha": sha, "name": name, "size": size }))
}

/// Whether match caps describe a direct room (`direct: 1`, player-hosted).
/// `sanitize_match_caps` has already normalised the key.
fn caps_direct(caps: &Option<Value>) -> bool {
    !caps_server_host(caps)
        && caps.as_ref().and_then(|c| c.get("direct")).and_then(|v| v.as_i64()) == Some(1)
}

/// Local players one member may add at most (four people at a computer).
const MAX_LOCAL_PLAYERS: usize = 3;

/// `match_caps.local_players` as `sanitize_match_caps` left it: 0..=3.
fn caps_local_players(caps: &Option<Value>) -> usize {
    caps.as_ref()
        .and_then(|c| c.get("local_players"))
        .and_then(|v| v.as_i64())
        .map_or(0, |n| n.clamp(0, MAX_LOCAL_PLAYERS as i64) as usize)
}

/// What a match started with these caps costs: a direct room is budgeted as
/// `Ice` (no relay cost) even though it starts `relay_via: "server"`.
fn start_kind(caps: &Option<Value>) -> MatchKind {
    if caps_direct(caps) {
        MatchKind::Ice
    } else {
        match_kind(caps)
    }
}

/// Caps with a server-host ask turned back into a player-hosted room. Used
/// where hosting is unavailable and the request is not refused outright.
fn strip_server_host(caps: Option<Value>) -> Option<Value> {
    let mut caps = caps;
    if let Some(o) = caps.as_mut().and_then(|c| c.as_object_mut()) {
        o.insert("host".into(), Value::from("player"));
    }
    caps
}

/// The one error shape for asking for server hosting that is not available.
fn server_host_unavailable_json() -> String {
    json!({ "op": "error", "code": "server_host_unavailable", "ok": false }).to_string()
}

impl Lobby {
    /// This room's match authority is a headless process the server spawns
    /// (wire slot 0, no human); every human is a guest at lobby seat + 1.
    fn server_hosted(&self) -> bool {
        caps_server_host(&self.match_caps)
    }

    /// Whether this room's UDP endpoints may be shown to anybody. A room
    /// carried by this server's relay or over ICE (every room with caps:
    /// `sanitize_match_caps` sets `relay_via`) dials no endpoint, so its
    /// creator's and guest's addresses stay private. Only a legacy room
    /// without caps still shows them.
    fn shows_endpoints(&self) -> bool {
        !matches!(
            self.match_caps.as_ref().and_then(|c| c.get("relay_via")).and_then(|v| v.as_str()),
            Some("server" | "ice")
        )
    }

    /// (host_endpoint, lan_endpoints, guest_endpoint) as peers may see them.
    fn shown_endpoints(&self) -> (&str, &[String], &str) {
        if self.shows_endpoints() {
            (&self.host_endpoint, &self.lan_endpoints, &self.guest_endpoint)
        } else {
            ("", &[], "")
        }
    }

    /// The relay (wire slot, is_host) kind this room's current match runs
    /// as: what `start` fixed (`run_kind`), not what the caps say now.
    fn runs_server_hosted(&self) -> bool {
        match self.run_kind {
            Some(k) => k == MatchKind::Server,
            None => self.server_hosted(),
        }
    }

    /// The relay (wire slot, is_host) for a human of this room, or why not.
    ///
    /// Player-hosted: the wire slot is the lobby seat and only works when the
    /// relay hub is seat 0. Server-hosted: slot 0 belongs to the spawned
    /// process, so every human -- the creator too -- is a plain guest at
    /// seat + 1 and none of them is the relay host.
    /// The player sits where the running match's launch put it: only then
    /// is its wire slot its own (a player who left and sat down again, or
    /// changed seats, would take someone else's place in the match).
    fn in_launch_seat(&self, player_id: &str) -> bool {
        self.match_players
            .iter()
            .any(|(p, seat)| p == player_id && self.seat_of(player_id) == Some(*seat))
    }

    /// Seated for the next match of a running server-hosted match it is not
    /// part of (`waits_for_next_match`).
    fn waits_out(&self, player_id: &str) -> bool {
        relay_match_running(self) && self.runs_server_hosted() && !self.in_launch_seat(player_id)
    }

    fn relay_slot_for(&self, player_id: &str) -> Result<(u8, bool), &'static str> {
        let seat = self.seat_of(player_id);
        if self.runs_server_hosted() {
            return match seat {
                Some(seat) if seat < self.slots.len() => Ok((seat as u8 + 1, false)),
                Some(_) => Err("spectator"),
                None => Err("bad_seat"),
            };
        }
        match (seat, self.seat_of(self.relay_host())) {
            (Some(seat), Some(0)) if seat < self.slots.len() => {
                Ok((seat as u8, player_id == self.relay_host()))
            }
            (Some(_), Some(0)) => Err("spectator"),
            _ => Err("bad_seat"),
        }
    }

    /// The player id whose process runs the relay hub: the host, unless an
    /// automatch room recorded a chosen relay seat.
    fn relay_host(&self) -> &str {
        if self.relay_host_player_id.is_empty() {
            &self.host_player_id
        } else {
            &self.relay_host_player_id
        }
    }

    /// The seat array a seat index addresses, and the index within it.
    fn seat_parts(&self, seat: usize) -> Option<(&Vec<Option<Slot>>, usize)> {
        if is_spectator_seat(seat) {
            let i = seat - SPECTATOR_SLOT_BASE;
            (i < self.spectators.len()).then_some((&self.spectators, i))
        } else {
            (seat < self.slots.len()).then_some((&self.slots, seat))
        }
    }

    fn seat(&self, seat: usize) -> Option<&Option<Slot>> {
        self.seat_parts(seat).map(|(v, i)| &v[i])
    }

    fn seat_mut(&mut self, seat: usize) -> Option<&mut Option<Slot>> {
        if is_spectator_seat(seat) {
            self.spectators.get_mut(seat - SPECTATOR_SLOT_BASE)
        } else {
            self.slots.get_mut(seat)
        }
    }

    /// Every seated participant, players first. Use this wherever the question
    /// is "who is in this room" -- membership, name collisions, broadcasts --
    /// and `slots` only where the question is "who is playing".
    fn everyone(&self) -> impl Iterator<Item = &Slot> {
        self.slots.iter().flatten().chain(self.spectators.iter().flatten())
    }

    fn everyone_mut(&mut self) -> impl Iterator<Item = &mut Slot> {
        self.slots
            .iter_mut()
            .flatten()
            .chain(self.spectators.iter_mut().flatten())
    }

    /// The connections in this room (players and gallery): a local player is a
    /// seat of its owner's connection, not a member, so it is left out. Use
    /// this for broadcasts, "who is here", and the capacity budget.
    fn member_ids(&self) -> Vec<String> {
        self.everyone()
            .filter(|s| s.local_of.is_none())
            .map(|s| s.player_id.clone())
            .collect()
    }

    /// Seated players without the local ones: the computers that play.
    fn computer_count(&self) -> usize {
        self.slots.iter().flatten().filter(|s| s.local_of.is_none()).count()
    }

    /// The seats of `owner`'s local players (player table only).
    fn locals_of<'a>(&'a self, owner: &'a str) -> impl Iterator<Item = usize> + 'a {
        self.slots.iter().enumerate().filter_map(move |(i, s)| {
            s.as_ref().filter(|s| s.local_of.as_deref() == Some(owner)).map(|_| i)
        })
    }

    /// Whether a seat holds a local player.
    fn is_local_seat(&self, seat: usize) -> bool {
        self.seat(seat)
            .and_then(|c| c.as_ref())
            .is_some_and(|s| s.local_of.is_some())
    }

    /// Players of a player-hosted room need seat 0 for the leader (the relay
    /// hub is session slot 0); a server-hosted room's seat 0 is anybody's.
    fn seat_reserved_for_leader(&self, seat: usize) -> bool {
        seat == 0 && !self.server_hosted()
    }

    /// How many local players each member may add (`match_caps.local_players`,
    /// clamped to 3; 0 = none).
    fn local_limit(&self) -> usize {
        caps_local_players(&self.match_caps)
    }

    /// Which seat a player occupies, in the shared index namespace.
    fn seat_of(&self, player_id: &str) -> Option<usize> {
        if let Some(i) = self
            .slots
            .iter()
            .position(|s| s.as_ref().is_some_and(|s| s.player_id == player_id))
        {
            return Some(i);
        }
        self.spectators
            .iter()
            .position(|s| s.as_ref().is_some_and(|s| s.player_id == player_id))
            .map(spectator_seat)
    }

    fn spectator_count(&self) -> usize {
        self.spectators.iter().filter(|s| s.is_some()).count()
    }
}

/// `account` is the opaque, stable id behind the seat ("" for a guest),
/// resolved by the caller -- every call site already holds the hub lock, and
/// looking it up there beats copying it into five seating sites that would
/// each have to be kept in step.
/// The opaque account id behind a connection, or "" for a guest.
/// Has either of these two blocked the other?
///
/// Symmetric on purpose. A block is not a preference about who you see, it is
/// a statement that the two of you should not be put together -- and letting
/// the blocked party initiate what the blocker refused would make the setting
/// worth very little. Guests have no account and so can neither block nor be
/// blocked, which the empty-string checks below make explicit rather than
/// leaving to how HashSet happens to treat "".
fn blocked_between(g: &HubInner, a_player: &str, b_player: &str) -> bool {
    let (Some(a), Some(b)) = (g.clients.get(a_player), g.clients.get(b_player)) else {
        return false;
    };
    let a_acct = a.account.as_ref().map(|x| x.id.to_string()).unwrap_or_default();
    let b_acct = b.account.as_ref().map(|x| x.id.to_string()).unwrap_or_default();
    (!b_acct.is_empty() && a.blocks.contains(&b_acct))
        || (!a_acct.is_empty() && b.blocks.contains(&a_acct))
}

fn account_of(g: &HubInner, player_id: &str) -> String {
    g.clients
        .get(player_id)
        .and_then(|c| c.account.as_ref())
        .map(|a| a.id.to_string())
        .unwrap_or_default()
}

fn slot_json(i: usize, slot: &Slot, account: &str) -> Value {
    let mut row = json!({
        "slot": i,
        "player_id": slot.player_id,
        /* Stable across the peer's reconnect and rename, unlike either name
         * beside it -- this is what a client-side block list can key on. */
        "account": account,
        "display_name": slot.display_name,
        "ready": slot.ready,
    });
    if let Some(offer) = &slot.bios_offer {
        row["bios_offer"] = offer.clone();
    }
    if let Some(offer) = &slot.mod_offer {
        row["mod_offer"] = offer.clone();
    }
    if let Some(offer) = &slot.memcard_offer {
        row["memcard_offer"] = offer.clone();
    }
    if !slot.country.is_empty() {
        row["country"] = json!(slot.country);
    }
    /* A local player's row names its owner; its Ready is the owner's. */
    if let Some(owner) = &slot.local_of {
        row["local_of"] = json!(owner);
    }
    // The guest's latest path_report and whether host_relay_decision would still
    // trust it, so a host-relay room can show which guests have proven they
    // reach the host before Play (WS_LOBBY.md "Host relay").
    if let Some(path) = &slot.ice_path {
        row["path"] = json!(path);
        row["path_fresh"] = json!(slot
            .ice_path_at
            .is_some_and(|at| at.elapsed() <= HOST_RELAY_PATH_FRESH));
    }
    row
}

#[derive(Serialize)]
struct LobbyListRow<'a> {
    lobby_id: &'a str,
    name: &'a str,
    game_name: &'a str,
    game_version: &'a str,
    player_count: usize,
    max_slots: usize,
    has_password: bool,
    /// match_caps.lobby_kind echoed for browser badges (0 standard,
    /// 1 PSX-Link). Opaque otherwise; absent caps read as 0.
    lobby_kind: i64,
    /// Host UDP game endpoint (rewritten for peers). Clients probe RTT here.
    host_endpoint: &'a str,
    /// Same-LAN probe candidates (RFC1918 host:port).
    lan_endpoints: &'a [String],
    /// Host's country (alpha-2) from GeoIP; "" when unknown.
    host_country: String,
    /// Gallery: whether the host opened one, its size, and how many watch.
    /// A browser shows "No" or "1/4" from these.
    allow_spectators: bool,
    max_spectators: usize,
    spectator_count: usize,
    /// Join in progress: the room allows it, and a match is running now.
    late_join: bool,
    in_progress: bool,
    /// A match is running in this room and counts against the server's
    /// running-match limit. Additive: an older client ignores the key.
    playing: bool,
    /// False only for a room in progress whose gallery has no free seat: a
    /// join would be refused `full` however many player seats the launch left
    /// open (a late joiner stays in the gallery table until it leaves).
    joinable: bool,
    /// A server-hosted match runs and a player seat is free: a joiner sits
    /// down and waits for the room's next match (`waits_for_next_match`).
    /// Additive: an older client ignores the key.
    next_match_join: bool,
    /// The host's own round trip to this server in ms (what its client last
    /// reported with `automatch_rtt`), -1 when unknown. A browser estimates a
    /// room's latency as its own round trip plus this one: before joining
    /// there is no direct link to measure, and an ICE host-relay room has no
    /// host UDP port to probe. Additive: an older client ignores the key.
    host_rtt_ms: i32,
    /// A custom ROM room: `{sha, name, size}` (`room_rom_row`). Absent for
    /// the original image. Additive: an older client ignores the key.
    #[serde(skip_serializing_if = "Option::is_none")]
    rom: Option<Value>,
    /// Seconds since the room's leader last did something themselves
    /// (`touch_active`), so the others can see the leader is away and ask
    /// for the lead. Additive.
    leader_idle_s: u64,
}

/// One connected client, for the browser's "players online" panel.
#[derive(Serialize)]
struct OnlinePlayerRow {
    display_name: String,
    /// Country (alpha-2) from GeoIP; "" when unknown.
    country: String,
    /// The room this player is in ("" when browsing), and its name.
    lobby_id: String,
    lobby_name: String,
    hosting: bool,
    /// First 8 chars of the connection id, so a client can find its own
    /// row (a display name is not unique across the hub) without the hub
    /// publishing whole ids to every browser.
    tag: String,
    /// The signed-in ACCOUNT behind this connection, as an opaque id -- empty
    /// for a guest.
    ///
    /// This is `players.id`, the server's own row key, and deliberately NOT
    /// the Discord snowflake, which is never published to other players. It is
    /// also not the handle: 002_discord_identity.sql is explicit that
    /// netplay_handle is "never an identity, is not unique" and
    /// discord_username is "not our key".
    ///
    /// It exists because a client-side ignore/block list needs something that
    /// survives a reconnect AND a rename. Keyed on a name, such a list blocks
    /// whoever renames into it and frees whoever renames out -- which is worse
    /// than not having one. Opaque, stable, and useless for finding somebody
    /// off this server, which is the whole set of properties wanted.
    account: String,
    /// The title this client is browsing for ("" until its first `list`).
    game_name: String,
}

/// The built-in RIR table's answer, or "" when it has none. Private addresses
/// are filtered by the caller before this is reached.
fn builtin_country(addr: std::net::IpAddr) -> String {
    match crate::ip_country::lookup(addr) {
        Some(cc) => cc,
        None => {
            debug!(%addr, "geoip: built-in table has no record for this address");
            String::new()
        }
    }
}

/// Normalize empty / missing version to `"dev"` (local builds).
/// Normalize disc TOC fingerprint: lowercase hex, exactly 64 chars, or empty.
fn normalize_disc_fp(v: Option<String>) -> String {
    let Some(raw) = v else {
        return String::new();
    };
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() {
        return String::new();
    }
    if s.len() != 64 || !s.chars().all(|c| c.is_ascii_hexdigit()) {
        return String::new();
    }
    s
}

/// Peer mount match: when either side advertises a fingerprint, both must
/// match. Two empty values (legacy clients) skip the check.
fn disc_fp_mismatch(lobby_fp: &str, join_fp: &str) -> bool {
    if lobby_fp.is_empty() && join_fp.is_empty() {
        return false;
    }
    lobby_fp != join_fp
}

fn normalize_game_version(v: Option<String>) -> String {
    v.filter(|s| !s.trim().is_empty())
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| "dev".into())
}

fn lobby_list_json_filtered(
    hub: &HubInner,
    filter_game: Option<&str>,
    filter_version: Option<&str>,
) -> String {
    let rows: Vec<LobbyListRow> = hub
        .lobbies
        .values()
        .filter(|l| {
            /* An automatch room is not joinable and must not be shopped for.
             * It is only created at both-accept, so it never exists while
             * unjoinable -- this is the belt to that braces, so a future
             * rematch hold cannot leak one into the browser. */
            if l.automatch {
                return false;
            }
            if let Some(g) = filter_game {
                if !g.is_empty() && l.game_name != g {
                    return false;
                }
            }
            if let Some(v) = filter_version {
                if !v.is_empty() && l.game_version != v {
                    return false;
                }
            }
            true
        })
        .map(|l| LobbyListRow {
            lobby_id: &l.lobby_id,
            name: &l.name,
            game_name: &l.game_name,
            game_version: &l.game_version,
            player_count: player_count(l),
            max_slots: l.max_slots,
            has_password: l.password_hash.is_some(),
            lobby_kind: l
                .match_caps
                .as_ref()
                .and_then(|c| c.get("lobby_kind"))
                .and_then(|v| v.as_i64())
                .unwrap_or(0),
            host_endpoint: l.shown_endpoints().0,
            lan_endpoints: l.shown_endpoints().1,
            host_country: l
                .everyone()
                .find(|s| s.player_id == l.host_player_id)
                .map(|s| s.country.clone())
                .unwrap_or_default(),
            allow_spectators: l.allow_spectators,
            max_spectators: l.spectators.len(),
            spectator_count: l.spectator_count(),
            late_join: l.late_join,
            in_progress: l.late_join && l.in_match,
            playing: l.playing,
            joinable: late_room_joinable(l),
            next_match_join: waits_for_next_match(l),
            host_rtt_ms: hub
                .clients
                .get(&l.host_player_id)
                .map(|c| c.probe_rtt_ms)
                .unwrap_or(-1),
            rom: room_rom_row(l),
            leader_idle_s: hub
                .clients
                .get(&l.host_player_id)
                .map(|c| c.last_active.elapsed().as_secs())
                .unwrap_or(0),
        })
        .collect();
    /* Everyone connected, browsing or seated, so a browser can show who is
     * around to play -- an empty lobby list with three people online reads
     * very differently from an empty list with nobody. Same title filter as
     * the rows: a client of another game is not "here" for this one.
     * Additive: an older client ignores the key. */
    let mut players: Vec<OnlinePlayerRow> = hub
        .clients
        .values()
        .filter(|c| !hub.require_login || c.account.is_some())
        .filter(|c| match filter_game {
            Some(g) if !g.is_empty() => c.game_name == g,
            _ => true,
        })
        .map(|c| {
            let lobby = c.lobby_id.as_ref().and_then(|id| hub.lobbies.get(id));
            OnlinePlayerRow {
                display_name: c.display_name.clone(),
                country: c.country.clone(),
                lobby_id: lobby.map(|l| l.lobby_id.clone()).unwrap_or_default(),
                lobby_name: lobby.map(|l| l.name.clone()).unwrap_or_default(),
                hosting: lobby.is_some_and(|l| l.host_player_id == c.player_id),
                tag: c.player_id.chars().take(8).collect(),
                account: c.account.as_ref().map(|a| a.id.to_string()).unwrap_or_default(),
                game_name: c.game_name.clone(),
            }
        })
        .collect();
    players.sort_by(|a, b| a.display_name.to_lowercase().cmp(&b.display_name.to_lowercase()));
    /* Additive: an older client ignores the key. */
    json!({ "op": "lobby_list", "lobbies": rows, "players": players,
            "capacity": capacity_json(hub) })
    .to_string()
}

/// Rooms led by a connection from this address (`LobbyLimits::max_rooms_per_ip`).
fn rooms_led_from(g: &HubInner, peer_ip: &str) -> usize {
    g.lobbies
        .values()
        .filter(|l| {
            !l.automatch
                && g.clients.get(&l.host_player_id).is_some_and(|c| ip_key(&c.peer_ip) == ip_key(peer_ip))
        })
        .count()
}

fn hash_password(password: &str, salt: &[u8; 16]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(salt);
    hasher.update(password.as_bytes());
    let dig = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&dig);
    out
}

fn rewrite_endpoint(bind: &str, peer_ip: &str) -> String {
    let (host, port) = match bind.rsplit_once(':') {
        Some((h, p)) => (h, p),
        None => return bind.to_string(),
    };
    let use_host = if host.is_empty() || host == "0.0.0.0" || host == "*" || host == "::" {
        if peer_ip.is_empty() {
            "127.0.0.1"
        } else {
            peer_ip
        }
    } else {
        host
    };
    format!("{use_host}:{port}")
}

/// `rewrite_endpoint`, except that an explicit host the client does not own
/// (`endpoint_is_clients_own`) is replaced by the client's own address, so a
/// bind string cannot smuggle a third party's address into a peer's launch.
///
/// The port is a number (0 when the bind has none or a bad one): the result
/// is shown to peers, so nothing else of the client's string may ride along.
fn own_endpoint(bind: &str, peer_ip: &str) -> String {
    let (host, port) = bind.rsplit_once(':').unwrap_or(("", ""));
    let port = port.trim().parse::<u16>().unwrap_or(0);
    let ep = rewrite_endpoint(&format!("{host}:{port}"), peer_ip);
    if endpoint_is_clients_own(&ep, peer_ip) {
        return ep;
    }
    rewrite_endpoint(&format!("0.0.0.0:{port}"), peer_ip)
}

/// Validate a host-advertised UDP endpoint for list / waiting-room RTT.
fn parse_advertise_endpoint(raw: &str) -> Option<String> {
    let ep = raw.trim();
    if ep.is_empty() || ep.len() > 64 {
        return None;
    }
    let (host, port_s) = ep.rsplit_once(':')?;
    if host.is_empty()
        || host == "0.0.0.0"
        || host == "*"
        || host == "::"
        || host.contains([' ', '"', '\'', '{', '}', '\\'])
    {
        return None;
    }
    let port: u16 = port_s.parse().ok()?;
    if port == 0 {
        return None;
    }
    Some(format!("{host}:{port}"))
}

/// May this client advertise `endpoint` as where the match's relay hub is?
///
/// The endpoint is handed to the OTHER player, whose client probes it and then
/// dials it. Accepting any address would let a client aim its opponent's UDP
/// at a third party. So the host must be an IP literal (never a name, which
/// can resolve anywhere) and, for a client the server sees on a public
/// address, must be that same address: a STUN / UPnP result for a client
/// that is really reachable there is its own WebSocket address. A client the
/// server sees on a private or loopback address (LAN, or a NAT hairpin to
/// this host) is local already and may advertise any IP literal, because the
/// address its peers need is typically its public one.
fn endpoint_is_clients_own(endpoint: &str, peer_ip: &str) -> bool {
    let Some((host, _)) = endpoint.rsplit_once(':') else {
        return false;
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let Ok(ep_ip) = host.parse::<std::net::IpAddr>() else {
        return false;
    };
    let peer = peer_ip.trim();
    let peer = peer.strip_prefix("::ffff:").unwrap_or(peer);
    let Ok(peer_addr) = peer.parse::<std::net::IpAddr>() else {
        return false;
    };
    let peer_is_local = match peer_addr {
        std::net::IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        std::net::IpAddr::V6(v6) => v6.is_loopback(),
    };
    if peer_is_local {
        return true;
    }
    let ep_ip = match ep_ip {
        std::net::IpAddr::V6(v6) => v6.to_ipv4_mapped().map(std::net::IpAddr::V4).unwrap_or(ep_ip),
        v4 => v4,
    };
    ep_ip == peer_addr
}

fn is_rfc1918_host(host: &str) -> bool {
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() != 4 {
        return false;
    }
    let Ok(a) = parts[0].parse::<u8>() else {
        return false;
    };
    let Ok(b) = parts[1].parse::<u8>() else {
        return false;
    };
    if parts[2].parse::<u8>().is_err() || parts[3].parse::<u8>().is_err() {
        return false;
    }
    a == 10 || (a == 172 && (16..=31).contains(&b)) || (a == 192 && b == 168)
}

/// Cap and validate LAN advertise list (RFC1918 only, no loopback).
fn sanitize_lan_endpoints(raw: Option<Vec<String>>) -> Vec<String> {
    let mut out = Vec::new();
    let Some(list) = raw else {
        return out;
    };
    for item in list {
        let Some(ep) = parse_advertise_endpoint(&item) else {
            continue;
        };
        let host = ep.rsplit_once(':').map(|(h, _)| h).unwrap_or("");
        if host.starts_with("127.") || host == "localhost" || !is_rfc1918_host(host) {
            continue;
        }
        if out.iter().any(|e| e == &ep) {
            continue;
        }
        out.push(ep);
        if out.len() >= 4 {
            break;
        }
    }
    out
}

fn clear_lobby_ice_paths(lobby: &mut Lobby) {
    for s in lobby.everyone_mut() {
        s.ice_path = None;
        s.ice_path_at = None;
    }
}

fn normalize_ice_path(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "direct" | "host" | "srflx" | "prflx" => Some("direct"),
        "relay" => Some("relay"),
        "fail" | "failed" | "none" => Some("fail"),
        _ => None,
    }
}

/// How long a guest's waiting-room `path_report` counts (fail closed).
const HOST_RELAY_PATH_FRESH: std::time::Duration = std::time::Duration::from_secs(120);

/// Whether a match may start. The server relays nothing, so a match runs
/// through the relay host's own hub (`match_caps.relay = "host"`, WS_LOBBY.md
/// "Host relay") or it does not start:
///
/// - the ask must be there, and (legacy mode only) the relay host must have
///   advertised an endpoint -- with `relay_via: "ice"` the guests reach the
///   host through ICE and no endpoint is needed;
/// - every OTHER seated player must have proven, in the waiting room, that it
///   reaches that endpoint (`path_report` "direct", within
///   `HOST_RELAY_PATH_FRESH`);
/// - no spectator is seated, because a host hub forwards whatever reaches it
///   and nothing here would stop a spectator's packets.
///
/// `Err` carries the reason, for the log. Caps bits other than `relay` are
/// ignored; `force_turn` remains a client delay-floor hint only.
/// Whether the caps ask for host-as-relay carried over ICE
/// (`{"relay":"host","relay_via":"ice"}`). Without `relay_via` the room is a
/// legacy host-relay room (advertised endpoint + guest probe).
fn caps_relay_via_ice(caps: &Option<Value>) -> bool {
    caps.as_ref().is_some_and(|c| {
        c.get("relay").and_then(|v| v.as_str()) == Some("host")
            && c.get("relay_via").and_then(|v| v.as_str()) == Some("ice")
    })
}

fn host_relay_decision(lobby: &Lobby, caps: &Option<Value>) -> Result<&'static str, &'static str> {
    let wants_host = caps
        .as_ref()
        .and_then(|c| c.get("relay"))
        .and_then(|v| v.as_str())
        == Some("host");
    if !wants_host {
        return Err("no_host_relay_ask");
    }
    /* This server's own relay (ws_relay.rs) carries the match: every seat
     * dials the server, so there is no endpoint or path to prove. */
    if caps.as_ref().and_then(|c| c.get("relay_via")).and_then(|v| v.as_str()) == Some("server") {
        /* A player-hosted relay room runs its hub at session slot 0: its
         * relay host must sit in seat 0 (`relay_slot_for`), or every ticket
         * would be refused after the launch went out. */
        if !caps_server_host(caps) && lobby.seat_of(lobby.relay_host()) != Some(0) {
            return Err("relay_host_not_seat_0");
        }
        return Ok("server_relay");
    }
    if lobby.host_endpoint.is_empty() && !caps_relay_via_ice(caps) {
        return Err("host_relay_no_endpoint");
    }
    /* Spectators ride the host's own hub: a late-join room's gallery, or any
     * room whose host carries the match over ICE agents (a 2-seat room with
     * watchers is not a late-join room). A plain UDP host relay still has no
     * spectator path. */
    if lobby.spectator_count() > 0 && !lobby.late_join && !caps_relay_via_ice(caps) {
        return Err("host_relay_spectators");
    }
    /* A room of 3+ over ICE cannot be proven: the waiting-room probe pairs one
     * peer and reports `path_report` only at two members, and there is no
     * two-player ICE fallback to drop to. The guests build their agents to the
     * host at launch (with TURN as the fallback), so the proof is not
     * required there. Two-player rooms keep it: automatch requeues on it. */
    if caps_relay_via_ice(caps) && lobby.computer_count() > 2 {
        return Ok("host_relay");
    }
    for slot in lobby.slots.iter().flatten() {
        /* A local player has no connection to prove. */
        if slot.player_id == lobby.relay_host() || slot.local_of.is_some() {
            continue;
        }
        let fresh = slot
            .ice_path_at
            .is_some_and(|at| at.elapsed() <= HOST_RELAY_PATH_FRESH);
        if slot.ice_path.as_deref() != Some("direct") || !fresh {
            return Err("host_relay_unproven");
        }
    }
    Ok("host_relay")
}

/// How a match that may start is carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StartTransport {
    /// The relay host's own hub (`host_relay_decision` passed).
    Host,
    /// Peer-to-peer ICE between the two players, signalled over this socket
    /// (`op: signal`) with STUN and the Coturn TURN credentials this server
    /// mints (`get_turn_credentials`). Nobody needs a reachable port.
    Ice,
}

/// The transport a match starts on, or the reason it cannot start.
///
/// The host relay is preferred. When it is not available -- no ask, no
/// advertised endpoint, or a guest that has not proven it reaches it -- and
/// `allow_ice` is set, two players with nobody in the gallery fall back to
/// ICE. ICE carries exactly one peer pair and cannot mute a spectator, so a
/// room with spectators or more than two players still needs the host relay.
fn start_transport(
    lobby: &Lobby,
    caps: &Option<Value>,
    allow_ice: bool,
) -> Result<(StartTransport, &'static str), &'static str> {
    let why = match host_relay_decision(lobby, caps) {
        Ok(why) => return Ok((StartTransport::Host, why)),
        Err(why) => why,
    };
    /* A room on this server's relay (browsers) cannot fall back to ICE. */
    let via_server =
        caps.as_ref().and_then(|c| c.get("relay_via")).and_then(|v| v.as_str()) == Some("server");
    if !allow_ice || lobby.spectator_count() > 0 || via_server {
        return Err(why);
    }
    if lobby.computer_count() != 2 {
        return Err("ice_needs_two_players");
    }
    Ok((StartTransport::Ice, why))
}

/// A running match this server hosts with a free player seat: a joiner sits
/// down there and waits for the room's next match (it gets no relay ticket
/// for this one, `match_players`).
fn waits_for_next_match(l: &Lobby) -> bool {
    l.playing
        && !l.late_join
        && l.runs_server_hosted()
        /* Launched, not between `start`'s admission and its launch (a joiner
         * there would be seated into the match itself, uncounted). */
        && !l.match_players.is_empty()
        && player_count(l) < l.max_slots
        && l.slots.iter().any(|s| s.is_none())
}

/// A running late-join room seats every joiner in the gallery, so it is
/// joinable only while the gallery has a free seat.
fn late_room_joinable(lobby: &Lobby) -> bool {
    !(lobby.late_join
        && lobby.in_match
        && lobby.spectators.iter().all(|s| s.is_some()))
}

/// How a room's match is carried, which is what it costs this server.
fn match_kind(caps: &Option<Value>) -> MatchKind {
    if caps_server_host(caps) {
        MatchKind::Server
    } else if caps.as_ref().and_then(|c| c.get("relay_via")).and_then(|v| v.as_str())
        == Some("server")
    {
        MatchKind::Relay
    } else {
        MatchKind::Ice
    }
}

/// People a room's match carries: its players and gallery. A late-join room
/// may fill every open seat and gallery place while it runs, so it is
/// budgeted full.
fn match_members(l: &Lobby) -> usize {
    if l.late_join {
        l.max_slots + l.spectators.len()
    } else {
        l.member_ids().len()
    }
}

/// What runs now, not counting `except` (a rematch replaces its own room's
/// match rather than adding one).
///
/// A room counts while its match is marked running (`playing`) AND while
/// anything of it still runs here: its authority process, or members on the
/// relay. So a client that says its match ended (`match_state`) while it is
/// still relaying frees nothing, and a match the server has not been told
/// about yet is still budgeted from its seats.
fn capacity_usage(g: &HubInner, except: &str) -> Usage {
    let now = Instant::now();
    let mut u = Usage::default();
    for l in g.lobbies.values() {
        if l.lobby_id == except {
            continue;
        }
        let child = g
            .host_children
            .get(&l.lobby_id)
            .is_some_and(|c| !c.task.is_finished());
        let relay = g.relay_members.get(&l.lobby_id).copied().unwrap_or(0);
        if !(l.playing || child || relay > 0) {
            continue;
        }
        /* The relay's members include a server-hosted room's authority. */
        let humans = relay.saturating_sub(usize::from(child));
        let members = if l.playing { match_members(l).max(humans) } else { humans };
        /* What the match was started as, not what the caps say now: a room
         * cannot make its running match cheaper by changing its caps. */
        let kind = match l.run_kind.unwrap_or_else(|| match_kind(&l.match_caps)) {
            /* Its authority is gone (exited) or not spawned for this match:
             * what is left is the relay. */
            MatchKind::Server if !(child || l.playing) => MatchKind::Relay,
            /* Anybody on the relay costs at least the relay. */
            MatchKind::Ice if relay > 0 => MatchKind::Relay,
            k => k,
        };
        let kind = if child { MatchKind::Server } else { kind };
        /* Peer to peer with nobody on the relay and no authority here: it
         * costs this server nothing, so it holds no match place either. (It
         * used to count forever: two open sockets per room kept a place.)
         * Once a member reaches the relay it is a relay match again. */
        if kind == MatchKind::Ice && relay == 0 && !child {
            continue;
        }
        /* Caps do not change while a match runs (`match_running`): its ROM is the one it started with. */
        u.add_for(&g.cap, kind, members, l.started_at.map(|t| now.duration_since(t)), room_rom_sha(l).is_some());
    }
    u
}

/// Whether a match for this room fits the budget now. None: it does. Else
/// the error code and the reason (`capacity::Refusal`): `server_host_busy`
/// when the server cannot run the room's authority but the room would fit
/// hosted by its leader (every seat on this server's relay), `game_limit`
/// when nothing fits.
fn start_refusal(
    g: &HubInner,
    l: &Lobby,
    caps: &Option<Value>,
) -> Option<(&'static str, &'static str)> {
    let usage = capacity_usage(g, &l.lobby_id);
    let kind = start_kind(caps);
    let n = match_members(l);
    let custom = caps_rom_sha(caps).is_some();
    let err = capacity::admit_for(&g.cap, &usage, g.measured, kind, n, custom).err()?;
    let fallback = kind == MatchKind::Server
        && capacity::admit(&g.cap, &usage, g.measured, MatchKind::Relay, n).is_ok();
    Some((if fallback { "server_host_busy" } else { "game_limit" }, err.as_str()))
}

/// What a new match could start with now, for the room list (pushed every
/// second): the largest room the server could host (`server_max`, 0 = none,
/// or server hosting is off here) and the largest room its leader could host
/// over the relay (`player_max`), each with why not more; how many matches
/// run; and the load as a percent of the budget. `server_max_rom` /
/// `server_why_rom`: the same as `server_max` for a room on a custom ROM, whose
/// authority costs `MATCH_COST_CUSTOM_ROM` times more.
fn capacity_json(g: &HubInner) -> Value {
    let usage = capacity_usage(g, "");
    let (server_max, server_why) = if g.server_host {
        capacity::largest_fit(&g.cap, &usage, g.measured, MatchKind::Server)
    } else {
        (0, None)
    };
    let (server_max_rom, server_why_rom) = if g.server_host {
        capacity::largest_fit_for(&g.cap, &usage, g.measured, MatchKind::Server, true)
    } else {
        (0, None)
    };
    let (player_max, player_why) =
        capacity::largest_fit(&g.cap, &usage, g.measured, MatchKind::Relay);
    let load = capacity::load(&g.cap, &usage, g.measured);
    json!({
        "server_max": server_max,
        "server_why": server_why.map(|r| r.as_str()),
        "server_max_rom": server_max_rom,
        "server_why_rom": server_why_rom.map(|r| r.as_str()),
        "player_max": player_max,
        "player_why": player_why.map(|r| r.as_str()),
        "running": usage.matches,
        "server_hosted": usage.server_hosted,
        "load_pct": (load / g.cap.budget_core() * 100.0).round() as i64,
    })
}

fn player_count(lobby: &Lobby) -> usize {
    lobby.slots.iter().filter(|s| s.is_some()).count()
}

/// Make `requested` unique among occupied lobby seats (`Alex`, `Alex (2)`, …).
fn unique_display_name(lobby: &Lobby, requested: &str, skip_player_id: Option<&str>) -> String {
    let base = {
        let t = requested.trim();
        if t.is_empty() {
            "Guest"
        } else {
            t
        }
    };
    let taken = |name: &str| {
        /* Spectators included: two "Alex" rows are just as confusing across
         * two tables as within one, and a promotion moves a name between
         * them without renaming it. */
        lobby.everyone().any(|s| {
            if let Some(skip) = skip_player_id {
                if s.player_id == skip {
                    return false;
                }
            }
            s.display_name == name
        })
    };
    if !taken(base) {
        return base.to_string();
    }
    for n in 2..=64 {
        let candidate = format!("{base} ({n})");
        if !taken(&candidate) {
            return candidate;
        }
    }
    format!("{base} ({})", &Uuid::new_v4().to_string()[..8])
}

fn lobby_list_json(hub: &HubInner) -> String {
    lobby_list_json_filtered(hub, None, None)
}

/// The list as ONE PARTICULAR CLIENT should see it.
///
/// A `list` request carries the caller's title and is filtered by it, but the
/// two PUSHED paths -- the 1 Hz tick and the broadcast on every state change
/// -- used to build one unfiltered payload and send that same blob to
/// everyone. So a client that asked a filtered question got the right answer
/// and had it overwritten a second later by a list containing every player and
/// room on the server, whatever game they were playing. The filtering looked
/// broken because the last word always came from the unfiltered path.
///
/// The scope is the client's own, resolved the same way chat resolves it
/// (`game_scope_for`), so the players-online list, the room list and the chat
/// audience all agree about what "here" means. A client that has not announced
/// a title yet still sees everything -- it has not told us what to filter by,
/// and showing it nothing would make a browser look empty rather than
/// unfiltered.
fn lobby_list_json_for(g: &HubInner, player_id: &str) -> String {
    let scope = game_scope_for(g, player_id);
    let mut v: Value = serde_json::from_str(&if scope.is_empty() {
        lobby_list_json(g)
    } else {
        lobby_list_json_filtered(g, Some(&scope), None)
    })
    .unwrap_or_else(|_| json!({}));

    /* A room hosted by somebody on either side of a block is not shown.
     *
     * Filtered HERE rather than in the client, because only one direction of
     * it can be: a player can hide rooms hosted by someone THEY blocked on
     * their own, but they cannot know they were blocked by the host -- and
     * that is exactly the direction that has to work. Doing both here keeps
     * one rule in one place. */
    if let Some(rows) = v.get_mut("lobbies").and_then(|r| r.as_array_mut()) {
        rows.retain(|row| {
            let Some(id) = row.get("lobby_id").and_then(|x| x.as_str()) else {
                return true;
            };
            let Some(l) = g.lobbies.get(id) else { return true };
            !blocked_between(g, player_id, &l.host_player_id)
        });
    }
    /* And the players list, so a blocked player is not merely unable to join
     * the room -- they are not shown as present either. The rows carry a
     * tag (the id's first 8 chars), so the hidden tags are found in one pass
     * over the clients rather than one per row. */
    if let Some(rows) = v.get_mut("players").and_then(|r| r.as_array_mut()) {
        let hidden: HashSet<String> = g
            .clients
            .keys()
            .filter(|other| other.as_str() != player_id && blocked_between(g, player_id, other))
            .map(|other| other.chars().take(8).collect())
            .collect();
        if !hidden.is_empty() {
            rows.retain(|row| {
                let Some(tag) = row.get("tag").and_then(|x| x.as_str()) else {
                    return true;
                };
                /* never hide yourself */
                player_id.starts_with(tag) || !hidden.contains(tag)
            });
        }
    }
    v.to_string()
}

/// The room list for one scope (title; "" = every title).
fn list_for_scope(g: &HubInner, scope: &str) -> String {
    if scope.is_empty() {
        lobby_list_json(g)
    } else {
        lobby_list_json_filtered(g, Some(scope), None)
    }
}

/// Push the room list to every client now.
///
/// Built per SCOPE rather than per client: everyone playing one title gets a
/// byte-identical list, and a server with three titles on it does three
/// serializations instead of one per connection. Only a client on either side
/// of a block (`set_blocks`) gets its own copy (`lobby_list_json_for`).
async fn push_lists(hub: &WsLobbyHub) {
    let g = hub.inner.lock().await;
    let blocked: HashSet<&str> = g
        .clients
        .values()
        .flat_map(|c| c.blocks.iter().map(String::as_str))
        .collect();
    let mut by_scope: HashMap<String, String> = HashMap::new();
    for (id, c) in g.clients.iter() {
        if hub.require_login && c.account.is_none() {
            continue;
        }
        let in_a_block = !c.blocks.is_empty()
            || (!blocked.is_empty()
                && c.account.as_ref().is_some_and(|a| blocked.contains(a.id.to_string().as_str())));
        let payload = if in_a_block {
            lobby_list_json_for(&g, id)
        } else {
            let scope = game_scope_for(&g, id);
            by_scope
                .entry(scope)
                .or_insert_with_key(|scope| list_for_scope(&g, scope))
                .clone()
        };
        let _ = c.tx.send(payload);
    }
}

/// The room list changed: push it to everybody, shortly. Changes within
/// `LIST_COALESCE` share one push (a burst of joins, leaves and renames is
/// one list, not one per change); the 1 Hz push in `lobby_tick` follows
/// anyway.
async fn broadcast_list(hub: &WsLobbyHub) {
    if hub.list_pending.swap(true, Ordering::AcqRel) {
        return;
    }
    let hub = hub.clone();
    tokio::spawn(async move {
        tokio::time::sleep(LIST_COALESCE).await;
        /* Cleared BEFORE the list is built: a change after this point
         * schedules the next push rather than being lost. */
        hub.list_pending.store(false, Ordering::Release);
        push_lists(&hub).await;
    });
}

async fn send_to(hub: &WsLobbyHub, player_id: &str, msg: String) {
    let g = hub.inner.lock().await;
    if let Some(c) = g.clients.get(player_id) {
        let _ = c.tx.send(msg);
    }
}

async fn emit_lobby_update(hub: &WsLobbyHub, lobby_id: &str) {
    let (msg, members) = {
        let g = hub.inner.lock().await;
        let Some(l) = g.lobbies.get(lobby_id) else {
            return;
        };
        let mut slots = Vec::new();
        for (i, s) in l.slots.iter().enumerate() {
            if let Some(slot) = s {
                slots.push(slot_json(i, slot, &account_of(&g, &slot.player_id)));
            }
        }
        let mut spectators = Vec::new();
        for (i, s) in l.spectators.iter().enumerate() {
            if let Some(slot) = s {
                spectators.push(slot_json(spectator_seat(i), slot,
                                          &account_of(&g, &slot.player_id)));
            }
        }
        /* Players only. A gallery that never presses Ready must not hold the
         * match, and a gallery that does must not be able to start one. */
        let all_ready = l.slots.iter().flatten().filter(|s| s.local_of.is_none()).all(|s| s.ready)
            && l.computer_count() >= 2;
        let (host_endpoint, lan_endpoints, guest_endpoint) = l.shown_endpoints();
        let mut msg = json!({
            "op": "lobby_update",
            "lobby_id": l.lobby_id,
            "session_id": l.session_id,
            "host_endpoint": host_endpoint,
            "lan_endpoints": lan_endpoints,
            "guest_endpoint": guest_endpoint,
            "player_count": player_count(l),
            /* Additive: seated players without the local ones. */
            "computer_count": l.computer_count(),
            "max_slots": l.max_slots,
            "host_player_id": l.host_player_id,
            "all_ready": all_ready,
            "slots": slots,
            /* Additive: a client that does not read these sees exactly the
             * lobby it saw before spectators existed. */
            "allow_spectators": l.allow_spectators,
            "late_join": l.late_join,
            "in_progress": l.late_join && l.in_match,
            "joinable": late_room_joinable(l),
            "next_match_join": waits_for_next_match(l),
            "max_spectators": l.spectators.len(),
            "spectator_count": l.spectator_count(),
            "spectator_slot_base": SPECTATOR_SLOT_BASE,
            "spectators": spectators,
            /* Room control (additive): whether the lead can change hands in
             * this room, a pending request for it (the leader's countdown),
             * and whether its match is running. */
            "lead_movable": lead_movable(l),
            "lead_request": l.lead_request.as_ref().map(|r| json!({
                "player_id": r.player_id,
                "name": r.name,
                "seconds_left": r.deadline.saturating_duration_since(Instant::now()).as_secs(),
            })),
            "playing": l.playing,
        });
        if let Some(caps) = &l.match_caps {
            msg["match_caps"] = caps.clone();
        }
        let msg = msg.to_string();
        let members = l.member_ids();
        (msg, members)
    };
    for m in members {
        send_to(hub, &m, msg.clone()).await;
    }
}

/// Stop (and reap) the room's spawned match authority, if any. Safe to call
/// when there is none, or when it already exited on its own.
async fn stop_host_child(hub: &WsLobbyHub, lobby_id: &str) {
    let child = hub.inner.lock().await.host_children.remove(lobby_id);
    if let Some(c) = child {
        /* The task owns the process: it kills and waits it, so awaiting the
         * task is "reaped". A send error just means it had already exited. */
        let _ = c.kill.send(());
        let _ = c.task.await;
    }
}

/// Spawn the headless match authority for a server-hosted room: it takes wire
/// slot 0 through this server's own relay (a host ticket minted here, so the
/// relay lets it send the host-only datagrams) and plays no human.
///
/// stdin is ONE JSON object then EOF -- the launch the players got, the
/// loopback relay URL, the ROM, and the room identity -- so nothing secret
/// rides in argv, where `ps` shows it to every local user. The environment is
/// cleared (PATH and HOME only) so the server's own secrets (JWT keys, Discord
/// client secret) never reach a process that runs game code.
async fn spawn_host_child(
    state: &AppState,
    lobby_id: &str,
    session_id: u32,
    launch: &Value,
) -> Result<(), String> {
    use std::process::Stdio;
    use tokio::io::AsyncWriteExt;
    let hub = &state.ws_lobby;
    let cfg = &state.config;
    let (Some(launcher), Some(rom)) = (cfg.host_launcher.as_deref(), cfg.host_rom.as_deref())
    else {
        return Err("NHL94_HOST_LAUNCHER / NHL94_HOST_ROM not configured".into());
    };
    /* A custom ROM room runs the image its leader uploaded (start_lobby has
     * checked it is here and is the room's); the launcher checks its SHA-256
     * against the caps again. */
    let custom = caps_rom_sha(&launch.get("match_caps").cloned());
    let rom_path;
    let rom: &str = match &custom {
        Some(sha) => {
            rom_path = state
                .rom_cache
                .path(sha)
                .filter(|p| p.is_file())
                .ok_or_else(|| format!("custom ROM {sha} is not in the ROM cache"))?;
            rom_path.to_str().ok_or("ROM cache path is not UTF-8")?
        }
        None => rom,
    };
    let node = if cfg.host_node.is_empty() { "node" } else { cfg.host_node.as_str() };
    /* A custom ROM is code a player chose: its authority runs only inside
     * Node's permission model (host_sandbox). */
    let sandbox = if cfg.host_sandbox { host_sandbox(node).await } else { None };
    if custom.is_some() && sandbox.is_none() {
        return Err("custom ROM rooms need the host sandbox (Node 22.13+ --permission; NHL94_HOST_SANDBOX on)".into());
    }
    /* A re-start replaces the previous match's authority, never adds one. */
    stop_host_child(hub, lobby_id).await;

    /* Always loopback: the child is on this machine, and going out through
     * the public name would hairpin through the proxy for nothing. */
    let port = cfg
        .bind_addr
        .rsplit_once(':')
        .and_then(|(_, p)| p.parse::<u16>().ok())
        .ok_or_else(|| format!("cannot find a port in BIND_ADDR {:?}", cfg.bind_addr))?;
    /* The server's authority plays no seat: it forwards every seat's input. */
    let ticket = state.ws_relay.mint_authority(lobby_id, session_id);
    let dir = std::path::PathBuf::from(&cfg.host_log_dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("log dir {}: {e}", dir.display()))?;
    prune_host_logs(&dir, HOST_LOGS_KEPT - 1);
    prune_host_scratch(&dir);
    /* Sandboxed, the authority reads its own copy of the image from a private
     * scratch directory (also its only writable place): the file it runs is
     * the one it checked, whatever happens to the cache meanwhile. */
    let scratch = match &sandbox {
        Some(_) => {
            let sd = dir.join(format!("scratch-{lobby_id}-{session_id}"));
            let _ = std::fs::remove_dir_all(&sd);
            std::fs::create_dir_all(&sd).map_err(|e| format!("scratch dir {}: {e}", sd.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&sd, std::fs::Permissions::from_mode(0o700));
            }
            tokio::fs::copy(rom, sd.join("rom.bin")).await.map_err(|e| format!("copy {rom}: {e}"))?;
            Some(sd)
        }
        None => None,
    };
    let rom_arg = scratch.as_ref().map(|sd| sd.join("rom.bin").to_string_lossy().into_owned());
    let input = json!({
        "launch": launch,
        "relay_url": format!("ws://127.0.0.1:{port}/relay?t={ticket}"),
        "rom": rom_arg.as_deref().unwrap_or(rom),
        "lobby_id": lobby_id,
        "session_id": session_id,
    })
    .to_string();
    let log_path = dir.join(format!("room-{lobby_id}-{session_id}.log"));
    /* Fresh per spawn: File::create truncates a leftover of the same name. */
    let log = std::fs::File::create(&log_path)
        .map_err(|e| format!("log file {}: {e}", log_path.display()))?;
    let log_err = log.try_clone().map_err(|e| e.to_string())?;

    let mut cmd = tokio::process::Command::new(node);
    cmd.arg("--no-warnings");
    if let (Some(net), Some(sd)) = (&sandbox, &scratch) {
        /* Reads: the launcher's directory (launcher, game, launch_env.js),
         * launch_env.js one up, the roster packs, its scratch; writes: only
         * the scratch. No child processes, workers, addons or WASI. */
        let here = std::path::Path::new(launcher).parent().unwrap_or(std::path::Path::new("."));
        let mut reads = vec![here.to_path_buf(), sd.clone()];
        if let Some(up) = here.parent().map(|p| p.join("launch_env.js")).filter(|p| p.is_file()) {
            reads.push(up);
        }
        let packs = std::path::Path::new(HOST_ROSTER_DIR);
        if packs.is_dir() {
            reads.push(packs.to_path_buf());
        }
        cmd.arg("--permission");
        for r in reads {
            cmd.arg(format!("--allow-fs-read={}", r.display()));
        }
        cmd.arg(format!("--allow-fs-write={}", sd.display()));
        if *net {
            cmd.arg("--allow-net");
        }
    }
    cmd.arg(launcher)
        .env_clear()
        .current_dir(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err))
        .kill_on_drop(true);
    for k in ["PATH", "HOME"] {
        if let Ok(v) = std::env::var(k) {
            cmd.env(k, v);
        }
    }
    if let Some(sd) = &scratch {
        cmd.env("NHL94_HOST_SCRATCH", sd);
    }
    let mut child = cmd.spawn().map_err(|e| format!("spawn {node}: {e}"))?;
    let pid = child.id();
    if let Some(mut stdin) = child.stdin.take() {
        /* A child that died already makes this a broken pipe; its exit is
         * logged by the watcher below, so it is not an error here. */
        if let Err(e) = stdin.write_all(input.as_bytes()).await {
            warn!(%lobby_id, error = %e, "server host: writing its stdin failed");
        }
        /* Dropping stdin is the EOF the child reads to. */
    }
    info!(%lobby_id, session_id, ?pid, log = %log_path.display(), "server host spawned");

    let (kill_tx, kill_rx) = tokio::sync::oneshot::channel::<()>();
    let lid = lobby_id.to_string();
    let exit_hub = hub.clone();
    let task = tokio::spawn(async move {
        tokio::select! {
            st = child.wait() => {
                /* Exited by itself: keep the room, say how it ended. Its
                 * match is over, so it no longer holds a running-match place
                 * (unless a newer start of this room already took one). */
                info!(lobby_id = %lid, status = ?st, "server host exited");
                let released = {
                    let mut g = exit_hub.inner.lock().await;
                    match g.lobbies.get_mut(&lid) {
                        Some(l) if l.playing && l.session_id == session_id => {
                            l.playing = false;
                            true
                        }
                        _ => false,
                    }
                };
                if released {
                    broadcast_list(&exit_hub).await;
                }
            }
            _ = kill_rx => {
                /* Also fires if the sender is dropped, so losing the entry
                 * can never leak a process. kill() also reaps. */
                let st = child.kill().await;
                info!(lobby_id = %lid, result = ?st, "server host killed");
            }
        }
        if let Some(sd) = scratch {
            let _ = tokio::fs::remove_dir_all(sd).await;
        }
    });
    let old = hub
        .inner
        .lock()
        .await
        .host_children
        .insert(lobby_id.to_string(), HostChild { kill: kill_tx, task });
    if let Some(old) = old {
        /* A concurrent start raced us in: at most one child per room. */
        let _ = old.kill.send(());
        let _ = old.task.await;
    }
    Ok(())
}

/// Where the site keeps its roster packs (deploy_rosters.sh); the launcher
/// also looks beside itself (`rosters/`), which its directory read covers.
const HOST_ROSTER_DIR: &str = "/opt/nhl94-rosters";

/// Whether `node` has the permission model (`--permission`, Node 22.13+), and
/// then whether it also needs `--allow-net` to reach the relay (Node 25+
/// restricts the network too). None: no sandbox. Asked once per process.
async fn host_sandbox(node: &str) -> Option<bool> {
    static PROBE: tokio::sync::OnceCell<Option<bool>> = tokio::sync::OnceCell::const_new();
    *PROBE
        .get_or_init(|| async {
            let ok = |args: &'static [&'static str]| {
                let node = node.to_string();
                async move {
                    tokio::process::Command::new(node)
                        .args(args)
                        .env_clear()
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .status()
                        .await
                        .is_ok_and(|s| s.success())
                }
            };
            let found = if !ok(&["--permission", "-e", "0"]).await {
                None
            } else {
                Some(ok(&["--permission", "--allow-net", "-e", "0"]).await)
            };
            match found {
                Some(net) => info!(node, allow_net = net, "server host sandbox: Node permission model"),
                None => warn!(node, "server host sandbox unavailable (needs Node 22.13+): custom ROM rooms cannot be server-hosted"),
            }
            found
        })
        .await
}

/// Scratch directories (`scratch-*`) an authority left behind when the lobby
/// itself stopped: anything older than a match can run.
fn prune_host_scratch(dir: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let old = std::time::Duration::from_secs(6 * 3600);
    for e in entries.flatten() {
        if !e.file_name().to_string_lossy().starts_with("scratch-") {
            continue;
        }
        let stale = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|a| a > old);
        if stale {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// Keep the newest `keep` authority logs (`room-*.log`) in `dir`; one log is
/// written per server-hosted match, and nothing else ever removes them.
fn prune_host_logs(dir: &std::path::Path, keep: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut logs: Vec<(std::time::SystemTime, std::path::PathBuf)> = entries
        .flatten()
        .filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            name.starts_with("room-") && name.ends_with(".log")
        })
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    if logs.len() <= keep {
        return;
    }
    logs.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
    for (_, path) in logs.drain(keep..) {
        if let Err(e) = std::fs::remove_file(&path) {
            debug!(path = %path.display(), error = %e, "old server host log not removed");
        }
    }
}

async fn destroy_lobby(state: &AppState, lobby_id: &str) {
    /* First, and even if the room is already gone from the map: the child
     * must not outlive its room by any path. */
    stop_host_child(&state.ws_lobby, lobby_id).await;
    state.ws_relay.drop_lobby(lobby_id);
    let hub = &state.ws_lobby;
    let members = {
        let mut g = hub.inner.lock().await;
        let Some(l) = g.lobbies.remove(lobby_id) else {
            return;
        };
        metrics::ws_lobby_destroyed();
        let members = l.member_ids();
        for m in &members {
            if let Some(c) = g.clients.get_mut(m) {
                c.lobby_id = None;
            }
        }
        members
    };
    let note = json!({ "op": "lobby_closed", "lobby_id": lobby_id, "ok": true }).to_string();
    for m in members {
        send_to(hub, &m, note.clone()).await;
    }
    broadcast_list(hub).await;
}

async fn client_leave(state: &AppState, player_id: &str) {
    let hub = &state.ws_lobby;
    let action = {
        let mut g = hub.inner.lock().await;
        let Some(c) = g.clients.get_mut(player_id) else {
            return;
        };
        let Some(lid) = c.lobby_id.take() else {
            return;
        };
        let Some(lobby) = g.lobbies.get(&lid) else {
            return;
        };
        /* An automatch room's host is a sentinel, so nobody's departure is
         * the host's. Left alone it would survive as a one-seat room forever;
         * it dies when it can no longer be a match. */
        let automatch_emptied = lobby.automatch && player_count(lobby) <= 2;
        /* A server-hosted room's match runs in this server's child, not in
         * the creator's browser: the creator closing a tab must not end the
         * match for everyone else. The room passes to the next seated human
         * and dies only with its last one (below). */
        let creator_leaving = lobby.host_player_id == player_id;
        /* So does a waiting room carried by this server's relay: no match
         * runs in the leader's client yet, so the next member can lead it.
         * A member who asked for the lead gets it first. */
        let passes = lobby.server_hosted() || (lead_movable(lobby) && !lobby.playing);
        let asker = lobby
            .lead_request
            .as_ref()
            .filter(|r| r.player_id != player_id && !lobby.waits_out(&r.player_id))
            .and_then(|r| lobby.slots.iter().flatten().find(|s| s.player_id == r.player_id));
        let next_host = (creator_leaving && passes)
            .then(|| {
                asker
                    .or_else(|| {
                        /* Never a local player: it has no connection to lead.
                         * A player of the running match first: one waiting
                         * for the next match must not end this one. */
                        let candidates = || {
                            lobby
                                .slots
                                .iter()
                                .flatten()
                                .filter(|s| s.player_id != player_id && s.local_of.is_none())
                        };
                        candidates()
                            .find(|s| !lobby.waits_out(&s.player_id))
                            .or_else(|| candidates().next())
                    })
                    .map(|s| (s.player_id.clone(), s.display_name.clone()))
            })
            .flatten();
        if (creator_leaving && next_host.is_none()) || automatch_emptied {
            Some((lid, true, String::new(), false))
        } else {
            let name = lobby
                .everyone()
                .find(|s| s.player_id == player_id)
                .map(|s| s.display_name.clone())
                .unwrap_or_default();
            let mut emptied = false;
            let mut match_over = false;
            if let Some(lobby) = g.lobbies.get_mut(&lid) {
                let leaver_in_gallery = lobby.seat_of(player_id).is_some_and(is_spectator_seat);
                /* The computer and its local players go together. */
                for s in lobby.slots.iter_mut().chain(lobby.spectators.iter_mut()) {
                    if s.as_ref().is_some_and(|x| {
                        x.player_id == player_id || x.local_of.as_deref() == Some(player_id)
                    }) {
                        *s = None;
                    }
                }
                /* A gallery member of a late-join room is not part of the
                 * players' pairing: its leaving must not erase the guest's
                 * endpoint or the paths the guests proved. */
                if !(lobby.late_join && leaver_in_gallery) {
                    lobby.guest_endpoint.clear();
                    clear_lobby_ice_paths(lobby);
                }
                /* A server-hosted room with no human left would keep its
                 * spawned authority running for nobody. (The creator leaving
                 * already destroys it above; this covers a creator who is
                 * not the last one out.) */
                emptied = lobby.server_hosted() && lobby.member_ids().is_empty();
                /* The last player of a server-hosted match left (typically
                 * one playing the CPU alone) while others wait in the room
                 * for the next match: the match is over now, not when the
                 * idle relay notices, so the room can start again at once.
                 * By the relay too: a player whose lobby connection dropped
                 * has no seat but may still be playing. */
                if relay_match_running(lobby)
                    && lobby.runs_server_hosted()
                    && !emptied
                    && !lobby.slots.iter().flatten().any(|s| lobby.in_launch_seat(&s.player_id))
                    && state.ws_relay.others_connected(&lid, lobby.session_id, player_id) == 0
                {
                    info!(lobby_id = %lid, "match ended: its last player left the room");
                    lobby.playing = false;
                    lobby.in_match = false;
                    lobby.relay_idle_since = None;
                    match_over = true;
                }
                if let Some((next, _)) = &next_host {
                    pass_lead(lobby, next);
                } else if lobby.lead_request.as_ref().is_some_and(|r| r.player_id == player_id) {
                    lobby.lead_request = None;
                }
            }
            let name = match &next_host {
                Some((_, next_name)) if !name.is_empty() => {
                    format!("{name} has left. {next_name} now leads the room")
                }
                _ if !name.is_empty() => format!("{name} has left"),
                _ => String::new(),
            };
            Some((lid, emptied, name, match_over))
        }
    };
    if let Some((lid, is_host, name, match_over)) = action {
        if is_host {
            destroy_lobby(state, &lid).await;
        } else {
            if match_over {
                stop_host_child(hub, &lid).await;
            }
            emit_lobby_update(hub, &lid).await;
            broadcast_list(hub).await;
            if !name.is_empty() {
                chat_system(hub, &lid, &format!("{name}.")).await;
            }
        }
    }
}

async fn handle_socket(mut socket: WebSocket, peer_ip: String, state: AppState) {
    let hub = state.ws_lobby.clone();
    let player_id = Uuid::new_v4().to_string();
    /* Room in the queue for a burst of room updates from busy co-members: a
     * reader that falls this far behind is closed (`Lagged`). */
    let (tx, mut rx) = broadcast::channel::<String>(256);
    let refused = {
        let mut g = hub.inner.lock().await;
        /* Checked and taken under one lock, so a burst of connections cannot
         * all pass the same count. */
        let lim = hub.limits;
        let refused = if lim.max_conns > 0 && g.clients.len() >= lim.max_conns {
            Some("server_full")
        } else if lim.max_conns_per_ip > 0
            && ip_capped(&peer_ip)
            && {
                let key = ip_key(&peer_ip);
                g.clients.values().filter(|c| ip_key(&c.peer_ip) == key).count()
            } >= lim.max_conns_per_ip
        {
            Some("too_many_connections")
        } else {
            None
        };
        if refused.is_none() {
            g.clients.insert(
                player_id.clone(),
                ClientMeta {
                    player_id: player_id.clone(),
                    display_name: format!("Player-{}", &player_id[..8.min(player_id.len())]),
                    /* A connection starts as a guest and may be upgraded by a
                     * `hello` carrying a session. It is never downgraded. */
                    account: None,
                    country: hub.country_for(&peer_ip),
                    peer_ip: peer_ip.clone(),
                    game_name: String::new(),
                    lobby_id: None,
                    pending_mod_lobby: None,
                    blocks: Default::default(),
                    probe_rtt_ms: -1,
                    signal_bucket: SignalBucket::default(),
                    buckets: Default::default(),
                    last_active: Instant::now(),
                    tx: tx.clone(),
                },
            );
        }
        refused
    };
    if let Some(code) = refused {
        warn!(%peer_ip, code, "ws lobby connection refused");
        let refusal = json!({ "op": "error", "code": code, "ok": false }).to_string();
        let _ = socket.send(Message::Text(refusal.into())).await;
        let _ = socket.send(Message::Close(None)).await;
        return;
    }

    let (mut sink, mut stream) = socket.split();
    /* `server_host`: whether this server can host a room's match itself
     * (match_caps.host = "server"); lets a client hide the option.
     * `custom_roms`: whether it passes custom ROMs on (rom_cache.rs). */
    let welcome = json!({ "op": "welcome", "ok": true, "player_id": player_id,
                          "server_host": hub.server_host, "custom_roms": state.rom_cache.enabled() })
    .to_string();
    if sink.send(Message::Text(welcome.into())).await.is_err() {
        let mut g = hub.inner.lock().await;
        g.clients.remove(&player_id);
        return;
    }
    info!(%player_id, %peer_ip, "ws lobby client connected");
    metrics::ws_connected();

    /* The writer. It ends when the socket fails, or when this client fell so
     * far behind that its queue overflowed (`Lagged`): it has lost messages
     * it may depend on (a launch, a relay ticket), so the connection closes
     * and the client reconnects to a fresh state rather than staying open and
     * silently out of step. `writer_gone` tells the reader. */
    let (writer_gone_tx, mut writer_gone) = tokio::sync::oneshot::channel::<()>();
    let writer_player = player_id.clone();
    let send_task = tokio::spawn(async move {
        let _gone = writer_gone_tx;
        loop {
            match rx.recv().await {
                Ok(msg) => {
                    if sink.send(Message::Text(msg.into())).await.is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    warn!(player_id = %writer_player, skipped = n, "ws lobby client too slow; closing");
                    let _ = sink.send(Message::Close(None)).await;
                    break;
                }
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    });

    /* The room list now, then with everybody else's each second (`lobby_tick`). */
    {
        let g = hub.inner.lock().await;
        if !(hub.require_login && g.clients.get(&player_id).is_some_and(|c| c.account.is_none())) {
            let _ = tx.send(lobby_list_json_for(&g, &player_id));
        }
    }

    let login_deadline = tokio::time::Instant::now() + LOGIN_GRACE;
    let mut signed_in = !hub.require_login;
    let mut limiter = OpLimiter::default();
    loop {
        let read = async {
            if signed_in {
                Ok(stream.next().await)
            } else {
                tokio::time::timeout_at(login_deadline, stream.next()).await
            }
        };
        let next = tokio::select! {
            r = read => match r {
                Ok(n) => n,
                Err(_) => {
                    warn!(%player_id, %peer_ip, "ws lobby: no Discord sign-in within the grace period; dropping");
                    break;
                }
            },
            _ = &mut writer_gone => break,
        };
        let Some(Ok(msg)) = next else { break };
        match msg {
            Message::Text(text) => {
                let op = op_of(&text);
                match limiter.check(&op, Instant::now()) {
                    OpVerdict::Allow => {}
                    OpVerdict::Drop(tell) => {
                        if tell {
                            debug!(%player_id, %op, "ws lobby: over the message rate; dropped");
                            let _ = tx.send(
                                json!({ "op": "error", "code": "rate_limited",
                                        "request_op": op, "ok": false })
                                .to_string(),
                            );
                        }
                        continue;
                    }
                    OpVerdict::Close => {
                        warn!(%player_id, %peer_ip, "ws lobby: sustained message flood; closing");
                        break;
                    }
                }
                if let Err(e) = handle_text(&state, &player_id, &peer_ip, &text).await {
                    warn!(%player_id, %op, bytes = text.len(), error = %e, "ws lobby handler error");
                    /* Never leave a client waiting on an op that failed to
                     * parse or run: say so, so a host is not left "linking". */
                    send_to(
                        &hub,
                        &player_id,
                        json!({ "op": "error", "code": "bad_request", "request_op": op, "ok": false })
                            .to_string(),
                    )
                    .await;
                }
                if !signed_in {
                    let g = hub.inner.lock().await;
                    signed_in = g.clients.get(&player_id).is_some_and(|c| c.account.is_some());
                }
            }
            Message::Ping(data) => {
                /* Answered (with a pong) by the socket itself: counted too. */
                match limiter.check("ws_ping", Instant::now()) {
                    OpVerdict::Allow => {}
                    OpVerdict::Drop(_) => continue,
                    OpVerdict::Close => break,
                }
                let _ = tx.send(String::new()); // noop keep channel alive
                debug!(%player_id, ping_len = data.len(), "ws ping");
            }
            Message::Close(_) => break,
            _ => {
                /* Binary and pong frames do nothing here, but a flood of them
                 * still costs reads: counted like any other message. */
                if limiter.check("ws_other", Instant::now()) == OpVerdict::Close {
                    break;
                }
            }
        }
    }

    send_task.abort();
    /* A ticket must not outlive its socket. Left behind it would block that
     * ACCOUNT from ever queueing again (one ticket per account) and would keep
     * being offered matches nobody is listening for. A pair already on offer
     * settles as a dodge: the other player is sitting in front of a countdown
     * either way, and closing the window is not a cheaper way to decline. */
    if let Some(p) = state.automatch.remove_player(&player_id).await {
        settle_declined(&state, &p, &player_id, "timeout").await;
    }
    client_leave(&state, &player_id).await;
    {
        let mut g = hub.inner.lock().await;
        g.clients.remove(&player_id);
    }
    info!(%player_id, "ws lobby client disconnected");
    metrics::ws_disconnected();
}

/// The `op` of a message, for the rate cap and the logs ("" when it has none).
fn op_of(text: &str) -> String {
    #[derive(Deserialize)]
    struct OpOnly {
        #[serde(default)]
        op: String,
    }
    serde_json::from_str::<OpOnly>(text)
        .map(|o| o.op.chars().take(32).collect())
        .unwrap_or_default()
}

async fn handle_text(
    state: &AppState,
    player_id: &str,
    peer_ip: &str,
    text: &str,
) -> Result<(), String> {
    let hub = &state.ws_lobby;
    let mut msg: InMsg = serde_json::from_str(text).map_err(|e| e.to_string())?;
    if let Some(code) = msg.sanitize_in_place() {
        send_to(
            hub,
            player_id,
            json!({ "op": "error", "code": code, "ok": false }).to_string(),
        )
        .await;
        return Ok(());
    }
    if hub.require_login && !matches!(msg.op.as_str(), "hello" | "ping") {
        let authed = {
            let g = hub.inner.lock().await;
            g.clients.get(player_id).is_some_and(|c| c.account.is_some())
        };
        if !authed {
            /* Ignored, not fatal. A client queues `list`, `server_chat` and
             * the like before the WebSocket handshake completes and sends them
             * the moment it does, which is AHEAD of its `hello` (that waits for
             * `welcome`). Closing here would drop a signed-in client before
             * its session was ever read. It stays unauthenticated, and is
             * dropped by the login grace period if `hello` never signs it in. */
            debug!(%player_id, %peer_ip, op = %msg.op, "DISCORD_REQUIRED: ignoring an op sent before sign-in");
            return Ok(());
        }
    }
    if touches_active(&msg.op) {
        touch_active(hub, player_id).await;
    }
    match msg.op.as_str() {
        "hello" => {
            /* `hello` is the identity message, not a handshake: a client
             * re-sends it when the player renames, and everything that shows
             * a name has to follow. Before this, a rename reached the hub
             * only on the next reconnect, so the players-online list and the
             * seat table both kept the name the player first typed. */
            let hello_game = msg.game_name.clone().filter(|s| !s.is_empty());
            let mut hello_name = msg.display_name.clone().filter(|s| !s.is_empty());

            /* A session upgrades this connection from guest to account. The
             * server then OWNS the name: an account's handle is the thing a
             * report or a ban hangs off, so it must not be whatever the client
             * felt like sending. A guest keeps naming itself, as always. */
            if let Some(tok) = msg.session.as_deref().filter(|s| !s.is_empty()) {
                match crate::auth::verify_session_token(&state.config, tok)
                    .ok()
                    .and_then(|c| uuid::Uuid::parse_str(&c.sub).ok())
                {
                    Some(uuid) => match crate::identity::load_player(&state.pool, &uuid).await {
                        Ok(Some(player)) => {
                            hello_name = Some(player.handle.clone());
                            let mut g = hub.inner.lock().await;
                            if let Some(c) = g.clients.get_mut(player_id) {
                                c.account = Some(player);
                            }
                        }
                        /* A valid token for a row that is gone: treat as a
                         * guest rather than half-authenticating. */
                        _ => {}
                    },
                    None => {
                        send_to(
                            hub,
                            player_id,
                            json!({ "op": "error", "code": "session_invalid", "ok": false })
                                .to_string(),
                        )
                        .await;
                    }
                }
            }
            let (accepted_name, renamed_in, signed_in) = {
                let mut g = hub.inner.lock().await;
                let (name, renamed) = apply_identity(&mut g, player_id, hello_name, hello_game);
                let signed_in = g.clients.get(player_id).is_some_and(|c| c.account.is_some());
                (name, renamed, signed_in)
            };
            /* The one line that ties a connection's IP to the name it
             * presented, so an operator can answer "who was on 1.2.3.4". The
             * account's Discord id is deliberately not logged -- `signed_in`
             * says only whether there is one. */
            info!(%player_id, %peer_ip, display_name = %accepted_name, signed_in, "ws lobby hello");
            if hub.require_login && !signed_in {
                warn!(%player_id, %peer_ip, had_session = msg.session.as_deref().is_some_and(|t| !t.is_empty()),
                    "DISCORD_REQUIRED: hello without a valid Discord session; closing after the login grace period unless it signs in");
                /* No valid session, and this server takes nobody without one.
                 * The connection is never listed (broadcasts skip
                 * unauthenticated clients) and is dropped when the login
                 * grace period ends; it may still send a `hello` that does
                 * carry a session before then. */
                send_to(
                    hub,
                    player_id,
                    json!({ "op": "error", "code": "login_required", "ok": false }).to_string(),
                )
                .await;
                return Ok(());
            }
            send_to(
                hub,
                player_id,
                /* The accepted name, which is not always the requested one
                 * (see the dedupe above). */
                json!({ "op": "hello_ok", "ok": true, "display_name": accepted_name })
                    .to_string(),
            )
            .await;
            if let Some(lid) = renamed_in {
                emit_lobby_update(hub, &lid).await;
            }
        }
        "list" => {
            /* The title a client lists for is the title it is playing: it
             * scopes what "players online" and the server chat mean to it. */
            if let Some(g) = msg.game_name.as_deref().filter(|s| !s.is_empty()) {
                let mut guard = hub.inner.lock().await;
                if let Some(c) = guard.clients.get_mut(player_id) {
                    c.game_name = g.to_string();
                }
            }
            let filter_game = msg.game_name.as_deref().filter(|s| !s.is_empty());
            let filter_ver = msg
                .game_version
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let payload = {
                let g = hub.inner.lock().await;
                lobby_list_json_filtered(&g, filter_game, filter_ver)
            };
            send_to(hub, player_id, payload).await;
        }
        "ping" => {
            send_to(hub, player_id, json!({ "op": "pong" }).to_string()).await;
        }
        "create" => handle_create(hub, player_id, peer_ip, msg).await?,
        "join" => handle_join(hub, player_id, peer_ip, msg).await?,
        "set_ready" => handle_set_ready(hub, player_id, msg).await?,
        "chat" => handle_chat(hub, player_id, msg).await?,
        "server_chat" => handle_server_chat(hub, player_id, msg).await?,
        "set_match_caps" => handle_set_match_caps(hub, player_id, msg).await?,
        "set_host_endpoint" => handle_set_host_endpoint(hub, player_id, peer_ip, msg).await?,
        "path_report" => handle_path_report(hub, player_id, msg).await?,
        "match_state" => handle_match_state(state, player_id, msg).await?,
        "start" => handle_start(state, player_id, msg).await?,
        "leave" => {
            /* Leaving ends this player's place on the match relay too. (A
             * dropped connection does not: the relay socket outlives a lobby
             * reconnect, and a seat that changes hands gets a new ticket.) */
            drop_relay_seat(state, player_id).await;
            client_leave(state, player_id).await;
            send_to(
                hub,
                player_id,
                json!({ "op": "left", "ok": true }).to_string(),
            )
            .await;
        }
        "kick" => handle_kick(state, player_id, msg).await?,
        "active" => {}
        "transfer_host" => handle_transfer_host(hub, player_id, msg).await?,
        "lead_request" => handle_lead_request(hub, player_id).await?,
        "lead_answer" => handle_lead_answer(hub, player_id, msg).await?,
        "move" => handle_move(state, player_id, msg).await?,
        "seat_move" => handle_seat_move(state, player_id, msg).await?,
        "local_add" => handle_local_add(hub, player_id, msg).await?,
        "local_remove" => handle_local_remove(hub, player_id, msg).await?,
        "seat_swap_request" => handle_seat_swap_request(hub, player_id, msg).await?,
        "seat_swap_answer" => handle_seat_swap_answer(state, player_id, msg).await?,
        "close" => {
            let lid = {
                let g = hub.inner.lock().await;
                g.clients
                    .get(player_id)
                    .and_then(|c| c.lobby_id.clone())
                    .filter(|lid| {
                        g.lobbies
                            .get(lid)
                            .map(|l| l.host_player_id == player_id)
                            .unwrap_or(false)
                    })
            };
            if let Some(lid) = lid {
                destroy_lobby(state, &lid).await;
            }
        }
        "signal" => handle_signal(hub, player_id, msg).await?,
        "probe_signal" => handle_probe_signal(hub, player_id, msg).await?,
        "mod_signal" => handle_mod_signal(hub, player_id, msg).await?,
        "mod_xfer_start" => handle_mod_xfer_start(hub, player_id, msg).await?,
        "mod_xfer_cancel" => handle_mod_xfer_cancel(hub, player_id).await?,
        "mod_xfer_fail" => handle_mod_xfer_fail(hub, player_id, msg).await?,
        "get_turn_credentials" => handle_get_turn_credentials(hub, player_id).await?,
        "relay_ticket" => handle_relay_ticket(state, player_id).await?,
        "rom_ticket" => handle_rom_ticket(state, player_id, msg).await?,
        "set_blocks" => handle_set_blocks(hub, player_id, msg).await?,
        "automatch_rulesets" => handle_automatch_rulesets(state, player_id, msg).await?,
        "automatch_queue" => handle_automatch_queue(state, player_id, msg).await?,
        "automatch_cancel" => handle_automatch_cancel(state, player_id).await?,
        "automatch_rtt" => handle_automatch_rtt(state, player_id, msg).await?,
        "desync_report" => handle_desync_report(state, player_id, msg).await?,
        "chat_report" => handle_chat_report(state, player_id, msg).await?,
        "automatch_accept" => handle_automatch_accept(state, player_id, msg).await?,
        other => {
            send_to(
                hub,
                player_id,
                json!({ "op": "error", "code": "unknown_op", "detail": other, "ok": false })
                    .to_string(),
            )
            .await;
        }
    }
    Ok(())
}

/// This player's tickets and connections on its room's match relay end.
async fn drop_relay_seat(state: &AppState, player_id: &str) {
    let lid = {
        let g = state.ws_lobby.inner.lock().await;
        g.clients.get(player_id).and_then(|c| c.lobby_id.clone())
    };
    if let Some(lid) = lid {
        state.ws_relay.drop_player(&lid, player_id);
    }
}

async fn handle_mod_xfer_start(hub: &WsLobbyHub, player_id: &str, msg: InMsg) -> Result<(), String> {
    let lobby_id = msg.lobby_id.unwrap_or_default();
    if lobby_id.is_empty() {
        send_to(
            hub,
            player_id,
            json!({ "op": "error", "code": "gone", "ok": false }).to_string(),
        )
        .await;
        return Ok(());
    }
    let (host_id, mods) = {
        let g = hub.inner.lock().await;
        let pending = g
            .clients
            .get(player_id)
            .and_then(|c| c.pending_mod_lobby.clone());
        if pending.as_deref() != Some(lobby_id.as_str()) {
            drop(g);
            send_to(
                hub,
                player_id,
                json!({ "op": "error", "code": "need_mods", "ok": false }).to_string(),
            )
            .await;
            return Ok(());
        }
        let Some(lobby) = g.lobbies.get(&lobby_id) else {
            drop(g);
            send_to(
                hub,
                player_id,
                json!({ "op": "error", "code": "gone", "ok": false }).to_string(),
            )
            .await;
            return Ok(());
        };
        (
            lobby.host_player_id.clone(),
            required_mod_rows(&lobby.match_caps),
        )
    };
    send_to(
        hub,
        &host_id,
        json!({
            "op": "mod_xfer_pull",
            "from_player_id": player_id,
            "lobby_id": lobby_id,
            "mods": mods,
        })
        .to_string(),
    )
    .await;
    Ok(())
}

async fn handle_mod_xfer_cancel(hub: &WsLobbyHub, player_id: &str) -> Result<(), String> {
    let mut g = hub.inner.lock().await;
    if let Some(c) = g.clients.get_mut(player_id) {
        c.pending_mod_lobby = None;
    }
    Ok(())
}

fn xfer_relay_ok(
    g: &HubInner,
    from_id: &str,
    to_id: &str,
) -> Result<String, &'static str> {
    let to = g.clients.get(to_id).ok_or("gone")?;
    let lid = to.pending_mod_lobby.as_ref().ok_or("need_mods")?;
    let lobby = g.lobbies.get(lid).ok_or("gone")?;
    if lobby.host_player_id != from_id {
        return Err("not_host");
    }
    Ok(to_id.to_string())
}

async fn handle_mod_signal(hub: &WsLobbyHub, player_id: &str, msg: InMsg) -> Result<(), String> {
    let to = msg.to_player_id.unwrap_or_default();
    /* Same caps as `signal`: the text is an SDP blob or a candidate line. */
    if msg.text.as_ref().is_some_and(|t| t.len() > SIGNAL_TEXT_MAX) {
        metrics::ws_signal_dropped("too_big");
        return Ok(());
    }
    let (fwd, target) = {
        let mut g = hub.inner.lock().await;
        let within_rate = g
            .clients
            .get_mut(player_id)
            .is_some_and(|c| c.signal_bucket.allow(Instant::now()));
        if !within_rate {
            metrics::ws_signal_dropped("rate");
            return Ok(());
        }
        let sender = g.clients.get(player_id).ok_or_else(|| "gone".to_string())?;
        let lid = msg
            .lobby_id
            .clone()
            .or_else(|| sender.pending_mod_lobby.clone())
            .or_else(|| sender.lobby_id.clone())
            .ok_or_else(|| "no lobby".to_string())?;
        let Some(lobby) = g.lobbies.get(&lid) else {
            return Ok(());
        };
        let pending = sender.pending_mod_lobby.as_deref() == Some(lid.as_str());
        let is_host = lobby.host_player_id == player_id;
        if !pending && !is_host {
            return Ok(());
        }
        let dest = if pending {
            lobby.host_player_id.clone()
        } else {
            if to.is_empty() {
                return Ok(());
            }
            let Some(peer) = g.clients.get(&to) else {
                return Ok(());
            };
            if peer.pending_mod_lobby.as_deref() != Some(lid.as_str()) {
                return Ok(());
            }
            to.clone()
        };
        let fwd = json!({
            "op": "mod_signal",
            "lobby_id": lid,
            "from_player_id": player_id,
            "type": msg.r#type.unwrap_or(0),
            "flag": msg.flag.unwrap_or(0),
            "text": msg.text.unwrap_or_default(),
        })
        .to_string();
        (fwd, dest)
    };
    send_to(hub, &target, fwd).await;
    Ok(())
}

async fn handle_mod_xfer_fail(hub: &WsLobbyHub, player_id: &str, msg: InMsg) -> Result<(), String> {
    let to = msg.to_player_id.unwrap_or_default();
    /* Shown to the other side as a sentence: one short line. */
    let err = msg
        .error
        .map(|e| crate::names::clean_line(&e, XFER_ERROR_MAX_CHARS))
        .filter(|e| !e.is_empty())
        .unwrap_or_else(|| "export failed".into());
    let dest = {
        let g = hub.inner.lock().await;
        if let Ok(d) = xfer_relay_ok(&g, player_id, &to) {
            Some(d)
        } else if let Some(c) = g.clients.get(player_id) {
            if let Some(lid) = c.pending_mod_lobby.as_ref() {
                g.lobbies.get(lid).map(|l| l.host_player_id.clone())
            } else {
                None
            }
        } else {
            None
        }
    };
    if let Some(dest) = dest {
        send_to(
            hub,
            &dest,
            json!({ "op": "mod_xfer_fail", "error": err }).to_string(),
        )
        .await;
    }
    Ok(())
}

/// A ticket for this server's match relay (ws_relay.rs): only for a seated
/// player of a started room that asked for `relay_via: "server"`, and only
/// when the room's hub is seat 0 (the wire slot is then the seat) -- or, in a
/// server-hosted room, always, at slot = seat + 1 (`Lobby::relay_slot_for`).
async fn handle_relay_ticket(state: &AppState, player_id: &str) -> Result<(), String> {
    let hub = &state.ws_lobby;
    let answer = {
        let g = hub.inner.lock().await;
        let lobby = g
            .clients
            .get(player_id)
            .and_then(|c| c.lobby_id.as_ref())
            .and_then(|lid| g.lobbies.get(lid));
        /* Decided by what the match was STARTED as (`run_kind`), never by
         * caps changed since: a leader must not turn a running server-hosted
         * match into "player-hosted" and be handed the authority's seat. */
        match lobby {
            None => Err("not_in_lobby"),
            Some(l) if !l.started => Err("not_started"),
            /* A direct room (run_kind Ice, `direct_run`) may still mint tickets: the
             * relay is its fallback. Its first connection makes it a Relay match
             * (`lobby_tick`). */
            Some(l)
                if !(matches!(l.run_kind, Some(MatchKind::Relay | MatchKind::Server))
                    || (l.direct_run && l.run_kind == Some(MatchKind::Ice))) =>
            {
                Err("relay_not_requested")
            }
            /* Seated after the launch (a free seat of a running server-hosted
             * match): no wire slot in this match, so no ticket. */
            Some(l) if !l.in_launch_seat(player_id) => Err("not_in_match"),
            Some(l) => l.relay_slot_for(player_id).map(|(slot, is_host)| {
                (l.lobby_id.clone(), l.session_id, slot, is_host, l.runs_server_hosted())
            }),
        }
    };
    let answer = answer.and_then(|(lobby_id, session_id, slot, is_host, input_fwd)| {
        state
            .ws_relay
            .mint(&lobby_id, session_id, slot, is_host, input_fwd, player_id)
            .map(|token| (token, session_id, slot, is_host))
            .ok_or("bad_seat")
    });
    let msg = match answer {
        Ok((token, session_id, slot, is_host)) => {
            json!({ "op": "relay_ticket", "ok": true, "ticket": token, "slot": slot,
                    "session_id": session_id, "host": is_host, "path": "/relay" })
        }
        Err(code) => json!({ "op": "relay_ticket", "ok": false, "error": code }),
    };
    send_to(hub, player_id, msg.to_string()).await;
    Ok(())
}

/// A one-time ticket for the room's custom ROM (rom_cache.rs): `want`
/// "upload" for the room's leader (answered `have: true` once this room's
/// upload is in), "download" for any member once it is (`rom_pending` until
/// then). Only for the caller's own room, and only for
/// the ROM that room names as its disc fingerprint.
async fn handle_rom_ticket(state: &AppState, player_id: &str, msg: InMsg) -> Result<(), String> {
    let hub = &state.ws_lobby;
    let want = msg.want.as_deref().unwrap_or("");
    let answer: Result<(String, Option<String>, bool), &'static str> = {
        let g = hub.inner.lock().await;
        let client = g.clients.get(player_id);
        let lobby = client.and_then(|c| c.lobby_id.as_ref()).and_then(|lid| g.lobbies.get(lid));
        match lobby {
            _ if !state.rom_cache.enabled() => Err("rom_off"),
            None => Err("not_in_lobby"),
            Some(l) => match room_rom_sha(l) {
                None => Err("no_custom_rom"),
                Some(sha) => {
                    /* `ready`: this room's leader has uploaded the bytes. A
                     * file the server keeps for another room is not enough
                     * (its SHA is public in the room list). */
                    let ready = state.rom_cache.room_ready(&l.lobby_id, &sha);
                    let who = crate::rom_cache::Holder {
                        room: l.lobby_id.clone(),
                        player: player_id.to_string(),
                        address: client.map(|c| ip_key(&c.peer_ip)).unwrap_or_default(),
                    };
                    match want {
                        "upload" if l.host_player_id != player_id => Err("not_host"),
                        "upload" if ready => Ok((sha, None, true)),
                        "upload" => state
                            .rom_cache
                            .mint(&sha, crate::rom_cache::Want::Upload, who)
                            .map(|t| (sha, Some(t), false))
                            .ok_or("busy"),
                        "download" if !ready => Err("rom_pending"),
                        "download" => state
                            .rom_cache
                            .mint(&sha, crate::rom_cache::Want::Download, who)
                            .map(|t| (sha, Some(t), true))
                            .ok_or("busy"),
                        _ => Err("bad_want"),
                    }
                }
            },
        }
    };
    let msg = match answer {
        Ok((sha, ticket, have)) => {
            json!({ "op": "rom_ticket", "ok": true, "want": want, "sha": sha, "ticket": ticket,
                    "have": have, "path": "/rom" })
        }
        Err(code) => json!({ "op": "rom_ticket", "ok": false, "want": want, "error": code }),
    };
    send_to(hub, player_id, msg.to_string()).await;
    Ok(())
}

async fn handle_get_turn_credentials(hub: &WsLobbyHub, player_id: &str) -> Result<(), String> {
    use crate::turn_credentials;

    /* TURN relays anyone's traffic through this host: credentials only for a
     * member of a room (the ICE match they are for), never to any socket that
     * asks. A client asks again when its agents are built for a match. */
    let in_room = {
        let g = hub.inner.lock().await;
        g.clients
            .get(player_id)
            .and_then(|c| c.lobby_id.as_ref())
            .and_then(|lid| g.lobbies.get(lid))
            .is_some_and(|l| l.seat_of(player_id).is_some())
    };
    if !in_room {
        send_to(
            hub,
            player_id,
            json!({ "op": "turn_credentials", "ok": false, "error": "not_in_lobby" }).to_string(),
        )
        .await;
        return Ok(());
    }

    let Ok(uuid) = Uuid::parse_str(player_id) else {
        send_to(
            hub,
            player_id,
            json!({
                "op": "turn_credentials",
                "ok": false,
                "error": "bad_player_id"
            })
            .to_string(),
        )
        .await;
        return Ok(());
    };

    let cfg = match turn_credentials::TurnCredentialConfig::from_env() {
        Some(c) => c,
        None => {
            warn!(%player_id, "turn credentials requested but coturn is not configured");
            send_to(
                hub,
                player_id,
                json!({
                    "op": "turn_credentials",
                    "ok": false,
                    "error": "coturn_unconfigured"
                })
                .to_string(),
            )
            .await;
            return Ok(());
        }
    };

    match turn_credentials::issue_credentials(&cfg, &uuid) {
        Ok((username, password)) => {
            info!(%player_id, turn_host = %cfg.turn_host, "turn credentials issued");
            metrics::http_turn_credentials_issued();
            send_to(
                hub,
                player_id,
                json!({
                    "op": "turn_credentials",
                    "ok": true,
                    "stun_host": cfg.stun_host,
                    "stun_port": cfg.stun_port,
                    "turn_host": cfg.turn_host,
                    "turn_port": cfg.turn_port,
                    "turns_port": cfg.turns_port,
                    "realm": cfg.realm,
                    "username": username,
                    "password": password,
                    "ttl_secs": cfg.ttl_secs
                })
                .to_string(),
            )
            .await;
        }
        Err(e) => {
            warn!(%player_id, error = %e, "ws turn credential mint failed");
            send_to(
                hub,
                player_id,
                json!({
                    "op": "turn_credentials",
                    "ok": false,
                    "error": "mint_failed"
                })
                .to_string(),
            )
            .await;
        }
    }
    Ok(())
}

async fn handle_create(
    hub: &WsLobbyHub,
    player_id: &str,
    peer_ip: &str,
    msg: InMsg,
) -> Result<(), String> {
    /* Decide under the lock, send after it. `send_to` takes the hub lock
     * itself and the mutex is not reentrant, so sending from inside this
     * block parked the task forever WITH the lock held -- and the whole hub
     * with it: no `welcome` for any later connection, `/stats` hanging,
     * while `/health` and sign-in (which never touch the hub) kept working.
     * The trigger was a `create` from a connection the server still had
     * seated somewhere. */
    let refused = {
        let g = hub.inner.lock().await;
        /* Server hosting asked for where it cannot run: refuse the create
         * rather than make a room whose Play can never work. (set_match_caps
         * and start instead strip it to player-hosted; see their comments.) */
        if !hub.server_host && caps_server_host(&sanitize_match_caps(msg.match_caps.clone())) {
            Some("server_host_unavailable")
        } else if g.clients
            .get(player_id)
            .and_then(|c| c.lobby_id.as_ref())
            .is_some()
        {
            Some("already_in_lobby")
        } else if g.lobbies.len() >= MAX_LOBBIES {
            Some("lobby_limit")
        } else if hub.limits.max_rooms_per_ip > 0
            && ip_capped(peer_ip)
            && rooms_led_from(&g, peer_ip) >= hub.limits.max_rooms_per_ip
        {
            Some("room_limit")
        } else {
            None
        }
    };
    if let Some(code) = refused {
        send_to(
            hub,
            player_id,
            json!({ "op": "error", "code": code, "ok": false }).to_string(),
        )
        .await;
        return Ok(());
    }

    let name = msg
        .name
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Lobby".into());
    let game_name = msg
        .game_name
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Unknown".into());
    /* Kept for the client's own per-game scope after the lobby takes it. */
    let host_game_name = game_name.clone();
    let game_version = normalize_game_version(msg.game_version);
    let disc_fp = normalize_disc_fp(msg.disc_fp);
    let host_bind = msg
        .host_bind
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "0.0.0.0:7777".into());
    let max_slots = msg.max_slots.unwrap_or(2).clamp(2, MAX_SLOTS as u32) as usize;
    /* Join in progress needs a gallery to seat the joiner in. */
    let late_join = msg.late_join.unwrap_or(false);
    let allow_spectators = msg.allow_spectators.unwrap_or(false) || late_join;

    if let Some(dn) = msg.display_name.filter(|s| !s.is_empty()) {
        let mut g = hub.inner.lock().await;
        if let Some(c) = g.clients.get_mut(player_id) {
            c.display_name = dn;
        }
    }

    let (lobby_id, session_id, host_endpoint, display_name, match_caps) = {
        let mut g = hub.inner.lock().await;
        let display_name = g
            .clients
            .get(player_id)
            .map(|c| c.display_name.clone())
            .unwrap_or_else(|| "Host".into());
        let lobby_id = Uuid::new_v4().to_string();
        let session_id = g.next_session;
        g.next_session = g.next_session.saturating_add(1);
        let host_endpoint = own_endpoint(&host_bind, peer_ip);

        let mut password_hash = None;
        let mut password_salt = None;
        if let Some(pw) = msg.password.filter(|s| !s.is_empty()) {
            let mut salt = [0u8; 16];
            rand::thread_rng().fill_bytes(&mut salt);
            password_hash = Some(hash_password(&pw, &salt));
            password_salt = Some(salt);
        }

        let mut slots = vec![None; max_slots];
        slots[0] = Some(Slot {
            player_id: player_id.to_string(),
            display_name: display_name.clone(),
            ready: false,
            bios_offer: None,
            mod_offer: None,
            memcard_offer: None,
            country: String::new(),
            ice_path: None,
            ice_path_at: None,
            local_of: None,
        });
        if let Some(host_slot) = slots[0].as_mut() {
            host_slot.country = g
                .clients
                .get(player_id)
                .map(|c| c.country.clone())
                .unwrap_or_default();
        }

        let match_caps = sanitize_match_caps(msg.match_caps);
        g.lobbies.insert(
            lobby_id.clone(),
            Lobby {
                lobby_id: lobby_id.clone(),
                name,
                game_name,
                game_version,
                disc_fp,
                host_player_id: player_id.to_string(),
                host_bind,
                host_endpoint: host_endpoint.clone(),
                lan_endpoints: Vec::new(),
                guest_endpoint: String::new(),
                password_hash,
                password_salt,
                max_slots,
                session_id,
                slots,
                allow_spectators,
                spectators: vec![None; if allow_spectators { MAX_SPECTATORS } else { 0 }],
                match_caps: match_caps.clone(),
                relay_host_player_id: String::new(),
                started: false,
                late_join,
                in_match: false,
                match_players: Vec::new(),
                playing: false,
                started_at: None,
                run_kind: None,
                direct_run: false,
                refused_why: None,
                lead_request: None,
                lead_declined: HashMap::new(),
                swap_asks: HashMap::new(),
                kicked: HashMap::new(),
                pw_failures: HashMap::new(),
                relay_idle_since: None,
                last_launch: None,
                automatch: false,
            },
        );
        if let Some(c) = g.clients.get_mut(player_id) {
            c.lobby_id = Some(lobby_id.clone());
            /* Hosting a room for a title says which title this client plays
             * as plainly as listing for it does. */
            c.game_name = host_game_name;
        }
        let host_endpoint = g.lobbies[&lobby_id].shown_endpoints().0.to_string();
        (
            lobby_id,
            session_id,
            host_endpoint,
            display_name,
            match_caps,
        )
    };

    let mut created = json!({
        "op": "created",
        "ok": true,
        "lobby_id": lobby_id,
        "session_id": session_id,
        "local_slot": 0,
        "host_endpoint": host_endpoint,
        "guest_endpoint": "",
        "host_player_id": player_id,
        "player_count": 1,
        "max_slots": max_slots,
        "allow_spectators": allow_spectators,
        "late_join": late_join,
        "max_spectators": if allow_spectators { MAX_SPECTATORS } else { 0 },
        "spectator_count": 0,
        "spectator_slot_base": SPECTATOR_SLOT_BASE,
        "spectators": [],
        "slots": [{
            "slot": 0,
            "player_id": player_id,
            "display_name": display_name,
            "ready": false,
        }],
    });
    if let Some(caps) = match_caps {
        created["match_caps"] = caps;
    }
    send_to(hub, player_id, created.to_string()).await;
    broadcast_list(hub).await;
    metrics::ws_lobby_created();
    Ok(())
}

async fn handle_join(
    hub: &WsLobbyHub,
    player_id: &str,
    peer_ip: &str,
    msg: InMsg,
) -> Result<(), String> {
    let lobby_id = msg
        .lobby_id
        .filter(|s| !s.is_empty())
        .ok_or("missing lobby_id")?;
    {
        let g = hub.inner.lock().await;
        if g.clients
            .get(player_id)
            .and_then(|c| c.lobby_id.as_ref())
            .is_some()
        {
            drop(g);
            send_to(
                hub,
                player_id,
                json!({ "op": "error", "code": "already_in_lobby", "ok": false }).to_string(),
            )
            .await;
            return Ok(());
        }
    }

    if let Some(dn) = msg.display_name.filter(|s| !s.is_empty()) {
        let mut g = hub.inner.lock().await;
        if let Some(c) = g.clients.get_mut(player_id) {
            c.display_name = dn;
        }
    }

    let guest_bind = msg
        .guest_bind
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "0.0.0.0:7778".into());
    let password = msg.password.clone();
    let join_game_name = msg.game_name.clone().filter(|s| !s.is_empty());
    let join_game_version = normalize_game_version(msg.game_version);
    let join_disc_fp = normalize_disc_fp(msg.disc_fp);
    let join_mod_offer = msg.mod_offer.clone();

    let outcome = {
        let mut g = hub.inner.lock().await;
        if !g.lobbies.contains_key(&lobby_id) {
            SeatResult::Err("gone")
        } else {
            let (game_name, game_version, lobby_disc_fp) = {
                let lobby = g.lobbies.get(&lobby_id).unwrap();
                (
                    lobby.game_name.clone(),
                    lobby.game_version.clone(),
                    lobby.disc_fp.clone(),
                )
            };
            /* Checked before anything else about the room: a blocked joiner
             * must not learn the password was wrong, that the room is full,
             * or that their disc does not match. "no_such_lobby" is the same
             * answer they would get for a room that closed a second ago,
             * which is the point -- a distinct code would tell them they were
             * blocked, and by whom. */
            let host_pid = g
                .lobbies
                .get(&lobby_id)
                .map(|l| l.host_player_id.clone())
                .unwrap_or_default();
            let keys = {
                let c = g.clients.get(player_id);
                kick_keys(
                    c.and_then(|c| c.account.as_ref()).map(|a| a.id.to_string()).as_deref(),
                    player_id,
                    peer_ip,
                )
            };
            let kicked = g.lobbies.get(&lobby_id).is_some_and(|l| {
                keys.iter().any(|k| l.kicked.get(k).is_some_and(|until| *until > Instant::now()))
            });
            if !host_pid.is_empty() && blocked_between(&g, player_id, &host_pid) {
                SeatResult::Err("no_such_lobby")
            } else if kicked {
                SeatResult::Err("kicked_recently")
            } else if disc_fp_mismatch(&lobby_disc_fp, &join_disc_fp) {
                SeatResult::Err("disc_mismatch")
            } else if let Some(ref want) = join_game_name {
                if &game_name != want {
                    SeatResult::Err("game_mismatch")
                } else if game_version != join_game_version {
                    SeatResult::Err("version_mismatch")
                } else {
                    seat_joiner_locked(
                        &mut g,
                        &lobby_id,
                        player_id,
                        peer_ip,
                        &guest_bind,
                        password.as_deref(),
                        join_mod_offer.clone(),
                    )
                }
            } else if game_version != join_game_version {
                SeatResult::Err("version_mismatch")
            } else {
                seat_joiner_locked(
                    &mut g,
                    &lobby_id,
                    player_id,
                    peer_ip,
                    &guest_bind,
                    password.as_deref(),
                    join_mod_offer.clone(),
                )
            }
        }
    };

    match outcome {
        SeatResult::Err(code) => {
            metrics::ws_lobby_join_fail(code);
            send_to(
                hub,
                player_id,
                json!({ "op": "error", "code": code, "ok": false }).to_string(),
            )
            .await;
            Ok(())
        }
        SeatResult::NeedMods {
            mods,
            can_transfer,
        } => {
            let host_id = {
                let mut g = hub.inner.lock().await;
                if let Some(c) = g.clients.get_mut(player_id) {
                    c.pending_mod_lobby = Some(lobby_id.clone());
                }
                g.lobbies
                    .get(&lobby_id)
                    .map(|l| l.host_player_id.clone())
                    .unwrap_or_default()
            };
            send_to(
                hub,
                player_id,
                json!({
                    "op": "need_mods",
                    "ok": false,
                    "code": "need_mods",
                    "lobby_id": lobby_id,
                    "host_player_id": host_id,
                    "mods": mods,
                    "can_transfer": can_transfer,
                })
                .to_string(),
            )
            .await;
            Ok(())
        }
        SeatResult::Ok {
            slot,
            session_id,
            host_endpoint,
            guest_endpoint,
            match_caps,
            computer_count,
        } => {
            {
                let mut g = hub.inner.lock().await;
                if let Some(c) = g.clients.get_mut(player_id) {
                    c.pending_mod_lobby = None;
                }
            }
            let mut joined = json!({
                "op": "joined",
                "ok": true,
                "lobby_id": lobby_id,
                "session_id": session_id,
                "local_slot": slot,
                /* Said outright as well as implied by local_slot: a joiner
                 * that overflowed into the gallery has to know it before it
                 * shows the player anything, and reading a role out of an
                 * index is exactly the kind of inference a client gets wrong
                 * once and then ships. */
                "spectator": is_spectator_seat(slot),
                "spectator_slot_base": SPECTATOR_SLOT_BASE,
                "host_endpoint": host_endpoint,
                "guest_endpoint": guest_endpoint,
                /* Additive: seated players without the local ones. */
                "computer_count": computer_count,
            });
            if let Some(caps) = match_caps {
                joined["match_caps"] = caps;
            }
            send_to(hub, player_id, joined.to_string()).await;
            emit_lobby_update(hub, &lobby_id).await;
            /* Join in progress: hand the joiner the match it joined (the same
             * launch the players got, spectators updated, `late: true`). */
            if is_spectator_seat(slot) {
                let late = {
                    let g = hub.inner.lock().await;
                    late_launch_json(&g, &lobby_id)
                };
                if let Some(msg) = late {
                    info!(%player_id, lobby_id = %lobby_id, "late join: launch sent to the joiner");
                    send_to(hub, player_id, msg).await;
                }
            }
            broadcast_list(hub).await;
            metrics::ws_lobby_join_ok();
            {
                let name = {
                    let g = hub.inner.lock().await;
                    g.clients
                        .get(player_id)
                        .map(|c| c.display_name.clone())
                        .unwrap_or_default()
                };
                let line = if is_spectator_seat(slot) {
                    format!("{name} has joined as a spectator.")
                } else {
                    format!("{name} has joined.")
                };
                chat_system(hub, &lobby_id, &line).await;
            }
            Ok(())
        }
    }
}

/// The launch a late joiner is handed: the room's last launch with the gallery
/// as it is now and `late: true`. None unless the room allows join in
/// progress and its match is running.
fn late_launch_json(g: &HubInner, lobby_id: &str) -> Option<String> {
    let l = g.lobbies.get(lobby_id)?;
    if !l.late_join || !l.in_match {
        return None;
    }
    let mut launch = l.last_launch.clone()?;
    let mut spectators = Vec::new();
    for (i, s) in l.spectators.iter().enumerate() {
        if let Some(slot) = s {
            spectators.push(slot_json(spectator_seat(i), slot, &account_of(g, &slot.player_id)));
        }
    }
    launch["spectator_count"] = json!(spectators.len());
    launch["spectators"] = json!(spectators);
    launch["late"] = json!(true);
    Some(launch.to_string())
}

enum SeatResult {
    Err(&'static str),
    NeedMods {
        mods: Vec<Value>,
        can_transfer: bool,
    },
    Ok {
        slot: usize,
        session_id: u32,
        host_endpoint: String,
        guest_endpoint: String,
        match_caps: Option<Value>,
        computer_count: usize,
    },
}

fn required_mod_rows(caps: &Option<Value>) -> Vec<Value> {
    let Some(c) = caps else {
        return Vec::new();
    };
    let Some(arr) = c.get("mods").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    arr.iter()
        .filter(|v| {
            v.get("id")
                .or_else(|| v.get("i"))
                .and_then(|x| x.as_str())
                .filter(|s| !s.is_empty())
                .is_some()
        })
        .cloned()
        .collect()
}

fn guest_has_pkg(offer: &Option<Value>, id: &str, ver: &str) -> bool {
    let Some(o) = offer else {
        return false;
    };
    let arr = o
        .get("pkgs")
        .or_else(|| o.get("mods"))
        .and_then(|v| v.as_array());
    let Some(arr) = arr else {
        return false;
    };
    arr.iter().any(|p| {
        p.get("id").or_else(|| p.get("i")).and_then(|v| v.as_str()) == Some(id)
            && p.get("ver").or_else(|| p.get("v")).and_then(|v| v.as_str()) == Some(ver)
    })
}

fn seat_joiner_locked(
    g: &mut HubInner,
    lobby_id: &str,
    player_id: &str,
    peer_ip: &str,
    guest_bind: &str,
    password: Option<&str>,
    mod_offer: Option<Value>,
) -> SeatResult {
    let requested_name = g
        .clients
        .get(player_id)
        .map(|c| c.display_name.clone())
        .unwrap_or_else(|| "Guest".into());

    let seated = {
        let lobby = match g.lobbies.get_mut(lobby_id) {
            Some(l) => l,
            None => return SeatResult::Err("gone"),
        };
        let pw_err = if let (Some(hash), Some(salt)) = (lobby.password_hash, lobby.password_salt) {
            /* Guessing is bounded: a few wrong tries per connection, and per
             * address (a reconnect is a new connection), per room. */
            let now = Instant::now();
            lobby
                .pw_failures
                .retain(|_, (_, since)| now.saturating_duration_since(*since) < PASSWORD_WINDOW);
            let mut keys = vec![format!("p:{player_id}")];
            if ip_capped(peer_ip) {
                keys.push(format!("ip:{}", ip_key(peer_ip)));
            }
            let spent = keys
                .iter()
                .any(|k| lobby.pw_failures.get(k).is_some_and(|(n, _)| *n >= PASSWORD_TRIES));
            match password.filter(|s| !s.is_empty()) {
                _ if spent => Some("too_many_attempts"),
                None => Some("need_password"),
                Some(pw) if hash_password(pw, &salt) != hash => {
                    for k in keys {
                        lobby.pw_failures.entry(k).or_insert((0, now)).0 += 1;
                    }
                    Some("bad_password")
                }
                _ => None,
            }
        } else {
            None
        };
        if let Some(code) = pw_err {
            return SeatResult::Err(code);
        }
        let missing: Vec<Value> = required_mod_rows(&lobby.match_caps)
            .into_iter()
            .filter(|m| {
                let id = m
                    .get("id")
                    .or_else(|| m.get("i"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let ver = m
                    .get("ver")
                    .or_else(|| m.get("v"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                !id.is_empty() && !guest_has_pkg(&mod_offer, id, ver)
            })
            .collect();
        if !missing.is_empty() {
            return SeatResult::NeedMods {
                mods: missing,
                can_transfer: true,
            };
        }
        /* A full room is only full when there is no gallery to fall into.
         * The joiner is seated as a spectator rather than refused, and the
         * host can promote it later -- which is the whole point of the two
         * tables. */
        let players_full =
            player_count(lobby) >= lobby.max_slots || lobby.slots.iter().all(|s| s.is_some());
        /* A room whose match runs and allows join in progress seats the joiner
         * in the gallery whatever is free: the player seats belong to the
         * launch, and the joiner takes one through the match itself. */
        /* Any running match does the same, join in progress or not: a free
         * player seat of a launched match is not the joiner's to take (it had
         * no wire slot in the session, yet minted a relay ticket for one). */
        let late_in_match = lobby.in_match || lobby.playing;
        /* A running match this server hosts: the joiner takes a free player
         * seat and waits there for the room's next match (no relay ticket for
         * this one: `match_players`). The leader, typically playing the CPU
         * alone, sees them and can start a new match with them. */
        let waits_for_next = waits_for_next_match(lobby);
        let seat = if waits_for_next {
            lobby.slots.iter().position(|s| s.is_none()).unwrap()
        } else if late_in_match {
            match lobby.spectators.iter().position(|s| s.is_none()) {
                Some(i) => spectator_seat(i),
                None => return SeatResult::Err("full"),
            }
        } else if !players_full {
            lobby.slots.iter().position(|s| s.is_none()).unwrap()
        } else {
            match lobby.spectators.iter().position(|s| s.is_none()) {
                Some(i) => spectator_seat(i),
                None => return SeatResult::Err("full"),
            }
        };
        let display_name = unique_display_name(lobby, &requested_name, Some(player_id));
        let mut new_slot = Slot {
            player_id: player_id.to_string(),
            display_name: display_name.clone(),
            ready: false,
            bios_offer: None,
            mod_offer: None,
            memcard_offer: None,
            country: String::new(),
            ice_path: None,
            ice_path_at: None,
            local_of: None,
        };
        new_slot.country = g
            .clients
            .get(player_id)
            .map(|c| c.country.clone())
            .unwrap_or_default();
        match lobby.seat_mut(seat) {
            Some(cell) => *cell = Some(new_slot),
            None => return SeatResult::Err("full"),
        }
        /* Only players carry Ready, so only players are un-readied. */
        if !late_in_match {
            for s in lobby.slots.iter_mut().flatten() {
                s.ready = false;
            }
            /* Membership change invalidates prior ICE path pairs. */
            clear_lobby_ice_paths(lobby);
        }
        /* A gallery joiner of a running match is not the guest: its endpoint
         * must not replace the real guest's (the next launch carries it). */
        if !late_in_match {
            lobby.guest_endpoint = own_endpoint(guest_bind, peer_ip);
        }
        let (host_endpoint, _, guest_endpoint) = lobby.shown_endpoints();
        (
            seat,
            lobby.session_id,
            host_endpoint.to_string(),
            guest_endpoint.to_string(),
            lobby.match_caps.clone(),
            display_name,
            lobby.computer_count(),
        )
    };
    let lobby_game = g
        .lobbies
        .get(lobby_id)
        .map(|l| l.game_name.clone())
        .unwrap_or_default();
    if let Some(c) = g.clients.get_mut(player_id) {
        c.lobby_id = Some(lobby_id.to_string());
        c.display_name = seated.5.clone();
        /* Sitting in a room for a title says which title this client plays. */
        if !lobby_game.is_empty() {
            c.game_name = lobby_game;
        }
    }
    SeatResult::Ok {
        slot: seated.0,
        session_id: seated.1,
        host_endpoint: seated.2,
        guest_endpoint: seated.3,
        match_caps: seated.4,
        computer_count: seated.6,
    }
}

async fn handle_kick(state: &AppState, player_id: &str, msg: InMsg) -> Result<(), String> {
    let hub = &state.ws_lobby;
    let slot = msg.slot.ok_or("missing slot")?;
    struct KickOk {
        lid: String,
        victim: String,
        victim_name: String,
    }
    let outcome: Option<KickOk> = {
        let mut g = hub.inner.lock().await;
        let Some(lid) = g.clients.get(player_id).and_then(|c| c.lobby_id.clone()) else {
            return Ok(());
        };
        /* The account and address of whoever sits in that seat; of a local
         * player's seat, its owner (the computer is what gets removed). */
        let kick_meta: (Option<String>, String) = g
            .lobbies
            .get(&lid)
            .and_then(|l| {
                l.seat(slot)
                    .and_then(|c| c.as_ref())
                    .map(|s| s.local_of.clone().unwrap_or_else(|| s.player_id.clone()))
            })
            .and_then(|pid| g.clients.get(&pid))
            .map(|c| (c.account.as_ref().map(|a| a.id.to_string()), c.peer_ip.clone()))
            .unwrap_or_default();
        let Some(lobby) = g.lobbies.get_mut(&lid) else {
            return Ok(());
        };
        if lobby.host_player_id != player_id {
            drop(g);
            send_to(
                hub,
                player_id,
                json!({ "op": "error", "code": "not_host", "ok": false }).to_string(),
            )
            .await;
            return Ok(());
        }
        if lobby.seat(slot).is_none() {
            drop(g);
            send_to(
                hub,
                player_id,
                json!({ "op": "error", "code": "bad_slot", "ok": false }).to_string(),
            )
            .await;
            return Ok(());
        }
        let Some(victim) = lobby
            .seat(slot)
            .and_then(|c| c.as_ref())
            .map(|s| s.local_of.clone().unwrap_or_else(|| s.player_id.clone()))
        else {
            drop(g);
            send_to(
                hub,
                player_id,
                json!({ "op": "error", "code": "empty_slot", "ok": false }).to_string(),
            )
            .await;
            return Ok(());
        };
        if victim == lobby.host_player_id || victim == player_id {
            drop(g);
            send_to(
                hub,
                player_id,
                json!({ "op": "error", "code": "cannot_kick", "ok": false }).to_string(),
            )
            .await;
            return Ok(());
        }
        let victim_name = lobby
            .everyone()
            .find(|s| s.player_id == victim)
            .map(|s| s.display_name.clone())
            .unwrap_or_default();
        let victim_meta = kick_meta.clone();
        /* Out of the running match too: back in the room later (the same
         * connection, after the block) it must not find its launch seat and
         * wire slot waiting for it. */
        let gone: Vec<String> = lobby
            .everyone()
            .filter(|x| x.player_id == victim || x.local_of.as_deref() == Some(victim.as_str()))
            .map(|x| x.player_id.clone())
            .collect();
        lobby.match_players.retain(|(p, _)| !gone.contains(p));
        /* The owner's seat and its local players' seats. Kicking a local
         * seat removes the computer; the ban keys are the owner's. */
        for cell in lobby.slots.iter_mut().chain(lobby.spectators.iter_mut()) {
            if cell.as_ref().is_some_and(|x| {
                x.player_id == victim || x.local_of.as_deref() == Some(victim.as_str())
            }) {
                *cell = None;
            }
        }
        /* Removed means out for a while, not one reload away from back: a
         * reload is a new connection id, so the account (signed in) and the
         * address are kept out too. */
        let until = Instant::now() + KICK_BLOCK;
        lobby.kicked.retain(|_, t| *t > Instant::now());
        for key in kick_keys(victim_meta.0.as_deref(), &victim, &victim_meta.1) {
            lobby.kicked.insert(key, until);
        }
        if lobby.lead_request.as_ref().is_some_and(|r| r.player_id == victim) {
            lobby.lead_request = None;
        }
        lobby.guest_endpoint.clear();
        for s in lobby.slots.iter_mut().flatten() {
            s.ready = false;
        }
        clear_lobby_ice_paths(lobby);
        if let Some(c) = g.clients.get_mut(&victim) {
            c.lobby_id = None;
        }
        Some(KickOk { lid, victim, victim_name })
    };
    if let Some(KickOk { lid, victim, victim_name }) = outcome {
        /* Removed means off the match relay too, not only out of the room. */
        state.ws_relay.drop_player(&lid, &victim);
        send_to(
            hub,
            &victim,
            json!({ "op": "kicked", "ok": true, "lobby_id": lid }).to_string(),
        )
        .await;
        emit_lobby_update(hub, &lid).await;
        broadcast_list(hub).await;
        if !victim_name.is_empty() {
            chat_system(hub, &lid, &format!("{victim_name} was removed from the room.")).await;
        }
    }
    Ok(())
}

/// Host-only: swap (or move into an empty) seat. Broadcasts `lobby_update`.
async fn handle_move(state: &AppState, player_id: &str, msg: InMsg) -> Result<(), String> {
    let hub = &state.ws_lobby;
    let from = msg.from_slot.or(msg.slot);
    let to = msg.to_slot;
    let (Some(from), Some(to)) = (from, to) else {
        send_to(
            hub,
            player_id,
            json!({ "op": "error", "code": "bad_slot", "ok": false }).to_string(),
        )
        .await;
        return Ok(());
    };
    if from == to {
        return Ok(());
    }
    let (lid, moved) = {
        let mut g = hub.inner.lock().await;
        let Some(lid) = g.clients.get(player_id).and_then(|c| c.lobby_id.clone()) else {
            drop(g);
            send_to(
                hub,
                player_id,
                json!({ "op": "error", "code": "not_in_lobby", "ok": false }).to_string(),
            )
            .await;
            return Ok(());
        };
        let Some(lobby) = g.lobbies.get_mut(&lid) else {
            drop(g);
            send_to(
                hub,
                player_id,
                json!({ "op": "error", "code": "gone", "ok": false }).to_string(),
            )
            .await;
            return Ok(());
        };
        if lobby.host_player_id != player_id {
            drop(g);
            send_to(
                hub,
                player_id,
                json!({ "op": "error", "code": "not_host", "ok": false }).to_string(),
            )
            .await;
            return Ok(());
        }
        if lobby.seat(from).is_none() || lobby.seat(to).is_none() {
            drop(g);
            send_to(
                hub,
                player_id,
                json!({ "op": "error", "code": "bad_slot", "ok": false }).to_string(),
            )
            .await;
            return Ok(());
        }
        if lobby.seat(from).is_some_and(|c| c.is_none()) {
            drop(g);
            send_to(
                hub,
                player_id,
                json!({ "op": "error", "code": "empty_slot", "ok": false }).to_string(),
            )
            .await;
            return Ok(());
        }
        if let Some(code) = swap_refusal(lobby, from, to) {
            drop(g);
            send_to(hub, player_id, am_err(code)).await;
            return Ok(());
        }
        /* The host is identified by host_player_id, not by slot index, so
         * the host's own seat may move like any other — including trading
         * places with a guest. */
        {
            /* Take/put rather than Vec::swap, because a promotion or demotion
             * moves a seat between two different arrays and a swap within one
             * array cannot express that. Reorders inside a table take the same
             * path, so a cross-table move cannot behave differently from one. */
            let a = lobby.seat_mut(from).and_then(Option::take);
            let b = lobby.seat_mut(to).and_then(Option::take);
            /* A local player has no relay seat of its own. */
            let moved: Vec<String> = a
                .iter()
                .chain(b.iter())
                .filter(|s| s.local_of.is_none())
                .map(|s| s.player_id.clone())
                .collect();
            if let Some(cell) = lobby.seat_mut(to) {
                *cell = a;
            }
            if let Some(cell) = lobby.seat_mut(from) {
                *cell = b;
            }
            /* Ready is a player-table property and the roster just changed on
             * at least one side of the move. */
            for s in lobby.slots.iter_mut().flatten() {
                s.ready = false;
            }
            clear_lobby_ice_paths(lobby);
            (lid, moved)
        }
    };
    drop_relay_seats(state, &lid, &moved);
    emit_lobby_update(hub, &lid).await;
    Ok(())
}

/// Why the occupants of seats `from` and `to` may not trade places (an empty
/// seat moves nothing), as an error code. The rules of local players: one
/// never enters the gallery or a player-hosted room's seat 0 (the leader's),
/// an owner with one does not leave the player table, and none of them moves
/// while the room plays.
fn swap_refusal(l: &Lobby, from: usize, to: usize) -> Option<&'static str> {
    for (seat, dest) in [(from, to), (to, from)] {
        let Some(Some(occupant)) = l.seat(seat) else {
            continue;
        };
        /* A player of the running match keeps its launch seat: elsewhere it
         * has no wire slot (`in_launch_seat`), so a move would put it out of
         * its own match, and a leader's `match_state` would stop counting. */
        if occupant.local_of.is_none()
            && relay_match_running(l)
            && l.in_launch_seat(&occupant.player_id)
        {
            return Some("match_running");
        }
        if occupant.local_of.is_some() {
            if l.playing {
                return Some("match_running");
            }
            if is_spectator_seat(dest) {
                return Some("is_local_player");
            }
            if l.seat_reserved_for_leader(dest) {
                return Some("bad_slot");
            }
        } else if is_spectator_seat(dest)
            && !is_spectator_seat(seat)
            && l.locals_of(&occupant.player_id).next().is_some()
        {
            return Some("has_local_player");
        }
    }
    None
}

/// Seats changed: the movers' relay tickets name their old wire slots, so
/// they end (a new `relay_ticket` names the new one).
fn drop_relay_seats(state: &AppState, lobby_id: &str, players: &[String]) {
    for p in players {
        state.ws_relay.drop_player(lobby_id, p);
    }
}

/* ===== seat self-service =================================================
 * `move` above is the HOST rearranging anybody. These three let a player
 * manage its OWN seat: taking a free seat is immediate, taking an occupied
 * one needs that player's consent, so it is a request the occupant answers.
 * The server arbitrates, which also makes two simultaneous requests resolve
 * in arrival order rather than racing. Both tables count: a spectator may
 * take a free player seat or ask a player for a taken one, and the reverse,
 * with the same consent rule either way. */

/// A player moves ITSELF into a free seat.
async fn handle_seat_move(state: &AppState, player_id: &str, msg: InMsg) -> Result<(), String> {
    let hub = &state.ws_lobby;
    let Some(to) = msg.to_slot.or(msg.target_slot) else {
        send_to(
            hub,
            player_id,
            json!({ "op": "error", "code": "bad_slot", "ok": false }).to_string(),
        )
        .await;
        return Ok(());
    };
    let lid = {
        let mut g = hub.inner.lock().await;
        let Some(lid) = g.clients.get(player_id).and_then(|c| c.lobby_id.clone()) else {
            drop(g);
            send_to(
                hub,
                player_id,
                json!({ "op": "error", "code": "not_in_lobby", "ok": false }).to_string(),
            )
            .await;
            return Ok(());
        };
        let Some(lobby) = g.lobbies.get_mut(&lid) else {
            drop(g);
            send_to(
                hub,
                player_id,
                json!({ "op": "error", "code": "gone", "ok": false }).to_string(),
            )
            .await;
            return Ok(());
        };
        /* `slot`: the seat of one of MY local players, which moves instead of
         * me. Nobody else's seat, and not mine either. */
        let local_move = msg.slot.is_some();
        let from = match msg.slot {
            Some(sl) => {
                let mine = lobby
                    .seat(sl)
                    .and_then(|c| c.as_ref())
                    .is_some_and(|s| s.local_of.as_deref() == Some(player_id));
                if !mine {
                    drop(g);
                    send_to(hub, player_id, am_err("no_local_player")).await;
                    return Ok(());
                }
                Some(sl)
            }
            None => lobby.seat_of(player_id),
        };
        let Some(from) = from else {
            drop(g);
            send_to(
                hub,
                player_id,
                json!({ "op": "error", "code": "not_seated", "ok": false }).to_string(),
            )
            .await;
            return Ok(());
        };
        /* Either table, both directions -- but only onto an EMPTY seat. A
         * taken seat is seat_swap_request's business (consent), and the
         * gallery is not a way around it. */
        if lobby.seat(to).is_none() || from == to {
            drop(g);
            send_to(
                hub,
                player_id,
                json!({ "op": "error", "code": "bad_slot", "ok": false }).to_string(),
            )
            .await;
            return Ok(());
        }
        /* Occupied seats are not takeable without consent — that is what
         * seat_swap_request is for. */
        if lobby.seat(to).is_some_and(|c| c.is_some()) {
            drop(g);
            send_to(
                hub,
                player_id,
                json!({ "op": "error", "code": "slot_taken", "ok": false }).to_string(),
            )
            .await;
            return Ok(());
        }
        if let Some(code) = swap_refusal(lobby, from, to) {
            drop(g);
            send_to(hub, player_id, am_err(code)).await;
            return Ok(());
        }
        /* Take/put rather than swap: the two seats may live in different
         * tables (see `move`). */
        let moving = lobby.seat_mut(from).and_then(Option::take);
        if let Some(cell) = lobby.seat_mut(to) {
            *cell = moving;
        }
        for s in lobby.slots.iter_mut().flatten() {
            s.ready = false;
        }
        /* A local player moves inside its owner's computer: no relay seat or
         * path changes. */
        if !local_move {
            clear_lobby_ice_paths(lobby);
        }
        (lid, local_move)
    };
    let (lid, local_move) = lid;
    if !local_move {
        drop_relay_seats(state, &lid, &[player_id.to_string()]);
    }
    emit_lobby_update(hub, &lid).await;
    Ok(())
}

/// Keep a room valid after its caps changed: no more local players per owner
/// than the caps allow, and none in a player-hosted room's seat 0, which the leader
/// runs the match hub from (the leader takes it; the local player takes the
/// leader's old seat, else the first free one, else leaves). True when a seat
/// changed (Ready is cleared, as for any roster change).
fn enforce_local_caps(l: &mut Lobby, caps: &Option<Value>) -> bool {
    let mut changed = false;
    /* Each owner keeps its lowest seats up to the limit; the rest leave. */
    let limit = caps_local_players(caps);
    let mut kept: HashMap<String, usize> = HashMap::new();
    for cell in l.slots.iter_mut() {
        let Some(owner) = cell.as_ref().and_then(|s| s.local_of.clone()) else {
            continue;
        };
        let n = kept.entry(owner).or_insert(0);
        if *n >= limit {
            *cell = None;
            changed = true;
        } else {
            *n += 1;
        }
    }
    let at_zero = l
        .slots
        .first()
        .and_then(|c| c.as_ref())
        .is_some_and(|s| s.local_of.is_some());
    if !caps_server_host(caps) && at_zero {
        let local = l.slots[0].take();
        let leader = l
            .slots
            .iter()
            .position(|c| c.as_ref().is_some_and(|s| s.player_id == l.host_player_id));
        match leader {
            Some(k) => {
                l.slots[0] = l.slots[k].take();
                l.slots[k] = local;
            }
            None => {
                if let Some(k) = l.slots.iter().skip(1).position(|c| c.is_none()) {
                    l.slots[k + 1] = local;
                }
            }
        }
        changed = true;
    }
    if changed {
        for s in l.slots.iter_mut().flatten() {
            s.ready = false;
        }
    }
    changed
}

/// A member adds its local player (`local_add`): another person at its
/// computer, seated as a player of its own. Waiting room only; the room's caps
/// (`local_players`) set how many each member may have.
async fn handle_local_add(hub: &WsLobbyHub, player_id: &str, msg: InMsg) -> Result<(), String> {
    let refused: Result<String, &'static str> = 'add: {
        let mut g = hub.inner.lock().await;
        let Some(lid) = g.clients.get(player_id).and_then(|c| c.lobby_id.clone()) else {
            break 'add Err("not_in_lobby");
        };
        let country = g.clients.get(player_id).map(|c| c.country.clone()).unwrap_or_default();
        /* Its own id: random, and a form no connection's id has, so it can
         * never collide with one or be acted as. Nothing a client sends
         * names the actor; that is always the connection itself. */
        let new_id = loop {
            let id = format!("local-{}", Uuid::new_v4());
            if !g.clients.contains_key(&id) {
                break id;
            }
        };
        let Some(lobby) = g.lobbies.get_mut(&lid) else {
            break 'add Err("gone");
        };
        let Some(owner_seat) = lobby.seat_of(player_id).filter(|s| !is_spectator_seat(*s)) else {
            break 'add Err("local_not_allowed");
        };
        let limit = lobby.local_limit();
        if limit == 0 || lobby.automatch {
            break 'add Err("local_not_allowed");
        }
        if lobby.playing {
            break 'add Err("match_running");
        }
        if lobby.locals_of(player_id).count() >= limit {
            break 'add Err("local_limit");
        }
        let seat = match msg.to_slot {
            Some(t) if t >= lobby.slots.len() => break 'add Err("bad_slot"),
            Some(t) if lobby.slots[t].is_some() => break 'add Err("slot_taken"),
            Some(t) if lobby.seat_reserved_for_leader(t) => break 'add Err("bad_slot"),
            Some(t) => t,
            None => match (0..lobby.slots.len())
                .find(|i| lobby.slots[*i].is_none() && !lobby.seat_reserved_for_leader(*i))
            {
                Some(i) => i,
                None => break 'add Err("room_full"),
            },
        };
        /* Named like any display name: cleaned at the gate already, refused
         * names never get here, made unique among the room's seats. */
        let owner_name = lobby
            .seat(owner_seat)
            .and_then(|c| c.as_ref())
            .map(|s| s.display_name.clone())
            .unwrap_or_default();
        let base = msg.display_name.filter(|n| !n.is_empty()).unwrap_or_else(|| {
            sanitize_name(Some(format!("{owner_name}'s guest")))
                .filter(|n| !name_is_refused(n))
                .unwrap_or_else(|| "Guest".into())
        });
        let display_name = unique_display_name(lobby, &base, None);
        lobby.slots[seat] = Some(Slot {
            player_id: new_id,
            display_name,
            ready: false,
            bios_offer: None,
            mod_offer: None,
            memcard_offer: None,
            country,
            ice_path: None,
            ice_path_at: None,
            local_of: Some(player_id.to_string()),
        });
        for s in lobby.slots.iter_mut().flatten() {
            s.ready = false;
        }
        Ok(lid)
    };
    match refused {
        Err(code) => send_to(hub, player_id, am_err(code)).await,
        Ok(lid) => {
            emit_lobby_update(hub, &lid).await;
            broadcast_list(hub).await;
        }
    }
    Ok(())
}

/// The owner frees one of its local players' seats (`local_remove` with
/// `slot`), or all of them (without).
async fn handle_local_remove(hub: &WsLobbyHub, player_id: &str, msg: InMsg) -> Result<(), String> {
    let result: Result<String, &'static str> = 'rm: {
        let mut g = hub.inner.lock().await;
        let Some(lid) = g.clients.get(player_id).and_then(|c| c.lobby_id.clone()) else {
            break 'rm Err("not_in_lobby");
        };
        let Some(lobby) = g.lobbies.get_mut(&lid) else {
            break 'rm Err("gone");
        };
        let mut seats: Vec<usize> = lobby.locals_of(player_id).collect();
        if let Some(sl) = msg.slot {
            seats.retain(|s| *s == sl);
        }
        if seats.is_empty() {
            break 'rm Err("no_local_player");
        }
        if lobby.playing {
            break 'rm Err("match_running");
        }
        for i in seats {
            lobby.slots[i] = None;
        }
        for s in lobby.slots.iter_mut().flatten() {
            s.ready = false;
        }
        Ok(lid)
    };
    match result {
        Err(code) => send_to(hub, player_id, am_err(code)).await,
        Ok(lid) => {
            emit_lobby_update(hub, &lid).await;
            broadcast_list(hub).await;
        }
    }
    Ok(())
}

/// How long a seat-swap ask can be answered.
const SWAP_ASK_TTL: std::time::Duration = std::time::Duration::from_secs(60);

/// Ask the player sitting in `target_slot` to trade seats. Nothing moves yet.
async fn handle_seat_swap_request(
    hub: &WsLobbyHub,
    player_id: &str,
    msg: InMsg,
) -> Result<(), String> {
    let Some(target) = msg.target_slot.or(msg.to_slot) else {
        return Ok(());
    };
    let (dest, ask) = {
        let mut g = hub.inner.lock().await;
        let Some(lid) = g.clients.get(player_id).and_then(|c| c.lobby_id.clone()) else {
            return Ok(());
        };
        let Some(lobby) = g.lobbies.get_mut(&lid) else {
            return Ok(());
        };
        let Some(from) = lobby.seat_of(player_id) else {
            return Ok(());
        };
        /* Either table, both directions -- like `seat_move`, but for a TAKEN
         * seat: nothing moves until the occupant says yes, so a spectator
         * asking a player for its seat is as legitimate as a player asking
         * another player. (Whether the host may end up in the gallery is
         * the client's rule: it knows if its backend can run the match that
         * way; the launch path here already sizes the relay for it.) */
        if lobby.seat(target).is_none() || target == from {
            drop(g);
            send_to(
                hub,
                player_id,
                json!({ "op": "error", "code": "bad_slot", "ok": false }).to_string(),
            )
            .await;
            return Ok(());
        }
        let Some(occupant) = lobby.seat(target).and_then(|c| c.as_ref()) else {
            drop(g);
            send_to(
                hub,
                player_id,
                json!({ "op": "error", "code": "empty_slot", "ok": false }).to_string(),
            )
            .await;
            return Ok(());
        };
        /* A local player answers nothing; the owner moves it itself. And an
         * owner with one cannot trade itself into the gallery. */
        if occupant.local_of.is_some() {
            drop(g);
            send_to(hub, player_id, am_err("is_local_player")).await;
            return Ok(());
        }
        if let Some(code) = swap_refusal(lobby, from, target) {
            drop(g);
            send_to(hub, player_id, am_err(code)).await;
            return Ok(());
        }
        let asker_name = lobby
            .seat(from)
            .and_then(|c| c.as_ref())
            .map(|s| s.display_name.clone())
            .unwrap_or_default();
        let dest = occupant.player_id.clone();
        let now = Instant::now();
        lobby.swap_asks.retain(|_, a| a.2 > now);
        lobby.swap_asks.insert(player_id.to_string(), (from, target, now + SWAP_ASK_TTL));
        (
            dest,
            json!({
                "op": "seat_swap_ask",
                "asker_player_id": player_id,
                "asker_name": asker_name,
                "from_slot": from,
                "target_slot": target,
            })
            .to_string(),
        )
    };
    send_to(hub, &dest, ask).await;
    Ok(())
}

/// The occupant answers. On accept the server performs the swap.
async fn handle_seat_swap_answer(
    state: &AppState,
    player_id: &str,
    msg: InMsg,
) -> Result<(), String> {
    let hub = &state.ws_lobby;
    let accept = msg.accept.unwrap_or(false);
    let asker = msg.asker_player_id.unwrap_or_default();
    if asker.is_empty() {
        return Ok(());
    }
    let (lid, swapped) = {
        let mut g = hub.inner.lock().await;
        let Some(lid) = g.clients.get(player_id).and_then(|c| c.lobby_id.clone()) else {
            return Ok(());
        };
        let Some(lobby) = g.lobbies.get_mut(&lid) else {
            return Ok(());
        };
        /* Only an open ask from this asker, for the seat the answerer holds
         * now, from the seat the asker still holds. Taken either way. */
        let ask = lobby.swap_asks.remove(&asker).filter(|a| a.2 > Instant::now());
        let (Some(mine), Some(theirs)) = (lobby.seat_of(player_id), lobby.seat_of(&asker))
        else {
            /* The asker left, or seats moved under us — decline quietly. */
            drop(g);
            send_to(
                hub,
                &asker,
                json!({ "op": "seat_swap_result", "accept": false, "ok": true }).to_string(),
            )
            .await;
            return Ok(());
        };
        let asked = ask.is_some_and(|(from, target, _)| from == theirs && target == mine);
        if !accept || !asked || mine == theirs || swap_refusal(lobby, mine, theirs).is_some() {
            (lid.clone(), false)
        } else {
            /* Take/put rather than `slots.swap`: the two seats may live in
             * different tables (a spectator trading into the match). */
            let a = lobby.seat_mut(mine).and_then(Option::take);
            let b = lobby.seat_mut(theirs).and_then(Option::take);
            if let Some(cell) = lobby.seat_mut(mine) {
                *cell = b;
            }
            if let Some(cell) = lobby.seat_mut(theirs) {
                *cell = a;
            }
            for s in lobby.slots.iter_mut().flatten() {
                s.ready = false;
            }
            /* A seat change across tables changes relay slots, as it does
             * for `seat_move`; the paths are re-measured after it. */
            if is_spectator_seat(mine) != is_spectator_seat(theirs) {
                clear_lobby_ice_paths(lobby);
            }
            (lid.clone(), true)
        }
    };
    send_to(
        hub,
        &asker,
        json!({ "op": "seat_swap_result", "accept": swapped, "ok": true }).to_string(),
    )
    .await;
    if swapped {
        drop_relay_seats(state, &lid, &[player_id.to_string(), asker]);
        emit_lobby_update(hub, &lid).await;
    }
    Ok(())
}

/// Host publishes a STUN-discovered UDP endpoint for list / pre-join RTT.
async fn handle_set_host_endpoint(
    hub: &WsLobbyHub,
    player_id: &str,
    peer_ip: &str,
    msg: InMsg,
) -> Result<(), String> {
    let Some(raw) = msg.host_endpoint.filter(|s| !s.trim().is_empty()) else {
        send_to(
            hub,
            player_id,
            json!({ "op": "error", "code": "bad_host_endpoint", "ok": false }).to_string(),
        )
        .await;
        return Ok(());
    };
    let Some(endpoint) =
        parse_advertise_endpoint(&raw).filter(|e| endpoint_is_clients_own(e, peer_ip))
    else {
        send_to(
            hub,
            player_id,
            json!({ "op": "error", "code": "bad_host_endpoint", "ok": false }).to_string(),
        )
        .await;
        return Ok(());
    };
    let lid = {
        let mut g = hub.inner.lock().await;
        let Some(lid) = g.clients.get(player_id).and_then(|c| c.lobby_id.clone()) else {
            drop(g);
            send_to(
                hub,
                player_id,
                json!({ "op": "error", "code": "not_in_lobby", "ok": false }).to_string(),
            )
            .await;
            return Ok(());
        };
        let Some(lobby) = g.lobbies.get_mut(&lid) else {
            drop(g);
            send_to(
                hub,
                player_id,
                json!({ "op": "error", "code": "gone", "ok": false }).to_string(),
            )
            .await;
            return Ok(());
        };
        if lobby.host_player_id != player_id {
            drop(g);
            send_to(
                hub,
                player_id,
                json!({ "op": "error", "code": "not_host", "ok": false }).to_string(),
            )
            .await;
            return Ok(());
        }
        /* A guest's path report proved the OLD address; a new one has to be
         * proven again before the host may relay (start_use_sfu). */
        /* In ICE mode the endpoint is informational: guests prove the path
         * through ICE, not by dialing this address, so a change does not
         * invalidate their proofs. */
        if lobby.host_endpoint != endpoint && !caps_relay_via_ice(&lobby.match_caps) {
            for s in lobby.slots.iter_mut().flatten() {
                s.ice_path = None;
                s.ice_path_at = None;
            }
        }
        lobby.host_endpoint = endpoint;
        lobby.lan_endpoints = sanitize_lan_endpoints(msg.lan_endpoints);
        lid
    };
    emit_lobby_update(hub, &lid).await;
    broadcast_list(hub).await;
    send_to(
        hub,
        player_id,
        json!({ "op": "host_endpoint_ok", "ok": true }).to_string(),
    )
    .await;
    Ok(())
}

async fn handle_path_report(hub: &WsLobbyHub, player_id: &str, msg: InMsg) -> Result<(), String> {
    let Some(raw) = msg.path.as_deref() else {
        send_to(
            hub,
            player_id,
            json!({ "op": "error", "code": "bad_path_report", "ok": false }).to_string(),
        )
        .await;
        return Ok(());
    };
    let Some(kind) = normalize_ice_path(raw) else {
        send_to(
            hub,
            player_id,
            json!({ "op": "error", "code": "bad_path_report", "ok": false }).to_string(),
        )
        .await;
        return Ok(());
    };
    /* Some(lid) when the seat rows others see changed (a new path, or a
     * stale one made fresh again): the room's leader decides at Start from
     * them, so they are pushed at once rather than with the next change. */
    let mut changed: Option<String> = None;
    let err: Option<&'static str> = 'path: {
        let mut g = hub.inner.lock().await;
        let Some(lid) = g.clients.get(player_id).and_then(|c| c.lobby_id.clone()) else {
            break 'path Some("not_in_lobby");
        };
        let Some(lobby) = g.lobbies.get_mut(&lid) else {
            break 'path Some("gone");
        };
        for s in lobby.slots.iter_mut().flatten() {
            if s.player_id == player_id {
                let was_fresh = s
                    .ice_path_at
                    .is_some_and(|t| t.elapsed() < HOST_RELAY_PATH_FRESH);
                if s.ice_path.as_deref() != Some(kind) || !was_fresh {
                    changed = Some(lid.clone());
                }
                s.ice_path = Some(kind.to_string());
                s.ice_path_at = Some(Instant::now());
                debug!(
                    %player_id, path = kind,
                    ice = msg.ice.as_deref().unwrap_or(""),
                    "lobby ICE path_report"
                );
                break 'path None;
            }
        }
        Some("not_in_lobby")
    };
    if let Some(code) = err {
        send_to(
            hub,
            player_id,
            json!({ "op": "error", "code": code, "ok": false }).to_string(),
        )
        .await;
        return Ok(());
    }
    send_to(
        hub,
        player_id,
        json!({ "op": "path_report_ok", "ok": true, "path": kind }).to_string(),
    )
    .await;
    if let Some(lid) = changed {
        emit_lobby_update(hub, &lid).await;
    }
    Ok(())
}

async fn handle_set_match_caps(
    hub: &WsLobbyHub,
    player_id: &str,
    msg: InMsg,
) -> Result<(), String> {
    let mut caps = sanitize_match_caps(msg.match_caps);
    if caps.is_none() {
        send_to(
            hub,
            player_id,
            json!({ "op": "error", "code": "bad_match_caps", "ok": false }).to_string(),
        )
        .await;
        return Ok(());
    }
    /* Server hosting asked for where it is unavailable: tell the host, and
     * apply the caps as player-hosted rather than dropping the rest of them
     * (same behaviour as `start`). */
    let mut strip_note = false;
    if caps_server_host(&caps) && !hub.server_host {
        caps = strip_server_host(caps);
        strip_note = true;
    }
    let lid = {
        let mut g = hub.inner.lock().await;
        let Some(lid) = g.clients.get(player_id).and_then(|c| c.lobby_id.clone()) else {
            drop(g);
            send_to(
                hub,
                player_id,
                json!({ "op": "error", "code": "not_in_lobby", "ok": false }).to_string(),
            )
            .await;
            return Ok(());
        };
        let Some(lobby) = g.lobbies.get_mut(&lid) else {
            drop(g);
            send_to(
                hub,
                player_id,
                json!({ "op": "error", "code": "gone", "ok": false }).to_string(),
            )
            .await;
            return Ok(());
        };
        if lobby.host_player_id != player_id {
            drop(g);
            send_to(
                hub,
                player_id,
                json!({ "op": "error", "code": "not_host", "ok": false }).to_string(),
            )
            .await;
            return Ok(());
        }
        /* The caps a match on this server's relay runs with are fixed at its
         * start: who hosts it, and so who holds the authority's seat. */
        if relay_match_running(lobby) {
            drop(g);
            send_to(hub, player_id, am_err("match_running")).await;
            return Ok(());
        }
        let was = match_kind(&lobby.match_caps);
        let now = match_kind(&caps);
        let note = (was != now && now != MatchKind::Ice && was != MatchKind::Ice).then(|| {
            if now == MatchKind::Server {
                "The server will host the match.".to_string()
            } else {
                format!(
                    "{} (the room leader) will host the match from their own browser.",
                    member_name(lobby, player_id)
                )
            }
        });
        lobby.match_caps = caps.clone();
        /* Local players the new caps do not allow, or in the leader's seat. */
        enforce_local_caps(lobby, &caps);
        if !lead_movable(lobby) {
            lobby.lead_request = None;
        }
        (lid, note)
    };
    let (lid, note) = lid;
    if strip_note {
        send_to(hub, player_id, server_host_unavailable_json()).await;
    }
    emit_lobby_update(hub, &lid).await;
    if let Some(line) = note {
        chat_system(hub, &lid, &line).await;
    }
    Ok(())
}

async fn handle_set_ready(hub: &WsLobbyHub, player_id: &str, msg: InMsg) -> Result<(), String> {
    let ready = msg.ready.unwrap_or(true);
    let bios_offer = sanitize_bios_offer(msg.bios_offer);
    let mod_offer = sanitize_mod_offer(msg.mod_offer);
    let memcard_offer = sanitize_memcard_offer(msg.memcard_offer);
    enum ReadyOut {
        Err(&'static str),
        Ok(String),
        /// Nothing changed: no room update (a repeated `set_ready` used to
        /// send the whole room to every member each time).
        Same,
    }
    let outcome = {
        let mut g = hub.inner.lock().await;
        match g.clients.get(player_id).and_then(|c| c.lobby_id.clone()) {
            None => ReadyOut::Err("not_in_lobby"),
            Some(lid) => match g.lobbies.get_mut(&lid) {
                None => ReadyOut::Err("gone"),
                Some(lobby) => {
                    /* Offers from everyone, Ready from players only.
                     *
                     * A spectator runs the same simulation, so its BIOS and
                     * mod catalogue matter just as much as a player's and the
                     * host needs to see them. What it must not have is a vote
                     * on whether the match may start -- so `ready` stays where
                     * `all_ready` can see it, which is the player table. */
                    let is_player = !lobby
                        .seat_of(player_id)
                        .is_some_and(is_spectator_seat);
                    let mut changed = false;
                    for s in lobby.everyone_mut() {
                        if s.player_id == player_id {
                            if is_player && s.ready != ready {
                                s.ready = ready;
                                changed = true;
                            }
                            if bios_offer.is_some() && s.bios_offer != bios_offer {
                                s.bios_offer = bios_offer.clone();
                                changed = true;
                            }
                            if mod_offer.is_some() && s.mod_offer != mod_offer {
                                s.mod_offer = mod_offer.clone();
                                changed = true;
                            }
                            if memcard_offer.is_some() && s.memcard_offer != memcard_offer {
                                s.memcard_offer = memcard_offer.clone();
                                changed = true;
                            }
                            break;
                        }
                    }
                    /* A local player is as ready as its owner. */
                    if is_player {
                        for s in lobby.slots.iter_mut().flatten() {
                            if s.local_of.as_deref() == Some(player_id) && s.ready != ready {
                                s.ready = ready;
                                changed = true;
                            }
                        }
                    }
                    if changed { ReadyOut::Ok(lid) } else { ReadyOut::Same }
                }
            },
        }
    };
    match outcome {
        ReadyOut::Err(code) => {
            send_to(
                hub,
                player_id,
                json!({ "op": "error", "code": code, "ok": false }).to_string(),
            )
            .await;
        }
        ReadyOut::Ok(lid) => emit_lobby_update(hub, &lid).await,
        ReadyOut::Same => {}
    }
    Ok(())
}

/// `start` from a player: check they are the host, then run the shared path.
///
/// The check lives HERE and the work lives in `start_lobby`, because automatch
/// rooms are started by the server and a second copy of the transport
/// decision, the LAN-advertise heuristic and the launch broadcast is exactly
/// how the two would drift apart.
async fn handle_start(state: &AppState, player_id: &str, msg: InMsg) -> Result<(), String> {
    let hub = &state.ws_lobby;
    /* Same rule as handle_create: never `send_to` while holding the hub
     * lock -- it takes that lock itself and would deadlock the hub. */
    let lid = {
        let g = hub.inner.lock().await;
        match g.clients.get(player_id).and_then(|c| c.lobby_id.clone()) {
            None => Err("not_in_lobby"),
            Some(lid) => match g.lobbies.get(&lid) {
                None => Err("gone"),
                Some(lobby) if lobby.host_player_id != player_id => Err("not_host"),
                /* A match on this server's relay or authority is running: a
                 * restart would replace it (and respawn the authority) under
                 * its players. It ends by itself (the authority exits, or
                 * nobody is left on the relay). An ICE match the server
                 * cannot see end, so its rematch is not held up. */
                Some(lobby) if relay_match_running(lobby) => Err("match_running"),
                Some(lobby)
                    if lobby.started_at.is_some_and(|t| t.elapsed() < START_COOLDOWN) =>
                {
                    Err("too_soon")
                }
                Some(_) => Ok(lid),
            },
        }
    };
    let lid = match lid {
        Ok(lid) => lid,
        Err(code) => {
            warn!(%player_id, code, "lobby start rejected before launch");
            send_to(hub, player_id, am_err(code)).await;
            return Ok(());
        }
    };
    info!(%player_id, lobby_id = %lid, "lobby start requested by host");
    /* Server hosting asked for where it is unavailable: strip to
     * player-hosted, tell the host, and still start (same as set_match_caps). */
    let mut start_caps = msg.match_caps;
    if !hub.server_host && caps_server_host(&sanitize_match_caps(start_caps.clone())) {
        start_caps = strip_server_host(sanitize_match_caps(start_caps));
        send_to(hub, player_id, server_host_unavailable_json()).await;
    }
    let sent_caps = start_caps.clone();
    if let Err(code) = start_lobby(state, &lid, start_caps, Some(player_id), true).await {
        if code == "relay_unavailable" {
            /* Say which gate refused, so the host can act on it. The code
             * stays `relay_unavailable` (clients and automatch key on it);
             * `reason` is additive. Re-evaluated here because start_lobby
             * returns only the code; the lobby can only have moved toward
             * the same refusal in the interim. */
            let reason = {
                let g = hub.inner.lock().await;
                g.lobbies.get(&lid).and_then(|lobby| {
                    let caps = sanitize_match_caps(sent_caps.clone())
                        .or_else(|| lobby.match_caps.clone());
                    start_transport(lobby, &caps, true).err()
                })
            };
            if let Some(reason) = reason {
                send_to(
                    hub,
                    player_id,
                    json!({ "op": "error", "code": code, "ok": false, "reason": reason })
                        .to_string(),
                )
                .await;
                return Ok(());
            }
        }
        if code == "server_host_busy" || code == "game_limit" {
            /* Say why and what would fit, so the leader can choose: wait, or
             * host the match from its own client. */
            let detail = {
                let g = hub.inner.lock().await;
                g.lobbies.get(&lid).map(|lobby| {
                    let caps = sanitize_match_caps(sent_caps.clone())
                        .or_else(|| lobby.match_caps.clone());
                    let reason = lobby
                        .refused_why
                        .or_else(|| start_refusal(&g, lobby, &caps).map(|(_, r)| r));
                    (reason, capacity_json(&g), match_members(lobby))
                })
            };
            if let Some((reason, cap, members)) = detail {
                send_to(
                    hub,
                    player_id,
                    json!({ "op": "error", "code": code, "ok": false, "reason": reason,
                            "members": members, "capacity": cap })
                    .to_string(),
                )
                .await;
                return Ok(());
            }
        }
        warn!(%player_id, lobby_id = %lid, code, "lobby start failed");
        send_to(hub, player_id, am_err(code)).await;
    }
    Ok(())
}

/// Launch a lobby on the host relay, or on ICE when `allow_ice` and the
/// host relay is not available (`start_transport`).
///
/// `initiator` is the host that pressed Play, or None when the server is the
/// host. Errors are RETURNED rather than sent: a server-started match has no
/// player to address a `not_host` to, and the caller knows who (if anyone) is
/// waiting on an answer.
async fn start_lobby(
    state: &AppState,
    lid: &str,
    raw_caps: Option<Value>,
    initiator: Option<&str>,
    allow_ice: bool,
) -> Result<(), &'static str> {
    enum StartOut {
        Err(&'static str),
        Ok {
            msg: String,
            members: Vec<String>,
            game_name: String,
            /// The launch object, when a headless host must be spawned for it.
            spawn: Option<Value>,
        },
    }
    let hub = &state.ws_lobby;
    let fresh_caps = sanitize_match_caps(raw_caps);
    let lid = lid.to_string();

    // Phase 1: validate + allocate session_id (hold lobby lock briefly).
    let mut seats_fixed = false;
    let prepared = 'prep: {
        let mut g = hub.inner.lock().await;
        /* New caps with the start: local players they do not allow leave
         * before the room is counted (the launch shows the seats as they are). */
        if let Some(caps) = &fresh_caps {
            if let Some(l) = g.lobbies.get_mut(&lid) {
                seats_fixed = enforce_local_caps(l, &Some(caps.clone()));
            }
        }
        let Some(lobby) = g.lobbies.get(&lid) else {
            break 'prep Err("gone");
        };
        let n = player_count(lobby);
        let caps_for_relay = fresh_caps.as_ref().or(lobby.match_caps.as_ref()).cloned();
        /* A match needs two computers; people at one are Practice. A room this
         * server hosts is the exception: its authority is the second peer, so
         * one computer can play the CPU while the room stays open for others
         * (they wait in a free seat for the next match, `handle_join`). */
        let solo_ok = caps_server_host(&caps_for_relay) && hub.server_host;
        if lobby.computer_count() < if solo_ok { 1 } else { 2 } {
            break 'prep Err("need_players");
        }
        /* Defence in depth: the entry points already refuse or strip it. */
        if caps_server_host(&caps_for_relay) && !hub.server_host {
            break 'prep Err("server_host_unavailable");
        }
        /* A custom ROM room starts once its leader's upload is here: the
         * server-hosted authority runs it, and members fetch it from here. */
        if let Some(sha) = caps_rom_sha(&caps_for_relay) {
            if sha != lobby.disc_fp {
                break 'prep Err("rom_mismatch");
            }
            if !state.rom_cache.enabled() {
                break 'prep Err("rom_off");
            }
            if !state.rom_cache.room_ready(&lobby.lobby_id, &sha) {
                break 'prep Err("rom_not_uploaded");
            }
        }
        /* The server relays nothing. A match runs through the host's own hub
         * when it can, else peer-to-peer ICE (`start_transport`). */
        let (transport, path_why) = match start_transport(lobby, &caps_for_relay, allow_ice) {
            Ok(v) => v,
            Err(why) => {
                info!(lobby_id = %lid, seated = n, reason = why, "lobby start refused");
                break 'prep Err("relay_unavailable");
            }
        };
        let seats = lobby
            .slots
            .iter()
            .flatten()
            .map(|s| format!("{}={}", s.display_name, s.player_id))
            .collect::<Vec<_>>()
            .join(",");
        info!(
            lobby_id = %lid,
            seated = n,
            spectators = lobby.spectator_count(),
            reason = path_why,
            transport = ?transport,
            initiator = initiator.unwrap_or("server"),
            host = %lobby.host_player_id,
            host_endpoint = %lobby.host_endpoint,
            guest_endpoint = %lobby.guest_endpoint,
            seats = %seats,
            "lobby start transport decision"
        );
        /* The host may watch from the gallery and still run the match. It
         * keeps session slot 0 -- the seat every host-only path (save states,
         * card sync, the start) keys on -- with its pad muted, and the player
         * seats shift up one session slot behind it. Only a player can be in
         * the gallery and still run the match, so a server-started room never
         * spectates. */
        let host_spectates = initiator
            .and_then(|p| lobby.seat_of(p))
            .is_some_and(is_spectator_seat);
        /* The running-match budget, checked and reserved under one lock so
         * two rooms pressing Play together cannot both take the last place.
         * Released below if the launch fails after all. */
        if let Some((code, why)) = start_refusal(&g, lobby, &caps_for_relay) {
            info!(lobby_id = %lid, code, why, kind = start_kind(&caps_for_relay).as_str(),
                  members = match_members(lobby), "lobby start refused: capacity");
            if let Some(l) = g.lobbies.get_mut(&lid) {
                l.refused_why = Some(why);
            }
            break 'prep Err(code);
        }
        if let Some(l) = g.lobbies.get_mut(&lid) {
            l.playing = true;
            l.match_players.clear();
            l.started_at = Some(Instant::now());
            l.run_kind = Some(start_kind(&caps_for_relay));
            l.direct_run = caps_direct(&caps_for_relay);
            l.refused_why = None;
            l.lead_request = None;
        }
        /* Fresh session_id per match so a rematch's UDP HELLO/BYE cannot be
         * confused with packets from the previous delay-sync session. */
        let sid = g.next_session;
        g.next_session = g.next_session.saturating_add(1);
        Ok((sid, n, host_spectates, transport))
    };

    let (sid, n, host_spectates, transport) = match prepared {
        Ok(v) => v,
        Err(code) => {
            if seats_fixed {
                emit_lobby_update(hub, &lid).await;
            }
            return Err(code);
        }
    };
    /* A new match: the previous one's relay tickets and connections end. */
    state.ws_relay.retire_sessions(&lid, sid);

    // Phase 3: commit lobby state + build launch payload.
    let outcome = 'out: {
        let mut g = hub.inner.lock().await;
        /* Snapshot the accounts BEFORE the mutable borrow below: the seat rows
         * are serialised while `lobby` is held mutably, and the ids live on
         * the hub's client map. One pass, no borrow argument. */
        let acct_map: HashMap<String, String> = g
            .clients
            .values()
            .filter_map(|c| {
                c.account.as_ref().map(|a| (c.player_id.clone(), a.id.to_string()))
            })
            .collect();
        let Some(lobby) = g.lobbies.get_mut(&lid) else {
            break 'out StartOut::Err("gone");
        };
        if let Some(caps) = fresh_caps {
            lobby.match_caps = Some(caps);
        }
        lobby.session_id = sid;
        lobby.started = true;
        lobby.match_players = lobby
            .slots
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.as_ref().map(|s| (s.player_id.clone(), i)))
            .collect();
        /* Join in progress needs the host relay: ICE carries exactly one peer
         * pair, so a late joiner could never connect to a match that runs on
         * it. Such a room is not joinable in progress (in_match false, no
         * launch to hand out) and the launch below does not advertise it. */
        let late_joinable = lobby.late_join && transport == StartTransport::Host;
        lobby.in_match = late_joinable;
        if !late_joinable {
            lobby.last_launch = None;
        }
        /* Match start clears ready so a return-to-lobby rematch must re-confirm. */
        for s in lobby.slots.iter_mut().flatten() {
            s.ready = false;
        }
        let n = player_count(lobby);
        let mut slots = Vec::new();
        for (i, s) in lobby.slots.iter().enumerate() {
            if let Some(slot) = s {
                slots.push(slot_json(i, slot, acct_map.get(&slot.player_id)
                                                  .map(String::as_str).unwrap_or("")));
            }
        }
        let mut spectators = Vec::new();
        for (i, s) in lobby.spectators.iter().enumerate() {
            if let Some(slot) = s {
                spectators.push(slot_json(spectator_seat(i), slot,
                                          acct_map.get(&slot.player_id)
                                              .map(String::as_str).unwrap_or("")));
            }
        }
        /* The gallery launches with the match. It runs the same simulation
         * from the same start, so it has to be told to start at the same
         * moment and with the same caps -- it simply never contributes a row.
         * player_count stays the PLAYER count: it is what sizes the peers'
         * rollback slot_count, and a spectator counted there would be a seat
         * every player waits on forever. */
        let members = lobby.member_ids();
        let (host_endpoint, _, guest_endpoint) = lobby.shown_endpoints();
        let mut launch = json!({
            "op": "launch",
            "ok": true,
            "lobby_id": lobby.lobby_id,
            "session_id": lobby.session_id,
            "host_endpoint": host_endpoint,
            "guest_endpoint": guest_endpoint,
            "player_count": n,
            "computer_count": lobby.computer_count(),
            "max_slots": lobby.max_slots,
            "slots": slots,
            "spectators": spectators,
            "spectator_count": spectators.len(),
            "spectator_slot_base": SPECTATOR_SLOT_BASE,
            /* Where the gallery starts in the RELAY's slot space, which is a
             * different namespace from the lobby seat index above. A spectator
             * sends as spectator_relay_base + its gallery index; every player
             * seat is below it. */
            "spectator_relay_base": lobby.max_slots + usize::from(host_spectates),
            /* The host is in the gallery but runs the match from session
             * slot 0 with its pad muted; players sit at lobby seat + 1. Every
             * peer derives its session slot from this, so it is said once. */
            "host_spectates": host_spectates,
            /* "host": the host relays and every other seat dials
             * host_endpoint. "ice": the two players connect peer-to-peer with
             * ICE (STUN, then TURN), signalled over this socket. */
            "transport": match transport {
                StartTransport::Host => "host",
                StartTransport::Ice => "ice",
            },
        });
        if transport == StartTransport::Host {
            /* Which lobby seat runs the relay hub. In a hosted room that is
             * the host's seat; in an automatch room nobody is host, so this
             * is how a client learns whether IT binds the port. */
            launch["relay_host_slot"] = json!(lobby
                .slots
                .iter()
                .position(|s| s.as_ref().is_some_and(|x| x.player_id == lobby.relay_host())));
        }
        if let Some(caps) = &lobby.match_caps {
            launch["match_caps"] = caps.clone();
        }
        let server_hosted = lobby.server_hosted();
        if server_hosted {
            /* Clients map their lobby seat to wire slot seat + 1 themselves;
             * `slots` above stays the list of lobby seats. */
            launch["server_host"] = json!(true);
        }
        if caps_relay_via_ice(&lobby.match_caps) {
            launch["relay_via"] = json!("ice");
        }
        if late_joinable {
            /* Join in progress: the lobby seats nobody held at launch. The
             * match gives each of them a session slot (CPU until someone
             * joins), so every peer builds the same slot plan from this. */
            let open: Vec<usize> = (0..lobby.max_slots)
                .filter(|i| lobby.slots.get(*i).map_or(true, |s| s.is_none()))
                .collect();
            launch["late_join"] = json!(true);
            launch["open_slots"] = json!(open);
            lobby.last_launch = Some(launch.clone());
        }
        StartOut::Ok {
            msg: launch.to_string(),
            members,
            game_name: lobby.game_name.clone(),
            spawn: server_hosted.then(|| launch.clone()),
        }
    };
    match outcome {
        StartOut::Err(code) => return Err(code),
        StartOut::Ok {
            msg,
            members,
            game_name,
            spawn,
        } => {
            match spawn {
                Some(launch) => {
                    /* Before the launch goes out: a room whose authority
                     * cannot start must not tell its players the match did. */
                    if let Err(why) = spawn_host_child(state, &lid, sid, &launch).await {
                        warn!(lobby_id = %lid, %why, "server host failed to start");
                        let mut g = hub.inner.lock().await;
                        if let Some(l) = g.lobbies.get_mut(&lid) {
                            l.started = false;
                            l.in_match = false;
                            l.playing = false;
                            l.last_launch = None;
                        }
                        return Err("server_host_failed");
                    }
                }
                /* A re-start that is no longer server-hosted must not leave
                 * the previous match's authority running. */
                None => stop_host_child(hub, &lid).await,
            }
            /* `members` is everyone who gets the launch; the metric wants
             * players. They stopped being the same number when the gallery
             * started launching with the match. */
            info!(lobby_id = %lid, recipients = ?members, "lobby launch sent");
            for m in members {
                send_to(hub, &m, msg.clone()).await;
            }
            metrics::ws_lobby_started(&game_name, n);
        }
    }
    Ok(())
}


/// A match carried by this server's relay (server- or leader-hosted) is
/// running in this room. It ends by itself: its authority exits, the leader
/// says so (`match_state`), or nobody is left on its relay
/// (`release_idle_relay_matches`). An ICE match is never "running" here: the
/// server cannot see it end, and a desktop host's rematch must not wait on it.
fn relay_match_running(l: &Lobby) -> bool {
    l.playing && matches!(l.run_kind, Some(MatchKind::Relay | MatchKind::Server))
}

/* ===================== room leader ===================== */

/// The lead may pass between members: the room's match runs on this server's
/// relay or authority, so no member's own address or hub is the room's. (A
/// native room carried by its host's own hub keeps the old rule: the host
/// leaving closes it, and nobody else can take it over.)
fn lead_movable(l: &Lobby) -> bool {
    !l.automatch && match_kind(&l.match_caps) != MatchKind::Ice
}

/// Whether the lead may change hands right now: never during a match its
/// leader's own client runs (player-hosted), where the leader IS the match.
fn lead_change_allowed(l: &Lobby) -> Result<(), &'static str> {
    if !lead_movable(l) {
        return Err("lead_not_movable");
    }
    if l.playing && match_kind(&l.match_caps) != MatchKind::Server {
        return Err("in_match");
    }
    Ok(())
}

fn member_name(l: &Lobby, player_id: &str) -> String {
    l.everyone()
        .find(|s| s.player_id == player_id)
        .map(|s| s.display_name.clone())
        .unwrap_or_default()
}

/// A player did something themselves (pressed, typed, chose): the leader's
/// idle time in the room list counts from here. Automatic traffic (lists,
/// pings, caps a client re-sends on its own, relay tickets) does not count.
fn touches_active(op: &str) -> bool {
    matches!(
        op,
        "active"
            | "create"
            | "join"
            | "set_ready"
            | "chat"
            | "start"
            | "kick"
            | "move"
            | "seat_move"
            | "local_add"
            | "local_remove"
            | "seat_swap_request"
            | "seat_swap_answer"
            | "transfer_host"
            | "lead_request"
            | "lead_answer"
    )
}

async fn touch_active(hub: &WsLobbyHub, player_id: &str) {
    let mut g = hub.inner.lock().await;
    if let Some(c) = g.clients.get_mut(player_id) {
        c.last_active = Instant::now();
    }
}

fn lead_error(code: &str) -> String {
    json!({ "op": "error", "code": code, "ok": false }).to_string()
}

/// Hand the room to `to`. The caller has checked `lead_change_allowed`.
///
/// A player-hosted room's leader runs the match hub at session slot 0, so the
/// new leader moves into seat 0 (swapping with whoever sits there, or into it
/// when the old leader just left it). Clients keep each player's position
/// across the swap (the room's caps are the leader's to fix).
fn pass_lead(l: &mut Lobby, to: &str) {
    if !l.server_hosted() {
        if let Some(from) = l.seat_of(to).filter(|s| *s > 0 && *s < l.slots.len()) {
            l.slots.swap(0, from);
            clear_lobby_ice_paths(l);
        }
    }
    l.host_player_id = to.to_string();
    l.lead_request = None;
    l.lead_declined.clear();
}

/// What a removal keeps out of the room: the connection, the account when
/// signed in, and the address (a reload is a new connection id).
fn kick_keys(account: Option<&str>, player_id: &str, peer_ip: &str) -> Vec<String> {
    let mut keys = vec![format!("p:{player_id}")];
    if let Some(a) = account.filter(|a| !a.is_empty()) {
        keys.push(format!("a:{a}"));
    }
    if !peer_ip.is_empty() {
        keys.push(format!("ip:{}", ip_key(peer_ip)));
    }
    keys
}

/// Only a player (not the gallery) may lead: the leader may have to host.
fn may_lead(l: &Lobby, player_id: &str) -> bool {
    l.seat_of(player_id)
        .is_some_and(|s| s < l.slots.len() && !l.is_local_seat(s))
        && !l.waits_out(player_id)
}

/// The leader hands the room to another member (`to_player_id`).
async fn handle_transfer_host(hub: &WsLobbyHub, player_id: &str, msg: InMsg) -> Result<(), String> {
    let to = msg.to_player_id.unwrap_or_default();
    let done = {
        let mut g = hub.inner.lock().await;
        let Some(lid) = g.clients.get(player_id).and_then(|c| c.lobby_id.clone()) else {
            return Ok(());
        };
        let Some(l) = g.lobbies.get_mut(&lid) else {
            return Ok(());
        };
        let check = if l.host_player_id != player_id {
            Err("not_host")
        } else if l.seat_of(&to).is_some_and(|seat| l.is_local_seat(seat)) {
            Err("is_local_player")
        } else if to == player_id || !may_lead(l, &to) {
            Err("bad_player")
        } else {
            lead_change_allowed(l)
        };
        match check {
            Err(code) => Err(code),
            Ok(()) => {
                let (from_name, to_name) = (member_name(l, player_id), member_name(l, &to));
                pass_lead(l, &to);
                info!(lobby_id = %lid, from = %player_id, to = %to, "room lead handed over");
                Ok((lid, format!("{from_name} made {to_name} the room leader.")))
            }
        }
    };
    match done {
        Err(code) => send_to(hub, player_id, lead_error(code)).await,
        Ok((lid, line)) => {
            emit_lobby_update(hub, &lid).await;
            broadcast_list(hub).await;
            chat_system(hub, &lid, &line).await;
        }
    }
    Ok(())
}

/// A member asks to lead the room. The leader answers (`lead_answer`) within
/// `LEAD_ANSWER`; no answer passes the lead to the asker (`lobby_tick`).
async fn handle_lead_request(hub: &WsLobbyHub, player_id: &str) -> Result<(), String> {
    let done = {
        let mut g = hub.inner.lock().await;
        let Some(lid) = g.clients.get(player_id).and_then(|c| c.lobby_id.clone()) else {
            return Ok(());
        };
        let leader_here = g
            .lobbies
            .get(&lid)
            .is_some_and(|l| g.clients.get(&l.host_player_id).and_then(|c| c.lobby_id.as_ref()) == Some(&lid));
        let Some(l) = g.lobbies.get_mut(&lid) else {
            return Ok(());
        };
        let now = Instant::now();
        let check = if l.host_player_id == player_id {
            Err("already_leader")
        } else if l.seat_of(player_id).is_none() {
            Err("not_in_lobby")
        } else if !may_lead(l, player_id) {
            Err("spectator")
        } else if l.lead_request.as_ref().is_some_and(|r| r.deadline > now) {
            Err("lead_pending")
        } else if l.lead_declined.get(player_id).is_some_and(|t| *t > now) {
            Err("lead_retry_later")
        } else if l.playing && leader_here {
            /* The leader's page hides the request during a match, so an ask
             * then could never be declined and would pass by itself. */
            Err("in_match")
        } else {
            lead_change_allowed(l)
        };
        match check {
            Err(code) => Err(code),
            Ok(()) => {
                let name = member_name(l, player_id);
                let leader = member_name(l, &l.host_player_id);
                if !leader_here {
                    /* Nobody to ask (a leader without a connection): take it. */
                    pass_lead(l, player_id);
                    Ok((lid, format!("{name} now leads the room."), true))
                } else {
                    l.lead_request = Some(LeadRequest {
                        player_id: player_id.to_string(),
                        name: name.clone(),
                        deadline: now + LEAD_ANSWER,
                    });
                    info!(lobby_id = %lid, asker = %player_id, "room lead requested");
                    Ok((
                        lid,
                        format!(
                            "{name} asks to lead the room. {leader} has {} seconds to answer; \
                             with no answer the lead passes to {name}.",
                            LEAD_ANSWER.as_secs()
                        ),
                        false,
                    ))
                }
            }
        }
    };
    match done {
        Err(code) => send_to(hub, player_id, lead_error(code)).await,
        Ok((lid, line, moved)) => {
            emit_lobby_update(hub, &lid).await;
            if moved {
                broadcast_list(hub).await;
            }
            chat_system(hub, &lid, &line).await;
        }
    }
    Ok(())
}

/// The leader answers a pending `lead_request`: `accept` hands the room over,
/// otherwise the asker waits `LEAD_RETRY` before asking again.
async fn handle_lead_answer(hub: &WsLobbyHub, player_id: &str, msg: InMsg) -> Result<(), String> {
    let accept = msg.accept.unwrap_or(false);
    let done = {
        let mut g = hub.inner.lock().await;
        let Some(lid) = g.clients.get(player_id).and_then(|c| c.lobby_id.clone()) else {
            return Ok(());
        };
        let Some(l) = g.lobbies.get_mut(&lid) else {
            return Ok(());
        };
        if l.host_player_id != player_id {
            Err("not_host")
        } else if let Some(req) = l.lead_request.take() {
            let leader = member_name(l, player_id);
            if accept && may_lead(l, &req.player_id) && lead_change_allowed(l).is_ok() {
                pass_lead(l, &req.player_id);
                Ok((lid, format!("{leader} handed the lead to {}.", req.name), true))
            } else {
                l.lead_declined.insert(req.player_id.clone(), Instant::now() + LEAD_RETRY);
                Ok((lid, format!("{leader} keeps the lead."), false))
            }
        } else {
            return Ok(());
        }
    };
    match done {
        Err(code) => send_to(hub, player_id, lead_error(code)).await,
        Ok((lid, line, moved)) => {
            emit_lobby_update(hub, &lid).await;
            if moved {
                broadcast_list(hub).await;
            }
            chat_system(hub, &lid, &line).await;
        }
    }
    Ok(())
}

/// Lead requests the leader let run out: the asker leads now.
async fn expire_lead_requests(hub: &WsLobbyHub) {
    let now = Instant::now();
    let (moved, dropped): (Vec<(String, String)>, Vec<String>) = {
        let mut g = hub.inner.lock().await;
        let mut out = Vec::new();
        let mut dropped = Vec::new();
        for l in g.lobbies.values_mut() {
            let Some(req) = l.lead_request.clone() else { continue };
            if req.deadline > now {
                continue;
            }
            l.lead_request = None;
            /* A match started while the ask waited: never pass the lead
             * unanswered mid-match (the leader could not see the ask). */
            if l.playing || !may_lead(l, &req.player_id) || lead_change_allowed(l).is_err() {
                dropped.push(l.lobby_id.clone());
                continue;
            }
            let leader = member_name(l, &l.host_player_id);
            pass_lead(l, &req.player_id);
            info!(lobby_id = %l.lobby_id, to = %req.player_id, "room lead passed: no answer");
            out.push((
                l.lobby_id.clone(),
                format!("{leader} did not answer: {} now leads the room.", req.name),
            ));
        }
        (out, dropped)
    };
    for lid in &dropped {
        emit_lobby_update(hub, lid).await;
    }
    for (lid, line) in &moved {
        emit_lobby_update(hub, lid).await;
        chat_system(hub, lid, line).await;
    }
    if !moved.is_empty() {
        broadcast_list(hub).await;
    }
}

/// Once a second: sample what runs (CPU, memory, relay members) for the
/// match budget, and settle lead requests nobody answered.
pub async fn lobby_tick(state: &AppState, sampler: &mut capacity::Sampler) {
    let relay = state.ws_relay.members_by_lobby();
    let hub = &state.ws_lobby;
    let cores = hub.inner.lock().await.cap.cores;
    /* Two small /proc reads: cheap enough to do inline. */
    let measured = sampler.sample(cores);
    let released = {
        let mut g = hub.inner.lock().await;
        g.relay_members = relay;
        g.measured = measured;
        promote_direct_on_relay(&mut g);
        release_idle_relay_matches(&mut g, Instant::now())
    };
    for (lid, server_hosted) in &released {
        if *server_hosted {
            stop_host_child(hub, lid).await;
        }
        emit_lobby_update(hub, lid).await;
    }
    expire_lead_requests(hub).await;
    /* Custom ROMs no room names any more age out of the cache. */
    if state.rom_cache.enabled() {
        let in_use: std::collections::HashSet<(String, String)> = hub
            .inner
            .lock()
            .await
            .lobbies
            .values()
            .filter_map(|l| room_rom_sha(l).map(|sha| (l.lobby_id.clone(), sha)))
            .collect();
        let cache = state.rom_cache.clone();
        let _ = tokio::task::spawn_blocking(move || cache.sweep(&in_use)).await;
    }
    /* The room list, once a second, to everybody. */
    push_lists(hub).await;
}

/// A direct room (admitted at cost 0) whose relay gets a connection is a relay
/// match from then on: `run_kind` becomes `Relay`, so it keeps costing the
/// relay (and is released by `release_idle_relay_matches` once the relay is
/// idle) even after the connection goes away. `capacity_usage` already charges
/// it as Relay in the meantime. Never promoted back.
fn promote_direct_on_relay(g: &mut HubInner) {
    for l in g.lobbies.values_mut() {
        if l.playing
            && l.direct_run
            && l.run_kind == Some(MatchKind::Ice)
            && g.relay_members.get(&l.lobby_id).copied().unwrap_or(0) > 0
        {
            info!(lobby_id = %l.lobby_id, "direct room reached the relay: counted as a relay match");
            l.run_kind = Some(MatchKind::Relay);
        }
    }
}

/// Matches carried by this server's relay (server- or leader-hosted) that
/// nobody has been connected to for `RELAY_IDLE_RELEASE` are over: they stop
/// counting as `playing` (and holding the match budget), and a server-hosted
/// one's authority is to be stopped. Returns (lobby, server-hosted) for each.
///
/// A room's leader only says a match ended in a late-join room, and the web
/// page never says it, so without this a room could hold its place with
/// nobody playing for as long as its creator kept the page open.
fn release_idle_relay_matches(g: &mut HubInner, now: Instant) -> Vec<(String, bool)> {
    let mut released = Vec::new();
    for l in g.lobbies.values_mut() {
        let relay = g.relay_members.get(&l.lobby_id).copied().unwrap_or(0);
        let child = g.host_children.get(&l.lobby_id).is_some_and(|c| !c.task.is_finished());
        /* The relay's members include a server-hosted room's authority. */
        let humans = relay.saturating_sub(usize::from(child));
        let relay_carried = matches!(l.run_kind, Some(MatchKind::Relay | MatchKind::Server));
        if !(l.playing && relay_carried) || humans > 0 {
            l.relay_idle_since = None;
            continue;
        }
        let since = *l.relay_idle_since.get_or_insert(now);
        if now.saturating_duration_since(since) >= RELAY_IDLE_RELEASE {
            info!(lobby_id = %l.lobby_id, "match released: nobody on its relay");
            l.playing = false;
            l.in_match = false;
            l.relay_idle_since = None;
            released.push((l.lobby_id.clone(), l.run_kind == Some(MatchKind::Server)));
        }
    }
    released
}

/* ===================== automatch ===================== */

use crate::automatch::{self, MatchKey, Pending, Ticket};

fn am_err(code: &str) -> String {
    json!({ "op": "error", "code": code, "ok": false }).to_string()
}

/// Turn a client's ticket request into match keys, or say which gate refused.
///
/// Every gate here is one `join` would apply later. Refusing at queue time is
/// the whole point: a pair that fails at seating has already spent both
/// players' accept-gate attention.
fn build_keys(
    rulesets: &automatch::Rulesets,
    titles: &[InTitle],
) -> Result<Vec<MatchKey>, &'static str> {
    let mut keys = Vec::new();
    let mut first_err: Option<&'static str> = None;
    for t in titles {
        let game_name = t.game_name.trim();
        if game_name.is_empty() {
            first_err.get_or_insert("unknown_ruleset");
            continue;
        }
        let Some(rs) = rulesets.resolve(game_name, t.ruleset_id.trim()) else {
            first_err.get_or_insert("unknown_ruleset");
            continue;
        };
        /* A wildcard fingerprint is fine for a human picking a room out of a
         * list; in a queue it silently pairs a Track-01-only dump against a
         * full multi-track cue, which is the case the fingerprint exists to
         * catch. */
        let disc_fp = normalize_disc_fp(Some(t.disc_fp.clone()));
        if disc_fp.is_empty() {
            first_err.get_or_insert("need_disc_fp");
            continue;
        }
        let game_version = normalize_game_version(Some(t.game_version.clone()));
        if !rs.game_version.is_empty() && rs.game_version != game_version {
            first_err.get_or_insert("version_not_pooled");
            continue;
        }
        if t.max_slots.unwrap_or(2) != 2 {
            first_err.get_or_insert("slots_not_pooled");
            continue;
        }
        let key = MatchKey {
            game_name: game_name.to_string(),
            game_version,
            disc_fp,
            ruleset_id: rs.id.clone(),
            max_slots: rs.max_slots,
        };
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    if keys.is_empty() {
        return Err(first_err.unwrap_or("unknown_ruleset"));
    }
    Ok(keys)
}

/// A player reporting somebody's chat line.
///
/// The client names a MESSAGE; the server writes down what it relayed under
/// that id, from its own ring. Nothing the reporter sends becomes the evidence
/// — they choose a category and may add a sentence, and that is all. A report
/// carrying its own copy of the text would let anyone manufacture a message
/// and have somebody sanctioned for it.
///
/// Both ends need an account. The reporter's, because an anonymous report is
/// unanswerable and unratelimitable; the accused's, because a sanction has to
/// attach to something a reconnect does not erase. A line from a signed-out
/// guest is refused with `cannot_report` rather than stored against nobody.
async fn handle_chat_report(
    state: &AppState,
    player_id: &str,
    msg: InMsg,
) -> Result<(), String> {
    let hub = &state.ws_lobby;
    /* `mids` is the current shape; `mid` is what an older client sends. */
    let mut ids: Vec<String> = msg.mids.clone().unwrap_or_default();
    if ids.is_empty() {
        if let Some(one) = msg.mid.clone() {
            ids.push(one);
        }
    }
    ids.retain(|s| !s.is_empty());
    ids.truncate(16);
    if ids.is_empty() {
        send_to(hub, player_id, am_err("bad_report")).await;
        return Ok(());
    }
    let mid = ids[0].clone();

    let (reporter, found, others) = {
        let g = hub.inner.lock().await;
        let reporter = g
            .clients
            .get(player_id)
            .and_then(|c| c.account.as_ref())
            .map(|a| a.id.to_string());
        /* Resolve every id. Ones that have scrolled away are simply absent
         * from the transcript rather than failing the report: a reporter who
         * selected six lines and waited too long for one of them should still
         * get the other five on the record. */
        let others: Vec<(String, String)> = ids
            .iter()
            .filter_map(|m| g.chat_with_context(m).map(|(l, _)| (l.from_name, l.text)))
            .collect();
        (reporter, g.chat_with_context(&mid), others)
    };

    let Some(reporter_id) = reporter else {
        send_to(hub, player_id, am_err("need_account")).await;
        return Ok(());
    };
    /* Gone from the ring, or never in it. Says so plainly rather than
     * pretending to file: somebody who reported a line and was told nothing
     * has no way to know it did not happen. */
    let Some((line, context)) = found else {
        send_to(hub, player_id, am_err("message_expired")).await;
        return Ok(());
    };
    if line.from_account.is_empty() {
        send_to(hub, player_id, am_err("cannot_report")).await;
        return Ok(());
    }
    if line.from_account == reporter_id {
        /* Reporting yourself is not meaningful and is an easy way to put rows
         * in the queue. Refused quietly. */
        send_to(hub, player_id, am_err("cannot_report")).await;
        return Ok(());
    }

    let transcript = others
        .iter()
        .map(|(who, what)| format!("{who}: {what}"))
        .collect::<Vec<_>>()
        .join("\n");

    let report = moderation::ChatReport {
        reporter_id: reporter_id.clone(),
        accused_id: line.from_account.clone(),
        message_id: line.id.clone(),
        message_text: line.text.clone(),
        accused_name: line.from_name.clone(),
        context,
        transcript,
        message_count: others.len() as i64,
        /* Location fields prefer the SERVER's own knowledge and fall back to
         * what the client said. The client's copy matters because a LAN or
         * direct session has no server-side record at all -- but where the
         * server does know, its answer is the one that cannot be edited. */
        scope: if line.scope.is_empty() {
            msg.scope.clone().unwrap_or_default()
        } else {
            line.scope.clone()
        },
        lobby_id: if line.lobby_id.is_empty() {
            msg.lobby.clone().unwrap_or_default()
        } else {
            line.lobby_id.clone()
        },
        game_name: if line.game_name.is_empty() {
            msg.game.clone().unwrap_or_default()
        } else {
            line.game_name.clone()
        },
        game_version: msg.game_version.clone().unwrap_or_default(),
        platform: msg.platform.clone().unwrap_or_default(),
        server: msg.server.clone().unwrap_or_default(),
        reason: msg.reason.clone().unwrap_or_default(),
        note: msg.note.clone().unwrap_or_default(),
    };

    let code = match moderation::record(
        &state.pool,
        &state.config.chat_report_dump_dir,
        &report,
    )
    .await
    {
        /* A duplicate answers OK on purpose. The reporter did what they meant
         * to; that a row already existed is the server's business, not a
         * failure to hand back to somebody who just reported abuse. */
        moderation::Submitted::Ok | moderation::Submitted::Duplicate => None,
        moderation::Submitted::RateLimited => Some("rate_limited"),
        moderation::Submitted::Failed => Some("report_failed"),
    };
    match code {
        Some(c) => send_to(hub, player_id, am_err(c)).await,
        None => {
            send_to(
                hub,
                player_id,
                json!({ "op": "chat_report_ok", "ok": true, "mid": mid }).to_string(),
            )
            .await
        }
    }
    Ok(())
}

/// One peer reporting that the two simulations diverged.
///
/// Stored, never judged. A fork means two peers disagreed at a tick -- version
/// skew produces it, and so does a genuine emulation bug, from two entirely
/// honest players. Which side moved is not answerable from one disagreement at
/// all; it needs many matches against many DIFFERENT opponents, which is the
/// one thing this server can do that neither client can. So both digests are
/// stored, both peers report independently, and nothing here decides anything.
/// See `migrations/005_desync_reports.sql` and AUTOMATCH.md §15.
///
/// Requires a signed-in account for the same reason automatch does: a signal a
/// reconnect erases is not a signal. A report from an anonymous connection is
/// dropped silently -- it is a diagnostic, and refusing it loudly would give a
/// client something to handle on a path that runs while a match is falling
/// apart.
async fn handle_desync_report(
    state: &AppState,
    player_id: &str,
    msg: InMsg,
) -> Result<(), String> {
    let hub = &state.ws_lobby;
    let (account, game_name) = {
        let mut g = hub.inner.lock().await;
        let Some(c) = g.clients.get_mut(player_id) else {
            return Ok(());
        };
        /* Dropped silently past the cap, like an anonymous report: each one
         * is a database row and a log line. */
        if !c.buckets.desync.allow(Instant::now()) {
            debug!(%player_id, "desync report dropped: rate cap");
            return Ok(());
        }
        (
            c.account.as_ref().map(|a| a.id.to_string()),
            c.game_name.clone(),
        )
    };
    let Some(account_id) = account else {
        return Ok(());
    };
    /* The log line below prints these: the same bounds the row gets. */
    let short = |s: &Option<String>, n: usize| -> String {
        s.as_deref().unwrap_or_default().chars().take(n).collect()
    };

    let report = automatch::DesyncReport {
        lobby_id: short(&msg.lobby_id, 64),
        game_name,
        game_version: short(&msg.game_version, 64),
        disc_fp: short(&msg.disc_fp, 64),
        tick: msg.tick.unwrap_or(0),
        partition: short(&msg.partition, 32),
        digest_mine: short(&msg.mine, 16),
        digest_theirs: short(&msg.theirs, 16),
        role: short(&msg.role, 8),
        mod_exempt: short(&msg.mod_exempt_text, 512),
    };
    /* Deliberately info!, not warn!. A fork is a fact about a session, not a
     * fault and not an accusation, and a log level that reads as an alarm is
     * how a row like this ends up treated as proof of something. */
    info!(
        account = %account_id,
        lobby = %report.lobby_id,
        tick = report.tick,
        partition = %report.partition,
        mine = %report.digest_mine,
        theirs = %report.digest_theirs,
        role = %report.role,
        "desync reported (two peers differed; this is not an attribution)"
    );
    automatch::record_desync(&state.pool, &account_id, &report).await;
    Ok(())
}

async fn handle_automatch_rulesets(state: &AppState, player_id: &str, msg: InMsg) -> Result<(), String> {
    let hub = &state.ws_lobby;
    let game = match msg.game_name.filter(|g| !g.is_empty()) {
        Some(g) => g,
        None => {
            let g = hub.inner.lock().await;
            g.clients.get(player_id).map(|c| c.game_name.clone()).unwrap_or_default()
        }
    };
    let payload = automatch::rulesets_json(&state.automatch_rulesets, &game);
    let payload = payload.to_string();
    send_to(hub, player_id, payload).await;
    Ok(())
}

async fn handle_automatch_queue(state: &AppState, player_id: &str, msg: InMsg) -> Result<(), String> {
    let hub = &state.ws_lobby;
    if state.automatch_rulesets.is_empty() {
        send_to(hub, player_id, am_err("automatch_off")).await;
        return Ok(());
    }

    /* The account, not the connection. Automatch is the one surface that
     * requires a sign-in, because the accept gate's cost has to survive a
     * reconnect and a `Uuid::new_v4()` per socket does not. */
    let (account, handle, username, country, in_lobby, known_rtt) = {
        let g = hub.inner.lock().await;
        let Some(c) = g.clients.get(player_id) else {
            return Ok(());
        };
        (
            c.account.as_ref().map(|a| a.id.to_string()),
            c.account.as_ref().map(|a| a.handle.clone()).unwrap_or_else(|| c.display_name.clone()),
            c.account.as_ref().map(|a| a.discord_username.clone()).unwrap_or_default(),
            c.country.clone(),
            c.lobby_id.is_some(),
            c.probe_rtt_ms,
        )
    };
    let Some(account_id) = account else {
        send_to(hub, player_id, am_err("need_account")).await;
        return Ok(());
    };
    if in_lobby {
        send_to(hub, player_id, am_err("already_in_lobby")).await;
        return Ok(());
    }
    /* Per ACCOUNT, not per connection: two clients on one login must not get
     * two rolls of the dice. */
    if state.automatch.is_queued_account(&account_id).await {
        send_to(hub, player_id, am_err("already_queued")).await;
        return Ok(());
    }
    if msg.mods_enabled.unwrap_or(false) {
        send_to(hub, player_id, am_err("mods_not_pooled")).await;
        return Ok(());
    }

    let titles = msg.titles.clone().unwrap_or_default();
    /* A client that named no titles but did name a ruleset is the
     * single-title launcher; build the one entry it meant. */
    let titles = if titles.is_empty() {
        let g = hub.inner.lock().await;
        let game = g.clients.get(player_id).map(|c| c.game_name.clone()).unwrap_or_default();
        drop(g);
        vec![InTitle {
            game_name: game,
            game_version: msg.game_version.clone().unwrap_or_default(),
            disc_fp: msg.disc_fp.clone().unwrap_or_default(),
            ruleset_id: msg.ruleset_id.clone().unwrap_or_default(),
            max_slots: None,
        }]
    } else {
        titles
    };

    let keys = match build_keys(&state.automatch_rulesets, &titles) {
        Ok(k) => k,
        Err(code) => {
            send_to(hub, player_id, am_err(code)).await;
            return Ok(());
        }
    };

    /* The cosmetic-exemption gate, and the point at which the server stops
     * taking the client's word for which of its mods are harmless.
     *
     * `mods_enabled` above is still the client's own verdict and still
     * refused when true. This is the other half: the ticket declares the
     * exemptions it is RELYING on, and each one is checked against the
     * allowlist of the ruleset being queued into. A mod the ruleset has not
     * approved is refused here however the client classified it, so shipping
     * a modified client no longer widens what a player may run.
     *
     * Checked against EVERY ruleset in the ticket, not just the first. A
     * ticket enters a bucket for each of its keys and may be paired under any
     * of them, so approval by one permissive ruleset must not carry a mod
     * into a strict pool listed beside it. Refusing the whole ticket rather
     * than dropping the titles that disapprove is the conservative choice: a
     * dropped title would silently queue the player for less than they asked
     * for, and this way the message names what to turn off.
     */
    let exempt: Vec<String> = msg.mod_exempt.clone().unwrap_or_default();
    if !exempt.is_empty() {
        for t in &titles {
            let Some(rs) = state
                .automatch_rulesets
                .resolve(&t.game_name, &t.ruleset_id)
            else {
                continue; // build_keys already refused anything unresolvable
            };
            if let Some(bad) = automatch::unapproved_exemption(&rs.match_caps, &exempt) {
                warn!(
                    account = %account_id,
                    game = %t.game_name,
                    ruleset = %rs.id,
                    claim = %bad,
                    "automatch: refused a mod exemption the ruleset does not approve"
                );
                send_to(
                    hub,
                    player_id,
                    json!({
                        "op": "error",
                        "code": "mod_not_approved",
                        "ok": false,
                        "ruleset_id": rs.id,
                        "mod": bad,
                    })
                    .to_string(),
                )
                .await;
                return Ok(());
            }
        }
        /* Logged even when every claim passes. What a player was running is
         * the first question after any dispute about a match, and a claim
         * that was accepted is exactly the record that makes a later lie
         * visible as a change. */
        info!(
            account = %account_id,
            claims = %exempt.join(";"),
            "automatch: accepted declared mod exemptions"
        );
    }

    let cool = automatch::cooldown_secs(
        &state.pool,
        &account_id,
        &state.config.automatch_dodge_cooldowns,
    )
    .await;
    if cool > 0 {
        send_to(
            hub,
            player_id,
            json!({ "op": "error", "code": "cooldown", "ok": false, "retry_secs": cool })
                .to_string(),
        )
        .await;
        return Ok(());
    }

    if state.automatch.waiting().await >= state.config.automatch_queue_max {
        send_to(hub, player_id, am_err("queue_full")).await;
        return Ok(());
    }

    /* The blocks in force when the player asked for a match. Read here rather
     * than at pairing time: pairing runs inside the queue lock with no hub to
     * consult, and the list that should govern a match is the one that was
     * set when it was requested. */
    let blocks = {
        let g = hub.inner.lock().await;
        g.clients.get(player_id).map(|c| c.blocks.clone()).unwrap_or_default()
    };
    /* The negotiation starts here: a client that can run a relay hub says
     * where, and a client that cannot says nothing. The server relays
     * nothing itself, so a pair needs at least one of these. */
    let my_ip = {
        let g = hub.inner.lock().await;
        g.clients.get(player_id).map(|c| c.peer_ip.clone()).unwrap_or_default()
    };
    let relay_endpoint = match msg.host_endpoint.as_deref().map(str::trim).filter(|s| !s.is_empty())
    {
        None => None,
        Some(raw) => match parse_advertise_endpoint(raw) {
            Some(ep) if endpoint_is_clients_own(&ep, &my_ip) => Some(ep),
            _ => {
                send_to(hub, player_id, am_err("bad_host_endpoint")).await;
                return Ok(());
            }
        },
    };
    let ticket = Ticket {
        blocks,
        relay_endpoint: relay_endpoint.clone(),
        ice_relay: msg.ice_relay.unwrap_or(false),
        player_id: player_id.to_string(),
        account_id: account_id.clone(),
        handle,
        username,
        country,
        keys: keys.clone(),
        host_bind: msg.host_bind.clone().unwrap_or_else(|| "0.0.0.0:7777".into()),
        guest_bind: msg.guest_bind.clone().unwrap_or_else(|| "0.0.0.0:7778".into()),
        queued_at: std::time::Instant::now(),
        /* A value on the queue message wins over whatever the connection
         * already had -- it is the fresher measurement. Still -1 when the
         * client has not probed, and the pairing filter passes on unknown
         * rather than refusing every pair over a number nobody took. */
        rtt_ms: match msg.rtt_ms {
            Some(v) => automatch::sanitize_rtt(v),
            None => known_rtt,
        },
    };
    state.automatch.push(ticket).await;

    let mut rows = Vec::new();
    for k in &keys {
        rows.push(json!({
            "game_name": k.game_name,
            "ruleset_id": k.ruleset_id,
            "pool": state.automatch.pool_for(k, &account_id).await,
        }));
    }
    send_to(
        hub,
        player_id,
        json!({
            "op": "automatch_queued", "ok": true, "titles": rows,
            /* Echoed so the client can see what it is offering: `null` means
             * "I cannot relay", and a pair then needs the other side to. */
            "relay_endpoint": relay_endpoint,
            "ice_relay": msg.ice_relay.unwrap_or(false),
        })
        .to_string(),
    )
    .await;
    info!(%player_id, keys = keys.len(), "automatch queued");
    metrics::automatch_queued();
    /* Pair now rather than at the next tick: with two people waiting, a
     * one-second delay is the whole experience. */
    run_pairing(state).await;
    Ok(())
}

/// A client reporting what its UDP probe measured.
///
/// Sendable any time: before queueing (it lands on the connection and the next
/// ticket inherits it) or while queued (it updates the waiting ticket, so a
/// client can re-probe as conditions change).
async fn handle_automatch_rtt(state: &AppState, player_id: &str, msg: InMsg) -> Result<(), String> {
    let hub = &state.ws_lobby;
    let rtt = automatch::sanitize_rtt(msg.rtt_ms.unwrap_or(-1));
    {
        let mut g = hub.inner.lock().await;
        if let Some(c) = g.clients.get_mut(player_id) {
            c.probe_rtt_ms = rtt;
        }
    }
    state.automatch.set_rtt(player_id, rtt).await;
    send_to(
        hub,
        player_id,
        json!({ "op": "automatch_rtt_ok", "ok": true, "rtt_ms": rtt }).to_string(),
    )
    .await;
    Ok(())
}

async fn handle_automatch_cancel(state: &AppState, player_id: &str) -> Result<(), String> {
    let hub = &state.ws_lobby;
    /* Leaving while a pair is on offer IS a decline: the other side is
     * sitting in front of a countdown either way. */
    if let Some(p) = state.automatch.remove_player(player_id).await {
        settle_declined(state, &p, player_id, "timeout").await;
    }
    send_to(
        hub,
        player_id,
        json!({ "op": "automatch_cancelled", "ok": true, "reason": "cancelled" }).to_string(),
    )
    .await;
    Ok(())
}

async fn handle_automatch_accept(state: &AppState, player_id: &str, msg: InMsg) -> Result<(), String> {
    let hub = &state.ws_lobby;
    let accept = msg.accept.unwrap_or(false);
    send_to(
        hub,
        player_id,
        json!({ "op": "automatch_accept_ok", "ok": true, "accept": accept }).to_string(),
    )
    .await;

    let Some(p) = state.automatch.answer_for(player_id, accept, msg.match_id.as_deref()).await else {
        /* Either not our offer, or the peer has not answered yet. Both are
         * ordinary; the accept_ok above already told the client we heard. */
        return Ok(());
    };
    if p.both_yes() {
        form_match(state, p).await;
    } else {
        let decliner = if p.a_accept == Some(false) { &p.a } else { &p.b };
        settle_declined(state, &p, &decliner.player_id.clone(), "decline").await;
    }
    Ok(())
}

/// One side said no (or vanished). Charge them, and put the other side back at
/// the front of the queue.
async fn settle_declined(state: &AppState, p: &Pending, loser_player_id: &str, kind: &str) {
    let hub = &state.ws_lobby;
    let (loser, other) = if p.a.player_id == loser_player_id {
        (&p.a, &p.b)
    } else {
        (&p.b, &p.a)
    };
    automatch::record_strike(&state.pool, &loser.account_id, kind, &p.key.game_name).await;
    metrics::automatch_dodge();
    send_to(
        hub,
        &loser.player_id,
        json!({
            "op": "automatch_cancelled", "ok": true, "reason": "declined",
            "cooldown_secs": automatch::cooldown_secs(
                &state.pool, &loser.account_id, &state.config.automatch_dodge_cooldowns).await,
        })
        .to_string(),
    )
    .await;

    let reason = if kind == "decline" { "peer_declined" } else { "peer_timeout" };
    /* Only requeue somebody who is still connected and still wants it. */
    let still_here = {
        let g = hub.inner.lock().await;
        g.clients.contains_key(&other.player_id)
    };
    if still_here {
        state.automatch.requeue_front(other.clone()).await;
        send_to(
            hub,
            &other.player_id,
            json!({ "op": "automatch_requeue", "ok": true, "reason": reason, "queued": true })
                .to_string(),
        )
        .await;
    }
}

/// Offer a formed pair to both sides.
async fn offer_pair(state: &AppState, p: &Pending) {
    let hub = &state.ws_lobby;
    let rs = state
        .automatch_rulesets
        .resolve(&p.key.game_name, &p.key.ruleset_id);
    let label = rs.map(|r| r.label.clone()).unwrap_or_default();
    let est = if p.a.rtt_ms >= 0 && p.b.rtt_ms >= 0 {
        p.a.rtt_ms + p.b.rtt_ms
    } else {
        -1
    };
    /* The caps this match will actually run, floor included. Computed here so
     * the accept gate shows the delay the player is agreeing to rather than
     * the ruleset's advertised one -- being told "delay 2" and then playing
     * at 6 is the kind of surprise that reads as a bug. */
    let (caps, floor) = match rs {
        Some(r) => {
            let f = automatch::delay_floor(&r.match_caps, p.a.rtt_ms, p.b.rtt_ms, r.frame_ms);
            (Some(automatch::caps_with_floor(&r.match_caps, f)), Some(f))
        }
        None => (None, None),
    };
    automatch::record_pairing(
        &state.pool,
        &p.match_id,
        &p.key,
        &p.a.account_id,
        &p.b.account_id,
        est,
    )
    .await;

    for (me, them) in [(&p.a, &p.b), (&p.b, &p.a)] {
        let mut m = json!({
            "op": "automatch_found",
            "ok": true,
            "match_id": p.match_id,
            "game_name": p.key.game_name,
            "game_version": p.key.game_version,
            "ruleset_id": p.key.ruleset_id,
            "ruleset_label": label,
            /* The opponent as the launcher draws them. The snowflake is NOT
             * here and never is: the handle is what other players see, and
             * the @username is only the disambiguator for two of them. */
            "opponent": {
                "handle": them.handle,
                "discord_username": them.username,
                "country": them.country,
            },
            "est_rtt_ms": est,
            "accept_secs": state.config.automatch_accept_secs,
            /* The negotiated relay choice, told BEFORE the accept so the
             * chosen client can open its port and start its hub while the
             * countdown runs. `host`: you run the relay. `guest`: you dial
             * the opponent's. The server relays nothing. */
            "relay_role": match p.relay_host_is_a() {
                Some(a_hosts) if a_hosts == (me.player_id == p.a.player_id) => "host",
                _ => "guest",
            },
        });
        if let Some(f) = floor {
            m["input_delay"] = json!(f.input_delay);
            m["input_prediction"] = json!(f.input_prediction);
            /* 0 means nothing was measured and the ruleset stands as written,
             * which a launcher can say plainly instead of implying a floor it
             * did not compute. */
            m["frames_needed"] = json!(f.needed);
        }
        if let Some(c) = &caps {
            m["match_caps"] = c.clone();
        }
        send_to(hub, &me.player_id, m.to_string()).await;
    }
    info!(
        match_id = %p.match_id, game = %p.key.game_name,
        rtt_a = p.a.rtt_ms, rtt_b = p.b.rtt_ms,
        delay = floor.map(|f| f.input_delay).unwrap_or(0),
        prediction = floor.map(|f| f.input_prediction).unwrap_or(0),
        "automatch pair offered"
    );
    metrics::automatch_paired();
}

/// Both accepted. Build the room, seat them, and hand off to the start path.
async fn form_match(state: &AppState, p: Pending) {
    let hub = &state.ws_lobby;
    /* Note the pairing HERE, where a match actually happens, and not where the
     * offer was sent.
     *
     * It used to be recorded in offer_pair, which meant a DECLINED offer
     * counted as "these two just played" -- so declining once put the pair
     * under the avoid-last-opponent cooldown for five minutes and the two
     * players could not be matched again until one of them had waited out the
     * 100 seconds that makes the filter give up. Declining is supposed to cost
     * the decliner a dodge strike and nothing else; it is not supposed to
     * remove an opponent from their pool. In a pool of two it removed the only
     * opponent there was.
     *
     * The filter's purpose is "you two just played, have someone else for a
     * while", and an offer nobody accepted is not that. */
    state.automatch.note_pairing(&p.a.account_id, &p.b.account_id).await;
    let Some(rs) = state
        .automatch_rulesets
        .resolve(&p.key.game_name, &p.key.ruleset_id)
        .cloned()
    else {
        return;
    };

    let floor = automatch::delay_floor(&rs.match_caps, p.a.rtt_ms, p.b.rtt_ms, rs.frame_ms);
    let mut floored_caps = automatch::caps_with_floor(&rs.match_caps, floor);
    /* The negotiated relay: the chosen player's hub carries the match, and the
     * room says so in the same caps every host-relay room does. Pairing
     * guarantees somebody offered, so a `None` here is a bug, not a state. */
    let Some(a_hosts) = p.relay_host_is_a() else {
        warn!(match_id = %p.match_id, "automatch pair with no relay offer; dropping");
        return;
    };
    let relay_ticket = if a_hosts { &p.a } else { &p.b };
    let relay_endpoint = relay_ticket.relay_endpoint.clone().unwrap_or_default();
    if let Some(o) = floored_caps.as_object_mut() {
        o.insert("relay".into(), json!("host"));
        if p.is_ice() {
            o.insert("relay_via".into(), json!("ice"));
        }
    }

    let lobby_id = Uuid::new_v4().to_string();
    let session_id;
    {
        let mut g = hub.inner.lock().await;
        /* A matched pair launches at once, so it needs a running-match place
         * as well as a room. (start_lobby checks again under its own lock.) */
        let full = if g.lobbies.len() >= MAX_LOBBIES {
            Some("lobby_limit")
        } else if capacity::admit(
            &g.cap,
            &capacity_usage(&g, ""),
            g.measured,
            match_kind(&Some(floored_caps.clone())),
            2,
        )
        .is_err()
        {
            Some("game_limit")
        } else {
            None
        };
        if let Some(reason) = full {
            drop(g);
            for t in [&p.a, &p.b] {
                send_to(
                    hub,
                    &t.player_id,
                    json!({ "op": "automatch_requeue", "ok": true,
                            "reason": reason, "queued": false })
                        .to_string(),
                )
                .await;
            }
            return;
        }
        /* Either side may have dropped between the offer and the second
         * accept. Better to unwind here than to open a relay session for a
         * room one player will never reach. */
        if !g.clients.contains_key(&p.a.player_id) || !g.clients.contains_key(&p.b.player_id) {
            drop(g);
            let gone = {
                let gg = hub.inner.lock().await;
                if gg.clients.contains_key(&p.a.player_id) { p.a.player_id.clone() } else { p.b.player_id.clone() }
            };
            let survivor = if gone == p.a.player_id { &p.b } else { &p.a };
            let still = {
                let gg = hub.inner.lock().await;
                gg.clients.contains_key(&survivor.player_id)
            };
            if still {
                state.automatch.requeue_front(survivor.clone()).await;
                send_to(
                    hub,
                    &survivor.player_id,
                    json!({ "op": "automatch_requeue", "ok": true,
                            "reason": "peer_left", "queued": true })
                        .to_string(),
                )
                .await;
            }
            return;
        }

        session_id = g.next_session;
        g.next_session = g.next_session.saturating_add(1);

        let mut slots: Vec<Option<Slot>> = vec![None; rs.max_slots];
        for (i, t) in [(&0usize, &p.a), (&1usize, &p.b)] {
            let country = g
                .clients
                .get(&t.player_id)
                .map(|c| c.country.clone())
                .unwrap_or_default();
            slots[*i] = Some(Slot {
                player_id: t.player_id.clone(),
                display_name: t.handle.clone(),
                ready: true,
                bios_offer: None,
                mod_offer: None,
                memcard_offer: None,
                country,
                ice_path: None,
                ice_path_at: None,
                local_of: None,
            });
        }

        /* Where the guests dial: the chosen relay's own advertised endpoint,
         * which the other side proves it can reach (`path_report`) before the
         * match may start. */
        let host_endpoint = if p.is_ice() { String::new() } else { relay_endpoint.clone() };
        let guest_endpoint = own_endpoint(
            &p.b.guest_bind,
            &g.clients.get(&p.b.player_id).map(|c| c.peer_ip.clone()).unwrap_or_default(),
        );

        g.lobbies.insert(
            lobby_id.clone(),
            Lobby {
                lobby_id: lobby_id.clone(),
                name: rs.label.clone(),
                game_name: p.key.game_name.clone(),
                game_version: p.key.game_version.clone(),
                disc_fp: p.key.disc_fp.clone(),
                /* THE sentinel. No connection can hold "", so `start`,
                 * `kick`, `set_match_caps`, `close` and `move` all answer
                 * not_host through the checks that already exist, and both
                 * clients correctly see is_host = false. Saying "the server
                 * is the host" by giving the role to nobody beats handing it
                 * to a player and then trying to take pieces of it back. */
                host_player_id: String::new(),
                relay_host_player_id: relay_ticket.player_id.clone(),
                host_bind: p.a.host_bind.clone(),
                host_endpoint,
                lan_endpoints: Vec::new(),
                guest_endpoint,
                password_hash: None,
                password_salt: None,
                max_slots: rs.max_slots,
                session_id,
                slots,
                allow_spectators: false,
                spectators: Vec::new(),
                /* The floor is part of the match, not advice about it: the
                 * room stores what it will run, so `launch` carries it and a
                 * peer applies it at boot like any other cap. */
                match_caps: Some(floored_caps.clone()),
                started: false,
                late_join: false,
                in_match: false,
                match_players: Vec::new(),
                playing: false,
                started_at: None,
                run_kind: None,
                direct_run: false,
                refused_why: None,
                lead_request: None,
                lead_declined: HashMap::new(),
                swap_asks: HashMap::new(),
                kicked: HashMap::new(),
                pw_failures: HashMap::new(),
                relay_idle_since: None,
                last_launch: None,
                automatch: true,
            },
        );
        for (i, t) in [(0usize, &p.a), (1usize, &p.b)] {
            if let Some(c) = g.clients.get_mut(&t.player_id) {
                c.lobby_id = Some(lobby_id.clone());
                c.pending_mod_lobby = None;
            }
            let _ = i;
        }
    }

    /* Seated exactly as a human-hosted room seats, so the client's waiting
     * room, caps application and launch path are the ones that already ship. */
    for (i, t) in [(0usize, &p.a), (1usize, &p.b)] {
        let (host_endpoint, guest_endpoint) = {
            let g = hub.inner.lock().await;
            g.lobbies
                .get(&lobby_id)
                .map(|l| (l.host_endpoint.clone(), l.guest_endpoint.clone()))
                .unwrap_or_default()
        };
        let mut joined = json!({
            "op": "joined",
            "ok": true,
            "lobby_id": lobby_id,
            "session_id": session_id,
            "local_slot": i,
            "spectator": false,
            "spectator_slot_base": SPECTATOR_SLOT_BASE,
            "host_endpoint": host_endpoint,
            "guest_endpoint": guest_endpoint,
            "automatch": true,
            /* The seat that runs the relay hub. The room has no host, so this
             * is how a client learns whether it binds the port or probes and
             * dials the other's. */
            "relay_host_slot": usize::from(!a_hosts),
        });
        joined["match_caps"] = floored_caps.clone();
        send_to(hub, &t.player_id, joined.to_string()).await;
    }
    emit_lobby_update(hub, &lobby_id).await;
    info!(
        match_id = %p.match_id, %lobby_id,
        delay = floor.input_delay, prediction = floor.input_prediction,
        needed = floor.needed, "automatch match formed"
    );

    /* The settle is not cosmetic: both clients get a beat to apply caps, and
     * a peer that drops between accept and launch has somewhere to be
     * noticed. */
    let delay = state.config.automatch_start_delay_secs;
    let st = state.clone();
    let lid = lobby_id.clone();
    let match_id = p.match_id.clone();
    let tickets = [p.a.clone(), p.b.clone()];
    let ice_pair = p.is_ice();
    tokio::spawn(async move {
        if delay > 0 {
            tokio::time::sleep(std::time::Duration::from_secs(delay)).await;
        }
        /* The host relay is preferred: wait for the non-relay side to prove,
         * in this waiting room, that it reaches the relay's endpoint
         * (`path_report` "direct"). That proof arrives on the clients'
         * schedule, so retry until it does or the window closes, then fall
         * back to ICE once. A refusal for any other reason is final. */
        let deadline = tokio::time::Instant::now()
            + if ice_pair { AUTOMATCH_PROOF_WAIT_ICE } else { AUTOMATCH_PROOF_WAIT };
        let result = loop {
            match start_lobby(&st, &lid, None, None, false).await {
                Err("relay_unavailable") if tokio::time::Instant::now() < deadline => {
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                }
                Err("relay_unavailable") => break start_lobby(&st, &lid, None, None, true).await,
                other => break other,
            }
        };
        match result {
            Ok(()) => automatch::mark_launched(&st.pool, &match_id).await,
            Err("relay_unavailable") => {
                /* Why the gate refused: re-derive it from the room before it
                 * is destroyed (start_lobby returns only the code). */
                let reason = {
                    let g = st.ws_lobby.inner.lock().await;
                    g.lobbies.get(&lid).and_then(|l| host_relay_decision(l, &l.match_caps).err())
                };
                warn!(
                    lobby_id = %lid, ice = ice_pair, reason = reason.unwrap_or("unknown"),
                    "automatch: the relay was not reachable; requeueing both"
                );
                destroy_lobby(&st, &lid).await;
                /* Nobody dodged: the network did not allow this pair. Both go
                 * back to the front of the queue, and the avoid-last-opponent
                 * preference stops them being offered each other first. */
                for t in tickets {
                    let still_here = {
                        let g = st.ws_lobby.inner.lock().await;
                        g.clients.contains_key(&t.player_id)
                    };
                    if !still_here {
                        continue;
                    }
                    st.automatch.requeue_front(t.clone()).await;
                    send_to(
                        &st.ws_lobby,
                        &t.player_id,
                        json!({ "op": "automatch_requeue", "ok": true,
                                "reason": "host_unreachable", "queued": true })
                        .to_string(),
                    )
                    .await;
                }
            }
            Err(code) => {
                warn!(lobby_id = %lid, code, "automatch start failed");
                let note = json!({ "op": "error", "code": code, "ok": false }).to_string();
                let members = {
                    let g = st.ws_lobby.inner.lock().await;
                    g.lobbies.get(&lid).map(|l| l.member_ids()).unwrap_or_default()
                };
                for m in members {
                    send_to(&st.ws_lobby, &m, note.clone()).await;
                }
                destroy_lobby(&st, &lid).await;
            }
        }
    });
}

/// How long an automatch room waits for the non-relay player's proof that it
/// reaches the relay, after the settle delay, before sending both players back
/// to the queue.
const AUTOMATCH_PROOF_WAIT: std::time::Duration = std::time::Duration::from_secs(20);

/// The same window for an ICE pair: gathering, exchanging candidates and
/// connectivity checks take longer than a single UDP probe.
const AUTOMATCH_PROOF_WAIT_ICE: std::time::Duration = std::time::Duration::from_secs(30);

/// Form what pairs can be formed and offer them.
pub async fn run_pairing(state: &AppState) {
    let offers = state
        .automatch
        .pair(state.config.automatch_rematch_cooldown_secs)
        .await;
    for p in offers {
        offer_pair(state, &p).await;
    }
}

/// The 1 Hz driver: lapse dead offers, pair, then tell everyone waiting where
/// they stand.
pub async fn automatch_tick(state: &AppState) {
    for p in state
        .automatch
        .take_expired(state.config.automatch_accept_secs)
        .await
    {
        /* Whoever did not answer pays. If neither did, both do -- there is no
         * innocent party in an offer two people ignored. */
        let a_bad = p.a_accept != Some(true);
        let b_bad = p.b_accept != Some(true);
        if a_bad && b_bad {
            for t in [&p.a, &p.b] {
                automatch::record_strike(&state.pool, &t.account_id, "timeout", &p.key.game_name)
                    .await;
                send_to(
                    &state.ws_lobby,
                    &t.player_id,
                    json!({ "op": "automatch_cancelled", "ok": true, "reason": "timeout" })
                        .to_string(),
                )
                .await;
            }
            metrics::automatch_dodge();
        } else {
            let loser = if a_bad { p.a.player_id.clone() } else { p.b.player_id.clone() };
            settle_declined(state, &p, &loser, "timeout").await;
        }
    }

    run_pairing(state).await;

    for (player_id, waited, rtt, pools) in state.automatch.status_rows().await {
        let rows: Vec<Value> = pools
            .into_iter()
            .map(|(k, n)| json!({ "game_name": k.game_name, "ruleset_id": k.ruleset_id, "pool": n }))
            .collect();
        send_to(
            &state.ws_lobby,
            &player_id,
            json!({
                "op": "automatch_status", "ok": true,
                "queued_secs": waited, "est_rtt_ms": rtt, "titles": rows,
            })
            .to_string(),
        )
        .await;
    }
}

/// A system line in the lobby chat ("X has joined."): no sender, `system`
/// set, sent to everyone currently seated. Not stored, like every chat line.
async fn chat_system(hub: &WsLobbyHub, lobby_id: &str, text: &str) {
    let (fwd, targets) = {
        let g = hub.inner.lock().await;
        let Some(lobby) = g.lobbies.get(lobby_id) else {
            return;
        };
        let fwd = json!({
            "op": "chat",
            "lobby_id": lobby_id,
            "from_player_id": "",
            "from": "",
            "system": true,
            "text": text,
        })
        .to_string();
        let targets = lobby.member_ids();
        (fwd, targets)
    };
    for t in targets {
        send_to(hub, &t, fwd.clone()).await;
    }
}

/// Lobby chat. One line from a seated client (player or spectator), echoed to
/// EVERYONE seated including the sender: the room's order is this server's
/// order, so no client appends its own line locally. Not stored — a late
/// joiner starts from the first line after they arrive.
const CHAT_MAX_CHARS: usize = 240;

/// Take one chat token for this client (`chat` and `server_chat` share it);
/// false when it has none. The caller answers `rate_limited` after the lock.
fn chat_allowed(g: &mut HubInner, player_id: &str) -> bool {
    g.clients
        .get_mut(player_id)
        .is_some_and(|c| c.buckets.chat.allow(Instant::now()))
}

async fn handle_chat(hub: &WsLobbyHub, player_id: &str, msg: InMsg) -> Result<(), String> {
    /* One line, no control or invisible format characters, capped -- a chat
     * box is not a channel for anything a client cannot render as a line of
     * text. */
    let text = crate::names::clean_line(&msg.text.unwrap_or_default(), CHAT_MAX_CHARS);
    let text = text.as_str();
    if text.is_empty() {
        return Ok(());
    }
    /* Profanity and slurs are masked here, before any peer sees the line
     * (see chat_filter.rs); clients mask again on arrival, which is what
     * covers LAN rooms and older servers. */
    let text = crate::chat_filter::apply(text);
    let text = text.as_str();
    let (fwd, targets) = {
        let mut g = hub.inner.lock().await;
        let Some(lid) = g.clients.get(player_id).and_then(|c| c.lobby_id.clone()) else {
            drop(g);
            send_to(
                hub,
                player_id,
                json!({ "op": "error", "code": "not_in_lobby", "ok": false }).to_string(),
            )
            .await;
            return Ok(());
        };
        let Some(lobby) = g.lobbies.get(&lid) else {
            return Ok(());
        };
        if lobby.everyone().all(|s| s.player_id != player_id) {
            return Ok(());
        }
        if !chat_allowed(&mut g, player_id) {
            drop(g);
            send_to(hub, player_id, am_err("rate_limited")).await;
            return Ok(());
        }
        let Some(lobby) = g.lobbies.get(&lid) else {
            return Ok(());
        };
        let Some(sender) = lobby.everyone().find(|s| s.player_id == player_id) else {
            return Ok(());
        };
        /* The seat row carries the display name; the account comes from the
         * connection behind it, which is where identity lives. */
        let from_account = {
            g.clients.get(player_id)
                .and_then(|c| c.account.as_ref())
                .map(|a| a.id.to_string())
                .unwrap_or_default()
        };
        let from_name = sender.display_name.clone();
        let game_name = g
            .clients
            .get(player_id)
            .map(|c| c.game_name.clone())
            .unwrap_or_default();
        let targets = lobby.member_ids();
        /* The id goes out WITH the line, so a client reporting it names a
         * message this server relayed rather than describing one. */
        let mid = g.remember_chat(&from_account, &from_name, text, "lobby", &lid, &game_name);
        let fwd = json!({
            "op": "chat",
            "lobby_id": lid,
            "mid": mid,
            "from_player_id": player_id,
            "from_account": from_account,
            "from": from_name,
            "text": text,
        })
        .to_string();
        (fwd, targets)
    };
    for t in targets {
        send_to(hub, &t, fwd.clone()).await;
    }
    Ok(())
}

/// Apply an identity (`hello`) to a connected client: the hub-wide row, and
/// -- when it is seated -- the seat everyone in its room reads, which is
/// deduplicated within that room exactly as a join is. Returns the accepted
/// name (not always the requested one) and the lobby that needs a
/// `lobby_update`, if any.
fn apply_identity(
    g: &mut HubInner,
    player_id: &str,
    name: Option<String>,
    game: Option<String>,
) -> (String, Option<String>) {
    let mut renamed_in = None;
    if let Some(c) = g.clients.get_mut(player_id) {
        if let Some(n) = name.clone() {
            c.display_name = n;
        }
        /* The title comes in on the FIRST message a client sends, not only
         * on `list`: server chat and the players-online scope must not
         * depend on having browsed first. */
        if let Some(gn) = game {
            c.game_name = gn;
        }
    }
    if let Some(n) = name {
        let lid = g.clients.get(player_id).and_then(|c| c.lobby_id.clone());
        if let Some(lid) = lid {
            if let Some(unique) = g
                .lobbies
                .get(&lid)
                .map(|l| unique_display_name(l, &n, Some(player_id)))
            {
                if let Some(lobby) = g.lobbies.get_mut(&lid) {
                    if let Some(slot) = lobby.everyone_mut().find(|s| s.player_id == player_id) {
                        if slot.display_name != unique {
                            slot.display_name = unique.clone();
                            renamed_in = Some(lid.clone());
                        }
                    }
                }
                /* The hub row follows the seat, exactly as it does on join,
                 * so one player never reads as two different names. */
                if let Some(c) = g.clients.get_mut(player_id) {
                    c.display_name = unique;
                }
            }
        }
    }
    let accepted = g
        .clients
        .get(player_id)
        .map(|c| c.display_name.clone())
        .unwrap_or_default();
    (accepted, renamed_in)
}

/// The title a client counts as playing, for the players-online list and
/// for server chat. It is the TITLE ONLY and never the version: two builds
/// of one game are one audience, even when the lobby list hides one from
/// the other. Learned from `hello`, from `list`, from creating or joining a
/// room, and from a `server_chat` line that carries it; the room the client
/// sits in is the last word when none of those arrived.
fn game_scope_for(g: &HubInner, player_id: &str) -> String {
    let Some(c) = g.clients.get(player_id) else {
        return String::new();
    };
    if !c.game_name.is_empty() {
        return c.game_name.clone();
    }
    c.lobby_id
        .as_ref()
        .and_then(|id| g.lobbies.get(id))
        .map(|l| l.game_name.clone())
        .unwrap_or_default()
}

/// Per-game chat outside any room: every client browsing for the same
/// title hears it, seated or not. Same shape and same filter as lobby
/// chat; no history, so a newcomer sees only what is said after arriving.
/// `set_blocks`: the accounts this client has blocked.
///
/// Replaces the whole set rather than adding to it, so the client's file is
/// the single authority and an unblock does not need its own op. Capped, and
/// silently: a client that sends more than the cap has its list truncated
/// rather than refused, because a refused list would leave the server
/// enforcing NOTHING, which is the worse failure for this particular feature.
///
/// Not persisted. This is the client's list, held for the life of the
/// connection so the server can act on it.
const MAX_BLOCKS: usize = 256;

async fn handle_set_blocks(hub: &WsLobbyHub, player_id: &str, msg: InMsg) -> Result<(), String> {
    let ids = msg.accounts.unwrap_or_default();
    let mut g = hub.inner.lock().await;
    let Some(c) = g.clients.get_mut(player_id) else {
        return Ok(());
    };
    /* An account id is a UUID: a longer entry names nobody and is dropped
     * (not cut, which could make it name somebody). */
    c.blocks = ids
        .into_iter()
        .filter(|s| !s.trim().is_empty() && s.len() <= ID_MAX_BYTES)
        .take(MAX_BLOCKS)
        .collect();
    Ok(())
}

async fn handle_server_chat(hub: &WsLobbyHub, player_id: &str, msg: InMsg) -> Result<(), String> {
    let text = crate::names::clean_line(&msg.text.unwrap_or_default(), CHAT_MAX_CHARS);
    if text.is_empty() {
        return Ok(());
    }
    let text = crate::chat_filter::apply(&text);
    let (fwd, targets) = {
        let mut g = hub.inner.lock().await;
        if !chat_allowed(&mut g, player_id) {
            drop(g);
            send_to(hub, player_id, am_err("rate_limited")).await;
            return Ok(());
        }
        /* A line may carry its own title. Taking it here is what stops a
         * client that has not browsed yet from being turned away with
         * `no_game` -- the first thing it does may well be to say hello in
         * the chat. */
        if let Some(gn) = msg.game_name.as_deref().filter(|s| !s.is_empty()) {
            if let Some(c) = g.clients.get_mut(player_id) {
                c.game_name = gn.to_string();
            }
        }
        let scope = game_scope_for(&g, player_id);
        if scope.is_empty() {
            drop(g);
            send_to(
                hub,
                player_id,
                json!({ "op": "error", "code": "no_game", "ok": false }).to_string(),
            )
            .await;
            return Ok(());
        }
        /* Remember what we resolved (it may have come from the room), so the
         * players-online filter and the next line agree with this one. */
        if let Some(c) = g.clients.get_mut(player_id) {
            if c.game_name.is_empty() {
                c.game_name = scope.clone();
            }
        }
        let Some(sender) = g.clients.get(player_id) else {
            return Ok(());
        };
        /* The opaque account id, so a muted player stays muted across their
         * reconnect and their rename. Empty for a guest, whose lines can only
         * be muted for as long as the connection lasts -- and, for the same
         * reason, cannot be reported: there is nobody to attribute them to. */
        let from_account = sender
            .account
            .as_ref()
            .map(|a| a.id.to_string())
            .unwrap_or_default();
        let from_name = sender.display_name.clone();
        let country = sender.country.clone();
        /* Audience: same title, any version. */
        let targets: Vec<String> = g
            .clients
            .values()
            .filter(|c| game_scope_for(&g, &c.player_id) == scope)
            .map(|c| c.player_id.clone())
            .collect();
        let mid = g.remember_chat(&from_account, &from_name, &text, "server", "", &scope);
        let fwd = json!({
            "op": "server_chat",
            "game_name": scope,
            "mid": mid,
            "from_player_id": player_id,
            "from_account": from_account,
            "from": from_name,
            "country": country,
            "text": text,
        })
        .to_string();
        (fwd, targets)
    };
    for t in targets {
        send_to(hub, &t, fwd.clone()).await;
    }
    Ok(())
}

/// The host tells the server a match started / ended in its room. Only a room
/// that asked for join in progress cares: its list row says "in progress" and
/// a join is let in while it is true.
async fn handle_match_state(state: &AppState, player_id: &str, msg: InMsg) -> Result<(), String> {
    let hub = &state.ws_lobby;
    let running = msg.running.unwrap_or(false);
    let mut stop_child = false;
    let lid = {
        let mut g = hub.inner.lock().await;
        let Some(lid) = g.clients.get(player_id).and_then(|c| c.lobby_id.clone()) else {
            return Ok(());
        };
        let Some(l) = g.lobbies.get_mut(&lid) else {
            return Ok(());
        };
        if l.host_player_id != player_id {
            return Ok(());
        }
        /* A leader who waits for the next match (the match's own players all
         * left) did not play this one: its end comes from the authority or
         * the idle relay, not from this client. */
        if l.waits_out(player_id) {
            return Ok(());
        }
        /* The match ended in any room, join in progress or not: it no longer
         * counts against the match budget. (`running: true` reserves nothing;
         * only `start` does, under the limit.) */
        if !running && l.playing {
            info!(lobby_id = %lid, "match ended (host)");
            l.playing = false;
            /* A server-hosted match its leader played alone (against the CPU,
             * typically to start a new match with someone who joined): its
             * authority has nobody left to play for, so it stops now rather
             * than at the room's next start or end. */
            /* Alone by the relay, not by the seats: a player whose lobby
             * connection dropped has no seat but may still be playing. */
            /* Nor while another player of the match still sits in the room
             * (off the relay for a moment, reconnecting). */
            let alone = l.runs_server_hosted()
                && state.ws_relay.others_connected(&lid, l.session_id, player_id) == 0
                && !l
                    .slots
                    .iter()
                    .flatten()
                    .any(|s| s.player_id != player_id && l.in_launch_seat(&s.player_id));
            if !l.late_join {
                drop(g);
                if alone {
                    stop_host_child(hub, &lid).await;
                }
                emit_lobby_update(hub, &lid).await;
                broadcast_list(hub).await;
                return Ok(());
            }
            stop_child = alone;
        }
        if !l.late_join {
            return Ok(());
        }
        /* `true` only means something once a launch exists to join: without a
         * prior start (or after one that ran on ICE) joiners would be seated
         * as spectators of a match with nothing to hand them. */
        if running && !(l.started && l.last_launch.is_some()) {
            warn!(lobby_id = %lid, "match_state running refused: no launch to join");
            return Ok(());
        }
        if l.in_match != running {
            info!(lobby_id = %lid, running, "late-join room match state");
        }
        l.in_match = running;
        lid
    };
    if stop_child {
        stop_host_child(hub, &lid).await;
    }
    emit_lobby_update(hub, &lid).await;
    broadcast_list(hub).await;
    Ok(())
}

/// Why a WebRTC-type signal (`WEBRTC_SIGNAL_TYPES`) from `from` to `to` is not
/// relayed, as a metric reason; None: relay it.
fn webrtc_signal_refusal(l: &Lobby, from: &str, to: &str) -> Option<&'static str> {
    let from_seat = match l.seat_of(from) {
        Some(s) if !is_spectator_seat(s) => s,
        /* Not in the room at all is `handle_signal`'s own rule. */
        Some(_) => return Some("webrtc_spectator"),
        None => return None,
    };
    if to.is_empty() {
        return Some("webrtc_broadcast");
    }
    if caps_server_host(&l.match_caps) {
        return Some("webrtc_server_hosted");
    }
    match l.seat_of(to) {
        /* A local player has no connection to signal. */
        Some(to_seat) if !is_spectator_seat(to_seat) && !l.is_local_seat(to_seat) => {
            /* The room's host, by id: seat 0 can hold someone else (after a
             * move), and that player must not become a signalling hub. */
            let host = l.relay_host();
            let _ = (from_seat, to_seat);
            if from != host && to != host {
                Some("webrtc_not_host")
            } else {
                None
            }
        }
        _ => Some("webrtc_bad_target"),
    }
}

async fn handle_signal(hub: &WsLobbyHub, player_id: &str, msg: InMsg) -> Result<(), String> {
    let (fwd, targets) = {
        let mut g = hub.inner.lock().await;
        let lid = msg
            .lobby_id
            .clone()
            .or_else(|| g.clients.get(player_id).and_then(|c| c.lobby_id.clone()))
            .ok_or_else(|| "no lobby".to_string())?;
        /* The sender must hold a seat in that lobby. Spectators sit in the
         * gallery, which is not a seat: they may not send the ICE exchange
         * types, which would let one poison a player's connection setup. */
        let ty = msg.r#type.unwrap_or(0);
        let to_peer = msg.to_player_id.clone().unwrap_or_default();
        /* WebRTC exchange (W2): one player to one player, player-hosted rooms,
         * and the match host (seat 0) is one end. Checked before the ICE rule. */
        if WEBRTC_SIGNAL_TYPES.contains(&ty) {
            let reason = g.lobbies.get(&lid).and_then(|l| {
                webrtc_signal_refusal(l, player_id, &to_peer)
            });
            if let Some(reason) = reason {
                debug!(%player_id, ty, reason, "signal dropped: webrtc rule");
                metrics::ws_signal_dropped(reason);
                return Ok(());
            }
        }
        let allowed = g.lobbies.get(&lid).map(|l| match l.seat_of(player_id) {
            /* A late-join (or host-ICE) room's gallery MUST negotiate: its joiners connect an
             * ICE agent to the host (before START for the waiting room's path
             * proof, and while the match runs). Only addressed to the relay host -- never
             * broadcast, never to another player, or a spectator could poison
             * a player's connection setup after all. */
            Some(seat) => {
                !(is_spectator_seat(seat)
                    && ICE_SIGNAL_TYPES.contains(&ty)
                    && !((l.late_join || caps_relay_via_ice(&l.match_caps))
                        && to_peer == l.relay_host()))
            }
            None => false,
        });
        match allowed {
            None => return Ok(()),
            Some(false) => {
                debug!(%player_id, ty, "signal dropped: sender not seated");
                metrics::ws_signal_dropped("not_seated");
                return Ok(());
            }
            Some(true) => {}
        }
        let text = msg.text.unwrap_or_default();
        if text.len() > SIGNAL_TEXT_MAX {
            debug!(%player_id, len = text.len(), "signal dropped: text over cap");
            metrics::ws_signal_dropped("too_big");
            return Ok(());
        }
        let within_rate = g
            .clients
            .get_mut(player_id)
            .map(|c| c.signal_bucket.allow(Instant::now()))
            .unwrap_or(false);
        if !within_rate {
            debug!(%player_id, "signal dropped: rate cap");
            metrics::ws_signal_dropped("rate");
            return Ok(());
        }
        let lobby = &g.lobbies[&lid];
        let fwd = json!({
            "op": "signal",
            "lobby_id": lid,
            "from_player_id": player_id,
            "type": ty,
            "flag": msg.flag.unwrap_or(0),
            "text": text,
        })
        .to_string();
        let to = msg.to_player_id.unwrap_or_default();
        let targets: Vec<String> = lobby
            .everyone()
            .filter(|s| s.player_id != player_id && s.local_of.is_none())
            .filter(|s| to.is_empty() || s.player_id == to)
            .map(|s| s.player_id.clone())
            .collect();
        (fwd, targets)
    };
    if targets.is_empty() {
        warn!(%player_id, "ice signal had no recipient");
    } else {
        debug!(%player_id, recipients = ?targets, "ice signal relayed");
        metrics::ws_signal_relayed();
    }
    for t in targets {
        send_to(hub, &t, fwd.clone()).await;
    }
    Ok(())
}

/// Room-list latency probe: relay one ICE exchange between a browser and a
/// listed room's host, so the browser can time a direct link to the host
/// before joining (the client pings over it a few times, then closes it).
///
/// `signal` cannot carry this: it is confined to seated members of one room,
/// and a browser has no seat. This path is narrower than that one, not wider:
/// a browser reaches only the HOST of a room it could see in the list -- not
/// a password room, whose host's address stays behind the password, nor
/// across a block -- and a host reaches only a browser that probed it within
/// `PROBE_GRANT_TTL`. The sender is stamped here, as for `signal`.
async fn handle_probe_signal(hub: &WsLobbyHub, player_id: &str, msg: InMsg) -> Result<(), String> {
    let (fwd, target) = {
        let mut g = hub.inner.lock().await;
        let Some(lid) = msg.lobby_id.clone().filter(|s| !s.is_empty()) else {
            return Ok(());
        };
        let ty = msg.r#type.unwrap_or(0);
        let text = msg.text.unwrap_or_default();
        if !PROBE_SIGNAL_TYPES.contains(&ty) || text.len() > SIGNAL_TEXT_MAX {
            metrics::ws_signal_dropped("probe_bad");
            return Ok(());
        }
        let within_rate = g
            .clients
            .get_mut(player_id)
            .map(|c| c.signal_bucket.allow(Instant::now()))
            .unwrap_or(false);
        if !within_rate {
            metrics::ws_signal_dropped("rate");
            return Ok(());
        }
        let now = Instant::now();
        g.probe_grants
            .retain(|_, t| now.saturating_duration_since(*t) < PROBE_GRANT_TTL);
        let Some(l) = g.lobbies.get(&lid) else {
            return Ok(());
        };
        let host = l.host_player_id.clone();
        let target = if host == player_id {
            let to = msg.to_player_id.unwrap_or_default();
            if !g.probe_grants.contains_key(&(to.clone(), lid.clone())) {
                debug!(%player_id, %to, "probe signal dropped: no open probe");
                metrics::ws_signal_dropped("probe_no_grant");
                return Ok(());
            }
            to
        } else {
            let closed = l.automatch
                || l.started
                || l.password_hash.is_some()
                || l.seat_of(player_id).is_some();
            let key = (player_id.to_string(), lid.clone());
            let at_cap = !g.probe_grants.contains_key(&key)
                && g.probe_grants.keys().filter(|(b, _)| b == player_id).count()
                    >= PROBE_GRANTS_PER_CLIENT;
            if closed || at_cap || blocked_between(&g, player_id, &host) {
                debug!(%player_id, %lid, "probe signal dropped: room not probeable");
                metrics::ws_signal_dropped("probe_refused");
                return Ok(());
            }
            g.probe_grants.insert(key, now);
            host
        };
        let fwd = json!({
            "op": "probe_signal",
            "lobby_id": lid,
            "from_player_id": player_id,
            "type": ty,
            "flag": msg.flag.unwrap_or(0),
            "text": text,
        })
        .to_string();
        (fwd, target)
    };
    send_to(hub, &target, fwd).await;
    Ok(())
}

/// Unused helper kept for future structured Value replies.
#[allow(dead_code)]
fn err_json(code: &str) -> Value {
    json!({ "op": "error", "code": code, "ok": false })
}

#[cfg(test)]
mod geoip_tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    fn hdr(v: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("x-forwarded-for", v.parse().unwrap());
        h
    }

    fn peer() -> SocketAddr {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)), 5000)
    }

    #[test]
    fn the_header_is_ignored_unless_trusted() {
        /* The whole point of the flag. Anyone reaching the server directly can
         * set this header, so believing it by default would let a client pick
         * its own country. */
        assert_eq!(client_ip_for(&hdr("8.8.8.8"), &peer(), false), "127.0.0.1");
    }

    #[test]
    fn a_direct_client_cannot_forge_its_address() {
        /* Trusted, but the peer is not the proxy on this machine. */
        let direct = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7)), 5000);
        assert_eq!(client_ip_for(&hdr("8.8.8.8"), &direct, true), "203.0.113.7");
    }

    #[test]
    fn a_trusted_proxy_reveals_the_client() {
        /* And the reason to turn it on: behind a proxy every peer otherwise
         * arrives as loopback, which is private, so nobody gets a flag. */
        assert_eq!(client_ip_for(&hdr("8.8.8.8"), &peer(), true), "8.8.8.8");
    }

    #[test]
    fn the_rightmost_entry_is_the_client() {
        /* Our nginx overwrites the header with the one address it sees. An
         * appended chain starts with whatever the client sent, so only the
         * last entry (written by the proxy next to us) is trusted. */
        assert_eq!(
            client_ip_for(&hdr("1.2.3.4, 8.8.8.8"), &peer(), true),
            "8.8.8.8"
        );
    }

    #[test]
    fn a_missing_or_empty_header_falls_back_to_the_peer() {
        assert_eq!(client_ip_for(&HeaderMap::new(), &peer(), true), "127.0.0.1");
        assert_eq!(client_ip_for(&hdr("   "), &peer(), true), "127.0.0.1");
        assert_eq!(client_ip_for(&hdr("10.0.0.1, "), &peer(), true), "127.0.0.1");
    }

    #[test]
    fn a_deployment_that_installs_nothing_still_gets_flags() {
        /* The whole point of the built-in table. This is the DEFAULT
         * configuration -- no GEOIP_DB_PATH, nothing downloaded -- and it has
         * to answer, or flags remain a per-deployment setup step. */
        let hub = WsLobbyHub::with_geoip(None);
        assert_eq!(hub.country_for("8.8.8.8"), "US");
    }

    #[test]
    fn private_and_malformed_addresses_still_have_no_country() {
        /* The built-in table must not change this: a LAN peer has no country,
         * and neither does a string that is not an address. */
        let hub = WsLobbyHub::with_geoip(None);
        assert_eq!(hub.country_for("127.0.0.1"), "");
        assert_eq!(hub.country_for("192.168.1.4"), "");
        assert_eq!(hub.country_for("10.0.0.7"), "");
        assert_eq!(hub.country_for("::1"), "");
        assert_eq!(hub.country_for("not-an-ip"), "");
        assert_eq!(hub.country_for(""), "");
    }

    #[test]
    fn a_bad_database_path_falls_back_instead_of_failing() {
        /* A mistyped GEOIP_DB_PATH used to mean no flags at all. It now costs
         * accuracy, not the feature -- and the server still starts. */
        let hub = WsLobbyHub::with_geoip(Some("/nonexistent/GeoLite2-Country.mmdb"));
        assert_eq!(hub.country_for("8.8.8.8"), "US");
        assert_eq!(hub.country_for("127.0.0.1"), "");
    }
}

#[cfg(test)]
mod game_scope_tests {
    use super::*;

    fn hub_inner() -> HubInner {
        HubInner::default()
    }

    fn client(g: &mut HubInner, id: &str, game: &str, lobby: Option<&str>) {
        let (tx, _rx) = broadcast::channel(4);
        g.clients.insert(
            id.to_string(),
            ClientMeta {
                player_id: id.to_string(),
                display_name: id.to_string(),
                account: None,
                peer_ip: "127.0.0.1".into(),
                country: String::new(),
                game_name: game.to_string(),
                lobby_id: lobby.map(str::to_string),
                pending_mod_lobby: None,
                blocks: Default::default(),
            probe_rtt_ms: -1,
            signal_bucket: SignalBucket::default(),
            buckets: Default::default(),
            last_active: Instant::now(),
                tx,
            },
        );
    }

    fn seat(g: &mut HubInner, lobby_id: &str, index: usize, player_id: &str, name: &str) {
        let l = g.lobbies.get_mut(lobby_id).unwrap();
        l.slots[index] = Some(Slot {
            player_id: player_id.into(),
            display_name: name.into(),
            ready: false,
            bios_offer: None,
            mod_offer: None,
            memcard_offer: None,
            country: String::new(),
            ice_path: None,
            ice_path_at: None,
            local_of: None,
        });
    }

    fn seat_name(g: &HubInner, lobby_id: &str, index: usize) -> String {
        g.lobbies[lobby_id].slots[index]
            .as_ref()
            .map(|s| s.display_name.clone())
            .unwrap_or_default()
    }

    fn lobby(g: &mut HubInner, id: &str, game: &str) {
        g.lobbies.insert(
            id.to_string(),
            Lobby {
                lobby_id: id.into(),
                name: id.into(),
                game_name: game.into(),
                game_version: "9.9.9".into(),
                disc_fp: String::new(),
                host_player_id: String::new(),
                host_bind: String::new(),
                host_endpoint: String::new(),
                lan_endpoints: Vec::new(),
                guest_endpoint: String::new(),
                password_hash: None,
                password_salt: None,
                max_slots: 2,
                session_id: 1,
                slots: vec![None; 2],
                allow_spectators: false,
                spectators: Vec::new(),
                match_caps: None,
                relay_host_player_id: String::new(),
                started: false,
                late_join: false,
                in_match: false,
                match_players: Vec::new(),
                playing: false,
                started_at: None,
                run_kind: None,
                direct_run: false,
                refused_why: None,
                lead_request: None,
                lead_declined: HashMap::new(),
                swap_asks: HashMap::new(),
                kicked: HashMap::new(),
                pw_failures: HashMap::new(),
                relay_idle_since: None,
                last_launch: None,
                automatch: false,
            },
        );
    }

    fn seat_path(g: &mut HubInner, lid: &str, i: usize, pid: &str, path: Option<&str>, age_s: u64) {
        let at = Instant::now().checked_sub(std::time::Duration::from_secs(age_s));
        g.lobbies.get_mut(lid).unwrap().slots[i] = Some(Slot {
            player_id: pid.into(),
            display_name: pid.into(),
            ready: false,
            bios_offer: None,
            mod_offer: None,
            memcard_offer: None,
            country: String::new(),
            ice_path: path.map(String::from),
            ice_path_at: path.and(at),
            local_of: None,
        });
    }

    #[test]
    fn a_match_needs_the_ask_an_endpoint_and_every_guest_direct() {
        let mut g = hub_inner();
        lobby(&mut g, "L", "Pokemon Stadium");
        let host_caps = Some(json!({ "relay": "host" }));
        {
            let l = g.lobbies.get_mut("L").unwrap();
            l.host_player_id = "h".into();
            l.host_endpoint = "203.0.113.5:7777".into();
        }
        seat_path(&mut g, "L", 0, "h", None, 0);
        seat_path(&mut g, "L", 1, "g", Some("direct"), 1);
        let l = &g.lobbies["L"];
        assert_eq!(host_relay_decision(l, &None), Err("no_host_relay_ask"), "no ask: no match");
        assert_eq!(host_relay_decision(l, &host_caps), Ok("host_relay"), "asked and proven");

        seat_path(&mut g, "L", 1, "g", Some("fail"), 1);
        assert_eq!(host_relay_decision(&g.lobbies["L"], &host_caps), Err("host_relay_unproven"));
        seat_path(&mut g, "L", 1, "g", None, 0);
        assert_eq!(host_relay_decision(&g.lobbies["L"], &host_caps), Err("host_relay_unproven"));
        seat_path(&mut g, "L", 1, "g", Some("direct"), 600);
        assert_eq!(
            host_relay_decision(&g.lobbies["L"], &host_caps),
            Err("host_relay_unproven"),
            "a stale report"
        );
        seat_path(&mut g, "L", 1, "g", Some("direct"), 1);
        {
            // A spectator in the gallery: nothing here can mute it.
            let l = g.lobbies.get_mut("L").unwrap();
            l.spectators = vec![Some(Slot {
                player_id: "s".into(),
                display_name: "s".into(),
                ready: false,
                bios_offer: None,
                mod_offer: None,
                memcard_offer: None,
                country: String::new(),
                ice_path: None,
                ice_path_at: None,
                local_of: None,
            })];
        }
        assert_eq!(host_relay_decision(&g.lobbies["L"], &host_caps), Err("host_relay_spectators"));
        g.lobbies.get_mut("L").unwrap().spectators.clear();
        assert_eq!(host_relay_decision(&g.lobbies["L"], &host_caps), Ok("host_relay"));
        g.lobbies.get_mut("L").unwrap().host_endpoint.clear();
        assert_eq!(host_relay_decision(&g.lobbies["L"], &host_caps), Err("host_relay_no_endpoint"));
    }

    #[test]
    fn two_players_the_host_relay_cannot_carry_fall_back_to_ice() {
        let mut g = hub_inner();
        lobby(&mut g, "L", "Pokemon Stadium");
        let host_caps = Some(json!({ "relay": "host" }));
        {
            let l = g.lobbies.get_mut("L").unwrap();
            l.host_player_id = "h".into();
            l.host_endpoint = "203.0.113.5:7777".into();
        }
        seat_path(&mut g, "L", 0, "h", None, 0);
        seat_path(&mut g, "L", 1, "g", Some("direct"), 1);
        assert_eq!(
            start_transport(&g.lobbies["L"], &host_caps, true),
            Ok((StartTransport::Host, "host_relay")),
            "the host relay is preferred when the guest reaches it"
        );

        seat_path(&mut g, "L", 1, "g", Some("fail"), 1);
        assert_eq!(
            start_transport(&g.lobbies["L"], &host_caps, true),
            Ok((StartTransport::Ice, "host_relay_unproven")),
            "a guest that cannot reach the host uses ICE"
        );
        assert_eq!(
            start_transport(&g.lobbies["L"], &host_caps, false),
            Err("host_relay_unproven"),
            "without allow_ice the refusal stands"
        );
        assert_eq!(
            start_transport(&g.lobbies["L"], &None, true),
            Ok((StartTransport::Ice, "no_host_relay_ask")),
            "a room that never asked for the host relay uses ICE"
        );
        g.lobbies.get_mut("L").unwrap().host_endpoint.clear();
        assert_eq!(
            start_transport(&g.lobbies["L"], &host_caps, true),
            Ok((StartTransport::Ice, "host_relay_no_endpoint")),
            "no public endpoint found uses ICE"
        );

        // ICE carries one pair and cannot mute a gallery.
        g.lobbies.get_mut("L").unwrap().host_endpoint = "203.0.113.5:7777".into();
        g.lobbies.get_mut("L").unwrap().spectators = vec![Some(Slot {
            player_id: "s".into(),
            display_name: "s".into(),
            ready: false,
            bios_offer: None,
            mod_offer: None,
            memcard_offer: None,
            country: String::new(),
            ice_path: None,
            ice_path_at: None,
            local_of: None,
        })];
        assert_eq!(
            start_transport(&g.lobbies["L"], &host_caps, true),
            Err("host_relay_spectators")
        );
        g.lobbies.get_mut("L").unwrap().spectators.clear();
        {
            let l = g.lobbies.get_mut("L").unwrap();
            l.max_slots = 3;
            l.slots.push(None);
        }
        seat_path(&mut g, "L", 2, "g2", Some("fail"), 1);
        assert_eq!(
            start_transport(&g.lobbies["L"], &host_caps, true),
            Err("ice_needs_two_players")
        );
    }

    /// An automatch room has no host, so the chosen relay seat is the one that
    /// needs no proof and the OTHER seat is the one that must have it.
    #[test]
    fn a_client_may_only_advertise_its_own_address() {
        // A public client: only its own address, as an IP literal.
        assert!(endpoint_is_clients_own("198.51.100.7:7777", "198.51.100.7"));
        assert!(endpoint_is_clients_own("198.51.100.7:7777", "::ffff:198.51.100.7"));
        assert!(!endpoint_is_clients_own("203.0.113.9:7777", "198.51.100.7"), "a third party");
        assert!(!endpoint_is_clients_own("victim.example:7777", "198.51.100.7"), "a name");
        assert!(!endpoint_is_clients_own("198.51.100.7:7777", ""), "no known peer");
        // A client the server sees on the LAN is local already.
        assert!(endpoint_is_clients_own("203.0.113.9:7777", "192.168.66.20"));
        assert!(endpoint_is_clients_own("203.0.113.9:7777", "127.0.0.1"));
        assert!(!endpoint_is_clients_own("victim.example:7777", "192.168.66.20"), "still no names");
    }

    #[test]
    fn a_bind_string_cannot_smuggle_a_third_partys_address() {
        assert_eq!(own_endpoint("0.0.0.0:7777", "198.51.100.7"), "198.51.100.7:7777");
        assert_eq!(own_endpoint("203.0.113.9:7777", "198.51.100.7"), "198.51.100.7:7777");
        assert_eq!(own_endpoint("198.51.100.7:7777", "198.51.100.7"), "198.51.100.7:7777");
    }

    #[test]
    fn an_automatch_relay_seat_is_exempt_and_the_other_must_prove() {
        let mut g = hub_inner();
        lobby(&mut g, "L", "Pokemon Stadium");
        let caps = Some(json!({ "relay": "host" }));
        {
            let l = g.lobbies.get_mut("L").unwrap();
            l.host_player_id = String::new();
            l.relay_host_player_id = "r".into();
            l.host_endpoint = "203.0.113.5:7777".into();
        }
        seat_path(&mut g, "L", 0, "g", None, 0);
        seat_path(&mut g, "L", 1, "r", None, 0);
        assert_eq!(
            host_relay_decision(&g.lobbies["L"], &caps),
            Err("host_relay_unproven"),
            "the guest has not proven it reaches the relay"
        );
        seat_path(&mut g, "L", 0, "g", Some("direct"), 1);
        assert_eq!(host_relay_decision(&g.lobbies["L"], &caps), Ok("host_relay"));
    }

    fn ice_caps() -> Option<Value> {
        Some(json!({ "relay": "host", "relay_via": "ice" }))
    }

    #[test]
    fn ice_mode_needs_no_endpoint_but_every_guest_direct() {
        let mut g = hub_inner();
        lobby(&mut g, "L", "G");
        g.lobbies.get_mut("L").unwrap().host_player_id = "h".into();
        seat_path(&mut g, "L", 0, "h", None, 0);
        seat_path(&mut g, "L", 1, "g", Some("direct"), 1);
        assert!(g.lobbies["L"].host_endpoint.is_empty());
        assert_eq!(host_relay_decision(&g.lobbies["L"], &ice_caps()), Ok("host_relay"));
        // Legacy caps with the same empty endpoint keep today's refusal.
        assert_eq!(
            host_relay_decision(&g.lobbies["L"], &Some(json!({ "relay": "host" }))),
            Err("host_relay_no_endpoint")
        );
        assert_eq!(host_relay_decision(&g.lobbies["L"], &None), Err("no_host_relay_ask"));
        // relay_via alone is not an ask.
        assert_eq!(
            host_relay_decision(&g.lobbies["L"], &Some(json!({ "relay_via": "ice" }))),
            Err("no_host_relay_ask")
        );
    }

    #[test]
    fn ice_mode_refuses_unproven_guests_but_carries_spectators() {
        let mut g = hub_inner();
        lobby(&mut g, "L", "G");
        g.lobbies.get_mut("L").unwrap().host_player_id = "h".into();
        seat_path(&mut g, "L", 0, "h", None, 0);
        for (path, age) in [(Some("fail"), 1), (Some("relay"), 1), (None, 0), (Some("direct"), 600)] {
            seat_path(&mut g, "L", 1, "g", path, age);
            assert_eq!(
                host_relay_decision(&g.lobbies["L"], &ice_caps()),
                Err("host_relay_unproven"),
                "{path:?} age {age}"
            );
        }
        seat_path(&mut g, "L", 1, "g", Some("direct"), 1);
        g.lobbies.get_mut("L").unwrap().spectators = vec![Some(Slot {
            player_id: "s".into(),
            display_name: "s".into(),
            ready: false,
            bios_offer: None,
            mod_offer: None,
            memcard_offer: None,
            country: String::new(),
            ice_path: None,
            ice_path_at: None,
            local_of: None,
        })];
        /* a proven 2-seat ICE room may carry watchers on the host's hub */
        assert_eq!(host_relay_decision(&g.lobbies["L"], &ice_caps()), Ok("host_relay"));
    }

    #[test]
    fn ice_mode_rooms_of_three_or_more_need_no_path_proof() {
        let mut g = hub_inner();
        lobby(&mut g, "L", "G");
        {
            let l = g.lobbies.get_mut("L").unwrap();
            l.host_player_id = "h".into();
            l.max_slots = 4;
            while l.slots.len() < 4 {
                l.slots.push(None);
            }
        }
        seat_path(&mut g, "L", 0, "h", None, 0);
        seat_path(&mut g, "L", 1, "g1", Some("direct"), 1);
        seat_path(&mut g, "L", 2, "g2", None, 0);
        seat_path(&mut g, "L", 3, "g3", None, 0);
        assert_eq!(host_relay_decision(&g.lobbies["L"], &ice_caps()), Ok("host_relay"));
        assert_eq!(
            start_transport(&g.lobbies["L"], &ice_caps(), true),
            Ok((StartTransport::Host, "host_relay"))
        );
        // Legacy (non-ICE) caps keep today's refusal.
        assert_eq!(
            host_relay_decision(&g.lobbies["L"], &Some(json!({ "relay": "host" }))),
            Err("host_relay_no_endpoint")
        );
        // Spectators ride the host's ICE hub (NHL94: watchers of any room).
        g.lobbies.get_mut("L").unwrap().spectators = vec![Some(Slot {
            player_id: "s".into(),
            display_name: "s".into(),
            ready: false,
            bios_offer: None,
            mod_offer: None,
            memcard_offer: None,
            country: String::new(),
            ice_path: None,
            ice_path_at: None,
            local_of: None,
        })];
        assert_eq!(host_relay_decision(&g.lobbies["L"], &ice_caps()), Ok("host_relay"));
    }

    #[test]
    fn the_signal_bucket_allows_a_burst_then_refills() {
        let mut b = SignalBucket::default();
        let t0 = Instant::now();
        for i in 0..60 {
            assert!(b.allow(t0), "burst {i}");
        }
        assert!(!b.allow(t0), "burst spent");
        assert!(b.allow(t0 + std::time::Duration::from_millis(100)), "refilled ~6");
    }

    #[test]
    fn the_recorded_title_is_the_scope() {
        let mut g = hub_inner();
        client(&mut g, "a", "Crash Bash", None);
        assert_eq!(game_scope_for(&g, "a"), "Crash Bash");
    }

    #[test]
    fn a_client_that_never_said_its_title_falls_back_to_its_room() {
        /* This is the case that answered `no_game`: a client seated in a
         * room, chatting before it ever sent a `list`. */
        let mut g = hub_inner();
        lobby(&mut g, "L", "Gundam Wing");
        client(&mut g, "a", "", Some("L"));
        assert_eq!(game_scope_for(&g, "a"), "Gundam Wing");
    }

    #[test]
    fn nothing_anywhere_is_still_no_scope() {
        let mut g = hub_inner();
        client(&mut g, "a", "", None);
        assert_eq!(game_scope_for(&g, "a"), "");
        assert_eq!(game_scope_for(&g, "nobody"), "");
    }

    #[test]
    fn the_scope_is_the_title_and_never_the_version() {
        /* Two builds of one game are one audience. The lobby list may hide
         * one from the other (strict version filtering), but the chat and
         * the players-online list must not split along that line. */
        let mut g = hub_inner();
        lobby(&mut g, "old", "Crash Bash");
        lobby(&mut g, "new", "Crash Bash");
        g.lobbies.get_mut("old").unwrap().game_version = "0.1.0".into();
        g.lobbies.get_mut("new").unwrap().game_version = "0.2.0".into();
        client(&mut g, "a", "", Some("old"));
        client(&mut g, "b", "", Some("new"));
        client(&mut g, "c", "Crash Bash", None);
        assert_eq!(game_scope_for(&g, "a"), game_scope_for(&g, "b"));
        assert_eq!(game_scope_for(&g, "a"), game_scope_for(&g, "c"));
    }

    #[test]
    fn a_rename_reaches_the_seat_and_the_hub_row() {
        /* The bug this covers: a rename only ever reached the server in the
         * first hello, so the players-online list and the seat both kept the
         * name the player first typed until the next reconnect. */
        let mut g = hub_inner();
        lobby(&mut g, "L", "Crash Bash");
        client(&mut g, "a", "Crash Bash", Some("L"));
        seat(&mut g, "L", 0, "a", "Alex");

        let (accepted, renamed) = apply_identity(&mut g, "a", Some("Zephyr".into()), None);
        assert_eq!(accepted, "Zephyr");
        assert_eq!(renamed.as_deref(), Some("L"));
        assert_eq!(seat_name(&g, "L", 0), "Zephyr");
        assert_eq!(g.clients["a"].display_name, "Zephyr");
    }

    #[test]
    fn renaming_onto_a_name_the_room_has_deduplicates() {
        let mut g = hub_inner();
        lobby(&mut g, "L", "Crash Bash");
        client(&mut g, "a", "Crash Bash", Some("L"));
        client(&mut g, "b", "Crash Bash", Some("L"));
        seat(&mut g, "L", 0, "a", "Alex");
        seat(&mut g, "L", 1, "b", "Marisa");

        let (accepted, renamed) = apply_identity(&mut g, "a", Some("Marisa".into()), None);
        assert_eq!(accepted, "Marisa (2)");
        assert_eq!(renamed.as_deref(), Some("L"));
        assert_eq!(seat_name(&g, "L", 0), "Marisa (2)");
        /* The hub row matches the seat, or one player reads as two names. */
        assert_eq!(g.clients["a"].display_name, "Marisa (2)");
        assert_eq!(seat_name(&g, "L", 1), "Marisa");
    }

    #[test]
    fn renaming_while_unseated_still_updates_the_hub_row() {
        let mut g = hub_inner();
        client(&mut g, "a", "Crash Bash", None);
        let (accepted, renamed) = apply_identity(&mut g, "a", Some("Zephyr".into()), None);
        assert_eq!(accepted, "Zephyr");
        assert!(renamed.is_none());
        assert_eq!(g.clients["a"].display_name, "Zephyr");
    }

    #[test]
    fn a_hello_that_renames_nothing_moves_nothing() {
        /* Re-sending the same name must not spam the room with updates. */
        let mut g = hub_inner();
        lobby(&mut g, "L", "Crash Bash");
        client(&mut g, "a", "Crash Bash", Some("L"));
        seat(&mut g, "L", 0, "a", "Alex");
        let (accepted, renamed) = apply_identity(&mut g, "a", Some("Alex".into()), None);
        assert_eq!(accepted, "Alex");
        assert!(renamed.is_none());
    }

    #[test]
    fn a_hello_carrying_only_a_title_leaves_the_name_alone() {
        let mut g = hub_inner();
        client(&mut g, "a", "", None);
        g.clients.get_mut("a").unwrap().display_name = "Alex".into();
        let (accepted, _) = apply_identity(&mut g, "a", None, Some("Crash Bash".into()));
        assert_eq!(accepted, "Alex");
        assert_eq!(g.clients["a"].game_name, "Crash Bash");
    }

    #[test]
    fn different_titles_do_not_share_a_room() {
        let mut g = hub_inner();
        client(&mut g, "a", "Crash Bash", None);
        client(&mut g, "b", "Gundam Wing", None);
        assert_ne!(game_scope_for(&g, "a"), game_scope_for(&g, "b"));
    }
}

#[cfg(test)]
mod spectator_tests {
    use super::*;

    fn slot(name: &str) -> Slot {
        Slot {
            player_id: name.to_string(),
            display_name: name.to_string(),
            ready: false,
            bios_offer: None,
            mod_offer: None,
            memcard_offer: None,
            country: String::new(),
            ice_path: None,
            ice_path_at: None,
            local_of: None,
        }
    }

    fn lobby(players: usize, spectators: usize) -> Lobby {
        Lobby {
            lobby_id: "L".into(),
            name: "L".into(),
            game_name: "G".into(),
            game_version: String::new(),
            disc_fp: String::new(),
            host_player_id: "host".into(),
            host_bind: String::new(),
            host_endpoint: String::new(),
            lan_endpoints: Vec::new(),
            guest_endpoint: String::new(),
            password_hash: None,
            password_salt: None,
            max_slots: players,
            session_id: 1,
            slots: vec![None; players],
            allow_spectators: spectators > 0,
            spectators: vec![None; spectators],
            match_caps: None,
            relay_host_player_id: String::new(),
            started: false,
            late_join: false,
            in_match: false,
            match_players: Vec::new(),
            playing: false,
            started_at: None,
            run_kind: None,
                direct_run: false,
            refused_why: None,
            lead_request: None,
            lead_declined: HashMap::new(),
                swap_asks: HashMap::new(),
            kicked: HashMap::new(),
            pw_failures: HashMap::new(),
            relay_idle_since: None,
            last_launch: None,
            automatch: false,
        }
    }

    fn test_client(id: &str) -> ClientMeta {
        let (tx, _rx) = broadcast::channel(4);
        ClientMeta {
            player_id: id.to_string(),
            display_name: id.to_string(),
            account: None,
            peer_ip: "127.0.0.1".into(),
            country: String::new(),
            game_name: "G".into(),
            lobby_id: None,
            pending_mod_lobby: None,
            blocks: Default::default(),
            probe_rtt_ms: -1,
            signal_bucket: SignalBucket::default(),
            buckets: Default::default(),
            last_active: Instant::now(),
            tx,
        }
    }

    pub(super) fn test_state(hub: WsLobbyHub) -> crate::AppState {
        crate::AppState {
            pool: sqlx::SqlitePool::connect_lazy("sqlite::memory:").unwrap(),
            config: std::sync::Arc::new(crate::config::Config::default()),
            rooms: Default::default(),
            signals: Default::default(),
            ws_lobby: hub,
            ws_relay: Default::default(),
            rom_cache: crate::rom_cache::RomCache::new(None, std::time::Duration::from_secs(60), 4),
            discord_logins: Default::default(),
            discord_challenges: Default::default(),
            http: reqwest::Client::new(),
            automatch_rulesets: Default::default(),
            automatch: Default::default(),
            debug: false,
        }
    }

    fn hub_with(l: Lobby) -> HubInner {
        let mut g = HubInner::default();
        g.lobbies.insert(l.lobby_id.clone(), l);
        g
    }

    #[test]
    fn late_launch_only_for_a_running_late_join_room() {
        let mut l = lobby(4, 4);
        *l.seat_mut(0).unwrap() = Some(slot("host"));
        *l.seat_mut(1).unwrap() = Some(slot("g1"));
        l.last_launch = Some(json!({"op": "launch", "session_id": 7, "slots": [], "spectators": []}));
        /* not a late-join room: nothing */
        l.in_match = true;
        assert!(late_launch_json(&hub_with(l.clone()), "L").is_none());
        /* late-join room, match not running: nothing */
        l.late_join = true;
        l.in_match = false;
        assert!(late_launch_json(&hub_with(l.clone()), "L").is_none());
        /* running: the same launch, `late`, with the gallery as it is now */
        l.in_match = true;
        *l.seat_mut(spectator_seat(0)).unwrap() = Some(slot("joiner"));
        let msg: Value = serde_json::from_str(&late_launch_json(&hub_with(l), "L").unwrap()).unwrap();
        assert_eq!(msg["op"], "launch");
        assert_eq!(msg["late"], true);
        assert_eq!(msg["session_id"], 7);
        assert_eq!(msg["spectator_count"], 1);
        assert_eq!(msg["spectators"][0]["player_id"], "joiner");
    }

    #[test]
    fn a_join_in_a_running_late_join_room_is_a_spectator() {
        let mut g = HubInner::default();
        let mut l = lobby(4, 4);
        l.late_join = true;
        l.in_match = true;
        *l.seat_mut(0).unwrap() = Some(slot("host"));
        *l.seat_mut(1).unwrap() = Some(slot("g1"));
        l.slots[1].as_mut().unwrap().ready = true;
        g.lobbies.insert("L".into(), l);
        g.clients.insert("late".into(), test_client("late"));
        match seat_joiner_locked(&mut g, "L", "late", "127.0.0.1", "0.0.0.0:0", None, None) {
            SeatResult::Ok { slot, .. } => assert!(is_spectator_seat(slot), "gallery, not seat 2"),
            _ => panic!("join refused"),
        }
        /* the players' ready is NOT cleared (nothing is being launched) */
        assert!(g.lobbies["L"].slots[1].as_ref().unwrap().ready);
        /* without join in progress a running match still never hands a
         * joiner a free player seat (it had no wire slot in the session) */
        g.lobbies.get_mut("L").unwrap().late_join = false;
        g.lobbies.get_mut("L").unwrap().in_match = false;
        g.lobbies.get_mut("L").unwrap().playing = true;
        g.clients.insert("p".into(), test_client("p"));
        match seat_joiner_locked(&mut g, "L", "p", "127.0.0.1", "0.0.0.0:0", None, None) {
            SeatResult::Ok { slot, .. } => assert!(is_spectator_seat(slot)),
            _ => panic!("join refused"),
        }
        /* and once the match is over, the free player seat again */
        g.lobbies.get_mut("L").unwrap().playing = false;
        g.clients.insert("q".into(), test_client("q"));
        match seat_joiner_locked(&mut g, "L", "q", "127.0.0.1", "0.0.0.0:0", None, None) {
            SeatResult::Ok { slot, .. } => assert!(!is_spectator_seat(slot)),
            _ => panic!("join refused"),
        }
    }

    #[test]
    fn a_late_join_gallery_may_negotiate_ice_and_may_stay_for_the_start() {
        let mut l = lobby(4, 4);
        *l.seat_mut(0).unwrap() = Some(slot("host"));
        *l.seat_mut(1).unwrap() = Some(slot("g1"));
        *l.seat_mut(2).unwrap() = Some(slot("g2"));
        *l.seat_mut(spectator_seat(0)).unwrap() = Some(slot("s"));
        /* Over the host's ICE agents a gallery rides the hub, late join or not;
         * a plain UDP host relay has no spectator path unless it is late join. */
        let caps = Some(json!({"relay": "host", "relay_via": "ice"}));
        assert_eq!(host_relay_decision(&l, &caps), Ok("host_relay"));
        l.host_endpoint = "203.0.113.1:7777".into();
        let udp = Some(json!({"relay": "host"}));
        assert_eq!(host_relay_decision(&l, &udp), Err("host_relay_spectators"));
        l.late_join = true;
        assert_eq!(host_relay_decision(&l, &caps), Ok("host_relay"));
    }

    /* ---- server-hosted rooms ---- */

    #[test]
    fn caps_host_is_kept_for_server_and_player_and_dropped_otherwise() {
        let k = |v: Value| sanitize_match_caps(Some(v)).unwrap();
        assert_eq!(k(json!({"host": "player"}))["host"], "player");
        let c = k(json!({"host": "server"}));
        assert_eq!(c["host"], "server");
        /* a server-hosted room is reachable only through this server's relay */
        assert_eq!(c["relay_via"], "server");
        assert_eq!(k(json!({"host": "server", "relay_via": "ice"}))["relay_via"], "server");
        for bad in [json!("Server"), json!(1), json!(null), json!({"a": 1}), json!("")] {
            let c = k(json!({"host": bad}));
            assert!(c.get("host").is_none(), "{c}");
            assert_eq!(c["relay_via"], "ice");
        }
        assert!(k(json!({})).get("host").is_none());
        assert!(caps_server_host(&Some(json!({"host": "server"}))));
        assert!(!caps_server_host(&Some(json!({"host": "player"}))));
        let stripped = strip_server_host(Some(json!({"host": "server", "x": 1}))).unwrap();
        assert_eq!(stripped["host"], "player");
        assert_eq!(stripped["x"], 1);
    }

    fn server_room() -> Lobby {
        let mut l = lobby(4, 2);
        l.match_caps = sanitize_match_caps(Some(json!({"relay": "host", "host": "server"})));
        l.started = true;
        *l.seat_mut(0).unwrap() = Some(slot("host"));
        *l.seat_mut(2).unwrap() = Some(slot("g2"));
        *l.seat_mut(spectator_seat(0)).unwrap() = Some(slot("spec"));
        l
    }

    #[test]
    fn a_server_hosted_room_puts_every_human_at_seat_plus_one() {
        let l = server_room();
        /* the creator is a plain guest at slot 1, not the relay host */
        assert_eq!(l.relay_slot_for("host"), Ok((1, false)));
        assert_eq!(l.relay_slot_for("g2"), Ok((3, false)));
        assert_eq!(l.relay_slot_for("spec"), Err("spectator"));
        assert_eq!(l.relay_slot_for("nobody"), Err("bad_seat"));
        /* a player-hosted room is unchanged: slot = seat, host at seat 0 */
        let mut p = server_room();
        p.match_caps = sanitize_match_caps(Some(json!({"relay_via": "server"})));
        assert_eq!(p.relay_slot_for("host"), Ok((0, true)));
        assert_eq!(p.relay_slot_for("g2"), Ok((2, false)));
        /* ...and still needs the relay host at seat 0 */
        *p.seat_mut(0).unwrap() = None;
        *p.seat_mut(1).unwrap() = Some(slot("host"));
        assert_eq!(p.relay_slot_for("g2"), Err("bad_seat"));
    }

    fn alive(pid: &str) -> bool {
        std::process::Command::new("kill")
            .args(["-0", pid])
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    async fn wait_for_file(p: &std::path::Path) -> String {
        for _ in 0..100 {
            if let Ok(t) = std::fs::read_to_string(p) {
                if !t.is_empty() && (p.extension().map_or(true, |e| e != "json") || t.ends_with('}')) {
                    return t;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("{} never appeared", p.display());
    }

    /// Start a server-hosted room whose "node" is `node` running `launcher`,
    /// check the launch, the child's stdin, then destroy and check it died.
    async fn run_spawn_case(tag: &str, node: &str, launcher: &str, dir: &std::path::Path) {
        let mut cfg = crate::config::Config::default();
        cfg.bind_addr = "0.0.0.0:18765".into();
        cfg.host_node = node.into();
        cfg.host_launcher = Some(launcher.into());
        cfg.host_rom = Some("/roms/nhl94.bin".into());
        cfg.host_log_dir = dir.to_string_lossy().into_owned();
        cfg.server_host_available = true;
        let mut l = lobby(4, 0);
        l.match_caps = sanitize_match_caps(Some(json!({"relay": "host", "host": "server"})));
        *l.seat_mut(0).unwrap() = Some(slot("host"));
        *l.seat_mut(1).unwrap() = Some(slot("g1"));
        let (mut hub, mut rx) = hub_with_clients(l, &["host", "g1"]).await;
        hub.server_host = true;
        let mut state = test_state(hub.clone());
        state.config = std::sync::Arc::new(cfg);
        start_lobby(&state, "L", None, Some("host"), true).await.unwrap();

        let launch = drain(rx.get_mut("g1").unwrap())
            .into_iter()
            .find(|m| m["op"] == "launch")
            .expect("launch");
        assert_eq!(launch["server_host"], true, "{tag}");
        assert_eq!(launch["slots"].as_array().unwrap().len(), 2);
        assert_eq!(launch["slots"][1]["slot"], 1, "slots stay lobby seats");
        let sid = launch["session_id"].as_u64().unwrap();

        let input: Value =
            serde_json::from_str(&wait_for_file(&dir.join(format!("{tag}.stdin.json"))).await)
                .expect("stdin is one JSON object");
        assert_eq!(input["launch"], launch, "{tag}: the exact launch object");
        assert_eq!(input["rom"], "/roms/nhl94.bin");
        assert_eq!(input["lobby_id"], "L");
        assert_eq!(input["session_id"], sid);
        let url = input["relay_url"].as_str().unwrap();
        let ticket = url.strip_prefix("ws://127.0.0.1:18765/relay?t=").expect(url);
        assert_eq!(
            state.ws_relay.ticket_info(ticket),
            Some((0, true, sid as u32)),
            "slot-0 host ticket minted"
        );
        let env = wait_for_file(&dir.join(format!("{tag}.env"))).await;
        assert!(!env.contains("JWT") && !env.contains("DATABASE"), "{env}");
        assert!(dir.join(format!("room-L-{sid}.log")).exists());
        let pid = wait_for_file(&dir.join(format!("{tag}.pid"))).await.trim().to_string();
        assert!(alive(&pid), "{tag}: child should run");
        assert_eq!(hub.inner.lock().await.host_children.len(), 1);

        /* a re-start replaces the child instead of adding one */
        start_lobby(&state, "L", None, Some("host"), true).await.unwrap();
        assert_eq!(hub.inner.lock().await.host_children.len(), 1);
        for _ in 0..100 {
            if !alive(&pid) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(!alive(&pid), "{tag}: the first child must be killed on re-start");
        let pid2 = wait_for_file(&dir.join(format!("{tag}.pid"))).await.trim().to_string();

        destroy_lobby(&state, "L").await;
        assert!(!alive(&pid2), "{tag}: destroy must kill and reap the child");
        assert!(hub.inner.lock().await.host_children.is_empty());
    }

    #[tokio::test]
    async fn a_server_hosted_start_spawns_a_child_that_destroy_kills() {
        let dir = std::env::temp_dir().join(format!("nhl94-host-test-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        /* A stand-in for `node`: ignores its arguments, records the pid, the
         * environment and stdin, then idles like a running match. */
        let fake = dir.join("fakenode.sh");
        std::fs::write(
            &fake,
            "#!/bin/sh\necho $$ > fake.pid.tmp; mv fake.pid.tmp fake.pid\nenv > fake.env\n\
             cat > fake.stdin.json.tmp; mv fake.stdin.json.tmp fake.stdin.json\nexec sleep 300\n",
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let launcher = dir.join("launcher.mjs");
        std::fs::write(&launcher, "// unused by the fake node\n").unwrap();
        let sub = dir.join("fake");
        std::fs::create_dir_all(&sub).unwrap();
        run_spawn_case("fake", fake.to_str().unwrap(), launcher.to_str().unwrap(), &dir).await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A server-hosted match whose authority exits by itself (its time cap,
    /// a crash) no longer holds a running-match place; the room stays.
    #[tokio::test]
    async fn an_exited_server_host_frees_its_running_match() {
        let dir = std::env::temp_dir().join(format!("nhl94-host-test-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("quitnode.sh");
        std::fs::write(&fake, "#!/bin/sh\ncat > /dev/null\nexit 0\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.bind_addr = "0.0.0.0:18765".into();
        cfg.host_node = fake.to_string_lossy().into_owned();
        cfg.host_launcher = Some("unused.mjs".into());
        cfg.host_rom = Some("/roms/nhl94.bin".into());
        cfg.host_log_dir = dir.to_string_lossy().into_owned();
        cfg.server_host_available = true;
        let mut l = lobby(4, 0);
        l.match_caps = sanitize_match_caps(Some(json!({"relay": "host", "host": "server"})));
        *l.seat_mut(0).unwrap() = Some(slot("host"));
        *l.seat_mut(1).unwrap() = Some(slot("g1"));
        let (mut hub, _rx) = hub_with_clients(l, &["host", "g1"]).await;
        hub.server_host = true;
        let mut state = test_state(hub.clone());
        state.config = std::sync::Arc::new(cfg);
        start_lobby(&state, "L", None, Some("host"), true).await.unwrap();
        let mut freed = false;
        for _ in 0..100 {
            if !hub.inner.lock().await.lobbies["L"].playing {
                freed = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(freed, "the exited authority's place was not released");
        assert!(hub.inner.lock().await.lobbies.contains_key("L"), "the room stays");
        destroy_lobby(&state, "L").await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_real_node_launcher_gets_the_same_stdin() {
        if std::process::Command::new("node").arg("--version").output().is_err() {
            eprintln!("node is not installed; skipping");
            return;
        }
        let dir = std::env::temp_dir().join(format!("nhl94-host-test-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let launcher = dir.join("launcher.mjs");
        std::fs::write(
            &launcher,
            "import fs from 'node:fs';\nfs.writeFileSync('real.pid', String(process.pid));\n\
             fs.writeFileSync('real.env', JSON.stringify(process.env));\nlet d='';\n\
             process.stdin.on('data',c=>d+=c).on('end',()=>{fs.writeFileSync('real.stdin.json',d);\
             setInterval(()=>{},1000);});\n",
        )
        .unwrap();
        run_spawn_case("real", "node", launcher.to_str().unwrap(), &dir).await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_server_hosted_room_outlives_its_creator_and_dies_with_its_last_player() {
        let mut l = server_room();
        l.started = false;
        let (hub, mut rx) = hub_with_clients(l, &["host", "g2", "spec"]).await;
        let state = test_state(hub.clone());
        /* the creator's tab closes: the match is the server's, the room
         * passes to the next seated player */
        client_leave(&state, "host").await;
        {
            let g = hub.inner.lock().await;
            let l = g.lobbies.values().next().expect("the room outlives its creator");
            assert_eq!(l.host_player_id, "g2");
            assert!(l.seat_of("host").is_none());
        }
        let m = drain(rx.get_mut("g2").unwrap());
        assert!(m.iter().any(|m| m["op"] == "lobby_update" && m["host_player_id"] == "g2"), "{m:?}");
        /* the last seated player leaves: a spectator alone is no match */
        client_leave(&state, "g2").await;
        assert!(hub.inner.lock().await.lobbies.is_empty());
    }

    #[tokio::test]
    async fn welcome_availability_gates_create() {
        let (hub, mut rx) = hub_with_clients(lobby(2, 0), &["p"]).await;
        hub.inner.lock().await.lobbies.clear();
        hub.inner.lock().await.clients.get_mut("p").unwrap().lobby_id = None;
        let msg = imsg(r#"{"op":"create","match_caps":{"host":"server"}}"#);
        handle_create(&hub, "p", "127.0.0.1", msg).await.unwrap();
        let m = drain(rx.get_mut("p").unwrap());
        assert!(m.iter().any(|m| m["code"] == "server_host_unavailable" && m["ok"] == false), "{m:?}");
        assert!(hub.inner.lock().await.lobbies.is_empty());
    }

    fn imsg(json: &str) -> InMsg {
        serde_json::from_str(json).expect("parse")
    }

    /// A hub holding one lobby, and a receiver per client id.
    async fn hub_with_clients(
        l: Lobby,
        ids: &[&str],
    ) -> (WsLobbyHub, HashMap<String, broadcast::Receiver<String>>) {
        let hub = WsLobbyHub::new();
        let mut rxs = HashMap::new();
        {
            let mut g = hub.inner.lock().await;
            for id in ids {
                let mut c = test_client(id);
                rxs.insert(id.to_string(), c.tx.subscribe());
                c.lobby_id = Some(l.lobby_id.clone());
                g.clients.insert(id.to_string(), c);
            }
            g.lobbies.insert(l.lobby_id.clone(), l);
        }
        (hub, rxs)
    }

    fn drain(rx: &mut broadcast::Receiver<String>) -> Vec<Value> {
        let mut out = Vec::new();
        while let Ok(m) = rx.try_recv() {
            out.push(serde_json::from_str(&m).unwrap());
        }
        out
    }

    /// The custom ROM handshake: only the leader uploads, members download only
    /// once the server has it, and a room whose caps and fingerprint disagree
    /// (or a lobby without a ROM cache) hands out nothing.
    #[tokio::test]
    async fn rom_tickets_follow_the_room_and_its_leader() {
        use sha2::{Digest, Sha256};
        let mut b = vec![7u8; crate::rom_cache::ROM_MIN];
        b[0x100..0x104].copy_from_slice(b"SEGA");
        let sha = hex::encode(Sha256::digest(&b));
        let mut l = lobby(4, 0);
        l.disc_fp = sha.clone();
        l.match_caps = Some(json!({ "nhl94": { "rom": { "sha": sha, "name": "Hack", "size": b.len() } } }));
        *l.seat_mut(0).unwrap() = Some(slot("host"));
        *l.seat_mut(1).unwrap() = Some(slot("g1"));
        let (hub, mut rx) = hub_with_clients(l, &["host", "g1"]).await;
        let dir = std::env::temp_dir().join(format!("romticket-test-{}", std::process::id()));
        let mut state = test_state(hub.clone());
        state.rom_cache = crate::rom_cache::RomCache::new(Some(dir.clone()), std::time::Duration::from_secs(60), 4);
        let ask = |who: &'static str, want: &'static str| {
            let state = state.clone();
            async move {
                handle_rom_ticket(&state, who, imsg(&format!(r#"{{"op":"rom_ticket","want":"{want}"}}"#)))
                    .await
                    .unwrap();
            }
        };
        let last = |rx: &mut broadcast::Receiver<String>| {
            drain(rx).into_iter().filter(|m| m["op"] == "rom_ticket").last().expect("a rom_ticket reply")
        };

        ask("g1", "download").await;
        assert_eq!(last(rx.get_mut("g1").unwrap())["error"], "rom_pending");
        ask("g1", "upload").await;
        assert_eq!(last(rx.get_mut("g1").unwrap())["error"], "not_host");
        ask("g1", "both").await;
        assert_eq!(last(rx.get_mut("g1").unwrap())["error"], "bad_want");

        ask("host", "upload").await;
        let up = last(rx.get_mut("host").unwrap());
        assert_eq!((up["ok"].clone(), up["have"].clone(), up["sha"].clone()), (json!(true), json!(false), json!(sha)));
        let tok = up["ticket"].as_str().unwrap().to_string();
        assert_eq!(state.rom_cache.store(&tok, &b), Ok(sha.clone()));
        ask("host", "upload").await;
        let again = last(rx.get_mut("host").unwrap());
        assert_eq!((again["have"].clone(), again["ticket"].clone()), (json!(true), Value::Null), "no second upload");

        ask("g1", "download").await;
        let down = last(rx.get_mut("g1").unwrap());
        assert_eq!(down["ok"], true);
        assert_eq!(state.rom_cache.fetch(down["ticket"].as_str().unwrap()).unwrap(), b);

        /* caps naming a ROM the room was not created on: not a custom ROM room */
        hub.inner.lock().await.lobbies.get_mut("L").unwrap().disc_fp = "0".repeat(64);
        ask("g1", "download").await;
        assert_eq!(last(rx.get_mut("g1").unwrap())["error"], "no_custom_rom");

        /* a lobby without a ROM cache directory */
        let off = test_state(hub.clone());
        handle_rom_ticket(&off, "host", imsg(r#"{"op":"rom_ticket","want":"upload"}"#)).await.unwrap();
        assert_eq!(last(rx.get_mut("host").unwrap())["error"], "rom_off");
        let _ = std::fs::remove_dir_all(dir);
    }

    fn running_late_room() -> Lobby {
        let mut l = lobby(4, 4);
        l.late_join = true;
        l.started = true;
        l.in_match = true;
        l.last_launch = Some(json!({"op": "launch", "session_id": 7, "slots": [], "spectators": []}));
        *l.seat_mut(0).unwrap() = Some(slot("host"));
        *l.seat_mut(1).unwrap() = Some(slot("g1"));
        *l.seat_mut(spectator_seat(0)).unwrap() = Some(slot("spec"));
        l
    }

    fn is_signalled(msgs: &[Value]) -> bool {
        msgs.iter().any(|m| m["op"] == "signal")
    }

    #[tokio::test]
    async fn a_late_gallery_signals_only_the_relay_host() {
        let (hub, mut rx) = hub_with_clients(running_late_room(), &["host", "g1", "spec"]).await;
        /* to the host: relayed */
        handle_signal(&hub, "spec", imsg(r#"{"op":"signal","type":131,"to_player_id":"host","text":"x"}"#))
            .await
            .unwrap();
        assert!(is_signalled(&drain(rx.get_mut("host").unwrap())));
        /* to another player: dropped */
        handle_signal(&hub, "spec", imsg(r#"{"op":"signal","type":131,"to_player_id":"g1","text":"x"}"#))
            .await
            .unwrap();
        /* broadcast (no target): dropped */
        handle_signal(&hub, "spec", imsg(r#"{"op":"signal","type":131,"text":"x"}"#))
            .await
            .unwrap();
        assert!(!is_signalled(&drain(rx.get_mut("g1").unwrap())));
        assert!(!is_signalled(&drain(rx.get_mut("host").unwrap())));
        /* before the match runs: still allowed, to the relay host only (the
         * host-relay waiting room proves the gallery's path before START) */
        hub.inner.lock().await.lobbies.get_mut("L").unwrap().in_match = false;
        handle_signal(&hub, "spec", imsg(r#"{"op":"signal","type":131,"to_player_id":"host","text":"x"}"#))
            .await
            .unwrap();
        assert!(is_signalled(&drain(rx.get_mut("host").unwrap())));
        handle_signal(&hub, "spec", imsg(r#"{"op":"signal","type":131,"to_player_id":"g1","text":"x"}"#))
            .await
            .unwrap();
        assert!(!is_signalled(&drain(rx.get_mut("g1").unwrap())));
        /* and a room that did not ask never let a gallery negotiate */
        {
            let mut g = hub.inner.lock().await;
            let l = g.lobbies.get_mut("L").unwrap();
            l.in_match = true;
            l.late_join = false;
        }
        handle_signal(&hub, "spec", imsg(r#"{"op":"signal","type":131,"to_player_id":"host","text":"x"}"#))
            .await
            .unwrap();
        assert!(!is_signalled(&drain(rx.get_mut("host").unwrap())));
    }

    #[tokio::test]
    async fn match_state_running_needs_a_launch_to_join() {
        let mut l = running_late_room();
        l.in_match = false;
        l.last_launch = None;
        let (hub, _rx) = hub_with_clients(l, &["host", "spec"]).await;
        handle_match_state(&test_state(hub.clone()), "host", imsg(r#"{"op":"match_state","running":true}"#))
            .await
            .unwrap();
        assert!(!hub.inner.lock().await.lobbies["L"].in_match, "no launch: refused");
        hub.inner.lock().await.lobbies.get_mut("L").unwrap().last_launch = Some(json!({"op": "launch"}));
        handle_match_state(&test_state(hub.clone()), "host", imsg(r#"{"op":"match_state","running":true}"#))
            .await
            .unwrap();
        assert!(hub.inner.lock().await.lobbies["L"].in_match);
        handle_match_state(&test_state(hub.clone()), "host", imsg(r#"{"op":"match_state","running":false}"#))
            .await
            .unwrap();
        assert!(!hub.inner.lock().await.lobbies["L"].in_match);
    }

    #[test]
    fn a_late_joiner_does_not_overwrite_the_guest_endpoint() {
        let mut g = hub_with(running_late_room());
        g.lobbies.get_mut("L").unwrap().guest_endpoint = "1.2.3.4:5".into();
        g.clients.insert("late".into(), test_client("late"));
        match seat_joiner_locked(&mut g, "L", "late", "9.9.9.9", "0.0.0.0:0", None, None) {
            SeatResult::Ok { slot, guest_endpoint, .. } => {
                assert!(is_spectator_seat(slot));
                assert_eq!(guest_endpoint, "1.2.3.4:5");
            }
            _ => panic!("join refused"),
        }
        assert_eq!(g.lobbies["L"].guest_endpoint, "1.2.3.4:5");
    }

    #[tokio::test]
    async fn a_late_gallery_member_leaving_keeps_the_guests_proof() {
        let mut l = running_late_room();
        l.guest_endpoint = "1.2.3.4:5".into();
        l.slots[1].as_mut().unwrap().ice_path = Some("direct".into());
        l.slots[1].as_mut().unwrap().ice_path_at = Some(Instant::now());
        let (hub, _rx) = hub_with_clients(l, &["host", "g1", "spec"]).await;
        let state = test_state(hub.clone());
        client_leave(&state, "spec").await;
        let g = hub.inner.lock().await;
        assert_eq!(g.lobbies["L"].guest_endpoint, "1.2.3.4:5");
        assert_eq!(g.lobbies["L"].slots[1].as_ref().unwrap().ice_path.as_deref(), Some("direct"));
        assert_eq!(g.lobbies["L"].spectator_count(), 0);
        drop(g);
        /* a PLAYER leaving still invalidates the pairing */
        client_leave(&state, "g1").await;
        let g = hub.inner.lock().await;
        assert!(g.lobbies["L"].guest_endpoint.is_empty());
    }

    /// A room ready to start on its host's relay, under another id.
    fn startable_room(id: &str) -> Lobby {
        let mut l = lobby(4, 0);
        l.lobby_id = id.into();
        l.host_player_id = format!("{id}-host");
        l.host_endpoint = "1.2.3.4:5".into();
        l.match_caps = Some(json!({"relay": "host"}));
        *l.seat_mut(0).unwrap() = Some(slot(&format!("{id}-host")));
        *l.seat_mut(1).unwrap() = Some(slot(&format!("{id}-g1")));
        l.slots[1].as_mut().unwrap().ice_path = Some("direct".into());
        l.slots[1].as_mut().unwrap().ice_path_at = Some(Instant::now());
        l
    }

    /// A room carried by this server's relay with `n` seated humans.
    fn relay_room(id: &str, n: usize) -> Lobby {
        let mut l = lobby(12, 0);
        l.lobby_id = id.into();
        l.host_player_id = format!("{id}-host");
        l.match_caps = sanitize_match_caps(Some(json!({"relay_via": "server"})));
        *l.seat_mut(0).unwrap() = Some(slot(&format!("{id}-host")));
        for i in 1..n {
            *l.seat_mut(i).unwrap() = Some(slot(&format!("{id}-g{i}")));
        }
        l
    }

    fn server_hosted_room(id: &str, n: usize) -> Lobby {
        let mut l = relay_room(id, n);
        l.match_caps = sanitize_match_caps(Some(json!({"relay_via": "server", "host": "server"})));
        l
    }

    /// Waiting rooms are free; running matches are what the server budgets.
    /// Two full player-hosted 6v6 rooms fit and a third is refused, its room
    /// staying open; a rematch of a running room fits; the host ending a
    /// match, or a room closing, frees its place.
    #[tokio::test]
    async fn starts_past_the_match_budget_are_refused() {
        let (hub, _rx) = hub_with_clients(relay_room("A", 12), &[]).await;
        {
            let mut g = hub.inner.lock().await;
            for id in ["B", "C"] {
                g.lobbies.insert(id.into(), relay_room(id, 12));
            }
        }
        let state = test_state(hub.clone());
        start_lobby(&state, "A", None, Some("A-host"), true).await.unwrap();
        start_lobby(&state, "B", None, Some("B-host"), true).await.unwrap();
        assert_eq!(
            start_lobby(&state, "C", None, Some("C-host"), true).await,
            Err("game_limit")
        );
        {
            let g = hub.inner.lock().await;
            assert_eq!(g.lobbies.len(), 3, "the refused room stays open");
            assert!(!g.lobbies["C"].playing && !g.lobbies["C"].started);
            assert_eq!(capacity_usage(&g, "").matches, 2);
            let v: Value =
                serde_json::from_str(&lobby_list_json_filtered(&g, Some("G"), None)).unwrap();
            let playing = v["lobbies"].as_array().unwrap().iter()
                .filter(|r| r["playing"] == true).count();
            assert_eq!(playing, 2, "the list says which rooms are playing");
            /* ...and what would still start: a small room, not a full one. */
            let cap = &v["capacity"];
            assert_eq!(cap["running"], 2);
            assert!(cap["player_max"].as_u64().unwrap() < 12, "{cap}");
            assert!(cap["player_max"].as_u64().unwrap() >= 4, "{cap}");
            assert_eq!(cap["player_why"], "cpu");
        }
        /* a smaller room still fits beside them */
        hub.inner.lock().await.lobbies.insert("D".into(), relay_room("D", 4));
        start_lobby(&state, "D", None, Some("D-host"), true).await.unwrap();
        destroy_lobby(&state, "D").await;
        /* a rematch replaces its own room's match */
        start_lobby(&state, "A", None, Some("A-host"), true).await.unwrap();
        /* the host says A's match ended: C may start */
        hub.inner.lock().await.clients.insert("A-host".into(), {
            let mut c = test_client("A-host");
            c.lobby_id = Some("A".into());
            c
        });
        let off: InMsg = serde_json::from_str(r#"{"op":"match_state","running":false}"#).unwrap();
        handle_match_state(&test_state(hub.clone()), "A-host", off).await.unwrap();
        start_lobby(&state, "C", None, Some("C-host"), true).await.unwrap();
        /* a room closing frees its place too */
        destroy_lobby(&state, "B").await;
        start_lobby(&state, "A", None, Some("A-host"), true).await.unwrap();
    }

    /* ---- W2: direct rooms ---- */

    fn direct_room(id: &str, n: usize) -> Lobby {
        let mut l = relay_room(id, n);
        l.match_caps = sanitize_match_caps(Some(json!({"relay_via": "server", "direct": 1})));
        l
    }

    #[test]
    fn direct_caps_are_normalised_and_stripped_for_server_hosted_rooms() {
        let k = |v: Value| sanitize_match_caps(Some(v)).unwrap();
        for yes in [json!(1), json!(true), json!(1.0)] {
            let c = k(json!({"relay_via": "server", "direct": yes}));
            assert_eq!(c["direct"], 1, "{c}");
            assert!(caps_direct(&Some(c.clone())) && start_kind(&Some(c)) == MatchKind::Ice);
        }
        for no in [json!(0), json!(false), json!(2), json!("1"), json!(null), json!([1])] {
            let c = k(json!({"direct": no}));
            assert!(c.get("direct").is_none(), "{c}");
        }
        assert!(k(json!({})).get("direct").is_none());
        let c = k(json!({"host": "server", "direct": 1}));
        assert!(c.get("direct").is_none(), "server-hosted: stripped {c}");
        assert_eq!(start_kind(&Some(c)), MatchKind::Server);
        /* still a Relay room as far as lead/rematch rules go */
        assert_eq!(match_kind(&direct_room("D", 2).match_caps), MatchKind::Relay);
    }

    #[tokio::test]
    async fn a_direct_room_starts_at_ice_cost_not_relay_cost() {
        let (hub, _rx) = hub_with_clients(relay_room("A", 12), &[]).await;
        {
            let mut g = hub.inner.lock().await;
            for id in ["B", "C"] {
                g.lobbies.insert(id.into(), relay_room(id, 12));
            }
            g.lobbies.insert("D".into(), direct_room("D", 12));
            g.lobbies.insert("E".into(), direct_room("E", 12));
        }
        let state = test_state(hub.clone());
        start_lobby(&state, "A", None, Some("A-host"), true).await.unwrap();
        start_lobby(&state, "B", None, Some("B-host"), true).await.unwrap();
        assert_eq!(
            start_lobby(&state, "C", None, Some("C-host"), true).await,
            Err("game_limit"),
            "the budget is full for relay rooms"
        );
        let before = capacity_usage(&*hub.inner.lock().await, "").est;
        /* ...but direct rooms still start, and cost nothing */
        start_lobby(&state, "D", None, Some("D-host"), true).await.unwrap();
        start_lobby(&state, "E", None, Some("E-host"), true).await.unwrap();
        let g = hub.inner.lock().await;
        assert_eq!(g.lobbies["D"].run_kind, Some(MatchKind::Ice));
        assert!(g.lobbies["D"].direct_run);
        assert!(!g.lobbies["A"].direct_run);
        let ice = g.cap.cost(MatchKind::Ice, 12);
        assert!(ice < g.cap.cost(MatchKind::Relay, 12) / 10.0, "Ice is nearly free");
        /* Off the relay a direct room costs nothing and holds no place. */
        let u = capacity_usage(&g, "");
        assert!((u.est - before).abs() < 1e-9);
        assert_eq!(u.matches, 2, "only the two relay rooms hold places");
    }

    /// The safeguard: a relay connection makes a direct room a Relay match,
    /// for good (until the relay has been idle), and tickets stay available.
    #[tokio::test]
    async fn a_direct_room_that_touches_the_relay_counts_as_relay_from_then_on() {
        let (hub, _rx) = hub_with_clients(direct_room("D", 12), &["D-g1"]).await;
        let state = test_state(hub.clone());
        start_lobby(&state, "D", None, Some("D-host"), true).await.unwrap();
        let relay_cost = hub.inner.lock().await.cap.cost(MatchKind::Relay, 12);
        let ice_cost = capacity_usage(&*hub.inner.lock().await, "").est;
        assert!(ice_cost < relay_cost);
        /* tickets are not refused for a direct room */
        let mut rx = hub.inner.lock().await.clients.get("D-g1").unwrap().tx.subscribe();
        handle_relay_ticket(&state, "D-g1").await.ok();
        /* (D-g1 is seated in the room via lobby_id only; an unseated id gets bad_seat,
         * never relay_not_requested) */
        let got: Vec<Value> = std::iter::from_fn(|| rx.try_recv().ok())
            .map(|m| serde_json::from_str(&m).unwrap())
            .collect();
        assert!(got.iter().all(|m| m["error"] != "relay_not_requested"), "{got:?}");
        /* someone appears on the relay */
        {
            let mut g = hub.inner.lock().await;
            g.relay_members.insert("D".into(), 1);
            /* costed as Relay at once, even before the next tick promotes it */
            assert!((capacity_usage(&g, "").est - relay_cost).abs() < 1e-9);
            promote_direct_on_relay(&mut g);
            assert_eq!(g.lobbies["D"].run_kind, Some(MatchKind::Relay));
            assert!(g.lobbies["D"].direct_run);
            /* the connection goes away: still a Relay match */
            g.relay_members.clear();
            assert!((capacity_usage(&g, "").est - relay_cost).abs() < 1e-9);
            /* and the idle rule now applies like any relay match */
            let t0 = Instant::now();
            assert!(release_idle_relay_matches(&mut g, t0).is_empty());
            let freed = release_idle_relay_matches(&mut g, t0 + RELAY_IDLE_RELEASE);
            assert_eq!(freed.len(), 1);
            assert!(!g.lobbies["D"].playing);
        }
    }

    #[tokio::test]
    async fn a_direct_room_that_never_uses_the_relay_is_not_released_as_idle() {
        let (hub, _rx) = hub_with_clients(direct_room("D", 4), &[]).await;
        let state = test_state(hub.clone());
        start_lobby(&state, "D", None, Some("D-host"), true).await.unwrap();
        let mut g = hub.inner.lock().await;
        let t0 = Instant::now();
        release_idle_relay_matches(&mut g, t0);
        assert!(release_idle_relay_matches(&mut g, t0 + RELAY_IDLE_RELEASE * 5).is_empty());
        assert!(g.lobbies["D"].playing);
        promote_direct_on_relay(&mut g);
        assert_eq!(g.lobbies["D"].run_kind, Some(MatchKind::Ice), "no relay member: stays direct");
    }

    /// A match still relaying counts, whatever its host said about it.
    #[tokio::test]
    async fn a_room_with_relay_members_counts_until_they_leave() {
        let mut g = HubInner::default();
        g.lobbies.insert("A".into(), relay_room("A", 12));
        g.lobbies.insert("B".into(), relay_room("B", 12));
        assert_eq!(capacity_usage(&g, "").matches, 0, "waiting rooms are free");
        g.relay_members.insert("A".into(), 12);
        g.relay_members.insert("B".into(), 12);
        let u = capacity_usage(&g, "");
        assert_eq!(u.matches, 2);
        assert!((u.est - 2.0 * g.cap.cost(MatchKind::Relay, 12)).abs() < 1e-9);
        let c = relay_room("C", 12);
        assert_eq!(start_refusal(&g, &c, &c.match_caps), Some(("game_limit", "cpu")));
        g.relay_members.clear();
        assert_eq!(start_refusal(&g, &c, &c.match_caps), None);
    }

    /// The server cannot run another authority, but the leader may host.
    #[test]
    fn a_busy_server_offers_player_hosting_when_it_fits() {
        let mut g = HubInner::default();
        g.server_host = true;
        for id in ["A", "B"] {
            let mut l = server_hosted_room(id, 12);
            l.playing = true;
            g.lobbies.insert(id.into(), l);
        }
        let small = server_hosted_room("C", 4);
        assert_eq!(
            start_refusal(&g, &small, &small.match_caps),
            Some(("server_host_busy", "cpu"))
        );
        let as_player = sanitize_match_caps(Some(json!({"relay_via": "server", "host": "player"})));
        assert_eq!(start_refusal(&g, &small, &as_player), None);
        let full = server_hosted_room("D", 12);
        assert_eq!(start_refusal(&g, &full, &full.match_caps), Some(("game_limit", "cpu")));
        let v = capacity_json(&g);
        assert_eq!(v["server_max"], 0);
        assert_eq!(v["server_why"], "cpu");
        /* Memory: one authority running, little free. */
        let mut g = HubInner::default();
        g.server_host = true;
        let mut l = server_hosted_room("A", 2);
        l.playing = true;
        g.lobbies.insert("A".into(), l);
        g.measured = Some(Measured { cpu: 20.0, mem_avail_mb: 300 });
        let r = server_hosted_room("B", 2);
        assert_eq!(start_refusal(&g, &r, &r.match_caps), Some(("server_host_busy", "memory")));
    }

    fn op(text: &str) -> InMsg {
        serde_json::from_str(text).unwrap()
    }

    /// Ask, decline, wait out the retry, ask again and let it run out.
    #[tokio::test]
    async fn a_lead_request_is_answered_or_passes_on_its_own() {
        let (hub, mut rx) =
            hub_with_clients(relay_room("A", 3), &["A-host", "A-g1", "A-g2"]).await;
        handle_lead_request(&hub, "A-g1").await.unwrap();
        {
            let g = hub.inner.lock().await;
            assert_eq!(g.lobbies["A"].lead_request.as_ref().unwrap().player_id, "A-g1");
        }
        let seen = drain(rx.get_mut("A-host").unwrap());
        let up = seen.iter().rev().find(|m| m["op"] == "lobby_update").unwrap();
        assert_eq!(up["lead_request"]["player_id"], "A-g1");
        assert_eq!(up["lead_movable"], true);
        /* one at a time */
        handle_lead_request(&hub, "A-g2").await.unwrap();
        assert!(drain(rx.get_mut("A-g2").unwrap()).iter().any(|m| m["code"] == "lead_pending"));
        /* only the leader answers */
        handle_lead_answer(&hub, "A-g2", op(r#"{"op":"lead_answer","accept":true}"#)).await.unwrap();
        assert_eq!(hub.inner.lock().await.lobbies["A"].host_player_id, "A-host");
        handle_lead_answer(&hub, "A-host", op(r#"{"op":"lead_answer","accept":false}"#)).await.unwrap();
        {
            let g = hub.inner.lock().await;
            assert!(g.lobbies["A"].lead_request.is_none());
            assert_eq!(g.lobbies["A"].host_player_id, "A-host");
        }
        drain(rx.get_mut("A-g1").unwrap());
        handle_lead_request(&hub, "A-g1").await.unwrap();
        let m = drain(rx.get_mut("A-g1").unwrap());
        assert!(m.iter().any(|m| m["code"] == "lead_retry_later"), "{m:?}");
        /* someone else may ask; the leader lets it run out */
        handle_lead_request(&hub, "A-g2").await.unwrap();
        expire_lead_requests(&hub).await;
        assert_eq!(hub.inner.lock().await.lobbies["A"].host_player_id, "A-host", "not yet");
        hub.inner.lock().await.lobbies.get_mut("A").unwrap().lead_request.as_mut().unwrap().deadline =
            Instant::now();
        expire_lead_requests(&hub).await;
        let g = hub.inner.lock().await;
        assert_eq!(g.lobbies["A"].host_player_id, "A-g2");
        assert!(g.lobbies["A"].lead_declined.is_empty(), "a new leader starts clean");
        /* The leader hosts the match: the new one sits in seat 0 (the hub's
         * session slot), the old one took its seat. */
        assert_eq!(g.lobbies["A"].seat_of("A-g2"), Some(0));
        assert_eq!(g.lobbies["A"].seat_of("A-host"), Some(2));
        let l = &g.lobbies["A"];
        assert_eq!(l.relay_slot_for("A-g2"), Ok((0, true)));
        assert_eq!(l.relay_slot_for("A-host"), Ok((2, false)));
    }

    #[tokio::test]
    async fn the_leader_hands_the_room_over_but_not_a_running_match_it_hosts() {
        let (hub, mut rx) = hub_with_clients(relay_room("A", 2), &["A-host", "A-g1"]).await;
        handle_transfer_host(&hub, "A-g1", op(r#"{"op":"transfer_host","to_player_id":"A-host"}"#))
            .await
            .unwrap();
        assert!(drain(rx.get_mut("A-g1").unwrap()).iter().any(|m| m["code"] == "not_host"));
        handle_transfer_host(&hub, "A-host", op(r#"{"op":"transfer_host","to_player_id":"A-g1"}"#))
            .await
            .unwrap();
        assert_eq!(hub.inner.lock().await.lobbies["A"].host_player_id, "A-g1");
        /* A's match runs in the leader's browser: the lead stays put. */
        hub.inner.lock().await.lobbies.get_mut("A").unwrap().playing = true;
        handle_transfer_host(&hub, "A-g1", op(r#"{"op":"transfer_host","to_player_id":"A-host"}"#))
            .await
            .unwrap();
        assert!(drain(rx.get_mut("A-g1").unwrap()).iter().any(|m| m["code"] == "in_match"));
        handle_lead_request(&hub, "A-host").await.unwrap();
        assert!(drain(rx.get_mut("A-host").unwrap()).iter().any(|m| m["code"] == "in_match"));
        /* A server-hosted match does not run in anybody's browser. */
        {
            let mut g = hub.inner.lock().await;
            g.lobbies.get_mut("A").unwrap().match_caps =
                sanitize_match_caps(Some(json!({"relay_via": "server", "host": "server"})));
        }
        handle_transfer_host(&hub, "A-g1", op(r#"{"op":"transfer_host","to_player_id":"A-host"}"#))
            .await
            .unwrap();
        assert_eq!(hub.inner.lock().await.lobbies["A"].host_player_id, "A-host");
    }

    #[tokio::test]
    async fn a_leader_leaving_a_waiting_room_passes_it_on_and_ends_a_match_it_hosts() {
        let (hub, _rx) =
            hub_with_clients(relay_room("A", 3), &["A-host", "A-g1", "A-g2"]).await;
        let state = test_state(hub.clone());
        /* The asker is first in line. */
        handle_lead_request(&hub, "A-g2").await.unwrap();
        client_leave(&state, "A-host").await;
        {
            let g = hub.inner.lock().await;
            assert_eq!(g.lobbies["A"].host_player_id, "A-g2");
            assert_eq!(g.lobbies["A"].seat_of("A-g2"), Some(0), "into the seat the leader left");
            assert!(g.lobbies["A"].slots[2].is_none());
            assert!(g.lobbies["A"].lead_request.is_none());
            let caps = g.lobbies["A"].match_caps.clone();
            assert_eq!(host_relay_decision(&g.lobbies["A"], &caps), Ok("server_relay"));
        }
        /* Playing, hosted by its leader: leaving ends it. */
        hub.inner.lock().await.lobbies.get_mut("A").unwrap().playing = true;
        client_leave(&state, "A-g2").await;
        assert!(!hub.inner.lock().await.lobbies.contains_key("A"));
    }

    /// One computer may start a room this server hosts (the authority is the
    /// second peer); a player-hosted room still needs two.
    #[tokio::test]
    async fn a_server_hosted_room_starts_with_one_computer() {
        let (mut hub, _rx) = hub_with_clients(server_hosted_room("A", 1), &["A-host"]).await;
        hub.server_host = true;
        let state = test_state(hub.clone());
        assert_ne!(start_lobby(&state, "A", None, Some("A-host"), true).await, Err("need_players"));
        let (hub, _rx) = hub_with_clients(relay_room("B", 1), &["B-host"]).await;
        let state = test_state(hub.clone());
        assert_eq!(start_lobby(&state, "B", None, Some("B-host"), true).await, Err("need_players"));
    }

    /// A running server-hosted match: a joiner sits in a free player seat and
    /// waits for the next match (no relay ticket for this one); the leader
    /// ending the match frees the room to start again.
    #[tokio::test]
    async fn a_joiner_waits_in_a_free_seat_of_a_running_server_hosted_match() {
        let mut l = server_hosted_room("A", 1);
        l.max_slots = 2;
        l.slots.truncate(2);
        l.started = true;
        l.playing = true;
        l.run_kind = Some(MatchKind::Server);
        l.match_players = vec![("A-host".into(), 0)];
        let (mut hub, mut rx) = hub_with_clients(l, &["A-host"]).await;
        hub.server_host = true;
        let mut c = test_client("A-g1");
        let mut grx = c.tx.subscribe();
        c.lobby_id = None;
        hub.inner.lock().await.clients.insert("A-g1".into(), c);
        assert!(waits_for_next_match(&hub.inner.lock().await.lobbies["A"]));
        hub.inner.lock().await.lobbies.get_mut("A").unwrap().game_version = normalize_game_version(None);
        handle_join(&hub, "A-g1", "1.2.3.4", op(r#"{"op":"join","lobby_id":"A"}"#)).await.unwrap();
        let joined = drain(&mut grx);
        {
            let g = hub.inner.lock().await;
            assert_eq!(g.lobbies["A"].seat_of("A-g1"), Some(1), "a player seat, not the gallery: {joined:?}");
            assert!(!waits_for_next_match(&g.lobbies["A"]), "full now");
        }
        let state = test_state(hub.clone());
        drain(&mut grx);
        handle_relay_ticket(&state, "A-g1").await.unwrap();
        let m = drain(&mut grx);
        assert!(m.iter().any(|m| m["op"] == "relay_ticket" && m["error"] == "not_in_match"), "{m:?}");
        /* the leader, who was in the launch, still gets one */
        drain(rx.get_mut("A-host").unwrap());
        handle_relay_ticket(&state, "A-host").await.unwrap();
        let m = drain(rx.get_mut("A-host").unwrap());
        assert!(m.iter().any(|m| m["op"] == "relay_ticket" && m["ok"] == true), "{m:?}");
        /* the waiter may not take the lead, nor end the match as leader */
        assert!(!may_lead(&hub.inner.lock().await.lobbies["A"], "A-g1"));
        handle_transfer_host(&hub, "A-host", op(r#"{"op":"transfer_host","to_player_id":"A-g1"}"#))
            .await
            .unwrap();
        assert_eq!(hub.inner.lock().await.lobbies["A"].host_player_id, "A-host");
        hub.inner.lock().await.lobbies.get_mut("A").unwrap().host_player_id = "A-g1".into();
        handle_match_state(&state, "A-g1", op(r#"{"op":"match_state","running":false}"#)).await.unwrap();
        assert!(relay_match_running(&hub.inner.lock().await.lobbies["A"]), "a waiter's end is ignored");
        hub.inner.lock().await.lobbies.get_mut("A").unwrap().host_player_id = "A-host".into();
        /* a match player sitting down elsewhere has no ticket: the wire slot
         * of that seat is someone else's in this match */
        {
            let mut g = hub.inner.lock().await;
            let l = g.lobbies.get_mut("A").unwrap();
            l.slots.swap(0, 1);
            assert!(!l.in_launch_seat("A-host"));
            l.slots.swap(0, 1);
            assert!(l.in_launch_seat("A-host"));
        }
        /* the leader ends its solo match: the room may start again */
        handle_match_state(&state, "A-host", op(r#"{"op":"match_state","running":false}"#)).await.unwrap();
        assert!(!relay_match_running(&hub.inner.lock().await.lobbies["A"]));
        /* a player-hosted running match still sends joiners to the gallery (none here: full) */
        let mut p = relay_room("P", 1);
        p.playing = true;
        p.run_kind = Some(MatchKind::Relay);
        assert!(!waits_for_next_match(&p));
    }

    /// The solo leader of a server-hosted match leaves while someone waits:
    /// the match is over at once and the waiter can start. A match player
    /// keeps its launch seat while the match runs, a removed one is out of
    /// the match, and nobody is seated between a start's admission and launch.
    #[tokio::test]
    async fn a_solo_match_ends_when_its_player_leaves_a_waiter_behind() {
        let mut l = server_hosted_room("A", 2);
        l.started = true;
        l.playing = true;
        l.run_kind = Some(MatchKind::Server);
        l.match_players = vec![("A-host".into(), 0)];
        let (mut hub, _rx) = hub_with_clients(l, &["A-host", "A-g1"]).await;
        hub.server_host = true;
        let state = test_state(hub.clone());
        {
            let g = hub.inner.lock().await;
            let l = &g.lobbies["A"];
            assert!(l.waits_out("A-g1"));
            let free = l.slots.iter().position(|s| s.is_none()).unwrap();
            assert_eq!(swap_refusal(l, 0, free), Some("match_running"), "a match player stays put");
            assert_eq!(swap_refusal(l, 1, free), None, "a waiter may change seats");
        }
        client_leave(&state, "A-host").await;
        {
            let g = hub.inner.lock().await;
            let l = &g.lobbies["A"];
            assert_eq!(l.host_player_id, "A-g1");
            assert!(!relay_match_running(l), "over at once, not at the idle release");
        }
        /* two play, one is removed: not a match player any more */
        let mut l = server_hosted_room("B", 2);
        l.started = true;
        l.playing = true;
        l.run_kind = Some(MatchKind::Server);
        l.match_players = vec![("B-host".into(), 0), ("B-g1".into(), 1)];
        let (mut hub, _rx) = hub_with_clients(l, &["B-host", "B-g1"]).await;
        hub.server_host = true;
        let state = test_state(hub.clone());
        handle_kick(&state, "B-host", op(r#"{"op":"kick","slot":1}"#)).await.unwrap();
        {
            let mut g = hub.inner.lock().await;
            let l = g.lobbies.get_mut("B").unwrap();
            assert_eq!(l.match_players, vec![("B-host".to_string(), 0)]);
            assert!(relay_match_running(l), "the leader still plays");
            /* admitted, not launched yet: no seat for a joiner */
            assert!(waits_for_next_match(l));
            l.match_players.clear();
            assert!(!waits_for_next_match(l));
        }
    }

    #[tokio::test]
    async fn a_removed_player_cannot_rejoin_at_once() {
        let (hub, mut rx) = hub_with_clients(relay_room("A", 2), &["A-host", "A-g1"]).await;
        handle_kick(&test_state(hub.clone()), "A-host", op(r#"{"op":"kick","slot":1}"#))
            .await
            .unwrap();
        assert!(drain(rx.get_mut("A-g1").unwrap()).iter().any(|m| m["op"] == "kicked"));
        handle_join(&hub, "A-g1", "1.2.3.4", op(r#"{"op":"join","lobby_id":"A"}"#)).await.unwrap();
        assert!(drain(rx.get_mut("A-g1").unwrap()).iter().any(|m| m["code"] == "kicked_recently"));
        /* A reload is a new connection from the same address. */
        let mut again = test_client("A-g1-reload");
        let mut rx2 = again.tx.subscribe();
        again.peer_ip = hub.inner.lock().await.clients["A-g1"].peer_ip.clone();
        hub.inner.lock().await.clients.insert("A-g1-reload".into(), again);
        handle_join(&hub, "A-g1-reload", "127.0.0.1", op(r#"{"op":"join","lobby_id":"A"}"#)).await.unwrap();
        assert!(drain(&mut rx2).iter().any(|m| m["code"] == "kicked_recently"));
        {
            let mut g = hub.inner.lock().await;
            let l = g.lobbies.get_mut("A").unwrap();
            l.kicked.clear();
            l.game_version = normalize_game_version(None);
        }
        drain(rx.get_mut("A-g1").unwrap());
        handle_join(&hub, "A-g1", "1.2.3.4", op(r#"{"op":"join","lobby_id":"A"}"#)).await.unwrap();
        let m = drain(rx.get_mut("A-g1").unwrap());
        assert!(hub.inner.lock().await.lobbies["A"].seat_of("A-g1").is_some(), "{m:?}");
    }

    #[test]
    fn only_a_players_own_actions_count_as_activity() {
        assert!(touches_active("active") && touches_active("chat") && touches_active("set_ready"));
        assert!(!touches_active("list") && !touches_active("set_match_caps") && !touches_active("signal"));
    }

    /// A running match costs what it was started as, whatever its caps say later.
    #[tokio::test]
    async fn changing_caps_does_not_make_a_running_match_cheaper() {
        let (hub, _rx) = hub_with_clients(relay_room("A", 12), &[]).await;
        let state = test_state(hub.clone());
        start_lobby(&state, "A", None, Some("A-host"), true).await.unwrap();
        let mut g = hub.inner.lock().await;
        let before = capacity_usage(&g, "").est;
        g.lobbies.get_mut("A").unwrap().match_caps = Some(json!({"relay": "host", "relay_via": "ice"}));
        assert_eq!(capacity_usage(&g, "").est, before);
        /* Members on the relay cost the relay even with no start recorded. */
        let l = g.lobbies.get_mut("A").unwrap();
        l.run_kind = None;
        l.playing = false;
        g.relay_members.insert("A".into(), 12);
        assert_eq!(capacity_usage(&g, "").est, g.cap.cost(MatchKind::Relay, 12));
    }

    /// A browser room never falls back to ICE (browsers cannot speak it).
    #[test]
    fn a_relay_room_needs_its_leader_in_seat_0_and_never_falls_back_to_ice() {
        let mut l = relay_room("A", 2);
        l.slots.swap(0, 3);
        let caps = l.match_caps.clone();
        assert_eq!(host_relay_decision(&l, &caps), Err("relay_host_not_seat_0"));
        assert_eq!(start_transport(&l, &caps, true), Err("relay_host_not_seat_0"));
    }

    /// Native rooms run peer to peer: they barely cost the server.
    #[test]
    fn ice_rooms_do_not_spend_the_cpu_budget() {
        let mut g = HubInner::default();
        for i in 0..6 {
            let mut l = startable_room(&format!("I{i}"));
            l.playing = true;
            g.lobbies.insert(l.lobby_id.clone(), l);
        }
        let c = relay_room("C", 12);
        assert_eq!(start_refusal(&g, &c, &c.match_caps), None);
    }

    #[test]
    fn two_players_and_a_gallery_member_may_start_in_a_late_join_room() {
        let mut l = lobby(4, 4);
        l.late_join = true;
        l.host_endpoint = "1.2.3.4:5".into();
        *l.seat_mut(0).unwrap() = Some(slot("host"));
        *l.seat_mut(1).unwrap() = Some(slot("g1"));
        *l.seat_mut(spectator_seat(0)).unwrap() = Some(slot("late"));
        l.slots[1].as_mut().unwrap().ice_path = Some("direct".into());
        l.slots[1].as_mut().unwrap().ice_path_at = Some(Instant::now());
        let caps = Some(json!({"relay": "host"}));
        assert_eq!(
            start_transport(&l, &caps, true),
            Ok((StartTransport::Host, "host_relay"))
        );
    }

    #[test]
    fn a_running_room_with_a_full_gallery_is_not_joinable() {
        let mut l = running_late_room();
        assert!(late_room_joinable(&l));
        for i in 0..4 {
            *l.seat_mut(spectator_seat(i)).unwrap() = Some(slot(&format!("s{i}")));
        }
        assert!(!late_room_joinable(&l));
        l.in_match = false;
        assert!(late_room_joinable(&l), "only a room in progress seats gallery-only");
    }

    #[tokio::test]
    async fn an_ice_start_is_not_joinable_in_progress() {
        let mut l = lobby(4, 4);
        l.late_join = true;
        /* two ready players, no relay ask: the start falls back to ICE */
        *l.seat_mut(0).unwrap() = Some(slot("host"));
        *l.seat_mut(1).unwrap() = Some(slot("g1"));
        /* a stale launch from an earlier host-relay match must not survive */
        l.last_launch = Some(json!({"op": "launch"}));
        l.in_match = true;
        let (hub, mut rx) = hub_with_clients(l, &["host", "g1"]).await;
        let state = test_state(hub.clone());
        start_lobby(&state, "L", None, Some("host"), true).await.unwrap();
        let launch = drain(rx.get_mut("g1").unwrap())
            .into_iter()
            .find(|m| m["op"] == "launch")
            .expect("launch");
        assert_eq!(launch["transport"], "ice");
        assert!(launch.get("late_join").is_none() && launch.get("open_slots").is_none());
        let g = hub.inner.lock().await;
        assert!(!g.lobbies["L"].in_match);
        assert!(g.lobbies["L"].last_launch.is_none());
        assert!(late_launch_json(&g, "L").is_none());
    }

    #[test]
    fn seat_indices_do_not_collide() {
        /* The two tables share one integer namespace. Player seats must stay
         * where they always were, or every existing client's `slot` changes
         * meaning. */
        assert!(!is_spectator_seat(0));
        assert!(!is_spectator_seat(MAX_SLOTS - 1));
        assert!(is_spectator_seat(spectator_seat(0)));
        assert!(spectator_seat(0) > MAX_SLOTS);
    }

    #[test]
    fn seat_addresses_both_tables() {
        let mut l = lobby(2, 4);
        *l.seat_mut(1).unwrap() = Some(slot("p1"));
        *l.seat_mut(spectator_seat(2)).unwrap() = Some(slot("s2"));

        assert_eq!(
            l.seat(1).unwrap().as_ref().map(|s| s.player_id.as_str()),
            Some("p1")
        );
        assert_eq!(
            l.seat(spectator_seat(2))
                .unwrap()
                .as_ref()
                .map(|s| s.player_id.as_str()),
            Some("s2")
        );
        /* Out of range in either table is None, not a panic and not a
         * wrap-around into the other one. */
        assert!(l.seat(2).is_none());
        assert!(l.seat(spectator_seat(4)).is_none());
    }

    #[test]
    fn counts_keep_the_tables_apart() {
        let mut l = lobby(2, 4);
        *l.seat_mut(0).unwrap() = Some(slot("host"));
        *l.seat_mut(spectator_seat(0)).unwrap() = Some(slot("watcher"));

        /* player_count is what sizes the peers' rollback slot_count. A
         * spectator counted here is a seat every player waits on forever. */
        assert_eq!(player_count(&l), 1);
        assert_eq!(l.spectator_count(), 1);
        assert_eq!(l.everyone().count(), 2);
        assert_eq!(l.member_ids(), vec!["host".to_string(), "watcher".to_string()]);
    }

    #[test]
    fn seat_of_finds_either_table() {
        let mut l = lobby(2, 4);
        *l.seat_mut(1).unwrap() = Some(slot("p"));
        *l.seat_mut(spectator_seat(3)).unwrap() = Some(slot("s"));
        assert_eq!(l.seat_of("p"), Some(1));
        assert_eq!(l.seat_of("s"), Some(spectator_seat(3)));
        assert_eq!(l.seat_of("nobody"), None);
    }

    #[test]
    fn a_lobby_without_spectators_has_no_gallery_seats() {
        /* The toggle is off: there is nowhere for a joiner to overflow to, so
         * a full room is still full. */
        let l = lobby(2, 0);
        assert!(!l.allow_spectators);
        assert!(l.seat(spectator_seat(0)).is_none());
        assert_eq!(l.spectator_count(), 0);
    }

    #[test]
    fn ready_is_a_player_property() {
        let mut l = lobby(2, 4);
        *l.seat_mut(0).unwrap() = Some(slot("host"));
        *l.seat_mut(1).unwrap() = Some(slot("p2"));
        *l.seat_mut(spectator_seat(0)).unwrap() = Some(slot("watcher"));
        for s in l.slots.iter_mut().flatten() {
            s.ready = true;
        }
        /* The gallery never pressed Ready, and the match is still startable. */
        let all_ready = l.slots.iter().flatten().all(|s| s.ready) && player_count(&l) >= 2;
        assert!(all_ready);
    }

    /* ---- hardening ---- */

    #[tokio::test]
    async fn a_running_server_hosted_match_keeps_its_caps_and_its_authority_seat() {
        let (hub, mut rx) = hub_with_clients(server_hosted_room("S", 2), &["S-host", "S-g1"]).await;
        {
            let mut g = hub.inner.lock().await;
            let l = g.lobbies.get_mut("S").unwrap();
            l.started = true;
            l.playing = true;
            l.run_kind = Some(MatchKind::Server);
        }
        let to_player = sanitize_match_caps(Some(json!({"relay_via": "server", "host": "player"})));
        handle_set_match_caps(&hub, "S-host", InMsg { match_caps: to_player.clone(), ..op(r#"{"op":"set_match_caps"}"#) })
            .await
            .unwrap();
        assert!(drain(rx.get_mut("S-host").unwrap()).iter().any(|m| m["code"] == "match_running"));
        let mut g = hub.inner.lock().await;
        let l = g.lobbies.get_mut("S").unwrap();
        assert!(l.server_hosted(), "caps unchanged");
        /* Even caps changed some other way: the relay seat follows the start. */
        l.match_caps = to_player;
        assert_eq!(l.relay_slot_for("S-host"), Ok((1, false)));
    }

    #[tokio::test]
    async fn a_running_relay_match_is_not_restarted_and_starts_are_spaced() {
        let (hub, mut rx) = hub_with_clients(relay_room("R", 2), &["R-host", "R-g1"]).await;
        let state = test_state(hub.clone());
        {
            let mut g = hub.inner.lock().await;
            let l = g.lobbies.get_mut("R").unwrap();
            l.playing = true;
            l.run_kind = Some(MatchKind::Relay);
            l.started_at = Some(Instant::now());
        }
        handle_start(&state, "R-host", op(r#"{"op":"start"}"#)).await.unwrap();
        assert!(drain(rx.get_mut("R-host").unwrap()).iter().any(|m| m["code"] == "match_running"));
        hub.inner.lock().await.lobbies.get_mut("R").unwrap().playing = false;
        handle_start(&state, "R-host", op(r#"{"op":"start"}"#)).await.unwrap();
        assert!(drain(rx.get_mut("R-host").unwrap()).iter().any(|m| m["code"] == "too_soon"));
    }

    #[tokio::test]
    async fn a_relay_match_nobody_is_on_is_released() {
        let (hub, _rx) = hub_with_clients(relay_room("R", 2), &["R-host", "R-g1"]).await;
        let mut g = hub.inner.lock().await;
        {
            let l = g.lobbies.get_mut("R").unwrap();
            l.playing = true;
            l.run_kind = Some(MatchKind::Relay);
        }
        let t0 = Instant::now();
        g.relay_members.insert("R".into(), 2);
        assert!(release_idle_relay_matches(&mut g, t0).is_empty());
        g.relay_members.clear();
        assert!(release_idle_relay_matches(&mut g, t0).is_empty(), "the clock starts");
        assert!(release_idle_relay_matches(&mut g, t0 + RELAY_IDLE_RELEASE / 2).is_empty());
        assert_eq!(
            release_idle_relay_matches(&mut g, t0 + RELAY_IDLE_RELEASE),
            vec![("R".to_string(), false)]
        );
        assert!(!g.lobbies["R"].playing);
    }

    #[tokio::test]
    async fn wrong_passwords_run_out() {
        let mut l = relay_room("P", 1);
        let salt = [7u8; 16];
        l.password_salt = Some(salt);
        l.password_hash = Some(hash_password("right", &salt));
        let (hub, _rx) = hub_with_clients(l, &["P-host"]).await;
        let mut g = hub.inner.lock().await;
        g.clients.insert("x".into(), test_client("x"));
        for _ in 0..PASSWORD_TRIES {
            assert!(matches!(
                seat_joiner_locked(&mut g, "P", "x", "5.6.7.8", "", Some("wrong"), None),
                SeatResult::Err("bad_password")
            ));
        }
        assert!(matches!(
            seat_joiner_locked(&mut g, "P", "x", "5.6.7.8", "", Some("right"), None),
            SeatResult::Err("too_many_attempts")
        ));
        /* A reconnect from the same address is the same guesser. */
        g.clients.insert("y".into(), test_client("y"));
        assert!(matches!(
            seat_joiner_locked(&mut g, "P", "y", "5.6.7.8", "", Some("right"), None),
            SeatResult::Err("too_many_attempts")
        ));
        assert!(matches!(
            seat_joiner_locked(&mut g, "P", "y", "9.9.9.9", "", Some("right"), None),
            SeatResult::Ok { .. }
        ));
    }

    #[test]
    fn relay_and_ice_rooms_keep_their_addresses_private() {
        let mut l = relay_room("E", 1);
        l.host_endpoint = "8.8.8.8:7777".into();
        l.guest_endpoint = "9.9.9.9:7778".into();
        assert_eq!(l.shown_endpoints(), ("", &[][..], ""));
        l.match_caps = sanitize_match_caps(Some(json!({})));
        assert_eq!(l.shown_endpoints().0, "", "ice");
        l.match_caps = None;
        assert_eq!(l.shown_endpoints().0, "8.8.8.8:7777", "a legacy room without caps");
        let rows: Value = serde_json::from_str(&lobby_list_json(&hub_with(relay_room("F", 1))))
            .unwrap();
        assert_eq!(rows["lobbies"][0]["host_endpoint"], "");
    }

    #[test]
    fn a_bind_keeps_only_a_numeric_port() {
        assert_eq!(own_endpoint("0.0.0.0:7777", "8.8.8.8"), "8.8.8.8:7777");
        assert_eq!(own_endpoint(&format!("0.0.0.0:{}", "9".repeat(5000)), "8.8.8.8"), "8.8.8.8:0");
        assert_eq!(own_endpoint("1.1.1.1:x\"y", "8.8.8.8"), "8.8.8.8:0");
    }

    #[test]
    fn versions_are_short_tags() {
        assert!(game_version_is_valid("web-5"));
        assert!(game_version_is_valid("1.2.0+0badf00d"));
        assert!(game_version_is_valid(""));
        assert!(!game_version_is_valid("web 5"));
        assert!(!game_version_is_valid(&"1".repeat(GAME_VERSION_MAX + 1)));
        let mut m = op(r#"{"op":"create","game_version":"<b>x</b>"}"#);
        assert_eq!(m.sanitize_in_place(), Some("bad_game_version"));
        let mut m = op(&format!(r#"{{"op":"join","lobby_id":"{}"}}"#, "a".repeat(100)));
        assert_eq!(m.sanitize_in_place(), None);
        assert!(m.lobby_id.is_none(), "an over-long id is nobody's");
    }

    #[test]
    fn the_op_limiter_drops_tells_once_a_second_and_closes_a_flood() {
        let mut lim = OpLimiter::default();
        let t0 = Instant::now();
        for _ in 0..OP_BURST as usize {
            assert_eq!(lim.check("chat", t0), OpVerdict::Allow);
        }
        assert_eq!(lim.check("chat", t0), OpVerdict::Drop(true));
        assert_eq!(lim.check("chat", t0), OpVerdict::Drop(false));
        assert_eq!(lim.check("signal", t0), OpVerdict::Allow, "signals have their own cap");
        let mut last = OpVerdict::Allow;
        for _ in 0..OP_FLOOD_CLOSE {
            last = lim.check("ping", t0);
        }
        assert_eq!(last, OpVerdict::Close);
    }

    #[tokio::test]
    async fn chat_is_capped_per_connection() {
        let (hub, mut rx) = hub_with_clients(relay_room("C", 2), &["C-host", "C-g1"]).await;
        let mut got = Vec::new();
        for i in 0..CHAT_BURST as usize + 1 {
            handle_chat(&hub, "C-g1", op(&format!(r#"{{"op":"chat","text":"hi {i}"}}"#)))
                .await
                .unwrap();
            /* The test client's queue is short: drain as it goes. */
            got.extend(drain(rx.get_mut("C-g1").unwrap()));
        }
        assert_eq!(got.iter().filter(|m| m["op"] == "chat").count(), CHAT_BURST as usize);
        assert!(got.iter().any(|m| m["code"] == "rate_limited"));
    }

    /* ===== local players ================================================= */

    /// A 4-seat room on this server's relay that allows a local player each,
    /// with `owners` real players in seats 0.. (`A-host`, `A-g1`, ...).
    fn local_room(owners: usize, host: bool) -> Lobby {
        let mut l = lobby(4, 0);
        l.lobby_id = "A".into();
        l.host_player_id = "A-host".into();
        let mut caps = json!({"relay_via": "server", "local_players": 1});
        if host {
            caps["host"] = json!("server");
        }
        l.match_caps = sanitize_match_caps(Some(caps));
        for i in 0..owners {
            let id = if i == 0 { "A-host".to_string() } else { format!("A-g{i}") };
            *l.seat_mut(i).unwrap() = Some(slot(&id));
        }
        l
    }

    fn seats(l: &Lobby) -> usize {
        player_count(l)
    }

    async fn add(hub: &WsLobbyHub, who: &str, body: &str) {
        handle_local_add(hub, who, op(body)).await.unwrap();
    }

    fn code_of(rx: &mut broadcast::Receiver<String>) -> Option<String> {
        drain(rx)
            .iter()
            .rev()
            .find(|m| m["op"] == "error")
            .map(|m| m["code"].as_str().unwrap().to_string())
    }

    #[test]
    fn local_players_caps_are_clamped_to_three() {
        let n = |v: Value| caps_local_players(&sanitize_match_caps(Some(json!({"local_players": v}))));
        assert_eq!(n(json!(1)), 1);
        assert_eq!(n(json!(2)), 2);
        assert_eq!(n(json!(3)), 3);
        assert_eq!(n(json!(5)), 3);
        assert_eq!(n(json!(0)), 0);
        assert_eq!(n(json!(-3)), 0);
        assert_eq!(n(json!("yes")), 0);
        assert_eq!(caps_local_players(&sanitize_match_caps(Some(json!({})))), 0);
        let c = sanitize_match_caps(Some(json!({"local_players": 0})));
        assert!(c.unwrap().get("local_players").is_none());
    }

    #[tokio::test]
    async fn a_member_adds_one_local_player_with_its_own_id_and_a_default_name() {
        let (hub, mut rx) = hub_with_clients(local_room(2, false), &["A-host", "A-g1"]).await;
        {
            hub.inner.lock().await.lobbies.get_mut("A").unwrap().slots[1].as_mut().unwrap().ready = true;
        }
        add(&hub, "A-g1", r#"{"op":"local_add"}"#).await;
        let up = drain(rx.get_mut("A-host").unwrap())
            .into_iter()
            .rev()
            .find(|m| m["op"] == "lobby_update")
            .unwrap();
        assert_eq!(up["player_count"], 3);
        assert_eq!(up["computer_count"], 2);
        let row = up["slots"].as_array().unwrap().iter().find(|r| r["local_of"] == "A-g1").unwrap();
        assert_eq!(row["slot"], 2, "the first free seat");
        assert_eq!(row["display_name"], "A-g1's guest");
        assert_eq!(row["ready"], false, "adding clears Ready");
        let id = row["player_id"].as_str().unwrap();
        assert!(id != "A-g1" && id != "A-host");
        assert!(up["slots"].as_array().unwrap().iter().all(|r| r["slot"] == 2 || r.get("local_of").is_none()));
        let g = hub.inner.lock().await;
        assert!(!g.clients.contains_key(id), "no connection can be that id");
        assert_eq!(g.lobbies["A"].member_ids().len(), 2, "owners only");
        assert_eq!(g.lobbies["A"].seat_of(id), Some(2));
    }

    #[tokio::test]
    async fn a_second_local_add_a_full_room_and_a_taken_seat_are_refused() {
        let (hub, mut rx) = hub_with_clients(local_room(2, false), &["A-host", "A-g1"]).await;
        add(&hub, "A-g1", r#"{"op":"local_add","to_slot":3}"#).await;
        assert_eq!(hub.inner.lock().await.lobbies["A"].locals_of("A-g1").next(), Some(3));
        drain(rx.get_mut("A-g1").unwrap());
        add(&hub, "A-g1", r#"{"op":"local_add"}"#).await;
        assert_eq!(code_of(rx.get_mut("A-g1").unwrap()).as_deref(), Some("local_limit"));
        add(&hub, "A-host", r#"{"op":"local_add","to_slot":1}"#).await;
        assert_eq!(code_of(rx.get_mut("A-host").unwrap()).as_deref(), Some("slot_taken"));
        add(&hub, "A-host", r#"{"op":"local_add","to_slot":9}"#).await;
        assert_eq!(code_of(rx.get_mut("A-host").unwrap()).as_deref(), Some("bad_slot"));
        add(&hub, "A-host", r#"{"op":"local_add","to_slot":64}"#).await;
        assert_eq!(code_of(rx.get_mut("A-host").unwrap()).as_deref(), Some("bad_slot"), "not the gallery");
        add(&hub, "A-host", r#"{"op":"local_add"}"#).await;
        assert_eq!(hub.inner.lock().await.lobbies["A"].locals_of("A-host").next(), Some(2));
        let (hub, mut rx) = hub_with_clients(local_room(4, false), &["A-host", "A-g1", "A-g2", "A-g3"]).await;
        add(&hub, "A-g1", r#"{"op":"local_add"}"#).await;
        assert_eq!(code_of(rx.get_mut("A-g1").unwrap()).as_deref(), Some("room_full"));
    }

    #[tokio::test]
    async fn a_room_that_does_not_allow_local_players_refuses_them() {
        let mut l = local_room(2, false);
        l.match_caps = sanitize_match_caps(Some(json!({"relay_via": "server", "lobby_kind": 3})));
        let (hub, mut rx) = hub_with_clients(l, &["A-host", "A-g1"]).await;
        add(&hub, "A-g1", r#"{"op":"local_add"}"#).await;
        assert_eq!(code_of(rx.get_mut("A-g1").unwrap()).as_deref(), Some("local_not_allowed"));
        /* a gallery member is not a player either */
        let mut l = local_room(2, false);
        l.allow_spectators = true;
        l.spectators = vec![Some(slot("A-spec")), None];
        let (hub, mut rx) = hub_with_clients(l, &["A-host", "A-g1", "A-spec"]).await;
        add(&hub, "A-spec", r#"{"op":"local_add"}"#).await;
        assert_eq!(code_of(rx.get_mut("A-spec").unwrap()).as_deref(), Some("local_not_allowed"));
    }

    #[tokio::test]
    async fn local_ops_wait_for_the_waiting_room() {
        let (hub, mut rx) = hub_with_clients(local_room(2, false), &["A-host", "A-g1"]).await;
        add(&hub, "A-g1", r#"{"op":"local_add"}"#).await;
        let state = test_state(hub.clone());
        hub.inner.lock().await.lobbies.get_mut("A").unwrap().playing = true;
        drain(rx.get_mut("A-g1").unwrap());
        handle_local_remove(&hub, "A-g1", op(r#"{"op":"local_remove"}"#)).await.unwrap();
        assert_eq!(code_of(rx.get_mut("A-g1").unwrap()).as_deref(), Some("match_running"));
        handle_seat_move(&state, "A-g1", op(r#"{"op":"seat_move","slot":2,"to_slot":3}"#)).await.unwrap();
        assert_eq!(code_of(rx.get_mut("A-g1").unwrap()).as_deref(), Some("match_running"));
        drain(rx.get_mut("A-host").unwrap());
        handle_move(&state, "A-host", op(r#"{"op":"move","from_slot":2,"to_slot":3}"#)).await.unwrap();
        assert_eq!(code_of(rx.get_mut("A-host").unwrap()).as_deref(), Some("match_running"));
        add(&hub, "A-host", r#"{"op":"local_add"}"#).await;
        assert_eq!(code_of(rx.get_mut("A-host").unwrap()).as_deref(), Some("match_running"));
        /* the seat stays through the match */
        assert_eq!(hub.inner.lock().await.lobbies["A"].locals_of("A-g1").next(), Some(2));
    }

    #[tokio::test]
    async fn a_name_is_made_unique_and_a_bad_one_never_gets_here() {
        let (hub, _rx) = hub_with_clients(local_room(2, false), &["A-host", "A-g1"]).await;
        add(&hub, "A-g1", r#"{"op":"local_add","display_name":"A-host"}"#).await;
        {
            let g = hub.inner.lock().await;
            let l = &g.lobbies["A"];
            assert_eq!(l.slots[2].as_ref().unwrap().display_name, "A-host (2)");
        }
        /* the gate refuses a profane name before any handler runs */
        let mut bad = op(r#"{"op":"local_add","display_name":"fuck"}"#);
        assert_eq!(bad.sanitize_in_place(), Some("name_rejected"));
        let mut hidden = op("{\"op\":\"local_add\",\"display_name\":\"a\\u0007b\"}");
        assert_eq!(hidden.sanitize_in_place(), None);
        assert_eq!(hidden.display_name.as_deref(), Some("ab"));
    }

    #[tokio::test]
    async fn a_member_moves_and_removes_only_its_own_local_player() {
        let (hub, mut rx) = hub_with_clients(local_room(3, false), &["A-host", "A-g1", "A-g2"]).await;
        let state = test_state(hub.clone());
        add(&hub, "A-g1", r#"{"op":"local_add"}"#).await;
        assert_eq!(hub.inner.lock().await.lobbies["A"].locals_of("A-g1").next(), Some(3));
        /* somebody else's local player, or none of mine */
        handle_seat_move(&state, "A-g2", op(r#"{"op":"seat_move","slot":3,"to_slot":0}"#)).await.unwrap();
        assert_eq!(code_of(rx.get_mut("A-g2").unwrap()).as_deref(), Some("no_local_player"));
        handle_local_remove(&hub, "A-g2", op(r#"{"op":"local_remove"}"#)).await.unwrap();
        assert_eq!(code_of(rx.get_mut("A-g2").unwrap()).as_deref(), Some("no_local_player"));
        /* my own: onto an occupied seat, into the gallery range, then a free one */
        handle_seat_move(&state, "A-g1", op(r#"{"op":"seat_move","slot":3,"to_slot":2}"#)).await.unwrap();
        assert_eq!(code_of(rx.get_mut("A-g1").unwrap()).as_deref(), Some("slot_taken"));
        handle_seat_move(&state, "A-g1", op(r#"{"op":"seat_move","slot":3,"to_slot":64}"#)).await.unwrap();
        assert_eq!(code_of(rx.get_mut("A-g1").unwrap()).as_deref(), Some("bad_slot"));
        {
            let mut g = hub.inner.lock().await;
            g.lobbies.get_mut("A").unwrap().slots[2] = None;
            g.lobbies.get_mut("A").unwrap().slots[1].as_mut().unwrap().ready = true;
        }
        handle_seat_move(&state, "A-g1", op(r#"{"op":"seat_move","slot":3,"to_slot":2}"#)).await.unwrap();
        {
            let g = hub.inner.lock().await;
            let l = &g.lobbies["A"];
            assert_eq!(l.locals_of("A-g1").next(), Some(2));
            assert!(l.slots.iter().flatten().all(|s| !s.ready), "a move clears Ready");
        }
        handle_local_remove(&hub, "A-g1", op(r#"{"op":"local_remove"}"#)).await.unwrap();
        let g = hub.inner.lock().await;
        assert_eq!(seats(&g.lobbies["A"]), 2);
    }

    #[tokio::test]
    async fn the_leader_may_move_a_local_player_but_not_into_the_gallery_or_the_leaders_seat() {
        let mut l = local_room(2, false);
        l.allow_spectators = true;
        l.spectators = vec![Some(slot("A-spec")), None];
        let (hub, mut rx) = hub_with_clients(l, &["A-host", "A-g1", "A-spec"]).await;
        let state = test_state(hub.clone());
        add(&hub, "A-g1", r#"{"op":"local_add"}"#).await; /* seat 2 */
        drain(rx.get_mut("A-host").unwrap());
        let mv = |f: usize, t: usize| op(&format!(r#"{{"op":"move","from_slot":{f},"to_slot":{t}}}"#));
        handle_move(&state, "A-host", mv(2, 65)).await.unwrap();
        assert_eq!(code_of(rx.get_mut("A-host").unwrap()).as_deref(), Some("is_local_player"));
        handle_move(&state, "A-host", mv(2, 64)).await.unwrap();
        assert_eq!(code_of(rx.get_mut("A-host").unwrap()).as_deref(), Some("is_local_player"));
        /* player-hosted: seat 0 is the leader's; swapping with it too */
        handle_move(&state, "A-host", mv(2, 0)).await.unwrap();
        assert_eq!(code_of(rx.get_mut("A-host").unwrap()).as_deref(), Some("bad_slot"));
        handle_move(&state, "A-host", mv(0, 2)).await.unwrap();
        assert_eq!(code_of(rx.get_mut("A-host").unwrap()).as_deref(), Some("bad_slot"));
        /* an owner with a local player does not go to the gallery either */
        handle_move(&state, "A-host", mv(1, 64)).await.unwrap();
        assert_eq!(code_of(rx.get_mut("A-host").unwrap()).as_deref(), Some("has_local_player"));
        handle_seat_swap_request(&hub, "A-g1", op(r#"{"op":"seat_swap_request","target_slot":64}"#)).await.unwrap();
        assert_eq!(code_of(rx.get_mut("A-g1").unwrap()).as_deref(), Some("has_local_player"));
        handle_seat_swap_request(&hub, "A-host", op(r#"{"op":"seat_swap_request","target_slot":2}"#)).await.unwrap();
        assert_eq!(code_of(rx.get_mut("A-host").unwrap()).as_deref(), Some("is_local_player"));
        /* a free player seat is fine */
        handle_move(&state, "A-host", mv(2, 3)).await.unwrap();
        assert_eq!(hub.inner.lock().await.lobbies["A"].locals_of("A-g1").next(), Some(3));
        /* a swap answer cannot put an owner with a local player into the gallery */
        handle_seat_swap_request(&hub, "A-spec", op(r#"{"op":"seat_swap_request","target_slot":1}"#)).await.unwrap();
        handle_seat_swap_answer(&state, "A-g1", op(r#"{"op":"seat_swap_answer","accept":true,"asker_player_id":"A-spec"}"#))
            .await
            .unwrap();
        assert_eq!(hub.inner.lock().await.lobbies["A"].seat_of("A-g1"), Some(1));
        /* in a server-hosted room seat 0 is anybody's */
        let (hub, _rx) = hub_with_clients(local_room(2, true), &["A-host", "A-g1"]).await;
        let state = test_state(hub.clone());
        add(&hub, "A-g1", r#"{"op":"local_add","to_slot":0}"#).await;
        assert_eq!(hub.inner.lock().await.lobbies["A"].locals_of("A-g1").next(), None, "seat 0 is taken");
        handle_move(&state, "A-host", mv(0, 3)).await.unwrap();
        add(&hub, "A-g1", r#"{"op":"local_add","to_slot":0}"#).await;
        assert_eq!(hub.inner.lock().await.lobbies["A"].locals_of("A-g1").next(), Some(0));
    }

    #[tokio::test]
    async fn a_player_hosted_room_keeps_seat_zero_for_its_leader() {
        let mut l = local_room(2, false);
        l.slots[0] = None;
        l.slots[1] = None;
        *l.seat_mut(2).unwrap() = Some(slot("A-host"));
        *l.seat_mut(3).unwrap() = Some(slot("A-g1"));
        let (hub, mut rx) = hub_with_clients(l, &["A-host", "A-g1"]).await;
        add(&hub, "A-g1", r#"{"op":"local_add","to_slot":0}"#).await;
        assert_eq!(code_of(rx.get_mut("A-g1").unwrap()).as_deref(), Some("bad_slot"));
        add(&hub, "A-g1", r#"{"op":"local_add"}"#).await;
        assert_eq!(hub.inner.lock().await.lobbies["A"].locals_of("A-g1").next(), Some(1), "first free, not 0");
    }

    #[tokio::test]
    async fn leaving_takes_the_local_player_along_and_the_leader_passes_to_a_real_player() {
        let (hub, _rx) = hub_with_clients(local_room(3, false), &["A-host", "A-g1", "A-g2"]).await;
        let state = test_state(hub.clone());
        add(&hub, "A-g1", r#"{"op":"local_add"}"#).await; /* seat 3 */
        client_leave(&state, "A-g1").await;
        {
            let g = hub.inner.lock().await;
            assert_eq!(seats(&g.lobbies["A"]), 2);
            assert!(g.lobbies["A"].slots.iter().flatten().all(|s| s.local_of.is_none()));
        }
        /* the leader has a local player; the next leader is the other computer */
        add(&hub, "A-host", r#"{"op":"local_add"}"#).await;
        client_leave(&state, "A-host").await;
        let g = hub.inner.lock().await;
        let l = &g.lobbies["A"];
        assert_eq!(l.host_player_id, "A-g2");
        assert_eq!(l.seat_of("A-g2"), Some(0));
        assert_eq!(seats(l), 1, "the leader's local player went too");
        assert!(l.slots.iter().flatten().all(|s| s.local_of.is_none()));
    }

    #[tokio::test]
    async fn a_leader_with_only_local_company_closes_the_room_when_it_leaves() {
        let (hub, _rx) = hub_with_clients(local_room(1, true), &["A-host"]).await;
        let state = test_state(hub.clone());
        add(&hub, "A-host", r#"{"op":"local_add"}"#).await;
        client_leave(&state, "A-host").await;
        assert!(!hub.inner.lock().await.lobbies.contains_key("A"), "a local player never inherits the lead");
    }

    #[tokio::test]
    async fn kicking_either_seat_removes_the_computer_and_bans_its_keys() {
        for seat in [1usize, 3] {
            let (hub, mut rx) = hub_with_clients(local_room(3, false), &["A-host", "A-g1", "A-g2"]).await;
            let state = test_state(hub.clone());
            add(&hub, "A-g1", r#"{"op":"local_add"}"#).await; /* seat 3 */
            handle_kick(&state, "A-host", op(&format!(r#"{{"op":"kick","slot":{seat}}}"#))).await.unwrap();
            let g = hub.inner.lock().await;
            let l = &g.lobbies["A"];
            assert!(l.seat_of("A-g1").is_none());
            assert_eq!(seats(l), 2, "owner and local both gone");
            assert!(l.kicked.contains_key("p:A-g1"), "the owner's key");
            assert!(l.kicked.keys().all(|k| !k.contains("local-")), "never a local id");
            assert!(g.clients["A-g1"].lobby_id.is_none());
            drop(g);
            assert!(drain(rx.get_mut("A-g1").unwrap()).iter().any(|m| m["op"] == "kicked"));
        }
        /* the leader cannot kick its own local player (it removes it itself) */
        let (hub, mut rx) = hub_with_clients(local_room(2, false), &["A-host", "A-g1"]).await;
        let state = test_state(hub.clone());
        add(&hub, "A-host", r#"{"op":"local_add"}"#).await;
        drain(rx.get_mut("A-host").unwrap());
        handle_kick(&state, "A-host", op(r#"{"op":"kick","slot":2}"#)).await.unwrap();
        assert_eq!(code_of(rx.get_mut("A-host").unwrap()).as_deref(), Some("cannot_kick"));
    }

    #[tokio::test]
    async fn a_local_player_cannot_lead_or_be_handed_the_lead() {
        let (hub, mut rx) = hub_with_clients(local_room(2, false), &["A-host", "A-g1"]).await;
        add(&hub, "A-g1", r#"{"op":"local_add"}"#).await;
        let id = hub.inner.lock().await.lobbies["A"].slots[2].as_ref().unwrap().player_id.clone();
        drain(rx.get_mut("A-host").unwrap());
        handle_transfer_host(&hub, "A-host", op(&format!(r#"{{"op":"transfer_host","to_player_id":"{id}"}}"#)))
            .await
            .unwrap();
        assert_eq!(code_of(rx.get_mut("A-host").unwrap()).as_deref(), Some("is_local_player"));
        let g = hub.inner.lock().await;
        assert!(!may_lead(&g.lobbies["A"], &id));
        assert_eq!(g.lobbies["A"].host_player_id, "A-host");
    }

    #[tokio::test]
    async fn a_local_player_is_as_ready_as_its_owner_and_the_room_needs_two_computers() {
        let (hub, mut rx) = hub_with_clients(local_room(2, false), &["A-host", "A-g1"]).await;
        add(&hub, "A-host", r#"{"op":"local_add"}"#).await; /* seat 2 */
        drain(rx.get_mut("A-host").unwrap());
        handle_set_ready(&hub, "A-host", op(r#"{"op":"set_ready","ready":true}"#)).await.unwrap();
        let up = drain(rx.get_mut("A-host").unwrap()).pop().unwrap();
        assert_eq!(up["all_ready"], false, "the other computer is not ready");
        let rows = up["slots"].as_array().unwrap();
        assert!(rows.iter().filter(|r| r["slot"] != 1).all(|r| r["ready"] == true), "owner and local");
        handle_set_ready(&hub, "A-g1", op(r#"{"op":"set_ready","ready":true}"#)).await.unwrap();
        let up = drain(rx.get_mut("A-host").unwrap()).pop().unwrap();
        assert_eq!(up["all_ready"], true);
        /* one computer and two people: never all ready, and Play is refused */
        let (hub, mut rx) = hub_with_clients(local_room(1, false), &["A-host"]).await;
        let state = test_state(hub.clone());
        add(&hub, "A-host", r#"{"op":"local_add"}"#).await;
        handle_set_ready(&hub, "A-host", op(r#"{"op":"set_ready","ready":true}"#)).await.unwrap();
        let up = drain(rx.get_mut("A-host").unwrap()).pop().unwrap();
        assert_eq!(up["player_count"], 2);
        assert_eq!(up["all_ready"], false);
        assert_eq!(start_lobby(&state, "A", None, Some("A-host"), true).await, Err("need_players"));
    }

    #[tokio::test]
    async fn the_launch_lists_the_local_seats_and_counts_computers() {
        let (hub, mut rx) = hub_with_clients(local_room(2, false), &["A-host", "A-g1"]).await;
        let state = test_state(hub.clone());
        add(&hub, "A-g1", r#"{"op":"local_add"}"#).await;
        drain(rx.get_mut("A-host").unwrap());
        start_lobby(&state, "A", None, Some("A-host"), false).await.unwrap();
        let launch = drain(rx.get_mut("A-host").unwrap()).into_iter().find(|m| m["op"] == "launch").unwrap();
        assert_eq!(launch["player_count"], 3);
        assert_eq!(launch["computer_count"], 2);
        let slots = launch["slots"].as_array().unwrap();
        assert_eq!(slots.iter().filter(|r| r["local_of"] == "A-g1").count(), 1);
        /* a running match keeps both seats */
        assert_eq!(seats(&hub.inner.lock().await.lobbies["A"]), 3);
    }

    #[tokio::test]
    async fn lowering_local_players_to_zero_removes_them() {
        let (hub, mut rx) = hub_with_clients(local_room(2, false), &["A-host", "A-g1"]).await;
        add(&hub, "A-g1", r#"{"op":"local_add"}"#).await;
        add(&hub, "A-host", r#"{"op":"local_add"}"#).await;
        drain(rx.get_mut("A-host").unwrap());
        handle_set_match_caps(
            &hub,
            "A-host",
            op(r#"{"op":"set_match_caps","match_caps":{"relay_via":"server","local_players":0}}"#),
        )
        .await
        .unwrap();
        let up = drain(rx.get_mut("A-host").unwrap()).into_iter().rev().find(|m| m["op"] == "lobby_update").unwrap();
        assert_eq!(up["player_count"], 2);
        assert!(up["slots"].as_array().unwrap().iter().all(|r| r.get("local_of").is_none()));
    }

    #[tokio::test]
    async fn turning_server_hosting_off_frees_the_leaders_seat_from_a_local_player() {
        let (hub, mut rx) = hub_with_clients(local_room(2, true), &["A-host", "A-g1"]).await;
        let state = test_state(hub.clone());
        add(&hub, "A-g1", r#"{"op":"local_add"}"#).await;
        handle_move(&state, "A-host", op(r#"{"op":"move","from_slot":2,"to_slot":0}"#)).await.unwrap();
        {
            let g = hub.inner.lock().await;
            assert_eq!(g.lobbies["A"].locals_of("A-g1").next(), Some(0));
            assert_eq!(g.lobbies["A"].seat_of("A-host"), Some(2));
        }
        drain(rx.get_mut("A-host").unwrap());
        handle_set_match_caps(
            &hub,
            "A-host",
            op(r#"{"op":"set_match_caps","match_caps":{"relay_via":"server","local_players":1}}"#),
        )
        .await
        .unwrap();
        let g = hub.inner.lock().await;
        let l = &g.lobbies["A"];
        assert_eq!(l.seat_of("A-host"), Some(0), "the leader runs the hub");
        assert_eq!(l.locals_of("A-g1").next(), Some(2), "the local player took the leader's old seat");
        let caps = l.match_caps.clone();
        assert_eq!(host_relay_decision(l, &caps), Ok("server_relay"));
    }

    #[tokio::test]
    async fn signals_and_chat_skip_local_players_and_capacity_counts_computers() {
        let (hub, mut rx) = hub_with_clients(local_room(2, false), &["A-host", "A-g1"]).await;
        add(&hub, "A-g1", r#"{"op":"local_add"}"#).await;
        let id = hub.inner.lock().await.lobbies["A"].slots[2].as_ref().unwrap().player_id.clone();
        drain(rx.get_mut("A-host").unwrap());
        drain(rx.get_mut("A-g1").unwrap());
        /* a signal to a local id reaches nobody; a WebRTC one to it is refused */
        handle_signal(&hub, "A-host", op(&format!(r#"{{"op":"signal","type":131,"to_player_id":"{id}","text":"x"}}"#)))
            .await
            .unwrap();
        assert!(!is_signalled(&drain(rx.get_mut("A-g1").unwrap())));
        {
            let g = hub.inner.lock().await;
            assert_eq!(webrtc_signal_refusal(&g.lobbies["A"], "A-host", &id), Some("webrtc_bad_target"));
            /* seats vs computers in the budget and the transport */
            assert_eq!(match_members(&g.lobbies["A"]), 2);
            assert_eq!(player_count(&g.lobbies["A"]), 3);
            assert_eq!(g.lobbies["A"].computer_count(), 2);
        }
        /* chat reaches the connections once each */
        handle_chat(&hub, "A-g1", op(r#"{"op":"chat","text":"hi"}"#)).await.unwrap();
        assert_eq!(drain(rx.get_mut("A-host").unwrap()).iter().filter(|m| m["op"] == "chat").count(), 1);
    }

    #[tokio::test]
    async fn a_full_room_counts_seats_for_a_joiner_and_reports_computers() {
        let mut l = local_room(2, false);
        l.max_slots = 3;
        l.slots.truncate(3);
        let (hub, _rx) = hub_with_clients(l, &["A-host", "A-g1"]).await;
        add(&hub, "A-g1", r#"{"op":"local_add"}"#).await;
        let mut g = hub.inner.lock().await;
        g.clients.insert("J".into(), test_client("J"));
        match seat_joiner_locked(&mut g, "A", "J", "1.2.3.4", "0.0.0.0:1", None, None) {
            SeatResult::Err(code) => assert_eq!(code, "full"),
            SeatResult::Ok { .. } => panic!("the local player holds the last seat"),
            _ => panic!("unexpected"),
        }
    }

    #[tokio::test]
    async fn a_dropped_connection_clears_the_local_seat_too() {
        let (hub, _rx) = hub_with_clients(local_room(2, true), &["A-host", "A-g1"]).await;
        let state = test_state(hub.clone());
        add(&hub, "A-g1", r#"{"op":"local_add"}"#).await;
        /* the socket handler's exit path */
        client_leave(&state, "A-g1").await;
        let g = hub.inner.lock().await;
        assert_eq!(seats(&g.lobbies["A"]), 1);
    }

    /* A room of `seats` seats with the cap at `cap`, owners A-host, A-g1... */
    fn big_room(seats: usize, owners: usize, cap: u32, host: bool) -> Lobby {
        let mut l = lobby(seats, 0);
        l.lobby_id = "A".into();
        l.host_player_id = "A-host".into();
        let mut caps = json!({"relay_via": "server", "local_players": cap});
        if host {
            caps["host"] = json!("server");
        }
        l.match_caps = sanitize_match_caps(Some(caps));
        for i in 0..owners {
            let id = if i == 0 { "A-host".to_string() } else { format!("A-g{i}") };
            *l.seat_mut(i).unwrap() = Some(slot(&id));
        }
        l
    }

    async fn set_cap(hub: &WsLobbyHub, who: &str, cap: u32) {
        handle_set_match_caps(
            hub,
            who,
            op(&format!(
                r#"{{"op":"set_match_caps","match_caps":{{"relay_via":"server","local_players":{cap}}}}}"#
            )),
        )
        .await
        .unwrap();
    }

    /* `drain` stops at the first lag notice of the 4-message test channel;
     * this one reads on, for the tests that send many updates. */
    fn flush(rx: &mut broadcast::Receiver<String>) -> Vec<Value> {
        use broadcast::error::TryRecvError;
        let mut out = Vec::new();
        loop {
            match rx.try_recv() {
                Ok(m) => out.push(serde_json::from_str(&m).unwrap()),
                Err(TryRecvError::Empty) | Err(TryRecvError::Closed) => break out,
                Err(_) => {}
            }
        }
    }

    fn locals(l: &Lobby, owner: &str) -> Vec<usize> {
        l.locals_of(owner).collect()
    }

    #[tokio::test]
    async fn a_member_adds_three_local_players_quickly_and_no_fourth() {
        let (hub, mut rx) = hub_with_clients(big_room(12, 2, 3, false), &["A-host", "A-g1"]).await;
        for _ in 0..3 {
            add(&hub, "A-g1", r#"{"op":"local_add"}"#).await;
        }
        assert_eq!(drain(rx.get_mut("A-g1").unwrap()).iter().filter(|m| m["op"] == "error").count(), 0);
        add(&hub, "A-g1", r#"{"op":"local_add"}"#).await;
        assert_eq!(code_of(rx.get_mut("A-g1").unwrap()).as_deref(), Some("local_limit"));
        /* the others are not held to it: each owner has its own three */
        for _ in 0..3 {
            add(&hub, "A-host", r#"{"op":"local_add"}"#).await;
        }
        let g = hub.inner.lock().await;
        let l = &g.lobbies["A"];
        assert_eq!(locals(l, "A-g1").len(), 3);
        assert_eq!(locals(l, "A-host").len(), 3);
        assert_eq!(player_count(l), 8);
        assert_eq!(l.computer_count(), 2);
        let mut names: Vec<String> = l.slots.iter().flatten().map(|s| s.display_name.clone()).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), 8, "default names are unique: {names:?}");
    }

    #[tokio::test]
    async fn the_cap_in_the_room_is_the_limit_whatever_the_owner_asks() {
        let (hub, mut rx) = hub_with_clients(big_room(12, 2, 2, false), &["A-host", "A-g1"]).await;
        for _ in 0..3 {
            add(&hub, "A-g1", r#"{"op":"local_add"}"#).await;
        }
        assert_eq!(code_of(rx.get_mut("A-g1").unwrap()).as_deref(), Some("local_limit"));
        assert_eq!(locals(&hub.inner.lock().await.lobbies["A"], "A-g1").len(), 2);
    }

    #[tokio::test]
    async fn a_member_removes_one_local_player_by_seat_or_all() {
        let (hub, mut rx) = hub_with_clients(big_room(12, 2, 3, false), &["A-host", "A-g1"]).await;
        for _ in 0..3 {
            add(&hub, "A-g1", r#"{"op":"local_add"}"#).await;
        }
        assert_eq!(locals(&hub.inner.lock().await.lobbies["A"], "A-g1"), vec![2, 3, 4]);
        drain(rx.get_mut("A-g1").unwrap());
        let rm = |sl: &str| op(&format!(r#"{{"op":"local_remove"{sl}}}"#));
        /* not a local seat, not mine, out of range, the gallery, empty */
        for bad in [1, 0, 5, 12, 64, 99999] {
            handle_local_remove(&hub, "A-g1", rm(&format!(r#","slot":{bad}"#))).await.unwrap();
            assert_eq!(code_of(rx.get_mut("A-g1").unwrap()).as_deref(), Some("no_local_player"), "slot {bad}");
        }
        handle_local_remove(&hub, "A-host", rm(r#","slot":3"#)).await.unwrap();
        assert_eq!(code_of(rx.get_mut("A-host").unwrap()).as_deref(), Some("no_local_player"));
        assert_eq!(locals(&hub.inner.lock().await.lobbies["A"], "A-g1"), vec![2, 3, 4]);
        {
            let mut g = hub.inner.lock().await;
            g.lobbies.get_mut("A").unwrap().slots[1].as_mut().unwrap().ready = true;
        }
        handle_local_remove(&hub, "A-g1", rm(r#","slot":3"#)).await.unwrap();
        {
            let g = hub.inner.lock().await;
            let l = &g.lobbies["A"];
            assert_eq!(locals(l, "A-g1"), vec![2, 4]);
            assert!(l.slots.iter().flatten().all(|s| !s.ready), "a roster change clears Ready");
        }
        handle_local_remove(&hub, "A-g1", rm("")).await.unwrap();
        assert_eq!(player_count(&hub.inner.lock().await.lobbies["A"]), 2);
        /* nothing left: both forms answer no_local_player */
        handle_local_remove(&hub, "A-g1", rm("")).await.unwrap();
        assert_eq!(code_of(rx.get_mut("A-g1").unwrap()).as_deref(), Some("no_local_player"));
    }

    #[tokio::test]
    async fn local_players_move_one_by_one_and_only_the_owners_own() {
        let (hub, mut rx) = hub_with_clients(big_room(12, 3, 3, false), &["A-host", "A-g1", "A-g2"]).await;
        let state = test_state(hub.clone());
        for _ in 0..2 {
            add(&hub, "A-g1", r#"{"op":"local_add"}"#).await; /* 3, 4 */
        }
        add(&hub, "A-g2", r#"{"op":"local_add","to_slot":7}"#).await;
        drain(rx.get_mut("A-g1").unwrap());
        let mv = |sl: usize, t: usize| op(&format!(r#"{{"op":"seat_move","slot":{sl},"to_slot":{t}}}"#));
        handle_seat_move(&state, "A-g1", mv(4, 9)).await.unwrap();
        assert_eq!(locals(&hub.inner.lock().await.lobbies["A"], "A-g1"), vec![3, 9]);
        /* another owner's local, mine-as-a-computer, an empty seat, the gallery */
        for bad in [7, 1, 5] {
            handle_seat_move(&state, "A-g1", mv(bad, 10)).await.unwrap();
            assert_eq!(code_of(rx.get_mut("A-g1").unwrap()).as_deref(), Some("no_local_player"), "slot {bad}");
        }
        handle_seat_move(&state, "A-g1", mv(3, 99)).await.unwrap();
        assert_eq!(code_of(rx.get_mut("A-g1").unwrap()).as_deref(), Some("bad_slot"));
        handle_seat_move(&state, "A-g1", mv(3, 7)).await.unwrap();
        assert_eq!(code_of(rx.get_mut("A-g1").unwrap()).as_deref(), Some("slot_taken"));
        assert_eq!(locals(&hub.inner.lock().await.lobbies["A"], "A-g2"), vec![7]);
    }

    #[tokio::test]
    async fn lowering_the_cap_keeps_each_owners_lowest_seats() {
        let (hub, mut rx) = hub_with_clients(big_room(12, 2, 3, false), &["A-host", "A-g1"]).await;
        add(&hub, "A-g1", r#"{"op":"local_add","to_slot":9}"#).await;
        add(&hub, "A-g1", r#"{"op":"local_add","to_slot":4}"#).await;
        add(&hub, "A-g1", r#"{"op":"local_add","to_slot":6}"#).await;
        add(&hub, "A-host", r#"{"op":"local_add","to_slot":11}"#).await;
        add(&hub, "A-host", r#"{"op":"local_add","to_slot":2}"#).await;
        flush(rx.get_mut("A-host").unwrap());
        {
            let mut g = hub.inner.lock().await;
            for s in g.lobbies.get_mut("A").unwrap().slots.iter_mut().flatten() {
                s.ready = true;
            }
        }
        set_cap(&hub, "A-host", 1).await;
        {
            let g = hub.inner.lock().await;
            let l = &g.lobbies["A"];
            assert_eq!(locals(l, "A-g1"), vec![4]);
            assert_eq!(locals(l, "A-host"), vec![2]);
            assert!(l.slots.iter().flatten().all(|s| !s.ready));
        }
        let up = drain(rx.get_mut("A-host").unwrap()).into_iter().rev().find(|m| m["op"] == "lobby_update").unwrap();
        assert_eq!(up["player_count"], 4);
        /* the same cap again changes nothing */
        set_cap(&hub, "A-host", 1).await;
        assert_eq!(player_count(&hub.inner.lock().await.lobbies["A"]), 4);
        set_cap(&hub, "A-host", 2).await;
        add(&hub, "A-g1", r#"{"op":"local_add"}"#).await;
        assert_eq!(locals(&hub.inner.lock().await.lobbies["A"], "A-g1"), vec![3, 4]);
        set_cap(&hub, "A-host", 0).await;
        assert_eq!(player_count(&hub.inner.lock().await.lobbies["A"]), 2);
    }

    #[test]
    fn enforce_local_caps_is_deterministic_and_leaves_computers_alone() {
        let mut l = big_room(8, 2, 3, true);
        for (i, owner) in [(2, "A-g1"), (3, "A-host"), (4, "A-g1"), (5, "A-g1"), (6, "A-host")] {
            let mut s = slot(&format!("local-{i}"));
            s.local_of = Some(owner.to_string());
            l.slots[i] = Some(s);
        }
        let caps = sanitize_match_caps(Some(json!({"relay_via": "server", "host": "server", "local_players": 2})));
        assert!(enforce_local_caps(&mut l, &caps));
        assert_eq!(locals(&l, "A-g1"), vec![2, 4]);
        assert_eq!(locals(&l, "A-host"), vec![3, 6]);
        assert!(l.seat_of("A-host").is_some() && l.seat_of("A-g1").is_some());
        assert!(!enforce_local_caps(&mut l, &caps), "nothing more to do");
    }

    #[tokio::test]
    async fn switching_to_player_hosting_clears_seat_zero_with_several_locals_around() {
        let (hub, mut rx) = hub_with_clients(big_room(4, 2, 3, true), &["A-host", "A-g1"]).await;
        let state = test_state(hub.clone());
        add(&hub, "A-g1", r#"{"op":"local_add"}"#).await; /* 2 */
        add(&hub, "A-g1", r#"{"op":"local_add"}"#).await; /* 3 */
        handle_move(&state, "A-host", op(r#"{"op":"move","from_slot":3,"to_slot":0}"#)).await.unwrap();
        assert_eq!(hub.inner.lock().await.lobbies["A"].locals_of("A-g1").next(), Some(0));
        drain(rx.get_mut("A-host").unwrap());
        set_cap(&hub, "A-host", 3).await;
        let g = hub.inner.lock().await;
        let l = &g.lobbies["A"];
        assert_eq!(l.seat_of("A-host"), Some(0));
        assert_eq!(locals(l, "A-g1").len(), 2, "both survive: the leader's old seat took one");
        assert!(!l.is_local_seat(0));
    }

    #[tokio::test]
    async fn a_full_player_hosted_room_drops_the_local_that_cannot_leave_seat_zero() {
        /* the leader sits at seat 2, every other seat is taken: the local
         * player at seat 0 swaps with the leader, so nobody is lost */
        let (hub, _rx) = hub_with_clients(big_room(4, 2, 3, true), &["A-host", "A-g1"]).await;
        let state = test_state(hub.clone());
        add(&hub, "A-g1", r#"{"op":"local_add"}"#).await;
        add(&hub, "A-g1", r#"{"op":"local_add"}"#).await;
        handle_move(&state, "A-host", op(r#"{"op":"move","from_slot":3,"to_slot":0}"#)).await.unwrap();
        set_cap(&hub, "A-host", 3).await;
        let g = hub.inner.lock().await;
        assert_eq!(player_count(&g.lobbies["A"]), 4);
        assert_eq!(g.lobbies["A"].seat_of("A-host"), Some(0));
    }

    #[tokio::test]
    async fn seat_swaps_and_the_lead_pass_move_several_locals_correctly() {
        let (hub, mut rx) = hub_with_clients(big_room(12, 3, 3, true), &["A-host", "A-g1", "A-g2"]).await;
        let state = test_state(hub.clone());
        add(&hub, "A-g1", r#"{"op":"local_add"}"#).await; /* 3 */
        add(&hub, "A-g1", r#"{"op":"local_add"}"#).await; /* 4 */
        add(&hub, "A-g2", r#"{"op":"local_add"}"#).await; /* 5 */
        drain(rx.get_mut("A-host").unwrap());
        /* the leader trades seats with a local: it goes to the leader's old seat */
        let mv = |f: usize, t: usize| op(&format!(r#"{{"op":"move","from_slot":{f},"to_slot":{t}}}"#));
        handle_move(&state, "A-host", mv(0, 4)).await.unwrap();
        {
            let g = hub.inner.lock().await;
            let l = &g.lobbies["A"];
            assert_eq!(l.seat_of("A-host"), Some(4));
            assert_eq!(locals(l, "A-g1"), vec![0, 3]);
        }
        /* an owner never ends up in the gallery while any of its locals sit */
        assert_eq!(swap_refusal(&hub.inner.lock().await.lobbies["A"], 1, 64), Some("has_local_player"));
        /* the lead goes to a real player; the locals stay, each with its owner */
        {
            let mut g = hub.inner.lock().await;
            let l = g.lobbies.get_mut("A").unwrap();
            pass_lead(l, "A-g1");
            assert_eq!(l.host_player_id, "A-g1");
            assert_eq!(locals(l, "A-g1").len(), 2);
            assert_eq!(locals(l, "A-g2").len(), 1);
        }
    }

    #[tokio::test]
    async fn a_seat_swap_answer_needs_an_ask_from_that_asker() {
        let (hub, _rx) = hub_with_clients(relay_room("S", 3), &["S-host", "S-g1", "S-g2"]).await;
        let state = test_state(hub.clone());
        let answer = |asker: &str| op(&format!(r#"{{"op":"seat_swap_answer","accept":true,"asker_player_id":"{asker}"}}"#));
        /* nobody asked: an "accept" from the attacker moves nobody */
        handle_seat_swap_answer(&state, "S-g2", answer("S-host")).await.unwrap();
        handle_seat_swap_answer(&state, "S-g2", answer("S-g1")).await.unwrap();
        {
            let g = hub.inner.lock().await;
            assert_eq!(g.lobbies["S"].seat_of("S-host"), Some(0));
            assert_eq!(g.lobbies["S"].seat_of("S-g1"), Some(1));
            assert_eq!(g.lobbies["S"].seat_of("S-g2"), Some(2));
        }
        /* an ask to someone else cannot be answered by a third player */
        handle_seat_swap_request(&hub, "S-g1", op(r#"{"op":"seat_swap_request","target_slot":0}"#)).await.unwrap();
        handle_seat_swap_answer(&state, "S-g2", answer("S-g1")).await.unwrap();
        assert_eq!(hub.inner.lock().await.lobbies["S"].seat_of("S-g1"), Some(1));
        /* the asked player can (the ask was spent above, so ask again) */
        handle_seat_swap_request(&hub, "S-g1", op(r#"{"op":"seat_swap_request","target_slot":2}"#)).await.unwrap();
        handle_seat_swap_answer(&state, "S-g2", answer("S-g1")).await.unwrap();
        let g = hub.inner.lock().await;
        assert_eq!(g.lobbies["S"].seat_of("S-g1"), Some(2));
        assert_eq!(g.lobbies["S"].seat_of("S-g2"), Some(1));
    }

    #[test]
    fn per_address_keys_group_ipv6_by_64() {
        assert_eq!(ip_key("2001:db8:1:2:aaaa::1"), ip_key("2001:db8:1:2:bbbb::9"));
        assert_ne!(ip_key("2001:db8:1:2::1"), ip_key("2001:db8:1:3::1"));
        assert_eq!(ip_key("8.8.8.8"), "8.8.8.8");
        assert_eq!(ip_key("::ffff:8.8.8.8"), "8.8.8.8");
    }

    #[test]
    fn refused_signals_still_spend_the_connection_budget() {
        let mut lim = OpLimiter::default();
        let t0 = Instant::now();
        let mut closed = false;
        for _ in 0..10_000 {
            if lim.check("signal", t0) == OpVerdict::Close {
                closed = true;
                break;
            }
        }
        assert!(closed, "a signal flood is closed like any other");
    }

    #[tokio::test]
    async fn kicking_any_of_the_seats_removes_the_computer_and_all_its_locals() {
        for kicked_seat in [1usize, 3, 4, 5] {
            let (hub, mut rx) = hub_with_clients(big_room(12, 3, 3, false), &["A-host", "A-g1", "A-g2"]).await;
            let state = test_state(hub.clone());
            for _ in 0..3 {
                add(&hub, "A-g1", r#"{"op":"local_add"}"#).await; /* 3, 4, 5 */
            }
            add(&hub, "A-g2", r#"{"op":"local_add"}"#).await; /* 6 */
            flush(rx.get_mut("A-g1").unwrap());
            handle_kick(&state, "A-host", op(&format!(r#"{{"op":"kick","slot":{kicked_seat}}}"#))).await.unwrap();
            let g = hub.inner.lock().await;
            let l = &g.lobbies["A"];
            assert!(l.seat_of("A-g1").is_none(), "seat {kicked_seat}");
            assert!(locals(l, "A-g1").is_empty());
            assert_eq!(locals(l, "A-g2").len(), 1, "the others keep theirs");
            assert_eq!(player_count(l), 3);
            drop(g);
            assert!(flush(rx.get_mut("A-g1").unwrap()).iter().any(|m| m["op"] == "kicked"));
        }
    }

    #[tokio::test]
    async fn an_owner_leaving_or_dropping_takes_all_its_locals_and_the_seats_are_free_again() {
        let (hub, _rx) = hub_with_clients(big_room(12, 3, 3, true), &["A-host", "A-g1", "A-g2"]).await;
        let state = test_state(hub.clone());
        for _ in 0..3 {
            add(&hub, "A-g1", r#"{"op":"local_add"}"#).await;
        }
        add(&hub, "A-g2", r#"{"op":"local_add"}"#).await;
        client_leave(&state, "A-g1").await;
        {
            let g = hub.inner.lock().await;
            let l = &g.lobbies["A"];
            assert_eq!(player_count(l), 3);
            assert!(l.slots.iter().flatten().all(|s| s.local_of.as_deref() != Some("A-g1")));
        }
        /* a rejoin is a new connection and starts from nothing: no stale seats */
        {
            let mut g = hub.inner.lock().await;
            g.clients.insert("A-g1".into(), {
                let mut c = test_client("A-g1");
                c.lobby_id = Some("A".into());
                c
            });
            let l = g.lobbies.get_mut("A").unwrap();
            let i = l.slots.iter().position(|s| s.is_none()).unwrap();
            l.slots[i] = Some(slot("A-g1"));
        }
        assert!(locals(&hub.inner.lock().await.lobbies["A"], "A-g1").is_empty());
        add(&hub, "A-g1", r#"{"op":"local_add"}"#).await;
        assert_eq!(locals(&hub.inner.lock().await.lobbies["A"], "A-g1").len(), 1);
    }

    #[tokio::test]
    async fn the_leader_leaving_with_locals_around_passes_the_room_to_a_real_player() {
        let (hub, mut rx) = hub_with_clients(big_room(12, 3, 3, true), &["A-host", "A-g1", "A-g2"]).await;
        let state = test_state(hub.clone());
        for _ in 0..3 {
            add(&hub, "A-host", r#"{"op":"local_add"}"#).await;
        }
        add(&hub, "A-g2", r#"{"op":"local_add"}"#).await;
        drain(rx.get_mut("A-g1").unwrap());
        client_leave(&state, "A-host").await;
        let g = hub.inner.lock().await;
        let l = &g.lobbies["A"];
        assert!(
            l.slots.iter().flatten().all(|s| s.local_of.as_deref() != Some("A-host")),
            "the leader's locals left with it"
        );
        assert_ne!(l.host_player_id, "A-host");
        assert!(l.seat_of(&l.host_player_id).is_some_and(|s| !l.is_local_seat(s)));
        assert_eq!(player_count(l), 3);
    }

    #[tokio::test]
    async fn a_room_of_twelve_seats_with_locals_fills_up_and_refuses_the_next() {
        let (hub, mut rx) = hub_with_clients(big_room(12, 3, 3, false), &["A-host", "A-g1", "A-g2"]).await;
        for who in ["A-host", "A-g1", "A-g2"] {
            for _ in 0..3 {
                add(&hub, who, r#"{"op":"local_add"}"#).await;
            }
        }
        assert_eq!(player_count(&hub.inner.lock().await.lobbies["A"]), 12);
        flush(rx.get_mut("A-g2").unwrap());
        /* the per-owner cap binds first */
        add(&hub, "A-g2", r#"{"op":"local_add"}"#).await;
        assert_eq!(code_of(rx.get_mut("A-g2").unwrap()).as_deref(), Some("local_limit"));
        let (hub, mut rx) = hub_with_clients(big_room(12, 4, 3, false), &["A-host", "A-g1", "A-g2", "A-g3"]).await;
        for who in ["A-host", "A-g1", "A-g2"] {
            for _ in 0..3 {
                add(&hub, who, r#"{"op":"local_add"}"#).await;
            }
        }
        flush(rx.get_mut("A-g3").unwrap());
        add(&hub, "A-g3", r#"{"op":"local_add"}"#).await;
        let err = flush(rx.get_mut("A-g3").unwrap()).into_iter().find(|m| m["op"] == "error");
        assert_eq!(err.unwrap()["code"], "room_full");
    }

    #[tokio::test]
    async fn a_match_still_needs_two_computers_however_many_locals() {
        let (hub, mut rx) = hub_with_clients(big_room(12, 1, 3, false), &["A-host"]).await;
        let state = test_state(hub.clone());
        for _ in 0..3 {
            add(&hub, "A-host", r#"{"op":"local_add"}"#).await;
        }
        {
            let g = hub.inner.lock().await;
            assert_eq!(player_count(&g.lobbies["A"]), 4);
            assert_eq!(g.lobbies["A"].computer_count(), 1);
        }
        drain(rx.get_mut("A-host").unwrap());
        assert_eq!(start_lobby(&state, "A", None, Some("A-host"), false).await, Err("need_players"));
    }

    #[tokio::test]
    async fn local_players_cannot_be_added_while_the_match_runs_or_in_automatch() {
        let (hub, mut rx) = hub_with_clients(big_room(12, 2, 3, false), &["A-host", "A-g1"]).await;
        add(&hub, "A-g1", r#"{"op":"local_add"}"#).await;
        {
            hub.inner.lock().await.lobbies.get_mut("A").unwrap().playing = true;
        }
        drain(rx.get_mut("A-g1").unwrap());
        add(&hub, "A-g1", r#"{"op":"local_add"}"#).await;
        assert_eq!(code_of(rx.get_mut("A-g1").unwrap()).as_deref(), Some("match_running"));
        handle_local_remove(&hub, "A-g1", op(r#"{"op":"local_remove","slot":2}"#)).await.unwrap();
        assert_eq!(code_of(rx.get_mut("A-g1").unwrap()).as_deref(), Some("match_running"));
        assert_eq!(locals(&hub.inner.lock().await.lobbies["A"], "A-g1"), vec![2]);
    }

    #[tokio::test]
    async fn a_signal_for_a_local_seat_comes_from_the_owners_connection() {
        let (hub, mut rx) = hub_with_clients(big_room(12, 2, 3, false), &["A-host", "A-g1"]).await;
        add(&hub, "A-g1", r#"{"op":"local_add"}"#).await;
        drain(rx.get_mut("A-host").unwrap());
        handle_signal(&hub, "A-g1", op(r#"{"op":"signal","type":132,"to_player_id":"A-host","text":"{\"seat\":2}"}"#))
            .await
            .unwrap();
        let got = drain(rx.get_mut("A-host").unwrap());
        let sig = got.iter().find(|m| m["op"] == "signal").expect("the leader gets it");
        assert_eq!(sig["from_player_id"], "A-g1");
    }
}

#[cfg(test)]
mod name_tests {
    use super::*;

    fn msg(json: &str) -> InMsg {
        serde_json::from_str(json).expect("parse")
    }

    #[test]
    fn control_characters_never_reach_a_peer() {
        /* The gap this closes: a name went to every peer as chat's `from`
         * while a chat LINE was control-stripped three functions away. */
        let mut m = msg(r#"{"op":"hello","display_name":"Ma\nri\tsa "}"#);
        assert_eq!(m.sanitize_in_place(), None);
        assert_eq!(m.display_name.as_deref(), Some("Marisa"));
    }

    #[test]
    fn a_name_is_capped_in_characters_and_in_bytes() {
        let long = "a".repeat(200);
        let mut m = msg(&format!(r#"{{"op":"hello","display_name":"{long}"}}"#));
        assert_eq!(m.sanitize_in_place(), None);
        assert_eq!(
            m.display_name.as_deref().unwrap().chars().count(),
            crate::names::NAME_MAX_CHARS
        );

        /* 32 four-byte characters is 128 bytes -- over the 64-byte field every
         * client stores this in, so the BYTE cap has to bind first. */
        let wide = "\u{1F600}".repeat(64);
        let mut m = msg(&format!(r#"{{"op":"hello","display_name":"{wide}"}}"#));
        assert_eq!(m.sanitize_in_place(), None);
        let got = m.display_name.as_deref().unwrap();
        assert!(got.len() <= crate::names::NAME_MAX_BYTES, "{} bytes", got.len());
        /* Cut on a character boundary, so no client truncates mid-sequence. */
        assert!(got.chars().all(|c| c == '\u{1F600}'));
    }

    #[test]
    fn a_name_that_trims_to_nothing_is_none() {
        let mut m = msg(r#"{"op":"hello","display_name":"  \t "}"#);
        assert_eq!(m.sanitize_in_place(), None);
        assert_eq!(m.display_name, None);
    }

    #[test]
    fn a_profane_name_is_refused_not_masked() {
        let mut m = msg(r#"{"op":"hello","display_name":"fuck"}"#);
        assert_eq!(m.sanitize_in_place(), Some("name_rejected"));
        /* Refused at the boundary, so the caller answers `name_rejected` and
         * dispatches nothing: `hello`, `create` and `join` all carry a name,
         * and none of them may apply this one. */
        let mut m = msg(r#"{"op":"create","display_name":"sh1t","name":"Room"}"#);
        assert_eq!(m.sanitize_in_place(), Some("name_rejected"));
        let mut m = msg(r#"{"op":"join","display_name":"f.u.c.k"}"#);
        assert_eq!(m.sanitize_in_place(), Some("name_rejected"));
    }

    #[test]
    fn an_ordinary_name_passes_untouched() {
        let mut m =
            msg(r#"{"op":"hello","display_name":"Scunthorpe","game_name":"Crash Bash"}"#);
        assert_eq!(m.sanitize_in_place(), None);
        assert_eq!(m.display_name.as_deref(), Some("Scunthorpe"));
        assert_eq!(m.game_name.as_deref(), Some("Crash Bash"));
    }

    #[test]
    fn a_room_title_is_refused_but_a_game_title_is_a_key() {
        /* A room title sits in the lobby browser in front of everyone
         * shopping for a game, so it is refused like a player name and the
         * host is asked to rename the room. */
        let mut m = msg(r#"{"op":"create","name":"fuck lobby","game_name":"Crash Bash"}"#);
        assert_eq!(m.sanitize_in_place(), Some("lobby_name_rejected"));

        /* A scoping key: clients match the lobby list and the server chat on
         * string equality, so touching it would split one game in two. */
        let mut m = msg(r#"{"op":"create","name":"Reimu's Room","game_name":"Crash Bash"}"#);
        assert_eq!(m.sanitize_in_place(), None);
        assert_eq!(m.name.as_deref(), Some("Reimu's Room"));
        assert_eq!(m.game_name.as_deref(), Some("Crash Bash"));
    }

    #[test]
    fn a_password_is_validated_never_rewritten() {
        /* Dropping a character would leave the host holding a password that
         * is not the one they typed, so anything unusable is refused whole. */
        let mut m = msg(r#"{"op":"create","password":"hunter2 !@#$%^&*()"}"#);
        assert_eq!(m.sanitize_in_place(), None);
        assert_eq!(m.password.as_deref(), Some("hunter2 !@#$%^&*()"));

        /* Never filtered: a password is never shown to anyone, and it is
         * salted and hashed before it is stored. */
        let mut m = msg(r#"{"op":"create","password":"fuck"}"#);
        assert_eq!(m.sanitize_in_place(), None);
        assert_eq!(m.password.as_deref(), Some("fuck"));

        let mut m = msg(r#"{"op":"join","password":"a\u0009b"}"#);
        assert_eq!(m.sanitize_in_place(), Some("password_invalid"));

        let long = "a".repeat(PASSWORD_MAX_BYTES + 1);
        let mut m = msg(&format!(r#"{{"op":"join","password":"{long}"}}"#));
        assert_eq!(m.sanitize_in_place(), Some("password_invalid"));
    }
}

#[cfg(test)]
mod list_scope_tests {
    use super::*;

    fn account(id: &str) -> crate::identity::Player {
        crate::identity::Player {
            id: Uuid::parse_str(id).unwrap_or_else(|_| Uuid::new_v4()),
            discord_id: String::new(),
            discord_username: String::new(),
            handle: String::new(),
        }
    }

    /// A signed-in client, so a block has an account to name.
    fn client_acct(g: &mut HubInner, id: &str, name: &str, game: &str,
                   acct: &str, blocks: &[&str]) {
        client(g, id, name, game);
        let c = g.clients.get_mut(id).unwrap();
        c.account = Some(account(acct));
        c.blocks = blocks.iter().map(|s| s.to_string()).collect();
    }

    /// Both directions of a block, as the list and the join gate see it.
    #[test]
    fn a_block_hides_the_room_from_the_blocked_player_both_ways() {
        const A: &str = "11111111-1111-4111-8111-111111111111";
        const B: &str = "22222222-2222-4222-8222-222222222222";

        /* The direction a client cannot do for itself: the HOST blocked them,
         * and they have no way to know it. */
        let mut g = HubInner::default();
        client_acct(&mut g, "host", "HostGuy", "G", A, &[B]);
        client_acct(&mut g, "them", "Nuisance", "G", B, &[]);
        assert!(blocked_between(&g, "them", "host"));
        assert!(blocked_between(&g, "host", "them"), "symmetric");

        /* And the direction they could have done themselves. */
        let mut g2 = HubInner::default();
        client_acct(&mut g2, "host", "HostGuy", "G", A, &[]);
        client_acct(&mut g2, "them", "Nuisance", "G", B, &[A]);
        assert!(blocked_between(&g2, "them", "host"));

        /* Nobody blocked anybody. */
        let mut g3 = HubInner::default();
        client_acct(&mut g3, "host", "HostGuy", "G", A, &[]);
        client_acct(&mut g3, "them", "Nuisance", "G", B, &[]);
        assert!(!blocked_between(&g3, "them", "host"));
    }

    /// A guest can neither block nor be blocked: there is no account to name,
    /// and matching on the empty string would have every guest blocking every
    /// other guest.
    #[test]
    fn a_guest_is_neither_blocker_nor_blocked() {
        const A: &str = "33333333-3333-4333-8333-333333333333";
        let mut g = HubInner::default();
        client_acct(&mut g, "signed", "Host", "G", A, &[""]);
        client(&mut g, "guest", "Guest", "G");
        assert!(!blocked_between(&g, "guest", "signed"));
        assert!(!blocked_between(&g, "signed", "guest"));
    }

    fn client(g: &mut HubInner, id: &str, name: &str, game: &str) {
        let (tx, _rx) = broadcast::channel(8);
        g.clients.insert(
            id.to_string(),
            ClientMeta {
                player_id: id.to_string(),
                display_name: name.to_string(),
                account: None,
                peer_ip: "127.0.0.1".into(),
                country: String::new(),
                game_name: game.to_string(),
                lobby_id: None,
                pending_mod_lobby: None,
                blocks: Default::default(),
            probe_rtt_ms: -1,
            signal_bucket: SignalBucket::default(),
            buckets: Default::default(),
            last_active: Instant::now(),
                tx,
            },
        );
    }

    /// The bug this exists to prevent: `list` was filtered by title, but the
    /// PUSHED list (the 1 Hz tick and the broadcast on every change) was not.
    /// A client asked a filtered question, got the right answer, and had it
    /// overwritten a second later by every player on the server. It looked
    /// like the filter did not work, when in fact the last word came from a
    /// path that never filtered at all -- which is why this asserts on the
    /// PUSHED payload and not on the request path.
    #[test]
    fn a_pushed_list_carries_only_the_recipients_own_title() {
        let mut g = HubInner::default();
        client(&mut g, "p1", "GundamPlayer", "Gundam Wing Endless Duel");
        client(&mut g, "p2", "YugiohPlayer", "Yu-Gi-Oh! Forbidden Memories");

        let seen = lobby_list_json_for(&g, "p1");
        assert!(seen.contains("GundamPlayer"));
        assert!(
            !seen.contains("YugiohPlayer"),
            "another title's player leaked into a pushed list: {seen}"
        );

        /* And symmetrically, so this is a scope rule rather than one title
         * happening to sort first. */
        let seen = lobby_list_json_for(&g, "p2");
        assert!(seen.contains("YugiohPlayer"));
        assert!(!seen.contains("GundamPlayer"));
    }

    /// A client that has not said what it is playing has not told us what to
    /// filter by. Showing it nothing would make the browser look empty rather
    /// than unfiltered, which is the worse failure of the two.
    #[test]
    fn a_client_with_no_title_yet_still_sees_everyone() {
        let mut g = HubInner::default();
        client(&mut g, "p1", "GundamPlayer", "Gundam Wing Endless Duel");
        client(&mut g, "p2", "Browsing", "");

        let seen = lobby_list_json_for(&g, "p2");
        assert!(seen.contains("GundamPlayer"));
        assert!(seen.contains("Browsing"));
    }
}

#[cfg(test)]
mod chat_ring_tests {
    use super::*;

    fn ring() -> HubInner {
        HubInner::default()
    }

    #[test]
    fn a_reported_id_resolves_to_the_servers_own_text() {
        // The point of the ring: a report names a message, and the server
        // supplies the words. Nothing the reporter sends becomes evidence.
        let mut g = ring();
        let mid = g.remember_chat("acc1", "Alice", "the line", "lobby", "L1", "G");
        let (line, _ctx) = g.chat_with_context(&mid).expect("should resolve");
        assert_eq!(line.text, "the line");
        assert_eq!(line.from_account, "acc1");
        assert_eq!(line.from_name, "Alice");
    }

    #[test]
    fn ids_are_not_reused_within_a_run() {
        let mut g = ring();
        let a = g.remember_chat("acc1", "A", "one", "lobby", "L1", "G");
        let b = g.remember_chat("acc1", "A", "two", "lobby", "L1", "G");
        assert_ne!(a, b);
        assert_eq!(g.chat_with_context(&a).unwrap().0.text, "one");
        assert_eq!(g.chat_with_context(&b).unwrap().0.text, "two");
    }

    #[test]
    fn an_unknown_id_resolves_to_nothing() {
        // What a report of a line that has scrolled away must hit: refused,
        // never guessed at.
        let g = ring();
        assert!(g.chat_with_context("nope").is_none());
    }

    #[test]
    fn context_is_the_preceding_lines_of_the_same_room() {
        let mut g = ring();
        g.remember_chat("a", "Alice", "first", "lobby", "L1", "G");
        // Another room entirely: must not leak into a record about L1.
        g.remember_chat("c", "Carol", "elsewhere", "lobby", "L2", "G");
        g.remember_chat("b", "Bob", "second", "lobby", "L1", "G");
        let mid = g.remember_chat("a", "Alice", "reported", "lobby", "L1", "G");

        let (_line, ctx) = g.chat_with_context(&mid).unwrap();
        assert!(ctx.contains("Alice: first"));
        assert!(ctx.contains("Bob: second"));
        assert!(
            !ctx.contains("elsewhere"),
            "another room's chat must not reach a moderation record: {ctx}"
        );
        assert!(
            !ctx.contains("reported"),
            "context is what came BEFORE, not the line itself"
        );
    }

    #[test]
    fn server_chat_and_lobby_chat_do_not_share_context() {
        let mut g = ring();
        g.remember_chat("a", "Alice", "in a room", "lobby", "L1", "G");
        let mid = g.remember_chat("b", "Bob", "in the server channel", "server", "", "G");
        let (_l, ctx) = g.chat_with_context(&mid).unwrap();
        assert!(!ctx.contains("in a room"), "{ctx}");
    }

    #[test]
    fn the_ring_is_bounded_and_old_lines_stop_being_reportable() {
        // Chat is not persisted, and a report is the only thing that promotes
        // a line out of memory. That has to stay true however busy a server
        // gets, so the oldest ids must genuinely go.
        let mut g = ring();
        let first = g.remember_chat("a", "A", "oldest", "lobby", "L1", "G");
        for i in 0..CHAT_RING_MAX {
            g.remember_chat("a", "A", &format!("line {i}"), "lobby", "L1", "G");
        }
        assert_eq!(g.chat_ring.len(), CHAT_RING_MAX);
        assert!(
            g.chat_with_context(&first).is_none(),
            "the oldest line should have aged out of the ring"
        );
    }
}

#[cfg(test)]
mod hub_lock_tests {
    use super::*;
    use std::time::Duration;

    /// With `DISCORD_REQUIRED`, a connection that has not signed in must not
    /// show up in anyone's players-online list.
    #[tokio::test]
    async fn require_login_hides_unauthenticated_clients_from_the_player_list() {
        let hub = WsLobbyHub::new().with_require_login(true);
        let (tx, _rx) = broadcast::channel(4);
        let mut g = hub.inner.lock().await;
        g.clients.insert(
            "guest".to_string(),
            ClientMeta {
                player_id: "guest".to_string(),
                display_name: "Guesty".to_string(),
                account: None,
                peer_ip: "127.0.0.1".into(),
                country: String::new(),
                game_name: "G".to_string(),
                lobby_id: None,
                pending_mod_lobby: None,
                blocks: Default::default(),
                probe_rtt_ms: -1,
                signal_bucket: SignalBucket::default(),
                buckets: Default::default(),
                last_active: Instant::now(),
                tx,
            },
        );
        let v: Value = serde_json::from_str(&lobby_list_json_filtered(&g, Some("G"), None)).unwrap();
        assert!(v["players"].as_array().unwrap().is_empty());
        g.require_login = false;
        let v: Value = serde_json::from_str(&lobby_list_json_filtered(&g, Some("G"), None)).unwrap();
        assert_eq!(v["players"].as_array().unwrap().len(), 1);
    }

    /// A room row carries its host's round trip to this server (reported via
    /// `automatch_rtt`), so a browser can estimate its own latency to the
    /// host before joining; -1 until the host has reported one.
    #[tokio::test]
    async fn lobby_row_carries_the_host_rtt() {
        let (hub, _rxs) = signal_hub().await;
        let mut g = hub.inner.lock().await;
        let row = |g: &HubInner| -> Value {
            let v: Value =
                serde_json::from_str(&lobby_list_json_filtered(g, Some("G"), None)).unwrap();
            v["lobbies"][0].clone()
        };
        g.clients.get_mut("a").unwrap().probe_rtt_ms = -1;
        assert_eq!(row(&g)["host_rtt_ms"], -1);
        g.clients.get_mut("a").unwrap().probe_rtt_ms = 42;
        assert_eq!(row(&g)["host_rtt_ms"], 42);
    }

    /// `handle_create` must answer a seated client and RETURN.
    ///
    /// It used to call `send_to` -- which takes the hub lock -- from inside
    /// the block that already held it. The tokio mutex is not reentrant, so
    /// the task parked forever with the lock held and every other connection
    /// on the server wedged behind it: a handshake and then silence, no
    /// `welcome`, `/stats` hanging, while `/health` and sign-in kept working
    /// because they never touch the hub. Guarded by a timeout so a
    /// regression fails the suite instead of hanging it.
    #[tokio::test]
    async fn create_while_seated_answers_instead_of_wedging_the_hub() {
        let hub = WsLobbyHub::new();
        let (tx, mut rx) = broadcast::channel(4);
        {
            let mut g = hub.inner.lock().await;
            g.clients.insert(
                "p".to_string(),
                ClientMeta {
                    player_id: "p".to_string(),
                    display_name: "p".to_string(),
                    account: None,
                    peer_ip: "127.0.0.1".into(),
                    country: String::new(),
                    game_name: "G".to_string(),
                    lobby_id: Some("room".to_string()),
                    pending_mod_lobby: None,
                    blocks: Default::default(),
                    probe_rtt_ms: -1,
                    signal_bucket: SignalBucket::default(),
                    buckets: Default::default(),
                    last_active: Instant::now(),
                    tx,
                },
            );
        }
        let msg: InMsg = serde_json::from_str(r#"{"op":"create","name":"x"}"#).unwrap();
        let done = tokio::time::timeout(
            Duration::from_secs(2),
            handle_create(&hub, "p", "127.0.0.1", msg),
        )
        .await;
        assert!(done.is_ok(), "handle_create deadlocked on its own hub lock");
        let line = rx.try_recv().expect("the refusal reached the client");
        assert!(line.contains("already_in_lobby"), "{line}");
        /* And the hub is still usable by everyone else. */
        assert!(
            tokio::time::timeout(Duration::from_millis(500), hub.inner.lock())
                .await
                .is_ok(),
            "hub lock still held after handle_create returned"
        );
    }

    fn seat_for_signal(g: &mut HubInner, lid: &str, pid: &str, seat: usize) -> broadcast::Receiver<String> {
        let (tx, rx) = broadcast::channel(256);
        g.clients.insert(
            pid.to_string(),
            ClientMeta {
                player_id: pid.to_string(),
                display_name: pid.to_string(),
                account: None,
                peer_ip: "127.0.0.1".into(),
                country: String::new(),
                game_name: "G".to_string(),
                lobby_id: Some(lid.to_string()),
                pending_mod_lobby: None,
                blocks: Default::default(),
                probe_rtt_ms: -1,
                signal_bucket: SignalBucket::default(),
                buckets: Default::default(),
                last_active: Instant::now(),
                tx,
            },
        );
        let slot = Slot {
            player_id: pid.into(),
            display_name: pid.into(),
            ready: false,
            bios_offer: None,
            mod_offer: None,
            memcard_offer: None,
            country: String::new(),
            ice_path: None,
            ice_path_at: None,
            local_of: None,
        };
        // A seat outside the table leaves the client unseated.
        if let Some(cell) = g.lobbies.get_mut(lid).unwrap().seat_mut(seat) {
            *cell = Some(slot);
        }
        rx
    }

    /// A hub with room "L": seated a (0) and b (1), spectator s, and an
    /// unseated bystander x that claims the lobby.
    async fn signal_hub() -> (WsLobbyHub, Vec<broadcast::Receiver<String>>) {
        let hub = WsLobbyHub::new();
        let mut rxs = Vec::new();
        {
            let mut g = hub.inner.lock().await;
            g.lobbies.insert(
                "L".into(),
                Lobby {
                    lobby_id: "L".into(),
                    name: "L".into(),
                    game_name: "G".into(),
                    game_version: "1".into(),
                    disc_fp: String::new(),
                    host_player_id: "a".into(),
                    host_bind: String::new(),
                    host_endpoint: String::new(),
                    lan_endpoints: Vec::new(),
                    guest_endpoint: String::new(),
                    password_hash: None,
                    password_salt: None,
                    max_slots: 2,
                    session_id: 1,
                    slots: vec![None; 2],
                    allow_spectators: true,
                    spectators: vec![None; 4],
                    match_caps: None,
                    relay_host_player_id: String::new(),
                    started: false,
                    late_join: false,
                    in_match: false,
                    match_players: Vec::new(),
                    playing: false,
                    started_at: None,
                    run_kind: None,
                direct_run: false,
                    refused_why: None,
                    lead_request: None,
                    lead_declined: HashMap::new(),
                swap_asks: HashMap::new(),
                    kicked: HashMap::new(),
                    pw_failures: HashMap::new(),
                    relay_idle_since: None,
                    last_launch: None,
                    automatch: false,
                },
            );
            rxs.push(seat_for_signal(&mut g, "L", "a", 0));
            rxs.push(seat_for_signal(&mut g, "L", "b", 1));
            rxs.push(seat_for_signal(&mut g, "L", "s", spectator_seat(0)));
            rxs.push(seat_for_signal(&mut g, "L", "x", 3));
        }
        (hub, rxs)
    }

    /// The host's `match_state running:false` frees the room's place in any
    /// room, not only one that allows join in progress; a guest's does not.
    #[tokio::test]
    async fn host_match_end_releases_the_running_match() {
        let (hub, _rxs) = signal_hub().await;
        hub.inner.lock().await.lobbies.get_mut("L").unwrap().playing = true;
        let off: InMsg = serde_json::from_str(r#"{"op":"match_state","running":false}"#).unwrap();
        handle_match_state(&super::spectator_tests::test_state(hub.clone()), "b", off).await.unwrap();
        assert!(hub.inner.lock().await.lobbies["L"].playing, "a guest cannot end it");
        let off: InMsg = serde_json::from_str(r#"{"op":"match_state","running":false}"#).unwrap();
        handle_match_state(&super::spectator_tests::test_state(hub.clone()), "a", off).await.unwrap();
        assert!(!hub.inner.lock().await.lobbies["L"].playing);
        let on: InMsg = serde_json::from_str(r#"{"op":"match_state","running":true}"#).unwrap();
        handle_match_state(&super::spectator_tests::test_state(hub.clone()), "a", on).await.unwrap();
        assert!(!hub.inner.lock().await.lobbies["L"].playing, "only start reserves a place");
    }

    fn sig(from_type: i32, text: &str, to: Option<&str>) -> InMsg {
        let mut v = json!({ "op": "signal", "type": from_type, "text": text });
        if let Some(t) = to {
            v["to_player_id"] = json!(t);
        }
        serde_json::from_value(v).unwrap()
    }

    fn drained(rx: &mut broadcast::Receiver<String>) -> Vec<Value> {
        let mut out = Vec::new();
        while let Ok(l) = rx.try_recv() {
            out.push(serde_json::from_str(&l).unwrap());
        }
        out
    }

    fn probe(ty: i32, text: &str, to: Option<&str>) -> InMsg {
        let mut v = json!({ "op": "probe_signal", "lobby_id": "L", "type": ty, "text": text });
        if let Some(t) = to {
            v["to_player_id"] = json!(t);
        }
        serde_json::from_value(v).unwrap()
    }

    /// A browser (x, unseated) reaches the room's host, stamped as itself;
    /// the host may then answer x -- and only x, the one that probed it.
    #[tokio::test]
    async fn a_list_probe_reaches_the_host_and_only_its_prober_hears_back() {
        let (hub, mut rxs) = signal_hub().await;
        handle_probe_signal(&hub, "x", probe(1, "offer", None)).await.unwrap();
        let at_host = drained(&mut rxs[0]);
        assert_eq!(at_host.len(), 1);
        assert_eq!(at_host[0]["op"], "probe_signal");
        assert_eq!(at_host[0]["from_player_id"], "x");
        assert_eq!(at_host[0]["text"], "offer");
        for rx in rxs[1..].iter_mut() {
            assert!(drained(rx).is_empty());
        }
        handle_probe_signal(&hub, "a", probe(1, "answer", Some("x"))).await.unwrap();
        let at_x = drained(&mut rxs[3]);
        assert_eq!(at_x.len(), 1);
        assert_eq!(at_x[0]["from_player_id"], "a");
        assert_eq!(at_x[0]["lobby_id"], "L");
        // b never probed: the host cannot use this path to reach it.
        handle_probe_signal(&hub, "a", probe(1, "answer", Some("b"))).await.unwrap();
        assert!(drained(&mut rxs[1]).is_empty());
    }

    /// Nobody but the host answers, a seated member has its own link, and a
    /// password room's host is not exposed to someone without the password.
    #[tokio::test]
    async fn a_list_probe_is_refused_where_it_does_not_belong() {
        let (hub, mut rxs) = signal_hub().await;
        handle_probe_signal(&hub, "x", probe(1, "offer", None)).await.unwrap();
        drained(&mut rxs[0]);
        handle_probe_signal(&hub, "b", probe(1, "answer", Some("x"))).await.unwrap();
        handle_probe_signal(&hub, "b", probe(1, "offer", None)).await.unwrap();
        handle_probe_signal(&hub, "x", probe(130, "not ice", None)).await.unwrap();
        assert!(drained(&mut rxs[3]).is_empty());
        assert!(drained(&mut rxs[0]).is_empty());
        hub.inner.lock().await.lobbies.get_mut("L").unwrap().password_hash = Some([0; 32]);
        handle_probe_signal(&hub, "x", probe(1, "offer", None)).await.unwrap();
        assert!(drained(&mut rxs[0]).is_empty());
    }

    #[tokio::test]
    async fn signal_from_an_unseated_member_is_dropped() {
        let (hub, mut rxs) = signal_hub().await;
        handle_signal(&hub, "x", sig(131, "hi", None)).await.unwrap();
        for rx in rxs.iter_mut() {
            assert!(drained(rx).is_empty());
        }
    }

    #[tokio::test]
    async fn seated_signal_forwards_stamped_and_filters_by_target() {
        let (hub, mut rxs) = signal_hub().await;
        handle_signal(&hub, "a", sig(131, "cand", Some("b"))).await.unwrap();
        let got = drained(&mut rxs[1]);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0]["from_player_id"], "a");
        assert_eq!(got[0]["text"], "cand");
        assert_eq!(got[0]["type"], 131);
        assert!(drained(&mut rxs[0]).is_empty(), "never echoed to the sender");
        assert!(drained(&mut rxs[2]).is_empty(), "targeted: spectator gets nothing");
        // Untargeted reaches everyone else in the room (not the sender).
        handle_signal(&hub, "a", sig(131, "all", None)).await.unwrap();
        assert_eq!(drained(&mut rxs[1]).len(), 1);
        assert_eq!(drained(&mut rxs[2]).len(), 1);
        assert!(drained(&mut rxs[0]).is_empty());
    }

    /// W2 WebRTC signals (150..=152): seated, addressed to one player,
    /// player-hosted room, host on one end.
    #[tokio::test]
    async fn webrtc_signals_follow_the_host_star_rules() {
        let (hub, mut rxs) = signal_hub().await;
        {
            /* a third player, "c" at seat 2 */
            let mut g = hub.inner.lock().await;
            let l = g.lobbies.get_mut("L").unwrap();
            l.max_slots = 3;
            l.slots.push(None);
            rxs.push(seat_for_signal(&mut g, "L", "c", 2));
        }
        let (a, b, s, c) = (0, 1, 2, 4);
        for ty in [150, 151, 152] {
            /* guest -> host and host -> guest pass */
            handle_signal(&hub, "b", sig(ty, "sdp", Some("a"))).await.unwrap();
            assert_eq!(drained(&mut rxs[a]).len(), 1, "type {ty} guest->host");
            handle_signal(&hub, "a", sig(ty, "sdp", Some("b"))).await.unwrap();
            assert_eq!(drained(&mut rxs[b]).len(), 1, "type {ty} host->guest");
            /* guest -> guest refused */
            handle_signal(&hub, "b", sig(ty, "sdp", Some("c"))).await.unwrap();
            assert!(drained(&mut rxs[c]).is_empty(), "type {ty} guest->guest");
            /* broadcast refused, from host and from guest */
            handle_signal(&hub, "a", sig(ty, "sdp", None)).await.unwrap();
            handle_signal(&hub, "b", sig(ty, "sdp", None)).await.unwrap();
            for rx in rxs.iter_mut() {
                assert!(drained(rx).is_empty(), "type {ty} broadcast");
            }
            /* spectator refused, targeted or not, even at the host */
            handle_signal(&hub, "s", sig(ty, "sdp", Some("a"))).await.unwrap();
            handle_signal(&hub, "s", sig(ty, "sdp", None)).await.unwrap();
            /* nobody may address a spectator either */
            handle_signal(&hub, "a", sig(ty, "sdp", Some("s"))).await.unwrap();
            for rx in rxs.iter_mut() {
                assert!(drained(rx).is_empty(), "type {ty} spectator");
            }
            let _ = s;
        }
        /* the neighbouring types are untouched: broadcast still works */
        handle_signal(&hub, "b", sig(149, "x", None)).await.unwrap();
        handle_signal(&hub, "b", sig(153, "x", None)).await.unwrap();
        assert_eq!(drained(&mut rxs[a]).len(), 2);
    }

    #[tokio::test]
    async fn webrtc_signals_are_refused_in_a_server_hosted_room() {
        let (hub, mut rxs) = signal_hub().await;
        hub.inner.lock().await.lobbies.get_mut("L").unwrap().match_caps =
            sanitize_match_caps(Some(json!({"host": "server"})));
        handle_signal(&hub, "b", sig(150, "sdp", Some("a"))).await.unwrap();
        handle_signal(&hub, "a", sig(151, "sdp", Some("b"))).await.unwrap();
        for rx in rxs.iter_mut() {
            assert!(drained(rx).is_empty());
        }
        /* a player-hosted room is fine */
        hub.inner.lock().await.lobbies.get_mut("L").unwrap().match_caps =
            sanitize_match_caps(Some(json!({"host": "player"})));
        handle_signal(&hub, "b", sig(150, "sdp", Some("a"))).await.unwrap();
        assert_eq!(drained(&mut rxs[0]).len(), 1);
    }

    #[tokio::test]
    async fn a_spectator_may_not_send_ice_types_but_other_types_pass() {
        let (hub, mut rxs) = signal_hub().await;
        for ty in [130, 136] {
            handle_signal(&hub, "s", sig(ty, "x", None)).await.unwrap();
        }
        assert!(drained(&mut rxs[0]).is_empty());
        handle_signal(&hub, "s", sig(129, "x", None)).await.unwrap();
        handle_signal(&hub, "s", sig(137, "x", None)).await.unwrap();
        assert_eq!(drained(&mut rxs[0]).len(), 2, "outside 130..=136 unchanged");
    }

    #[tokio::test]
    async fn signal_text_is_capped_at_4096_bytes() {
        let (hub, mut rxs) = signal_hub().await;
        handle_signal(&hub, "a", sig(131, &"x".repeat(4097), None)).await.unwrap();
        assert!(drained(&mut rxs[1]).is_empty());
        handle_signal(&hub, "a", sig(131, &"x".repeat(4096), None)).await.unwrap();
        assert_eq!(drained(&mut rxs[1]).len(), 1);
    }

    #[tokio::test]
    async fn signals_are_rate_limited_per_sender() {
        let (hub, mut rxs) = signal_hub().await;
        for _ in 0..200 {
            handle_signal(&hub, "a", sig(131, "c", Some("b"))).await.unwrap();
        }
        let n = drained(&mut rxs[1]).len();
        assert!((60..=70).contains(&n), "burst of ~60 then dropped, got {n}");
        // Another sender has its own bucket.
        handle_signal(&hub, "b", sig(131, "c", Some("a"))).await.unwrap();
        assert_eq!(drained(&mut rxs[0]).len(), 1);
    }

    #[tokio::test]
    async fn set_host_endpoint_keeps_guest_proofs_in_ice_mode_only() {
        for (ice, kept) in [(true, true), (false, false)] {
            let (hub, _rxs) = signal_hub().await;
            {
                let mut g = hub.inner.lock().await;
                let l = g.lobbies.get_mut("L").unwrap();
                l.host_endpoint = "203.0.113.5:7777".into();
                l.match_caps = if ice {
                    Some(json!({ "relay": "host", "relay_via": "ice" }))
                } else {
                    Some(json!({ "relay": "host" }))
                };
                let b = l.slots[1].as_mut().unwrap();
                b.ice_path = Some("direct".into());
                b.ice_path_at = Some(Instant::now());
            }
            let msg: InMsg = serde_json::from_str(
                r#"{"op":"set_host_endpoint","host_endpoint":"203.0.113.9:7777"}"#,
            )
            .unwrap();
            handle_set_host_endpoint(&hub, "a", "127.0.0.1", msg).await.unwrap();
            let g = hub.inner.lock().await;
            let l = &g.lobbies["L"];
            assert_eq!(l.host_endpoint, "203.0.113.9:7777", "accepted");
            assert_eq!(l.slots[1].as_ref().unwrap().ice_path.is_some(), kept, "ice={ice}");
        }
    }
}

#[cfg(test)]
mod match_caps_ice_tests {
    use super::*;

    #[test]
    fn every_online_room_is_put_on_the_ice_host_relay() {
        for sent in [
            json!({ "v": 1, "input_delay": 3 }),
            json!({ "v": 1, "relay": "host" }),
            json!({ "v": 1, "relay": "sfu", "relay_via": "port" }),
            json!({ "v": 1, "relay": "host", "relay_via": "ice" }),
        ] {
            let got = sanitize_match_caps(Some(sent.clone())).unwrap();
            assert!(caps_relay_via_ice(&Some(got.clone())), "{sent}");
            // The rest of the host's caps ride through untouched.
            assert_eq!(got.get("v"), sent.get("v"));
            assert_eq!(got.get("input_delay"), sent.get("input_delay"));
        }
    }

    #[test]
    fn a_missing_or_non_object_blob_stays_missing() {
        assert_eq!(sanitize_match_caps(None), None);
        assert_eq!(sanitize_match_caps(Some(json!("x"))), None);
    }
}
