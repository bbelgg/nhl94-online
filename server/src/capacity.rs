//! How many matches this server can run at once: a CPU and memory budget
//! instead of a fixed count.
//!
//! A running match costs the server very different amounts depending on how
//! it is carried and how many people are in it:
//!
//! - **server-hosted** (`match_caps.host = "server"`): a headless game process
//!   (the match authority, about 300 MB and a fixed slice of a core whatever
//!   the seat count) plus this server's relay, which with input forwarding is
//!   linear in the members (each guest's input goes to the authority only);
//! - **player-hosted over this server's relay** (`relay_via = "server"`, every
//!   browser room): no game process, but the relay copies each guest's input
//!   to every other guest, so its cost grows with the square of the members;
//! - **ICE** (native rooms): peer to peer, nothing here but the signalling.
//!
//! The model (`CapacityConfig::cost`) is fitted to the 2026-12-08 load test on
//! the one-core VPS: a 12-seat server-hosted room ~27% of the core (authority
//! 13-15%, relay ~5.5%, TLS ~7%), so two fit and a third does not.
//!
//! Admission (`admit`) is checked when a match starts, against what is
//! RUNNING (not what was created), and with what the machine MEASURES: the
//! larger of the model's estimate and the measured CPU is the load, so a
//! model that guesses low cannot overfill the server and a quiet measurement
//! of matches still booting cannot either. Memory is measured too
//! (MemAvailable), for the authorities. Nothing running is ever stopped: the
//! budget only decides whether one more match may start, and how (a room the
//! server cannot host may still fit as player-hosted).

use std::time::{Duration, Instant};

/// How a match is carried; what it costs follows from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchKind {
    /// A headless authority here, plus the relay (input forwarded).
    Server,
    /// A player's client hosts; every seat goes through this server's relay.
    Relay,
    /// Peer to peer (ICE / the host's own hub): signalling only.
    Ice,
}

impl MatchKind {
    pub fn as_str(self) -> &'static str {
        match self {
            MatchKind::Server => "server",
            MatchKind::Relay => "relay",
            MatchKind::Ice => "ice",
        }
    }
}

/// Why a start was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The hard cap on running matches of any kind.
    Matches,
    /// The hard cap on server-hosted matches (game processes).
    Hosts,
    /// The CPU budget.
    Cpu,
    /// Not enough free memory for another game process.
    Memory,
}

impl Refusal {
    pub fn as_str(self) -> &'static str {
        match self {
            Refusal::Matches => "matches",
            Refusal::Hosts => "hosts",
            Refusal::Cpu => "cpu",
            Refusal::Memory => "memory",
        }
    }
}

/// All costs are in percent of ONE core (100 = one core busy).
#[derive(Debug, Clone)]
pub struct CapacityConfig {
    /// CPU budget for everything (matches and the rest), in percent of the
    /// whole machine: `MATCH_CPU_BUDGET`, default 70. Turned into core
    /// percent with the core count at startup (`budget_core`).
    pub budget_pct: f64,
    /// Cores, from the OS (or `MATCH_CPU_CORES`).
    pub cores: f64,
    /// Load that is not a match (lobby, web server, OS): a floor under the
    /// estimate. `MATCH_BASE_LOAD`, default 5.
    pub base_load: f64,
    /// Server-hosted: the authority's fixed cost (`MATCH_COST_HOST`, 14).
    pub host_base: f64,
    /// Server-hosted: per member, relay + TLS with input forwarding
    /// (`MATCH_COST_HOST_MEMBER`, 1.05).
    pub host_member: f64,
    /// `MATCH_COST_CUSTOM_ROM`: a server-hosted match on a custom ROM runs the
    /// whole game in the interpreter, so its authority's base cost is
    /// `host_base` times this (NHL94Recomp docs/CUSTOM_ROMS_PLAN.md §3.5).
    pub custom_rom_mult: f64,
    /// Relay: per member (`MATCH_COST_RELAY_MEMBER`, 1.05).
    pub relay_member: f64,
    /// Relay: per guest-to-guest copy of an input stream, (n-1)(n-2) of them
    /// (`MATCH_COST_RELAY_FANOUT`, 0.105).
    pub relay_fanout: f64,
    /// ICE: signalling only (`MATCH_COST_ICE`, 1).
    pub ice: f64,
    /// Hard caps: `MATCH_MAX_RUNNING` (12), `MATCH_MAX_SERVER_HOSTED` (4).
    pub max_matches: usize,
    pub max_server_hosted: usize,
    /// One authority's memory (`MATCH_HOST_MEM_MB`, 320) and what must stay
    /// free besides (`MATCH_MEM_RESERVE_MB`, 150).
    pub host_mem_mb: u64,
    pub mem_reserve_mb: u64,
    /// A match younger than this is not fully in the measurements yet (its
    /// authority is booting, its players are in menus): its estimate is
    /// added on top of the measured load, and a young authority's whole
    /// memory on top of the measured free memory.
    pub young: Duration,
}

