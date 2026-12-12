//! Custom ROMs for rooms (NHL94Recomp docs/CUSTOM_ROMS_PLAN.md §2.5, decisions D1/D2).
//!
//! A room may run a cartridge image other than the original: its caps carry
//! `nhl94.rom = { sha, name, size }` and its `disc_fp` is that SHA-256. The
//! room's leader uploads the image (even when the server already keeps it: the
//! bytes, not their hash, prove the room has it); members who lack it download
//! it; a server-hosted room's authority runs it from here. Everything goes
//! through one-time tickets the lobby mints for a room's own members
//! (`rom_ticket`, ws_lobby.rs), so the server hands a ROM only to people in a
//! room whose leader uploaded it, and takes one only from a room's leader.
//!
//!   PUT /rom?t=<ticket>   the image (1-4 MiB); refused unless its SHA-256 is the ticket's
//!   GET /rom?t=<ticket>   the image, to a member of a room whose leader uploaded it
//!
//! Files live in `ROM_CACHE_DIR` (`<sha>.bin`), never in a served place; the
//! directory is the cache's own (one with other files in it turns custom ROMs
//! off) and is emptied at start. A file stays while a room names its SHA, then
//! `ROM_CACHE_KEEP_SECS` more (a rematch does not re-upload); the directory
//! holds at most `ROM_CACHE_MAX_FILES`, at most `FILES_PER_ADDRESS` of them
//! from one address. The original cartridge is never stored.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::{
    body::Body,
    extract::{DefaultBodyLimit, Query, State},
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use rand::RngCore;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use tracing::warn;

use crate::AppState;

/// The smallest and largest image the game runs (game/nhl94_spec.c).
pub const ROM_MIN: usize = 0x10_0000;
pub const ROM_MAX: usize = 0x40_0000;
const TICKET_TTL: Duration = Duration::from_secs(120);
const TICKETS_MAX: usize = 4096;
/// Files one address (`ws_lobby::ip_key`) may have stored at once: enough for
/// its two rooms and a spare, too few to fill the cache for everybody.
pub const FILES_PER_ADDRESS: usize = 3;
/// A file used this recently is never evicted to make room for another.
const EVICT_IDLE: Duration = Duration::from_secs(600);
/// How long one upload may take to arrive once nginx passes it on.
const UPLOAD_READ: Duration = Duration::from_secs(60);
/// The original cartridge (NHL Hockey '94, USA, CRC32 9438F5DD): every player
/// brings their own, so the server never stores or hands it out.
pub const RETAIL_SHA: &str = "ccc0298c118d580863c877abd470c71186ef0a1b60f1e7c6ff1e5a38f48fd053";