impl Default for CapacityConfig {
    fn default() -> Self {
        Self {
            budget_pct: 70.0,
            cores: 1.0,
            base_load: 5.0,
            host_base: 14.0,
            host_member: 1.05,
            custom_rom_mult: 1.6,
            relay_member: 1.05,
            relay_fanout: 0.105,
            ice: 1.0,
            max_matches: 12,
            max_server_hosted: 4,
            host_mem_mb: 320,
            mem_reserve_mb: 150,
            young: Duration::from_secs(60),
        }
    }
}

fn env_f64(key: &str) -> Option<f64> {
    std::env::var(key).ok().and_then(|s| s.trim().parse::<f64>().ok()).filter(|v| v.is_finite() && *v >= 0.0)
}

impl CapacityConfig {
    /// Defaults, each overridable from the environment (see the fields).
    pub fn from_env() -> Self {
        let d = Self::default();
        let cores = env_f64("MATCH_CPU_CORES")
            .filter(|c| *c >= 1.0)
            .unwrap_or_else(|| {
                std::thread::available_parallelism().map(|n| n.get() as f64).unwrap_or(1.0)
            });
        Self {
            budget_pct: env_f64("MATCH_CPU_BUDGET").map(|v| v.clamp(5.0, 100.0)).unwrap_or(d.budget_pct),
            cores,
            base_load: env_f64("MATCH_BASE_LOAD").unwrap_or(d.base_load),
            host_base: env_f64("MATCH_COST_HOST").unwrap_or(d.host_base),
            host_member: env_f64("MATCH_COST_HOST_MEMBER").unwrap_or(d.host_member),
            custom_rom_mult: env_f64("MATCH_COST_CUSTOM_ROM").filter(|v| *v >= 1.0).unwrap_or(d.custom_rom_mult),
            relay_member: env_f64("MATCH_COST_RELAY_MEMBER").unwrap_or(d.relay_member),
            relay_fanout: env_f64("MATCH_COST_RELAY_FANOUT").unwrap_or(d.relay_fanout),
            ice: env_f64("MATCH_COST_ICE").unwrap_or(d.ice),
            max_matches: env_f64("MATCH_MAX_RUNNING").map(|v| v as usize).unwrap_or(d.max_matches),
            max_server_hosted: env_f64("MATCH_MAX_SERVER_HOSTED")
                .map(|v| v as usize)
                .unwrap_or(d.max_server_hosted),
            host_mem_mb: env_f64("MATCH_HOST_MEM_MB").map(|v| v as u64).unwrap_or(d.host_mem_mb),
            mem_reserve_mb: env_f64("MATCH_MEM_RESERVE_MB").map(|v| v as u64).unwrap_or(d.mem_reserve_mb),
            young: d.young,
        }
    }

    /// The budget in core percent.
    pub fn budget_core(&self) -> f64 {
        self.budget_pct * self.cores
    }

    /// Estimated CPU of one running match with `members` people connected
    /// (players and spectators; never the authority).
    pub fn cost(&self, kind: MatchKind, members: usize) -> f64 {
        self.cost_for(kind, members, false)
    }

    /// `cost` for a match that may run a custom ROM (only the authority's
    /// emulation is dearer: relaying costs the same).
    pub fn cost_for(&self, kind: MatchKind, members: usize, custom_rom: bool) -> f64 {
        let n = members.max(2) as f64;
        match kind {
            MatchKind::Server if custom_rom => self.host_base * self.custom_rom_mult + self.host_member * n,
            MatchKind::Server => self.host_base + self.host_member * n,
            MatchKind::Relay => self.relay_member * n + self.relay_fanout * (n - 1.0) * (n - 2.0),
            MatchKind::Ice => self.ice,
        }
    }
}

/// What is running now (from the rooms; see `ws_lobby::capacity_usage`).
#[derive(Debug, Clone, Default)]
pub struct Usage {
    /// Sum of the running matches' estimates.
    pub est: f64,
    /// The part of `est` that is younger than `CapacityConfig::young`.
    pub young_est: f64,
    pub matches: usize,
    pub server_hosted: usize,
    /// Server-hosted matches younger than `young` (memory not settled yet).
    pub young_hosts: usize,
}

impl Usage {
    /// Count one running match.
    pub fn add(&mut self, cfg: &CapacityConfig, kind: MatchKind, members: usize, age: Option<Duration>) {
        self.add_for(cfg, kind, members, age, false)
    }

    /// `add` for a match that may run a custom ROM (`CapacityConfig::cost_for`).
    pub fn add_for(&mut self, cfg: &CapacityConfig, kind: MatchKind, members: usize, age: Option<Duration>, custom_rom: bool) {
        let c = cfg.cost_for(kind, members, custom_rom);
        let young = age.is_some_and(|a| a < cfg.young);
        self.est += c;
        self.matches += 1;
        if young {
            self.young_est += c;
        }
        if kind == MatchKind::Server {
            self.server_hosted += 1;
            if young {
                self.young_hosts += 1;
            }
        }
    }
}

/// What the machine measured (Linux /proc; None elsewhere).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Measured {
    /// Smoothed CPU busy, core percent (all cores together).
    pub cpu: f64,
    pub mem_avail_mb: u64,
}

/// The load the budget is checked against: the model's estimate (plus the
/// non-match floor), or the measurement plus what it cannot see yet, which
/// ever is larger.
pub fn load(cfg: &CapacityConfig, usage: &Usage, measured: Option<Measured>) -> f64 {
    let model = cfg.base_load + usage.est;
    match measured {
        Some(m) => model.max(m.cpu + usage.young_est),
        None => model,
    }
}

/// May one more match of `kind` with `members` people start? Ok(its cost).
pub fn admit(
    cfg: &CapacityConfig,
    usage: &Usage,
    measured: Option<Measured>,
    kind: MatchKind,
    members: usize,
) -> Result<f64, Refusal> {
    admit_for(cfg, usage, measured, kind, members, false)
}

/// `admit` for a match that may run a custom ROM (`CapacityConfig::cost_for`).
pub fn admit_for(
    cfg: &CapacityConfig,
    usage: &Usage,
    measured: Option<Measured>,
    kind: MatchKind,
    members: usize,
    custom_rom: bool,
) -> Result<f64, Refusal> {
    if usage.matches + 1 > cfg.max_matches {
        return Err(Refusal::Matches);
    }
    if kind == MatchKind::Server && usage.server_hosted + 1 > cfg.max_server_hosted {
        return Err(Refusal::Hosts);
    }
    let cost = cfg.cost_for(kind, members, custom_rom);
    if load(cfg, usage, measured) + cost > cfg.budget_core() {
        return Err(Refusal::Cpu);
    }
    if kind == MatchKind::Server {
        if let Some(m) = measured {
            let pending = usage.young_hosts as u64 * cfg.host_mem_mb;
            let free = m.mem_avail_mb.saturating_sub(pending);
            if free < cfg.host_mem_mb + cfg.mem_reserve_mb {
                return Err(Refusal::Memory);
            }
        }
    }
    Ok(cost)
}

/// The most members a new match of `kind` could start with now (0: none,
/// not even two), and why not more. 16 = 12 seats + 4 spectators.
pub fn largest_fit(
    cfg: &CapacityConfig,
    usage: &Usage,
    measured: Option<Measured>,
    kind: MatchKind,
) -> (usize, Option<Refusal>) {
    largest_fit_for(cfg, usage, measured, kind, false)
}