/// Whether `s` is a lowercase hex SHA-256.
pub fn is_sha(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Whether a file name in the cache directory is one this cache writes:
/// `<sha>.bin`, or a temporary `<sha>.<hex>.part` / `<sha>.part`.
fn is_cache_name(name: &str) -> bool {
    if let Some(stem) = name.strip_suffix(".bin") {
        return is_sha(stem);
    }
    if let Some(stem) = name.strip_suffix(".part") {
        let (sha, rest) = stem.split_at(stem.len().min(64));
        return is_sha(sha) && (rest.is_empty() || (rest.len() > 1 && rest.starts_with('.') && rest[1..].bytes().all(|b| b.is_ascii_hexdigit())));
    }
    false
}

/// What a ticket lets its holder do, once.
#[derive(Clone, Debug, PartialEq)]
pub enum Want {
    Upload,
    Download,
}

/// Who a ticket is for: the room it was minted for, the member who asked
/// (one live ticket per member and direction) and that member's address key
/// (what an upload counts against, `FILES_PER_ADDRESS`).
#[derive(Clone, Debug, Default)]
pub struct Holder {
    pub room: String,
    pub player: String,
    pub address: String,
}

#[derive(Clone, Debug)]
pub struct Ticket {
    sha: String,
    want: Want,
    expires: Instant,
    who: Holder,
}

struct Inner {
    tickets: HashMap<String, Ticket>,
    /// SHA -> when a room last named it (or it was stored): the clock of `keep`.
    used: HashMap<String, Instant>,
    /// The files on disk: SHA -> the address key whose upload stored it.
    stored: HashMap<String, String>,
    /// Room -> the SHA its leader's upload proved the room has (the bytes,
    /// not only their hash): only such a room hands out download tickets.
    rooms: HashMap<String, String>,
}

#[derive(Clone)]
pub struct RomCache {
    dir: Option<PathBuf>,
    keep: Duration,
    max_files: usize,
    inner: Arc<Mutex<Inner>>,
    /// Serialises writes and deletes in the directory (store, evict, sweep).
    disk: Arc<Mutex<()>>,
}

impl RomCache {
    /// `dir` None: custom ROMs are off (every ticket is refused `rom_off`).
    /// A directory that cannot be made, or that holds files this cache did not
    /// write (a misconfigured path), also turns them off: nothing else in it
    /// is ever deleted.
    pub fn new(dir: Option<PathBuf>, keep: Duration, max_files: usize) -> Self {
        let dir = dir.and_then(|d| match Self::prepare(&d) {
            Ok(()) => Some(d),
            Err(why) => {
                warn!(dir = %d.display(), %why, "ROM_CACHE_DIR unusable: custom ROM rooms are off");
                None
            }
        });
        Self {
            dir,
            keep,
            max_files: max_files.max(1),
            inner: Arc::new(Mutex::new(Inner {
                tickets: HashMap::new(),
                used: HashMap::new(),
                stored: HashMap::new(),
                rooms: HashMap::new(),
            })),
            disk: Arc::new(Mutex::new(())),
        }
    }

    /// Make the directory, refuse one with other files in it, and empty it of
    /// ours: nothing survives a restart, no room names those files any more.
    fn prepare(d: &Path) -> Result<(), String> {
        std::fs::create_dir_all(d).map_err(|e| format!("cannot create it: {e}"))?;
        let entries: Vec<_> = std::fs::read_dir(d).map_err(|e| format!("cannot read it: {e}"))?.flatten().collect();
        if let Some(other) = entries.iter().find(|e| !e.file_name().to_str().is_some_and(is_cache_name)) {
            return Err(format!("it holds other files ({:?}); give the cache a directory of its own", other.file_name()));
        }
        for e in entries {
            let _ = std::fs::remove_file(e.path());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700));
        }
        Ok(())
    }

    pub fn from_env() -> Self {
        let dir = std::env::var("ROM_CACHE_DIR").ok().filter(|s| !s.trim().is_empty()).map(PathBuf::from);
        let num = |k: &str, d: u64| std::env::var(k).ok().and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(d);
        Self::new(dir, Duration::from_secs(num("ROM_CACHE_KEEP_SECS", 3600)), num("ROM_CACHE_MAX_FILES", 24) as usize)
    }

    pub fn enabled(&self) -> bool {
        self.dir.is_some()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn lock_disk(&self) -> std::sync::MutexGuard<'_, ()> {
        self.disk.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Where the image with this SHA-256 is (or would be) kept.
    pub fn path(&self, sha: &str) -> Option<PathBuf> {
        if !is_sha(sha) {
            return None;
        }
        self.dir.as_ref().map(|d| d.join(format!("{sha}.bin")))
    }

    /// Whether the image is stored (memory only: no disk access, so callers
    /// may ask while holding the lobby's lock).
    pub fn has(&self, sha: &str) -> bool {
        self.enabled() && self.lock().stored.contains_key(sha)
    }

    /// Whether `room`'s leader has uploaded `sha` and it is still stored: the
    /// room may start, and its members may download it.
    pub fn room_ready(&self, room: &str, sha: &str) -> bool {
        let g = self.lock();
        self.dir.is_some() && g.rooms.get(room).is_some_and(|s| s == sha) && g.stored.contains_key(sha)
    }

    /// A one-time ticket for `sha` (the caller has checked who may have it).
    /// The holder's earlier ticket for the same direction is dropped: one
    /// member holds at most one of each.
    pub fn mint(&self, sha: &str, want: Want, who: Holder) -> Option<String> {
        if !self.enabled() || !is_sha(sha) {
            return None;
        }
        let mut g = self.lock();
        let now = Instant::now();
        g.tickets.retain(|_, t| t.expires > now && !(t.want == want && t.who.player == who.player));
        if g.tickets.len() >= TICKETS_MAX {
            return None;
        }
        let mut raw = [0u8; 18];
        rand::thread_rng().fill_bytes(&mut raw);
        let tok = hex::encode(raw);
        g.tickets.insert(tok.clone(), Ticket { sha: sha.to_string(), want, expires: now + TICKET_TTL, who });
        Some(tok)
    }

    fn take(&self, tok: &str, want: Want) -> Option<Ticket> {
        let mut g = self.lock();
        let t = g.tickets.remove(tok)?;
        (t.want == want && t.expires > Instant::now()).then_some(t)
    }

    /// Use an upload ticket (before its body is read: a request without a
    /// good one costs the server nothing).
    pub fn take_upload(&self, tok: &str) -> Result<Ticket, &'static str> {
        self.take(tok, Want::Upload).ok_or("bad_ticket")
    }

    /// Rooms (id, SHA) that name a custom ROM keep their files; others go
    /// `keep` after their last use. Called from the lobby's tick.
    pub fn sweep(&self, in_use: &HashSet<(String, String)>) {
        let Some(dir) = &self.dir else { return };
        let shas: HashSet<&String> = in_use.iter().map(|(_, s)| s).collect();
        let _disk = self.lock_disk();
        let stale: Vec<String> = {
            let now = Instant::now();
            let mut g = self.lock();
            for sha in &shas {
                g.used.insert((*sha).clone(), now);
            }
            g.rooms.retain(|room, sha| in_use.contains(&(room.clone(), sha.clone())));
            let keep = self.keep;
            let stale: Vec<String> = g
                .used
                .iter()
                .filter(|(s, at)| !shas.contains(s) && now.duration_since(**at) > keep)
                .map(|(s, _)| s.clone())
                .collect();
            for sha in &stale {
                g.used.remove(sha);
                g.stored.remove(sha);
            }
            stale
        };
        for sha in stale {
            let _ = std::fs::remove_file(dir.join(format!("{sha}.bin")));
        }
    }

    /// Make room for one more file (the disk lock held): drop the least
    /// recently used ones no room has used for `EVICT_IDLE`.
    fn evict_for_one(&self, dir: &Path, in_use_now: &str) -> bool {
        loop {
            let victim = {
                let mut g = self.lock();
                if g.stored.len() < self.max_files {
                    return true;
                }
                let oldest = g
                    .stored
                    .keys()
                    .filter(|s| s.as_str() != in_use_now)
                    .filter(|s| g.used.get(*s).map_or(true, |at| at.elapsed() > EVICT_IDLE))
                    .min_by_key(|s| g.used.get(*s).copied())
                    .cloned();
                let Some(s) = oldest else { return false };
                g.stored.remove(&s);
                g.used.remove(&s);
                g.rooms.retain(|_, v| *v != s);
                s
            };
            let _ = std::fs::remove_file(dir.join(format!("{victim}.bin")));
        }
    }

    /// Store an uploaded image. Err: the error code for the client.
    pub fn store(&self, tok: &str, body: &[u8]) -> Result<String, &'static str> {
        let t = self.take_upload(tok)?;
        self.store_taken(t, body)
    }

    /// `store` for a ticket `take_upload` has already used.
    pub fn store_taken(&self, t: Ticket, body: &[u8]) -> Result<String, &'static str> {
        let dir = self.dir.as_ref().ok_or("rom_off")?;
        if body.len() < ROM_MIN || body.len() > ROM_MAX || body.len() % 2 != 0 {
            return Err("bad_size");
        }
        /* Not a check of what the game accepts (the game does that), only that
         * this is a Mega Drive image and not some other file. */
        if &body[0x100..0x104] != b"SEGA" {
            return Err("not_a_rom");
        }
        let sha = hex::encode(Sha256::digest(body));
        if sha != t.sha {
            return Err("sha_mismatch");
        }
        if sha == RETAIL_SHA {
            return Err("original_rom");
        }
        let _disk = self.lock_disk();
        let prove = |g: &mut Inner| {
            g.used.insert(sha.clone(), Instant::now());
            g.rooms.insert(t.who.room.clone(), sha.clone());
        };
        {
            let mut g = self.lock();
            if g.stored.contains_key(&sha) {
                prove(&mut g);
                return Ok(sha);
            }
            if g.stored.values().filter(|a| **a == t.who.address).count() >= FILES_PER_ADDRESS {
                return Err("rom_quota");
            }
        }
        if !self.evict_for_one(dir, &sha) {
            return Err("cache_full");
        }
        let mut raw = [0u8; 8];
        rand::thread_rng().fill_bytes(&mut raw);
        let part = dir.join(format!("{sha}.{}.part", hex::encode(raw)));
        let path = dir.join(format!("{sha}.bin"));
        if std::fs::write(&part, body).and_then(|_| std::fs::rename(&part, &path)).is_err() {
            let _ = std::fs::remove_file(&part);
            return Err("store_failed");
        }
        let mut g = self.lock();
        g.stored.insert(sha.clone(), t.who.address.clone());
        prove(&mut g);
        Ok(sha)
    }

    /// An image for a download ticket.
    pub fn fetch(&self, tok: &str) -> Result<Vec<u8>, &'static str> {
        let t = self.take(tok, Want::Download).ok_or("bad_ticket")?;
        let path = self.path(&t.sha).ok_or("rom_off")?;
        let bytes = std::fs::read(path).map_err(|_| "rom_missing")?;
        self.lock().used.insert(t.sha, Instant::now());
        Ok(bytes)
    }
}