/// `largest_fit` for a match that may run a custom ROM (`CapacityConfig::cost_for`):
/// a server-hosted one costs more, so fewer members fit.
pub fn largest_fit_for(
    cfg: &CapacityConfig,
    usage: &Usage,
    measured: Option<Measured>,
    kind: MatchKind,
    custom_rom: bool,
) -> (usize, Option<Refusal>) {
    let mut best = 0;
    let mut why = None;
    for n in 2..=16 {
        match admit_for(cfg, usage, measured, kind, n, custom_rom) {
            Ok(_) => best = n,
            Err(r) => {
                why = Some(r);
                break;
            }
        }
    }
    (best, why)
}

/// CPU and memory sampler: reads /proc/stat and /proc/meminfo. CPU is an
/// exponential average (time constant `tau`) of the busy share between two
/// samples, in core percent.
pub struct Sampler {
    last: Option<(u64, u64)>,
    cpu: Option<f64>,
    at: Option<Instant>,
    tau: Duration,
}

impl Default for Sampler {
    fn default() -> Self {
        Self { last: None, cpu: None, at: None, tau: Duration::from_secs(15) }
    }
}

/// (busy, total) jiffies from the aggregate `cpu` line of /proc/stat.
fn parse_proc_stat(text: &str) -> Option<(u64, u64)> {
    let line = text.lines().find(|l| l.starts_with("cpu "))?;
    let v: Vec<u64> = line.split_whitespace().skip(1).filter_map(|x| x.parse().ok()).collect();
    if v.len() < 4 {
        return None;
    }
    /* user nice system idle iowait irq softirq steal (guest is in user). */
    let total: u64 = v.iter().take(8).sum();
    let idle = v[3] + v.get(4).copied().unwrap_or(0);
    Some((total.saturating_sub(idle), total))
}

fn parse_mem_available_mb(text: &str) -> Option<u64> {
    let line = text.lines().find(|l| l.starts_with("MemAvailable:"))?;
    let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb / 1024)
}

impl Sampler {
    /// Feed one /proc/stat reading; returns the smoothed core percent.
    fn feed(&mut self, busy: u64, total: u64, cores: f64, now: Instant) -> Option<f64> {
        if let Some((b0, t0)) = self.last {
            let dt = total.saturating_sub(t0);
            if dt > 0 {
                let share = busy.saturating_sub(b0) as f64 / dt as f64;
                let pct = (share * 100.0 * cores).clamp(0.0, 100.0 * cores);
                let a = match self.at {
                    Some(at) => {
                        let el = now.duration_since(at).as_secs_f64();
                        1.0 - (-el / self.tau.as_secs_f64()).exp()
                    }
                    None => 1.0,
                };
                /* Rising load counts at once; falling load decays. The budget
                 * should see a burst, not average it away. */
                self.cpu = Some(match self.cpu {
                    Some(c) if pct < c => c + a * (pct - c),
                    _ => pct,
                });
                self.at = Some(now);
            }
        }
        self.last = Some((busy, total));
        self.cpu
    }

    /// One sample of the machine, or None where /proc is not there.
    pub fn sample(&mut self, cores: f64) -> Option<Measured> {
        let stat = std::fs::read_to_string("/proc/stat").ok()?;
        let mem = std::fs::read_to_string("/proc/meminfo").ok()?;
        let (busy, total) = parse_proc_stat(&stat)?;
        let mem_avail_mb = parse_mem_available_mb(&mem)?;
        /* /proc/stat sums every CPU of the host, whatever share of them this
         * process may use (a container's quota, affinity): scale by them. */
        let host_cpus = stat.lines().filter(|l| l.starts_with("cpu") && !l.starts_with("cpu ")).count();
        let scale = if host_cpus > 0 { host_cpus as f64 } else { cores };
        let cpu = self.feed(busy, total, scale, Instant::now())?;
        Some(Measured { cpu, mem_avail_mb })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vps() -> CapacityConfig {
        CapacityConfig::default()
    }

    fn running(cfg: &CapacityConfig, rooms: &[(MatchKind, usize)]) -> Usage {
        let mut u = Usage::default();
        for (k, n) in rooms {
            u.add(cfg, *k, *n, Some(Duration::from_secs(600)));
        }
        u
    }

    #[test]
    fn two_full_server_hosted_rooms_fit_and_a_third_does_not() {
        let cfg = vps();
        let u = running(&cfg, &[(MatchKind::Server, 12)]);
        assert!(admit(&cfg, &u, None, MatchKind::Server, 12).is_ok());
        let u = running(&cfg, &[(MatchKind::Server, 12), (MatchKind::Server, 12)]);
        assert_eq!(admit(&cfg, &u, None, MatchKind::Server, 12), Err(Refusal::Cpu));
        /* Nor a full player-hosted one: the relay costs about as much. */
        assert_eq!(admit(&cfg, &u, None, MatchKind::Relay, 12), Err(Refusal::Cpu));
        /* A small player-hosted room still does. */
        assert!(admit(&cfg, &u, None, MatchKind::Relay, 4).is_ok());
    }

    #[test]
    fn a_custom_rom_match_fits_fewer_members_when_the_server_is_busy() {
        let cfg = vps();
        let usage = running(&cfg, &[(MatchKind::Server, 12)]);
        let (orig, _) = largest_fit(&cfg, &usage, None, MatchKind::Server);
        let (rom, why) = largest_fit_for(&cfg, &usage, None, MatchKind::Server, true);
        assert!(rom < orig, "custom ROM {rom} vs original {orig}");
        if rom < 16 {
            assert!(why.is_some());
        }
        // The relay never runs the ROM: the same for both.
        assert_eq!(
            largest_fit_for(&cfg, &usage, None, MatchKind::Relay, true).0,
            largest_fit(&cfg, &usage, None, MatchKind::Relay).0
        );
    }

    #[test]
    fn small_rooms_fit_more_matches() {
        let cfg = vps();
        let u = running(&cfg, &[(MatchKind::Server, 2), (MatchKind::Server, 2), (MatchKind::Server, 2)]);
        assert!(admit(&cfg, &u, None, MatchKind::Server, 2).is_ok());
        let u = running(&cfg, &[(MatchKind::Server, 2); 4]);
        assert_eq!(admit(&cfg, &u, None, MatchKind::Server, 2), Err(Refusal::Hosts));
        /* 4 x 16.1 + 5 = 69.4: the budget is spent either way. */
        assert_eq!(admit(&cfg, &u, None, MatchKind::Relay, 2), Err(Refusal::Cpu));
        /* With three, a fourth player-hosted 2v2 fits beside them. */
        let u = running(&cfg, &[(MatchKind::Server, 2); 3]);
        assert!(admit(&cfg, &u, None, MatchKind::Relay, 4).is_ok());
    }

    #[test]
    fn the_measured_load_wins_when_it_is_higher() {
        let cfg = vps();
        let u = running(&cfg, &[(MatchKind::Server, 12)]);
        let busy = Measured { cpu: 60.0, mem_avail_mb: 1000 };
        assert_eq!(admit(&cfg, &u, Some(busy), MatchKind::Server, 12), Err(Refusal::Cpu));
        let quiet = Measured { cpu: 10.0, mem_avail_mb: 1000 };
        /* A quiet measurement does not lower the model's estimate. */
        let u2 = running(&cfg, &[(MatchKind::Server, 12), (MatchKind::Server, 12)]);
        assert_eq!(admit(&cfg, &u2, Some(quiet), MatchKind::Server, 12), Err(Refusal::Cpu));
    }

    #[test]
    fn a_young_match_is_added_to_the_measurement() {
        let cfg = vps();
        let mut u = Usage::default();
        u.add(&cfg, MatchKind::Server, 12, Some(Duration::from_secs(5)));
        /* Measured 40 (something else is busy) + the booting room's 26.6. */
        let m = Measured { cpu: 40.0, mem_avail_mb: 2000 };
        assert!((load(&cfg, &u, Some(m)) - 66.6).abs() < 0.01);
        assert_eq!(admit(&cfg, &u, Some(m), MatchKind::Relay, 4), Err(Refusal::Cpu));
    }

    #[test]
    fn memory_refuses_only_server_hosting() {
        let cfg = vps();
        let u = running(&cfg, &[(MatchKind::Server, 2)]);
        let low = Measured { cpu: 20.0, mem_avail_mb: 400 };
        assert_eq!(admit(&cfg, &u, Some(low), MatchKind::Server, 2), Err(Refusal::Memory));
        assert!(admit(&cfg, &u, Some(low), MatchKind::Relay, 2).is_ok());
        /* A young authority has not grown yet: its memory is still owed. */
        let mut y = Usage::default();
        y.add(&cfg, MatchKind::Server, 2, Some(Duration::from_secs(3)));
        let m = Measured { cpu: 20.0, mem_avail_mb: 700 };
        assert_eq!(admit(&cfg, &y, Some(m), MatchKind::Server, 2), Err(Refusal::Memory));
        assert!(admit(&cfg, &running(&cfg, &[(MatchKind::Server, 2)]), Some(m), MatchKind::Server, 2).is_ok());
    }

    #[test]
    fn ice_rooms_cost_almost_nothing_but_count_against_the_cap() {
        let cfg = vps();
        let u = running(&cfg, &[(MatchKind::Ice, 2); 11]);
        assert!(admit(&cfg, &u, None, MatchKind::Server, 12).is_ok());
        let u = running(&cfg, &[(MatchKind::Ice, 2); 12]);
        assert_eq!(admit(&cfg, &u, None, MatchKind::Ice, 2), Err(Refusal::Matches));
    }

    #[test]
    fn largest_fit_reports_the_biggest_room_that_starts() {
        let cfg = vps();
        let u = running(&cfg, &[(MatchKind::Server, 12), (MatchKind::Server, 12)]);
        let (n, why) = largest_fit(&cfg, &u, None, MatchKind::Server);
        assert_eq!(why, Some(Refusal::Cpu));
        assert_eq!(n, 0, "58.2 + 14 + 2.1 > 70");
        let (n, _) = largest_fit(&cfg, &u, None, MatchKind::Relay);
        assert!((4..12).contains(&n), "{n}");
        let (n, why) = largest_fit(&cfg, &Usage::default(), None, MatchKind::Server);
        assert_eq!((n, why), (16, None));
    }

    #[test]
    fn more_cores_more_budget() {
        let cfg = CapacityConfig { cores: 2.0, ..vps() };
        let u = running(&cfg, &[(MatchKind::Server, 12); 4]);
        assert!(admit(&cfg, &u, None, MatchKind::Server, 12).is_err(), "server-hosted cap 4");
        let u = running(&cfg, &[(MatchKind::Server, 12); 3]);
        assert!(admit(&cfg, &u, None, MatchKind::Server, 12).is_ok());
    }

    #[test]
    fn proc_parsing_and_smoothing() {
        assert_eq!(parse_proc_stat("cpu  100 0 50 800 50 0 0 0 0 0\ncpu0 1"), Some((150, 1000)));
        assert_eq!(parse_mem_available_mb("MemTotal: 1 kB\nMemAvailable:   1048576 kB\n"), Some(1024));
        let mut s = Sampler::default();
        let t = Instant::now();
        assert_eq!(s.feed(0, 0, 1.0, t), None);
        assert_eq!(s.feed(50, 100, 1.0, t + Duration::from_secs(2)), Some(50.0));
        /* A rise counts at once. */
        assert_eq!(s.feed(140, 200, 1.0, t + Duration::from_secs(4)), Some(90.0));
        /* A fall decays (2 s of a 15 s time constant). */
        let c = s.feed(150, 300, 1.0, t + Duration::from_secs(6)).unwrap();
        assert!(c > 75.0 && c < 90.0, "{c}");
    }

    #[test]
    fn custom_rom_costs_more_only_when_server_hosted() {
        let cfg = CapacityConfig::default();
        assert!(cfg.cost_for(MatchKind::Server, 12, true) > cfg.cost(MatchKind::Server, 12));
        assert_eq!(cfg.cost_for(MatchKind::Relay, 12, true), cfg.cost(MatchKind::Relay, 12));
        let u = Usage::default();
        assert!(admit_for(&cfg, &u, None, MatchKind::Server, 2, true).unwrap()
            > admit(&cfg, &u, None, MatchKind::Server, 2).unwrap());
    }
}