#[derive(Deserialize)]
struct TicketQuery {
    t: String,
}

fn refusal(code: &'static str) -> Response {
    let status = match code {
        "bad_ticket" => StatusCode::FORBIDDEN,
        "bad_size" | "not_a_rom" | "sha_mismatch" | "original_rom" => StatusCode::UNPROCESSABLE_ENTITY,
        "too_big" => StatusCode::PAYLOAD_TOO_LARGE,
        "timeout" => StatusCode::REQUEST_TIMEOUT,
        "rom_quota" => StatusCode::TOO_MANY_REQUESTS,
        "cache_full" => StatusCode::SERVICE_UNAVAILABLE,
        "rom_missing" => StatusCode::NOT_FOUND,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (status, Json(json!({ "ok": false, "error": code }))).into_response()
}

async fn put_rom(State(st): State<AppState>, Query(q): Query<TicketQuery>, body: Body) -> Response {
    /* The ticket first: without a good one the body is never read. */
    let ticket = match st.rom_cache.take_upload(&q.t) {
        Ok(t) => t,
        Err(code) => return refusal(code),
    };
    let body = match tokio::time::timeout(UPLOAD_READ, axum::body::to_bytes(body, ROM_MAX)).await {
        Ok(Ok(b)) => b,
        Ok(Err(_)) => return refusal("too_big"),
        Err(_) => return refusal("timeout"),
    };
    let cache = st.rom_cache.clone();
    match tokio::task::spawn_blocking(move || cache.store_taken(ticket, &body)).await {
        Ok(Ok(sha)) => Json(json!({ "ok": true, "sha": sha })).into_response(),
        Ok(Err(code)) => refusal(code),
        Err(_) => refusal("store_failed"),
    }
}

async fn get_rom(State(st): State<AppState>, Query(q): Query<TicketQuery>) -> Response {
    let cache = st.rom_cache.clone();
    match tokio::task::spawn_blocking(move || cache.fetch(&q.t)).await {
        Ok(Ok(bytes)) => {
            let mut r = bytes.into_response();
            let h = r.headers_mut();
            h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/octet-stream"));
            h.insert(header::CONTENT_DISPOSITION, HeaderValue::from_static("attachment"));
            h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            h.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
            r
        }
        Ok(Err(code)) => refusal(code),
        Err(_) => refusal("store_failed"),
    }
}

pub fn rom_router() -> Router<AppState> {
    Router::new()
        .route("/rom", get(get_rom).put(put_rom))
        .layer(DefaultBodyLimit::max(ROM_MAX + 4096))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rom(fill: u8) -> Vec<u8> {
        let mut b = vec![fill; ROM_MIN];
        b[0x100..0x104].copy_from_slice(b"SEGA");
        b
    }

    fn tmp_dir() -> PathBuf {
        let mut raw = [0u8; 6];
        rand::thread_rng().fill_bytes(&mut raw);
        std::env::temp_dir().join(format!("romcache-test-{}", hex::encode(raw)))
    }

    fn cache(max: usize) -> (RomCache, PathBuf) {
        let d = tmp_dir();
        (RomCache::new(Some(d.clone()), Duration::from_secs(3600), max), d)
    }

    fn who(room: &str, player: &str, address: &str) -> Holder {
        Holder { room: room.into(), player: player.into(), address: address.into() }
    }

    fn sha_of(b: &[u8]) -> String {
        hex::encode(Sha256::digest(b))
    }

    #[test]
    fn upload_then_download_once() {
        let (c, d) = cache(4);
        let b = rom(1);
        let sha = sha_of(&b);
        let up = c.mint(&sha, Want::Upload, who("R", "host", "a")).unwrap();
        assert_eq!(c.fetch(&up), Err("bad_ticket"), "an upload ticket fetches nothing");
        let up = c.mint(&sha, Want::Upload, who("R", "host", "a")).unwrap();
        assert!(!c.room_ready("R", &sha));
        assert_eq!(c.store(&up, &b), Ok(sha.clone()));
        assert!(c.room_ready("R", &sha) && !c.room_ready("S", &sha), "only the uploading room");
        assert_eq!(c.store(&up, &b), Err("bad_ticket"), "one use");
        let down = c.mint(&sha, Want::Download, who("R", "g1", "b")).unwrap();
        assert_eq!(c.fetch(&down).unwrap(), b);
        assert_eq!(c.fetch(&down), Err("bad_ticket"), "one use");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn refuses_other_bytes() {
        let (c, d) = cache(4);
        let b = rom(1);
        let sha = sha_of(&b);
        let w = || who("R", "host", "a");
        let up = c.mint(&sha, Want::Upload, w()).unwrap();
        assert_eq!(c.store(&up, &rom(2)), Err("sha_mismatch"));
        let up = c.mint(&sha, Want::Upload, w()).unwrap();
        assert_eq!(c.store(&up, &b[..ROM_MIN - 2]), Err("bad_size"));
        let up = c.mint(&sha, Want::Upload, w()).unwrap();
        assert_eq!(c.store(&up, &vec![0u8; ROM_MIN]), Err("not_a_rom"));
        assert!(!c.has(&sha) && !c.room_ready("R", &sha));
        assert!(c.mint("../../etc/passwd", Want::Download, w()).is_none());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn one_live_ticket_per_member_and_direction() {
        let (c, d) = cache(4);
        let b = rom(1);
        let sha = sha_of(&b);
        let first = c.mint(&sha, Want::Upload, who("R", "host", "a")).unwrap();
        let down = c.mint(&sha, Want::Download, who("R", "host", "a")).unwrap();
        let second = c.mint(&sha, Want::Upload, who("R", "host", "a")).unwrap();
        assert_eq!(c.store(&first, &b), Err("bad_ticket"), "replaced by the second");
        assert_eq!(c.store(&second, &b), Ok(sha.clone()));
        assert!(c.fetch(&down).is_ok(), "the other direction stays");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn full_cache_keeps_files_in_use() {
        let (c, d) = cache(1);
        let a = rom(1);
        let sa = sha_of(&a);
        let t = c.mint(&sa, Want::Upload, who("R", "h", "x")).unwrap();
        c.store(&t, &a).unwrap();
        let b = rom(2);
        let sb = sha_of(&b);
        let t = c.mint(&sb, Want::Upload, who("S", "h2", "y")).unwrap();
        assert_eq!(c.store(&t, &b), Err("cache_full"), "a recently used file stays");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn one_address_holds_few_files() {
        let (c, d) = cache(24);
        for i in 0..FILES_PER_ADDRESS as u8 {
            let b = rom(10 + i);
            let t = c.mint(&sha_of(&b), Want::Upload, who(&format!("R{i}"), "h", "x")).unwrap();
            c.store(&t, &b).unwrap();
        }
        let b = rom(99);
        let t = c.mint(&sha_of(&b), Want::Upload, who("R9", "h", "x")).unwrap();
        assert_eq!(c.store(&t, &b), Err("rom_quota"));
        let t = c.mint(&sha_of(&b), Want::Upload, who("R9", "h9", "other")).unwrap();
        assert!(c.store(&t, &b).is_ok(), "another address may");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_directory_with_other_files_turns_roms_off() {
        let d = tmp_dir();
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("NHL94.bin"), b"keep me").unwrap();
        let c = RomCache::new(Some(d.clone()), Duration::from_secs(60), 4);
        assert!(!c.enabled());
        assert_eq!(std::fs::read(d.join("NHL94.bin")).unwrap(), b"keep me", "never deleted");
        let _ = std::fs::remove_dir_all(&d);

        let d = tmp_dir();
        std::fs::create_dir_all(&d).unwrap();
        let ours = format!("{}.bin", "a".repeat(64));
        std::fs::write(d.join(&ours), b"old").unwrap();
        std::fs::write(d.join(format!("{}.0123abcd.part", "b".repeat(64))), b"old").unwrap();
        let c = RomCache::new(Some(d.clone()), Duration::from_secs(60), 4);
        assert!(c.enabled());
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 0, "its own files are emptied at start");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn sweep_drops_unused_after_keep() {
        let d = tmp_dir();
        let c = RomCache::new(Some(d.clone()), Duration::from_millis(0), 4);
        let a = rom(3);
        let sa = sha_of(&a);
        let t = c.mint(&sa, Want::Upload, who("R", "h", "x")).unwrap();
        c.store(&t, &a).unwrap();
        let mut in_use = HashSet::new();
        in_use.insert(("R".to_string(), sa.clone()));
        c.sweep(&in_use);
        assert!(c.has(&sa) && c.room_ready("R", &sa), "named by a room");
        std::thread::sleep(Duration::from_millis(5));
        c.sweep(&HashSet::new());
        assert!(!c.has(&sa) && !c.room_ready("R", &sa), "gone once no room names it");
        assert!(!c.path(&sa).unwrap().exists());
        let _ = std::fs::remove_dir_all(d);
    }
}
