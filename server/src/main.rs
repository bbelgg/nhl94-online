//! recomp-net-server — lobby / signaling control plane for recomp-net hosts.
//!
//! Configuration and secrets: see `docs/SECURITY.md` and `src/config.rs`.
//!
//! Run with `--debug` for request tracing (tower-http) and structured lobby logs.
//! Use `RUST_LOG` to override levels (e.g. `RUST_LOG=warn`).
//!
//! Usage: `GET /stats` (JSON), `GET /stats/ui` (browser), `GET /metrics` (Prometheus).

use anyhow::Context;
use axum::response::Html;
use axum::{routing::get, Json, Router};
use axum_prometheus::{EndpointLabel, PrometheusMetricLayerBuilder};
use recomp_net_server::config::Config;
use recomp_net_server::metrics::{self, StatsSnapshot};
use recomp_net_server::rooms::RoomRegistry;
use recomp_net_server::routes;
use recomp_net_server::signal::SignalStore;
use recomp_net_server::AppState;
use serde::Serialize;
use sqlx::sqlite::SqlitePoolOptions;
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use tower_http::trace::TraceLayer;
use tracing::info;
use tracing_subscriber::EnvFilter;

#[derive(Serialize)]
struct HealthResponse {
    status: &'static str,
    require_auth: bool,
    jwt_configured: bool,
    database_configured: bool,
    turn_configured: bool,
}

fn parse_cli_debug_flag() -> bool {
    std::env::args().any(|a| a == "--debug")
}

async fn refresh_gauges(state: &AppState) -> LiveCounts {
    let ws_clients = state.ws_lobby.client_count().await;
    let ws_lobbies = state.ws_lobby.lobby_count().await;
    let ws_matches = state.ws_lobby.match_count().await;
    let ws_lobbies_by_game = state.ws_lobby.counts_by_game().await;
    let ws_matches_by_game = state.ws_lobby.match_counts_by_game().await;
    let rooms = state.rooms.lock().await;
    let http_rooms = rooms.len();
    let http_rooms_running = rooms.running_count();
    let http_rooms_by_game = rooms.counts_by_game();
    let http_rooms_running_by_game = rooms.running_counts_by_game();
    drop(rooms);
    metrics::set_gauges(
        ws_clients,
        ws_lobbies,
        ws_matches,
        http_rooms,
        http_rooms_running,
    );
    /* Live "what is being played right now", on the same bounded game label
     * set as recomp_match_starts_total. */
    metrics::set_matches_by_game(metrics::SURFACE_WS, &ws_matches_by_game);
    metrics::set_matches_by_game(metrics::SURFACE_HTTP, &http_rooms_running_by_game);
    LiveCounts {
        ws_clients,
        ws_lobbies,
        ws_matches,
        ws_lobbies_by_game,
        ws_matches_by_game,
        http_rooms,
        http_rooms_running,
        http_rooms_by_game,
        http_rooms_running_by_game,
    }
}

struct LiveCounts {
    ws_clients: usize,
    ws_lobbies: usize,
    ws_matches: usize,
    ws_lobbies_by_game: BTreeMap<String, usize>,
    ws_matches_by_game: BTreeMap<String, usize>,
    http_rooms: usize,
    http_rooms_running: usize,
    http_rooms_by_game: BTreeMap<String, usize>,
    http_rooms_running_by_game: BTreeMap<String, usize>,
}

async fn stats_handler(
    axum::extract::State(state): axum::extract::State<AppState>,
) -> Json<StatsSnapshot> {
    let live = refresh_gauges(&state).await;
    Json(StatsSnapshot {
        ws_clients: live.ws_clients,
        ws_lobbies: live.ws_lobbies,
        ws_lobbies_waiting: live.ws_lobbies.saturating_sub(live.ws_matches),
        ws_matches: live.ws_matches,
        ws_lobbies_by_game: live.ws_lobbies_by_game,
        ws_matches_by_game: live.ws_matches_by_game,
        http_rooms: live.http_rooms,
        http_rooms_running: live.http_rooms_running,
        http_rooms_by_game: live.http_rooms_by_game,
        http_rooms_running_by_game: live.http_rooms_running_by_game,
        ws_match_starts_by_game: metrics::match_starts_by_game(metrics::SURFACE_WS),
        http_match_starts_by_game: metrics::match_starts_by_game(metrics::SURFACE_HTTP),
        totals: metrics::totals(),
    })
}

async fn stats_ui() -> Html<&'static str> {
    Html(STATS_UI_HTML)
}

const STATS_UI_HTML: &str = r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>recomp-net-server usage</title>
  <style>
    :root { color-scheme: light dark; font-family: ui-sans-serif, system-ui, sans-serif; }
    body { margin: 1.5rem; line-height: 1.4; max-width: 52rem; }
    h1 { font-size: 1.25rem; margin: 0 0 0.25rem; }
    .sub { opacity: 0.7; font-size: 0.9rem; margin-bottom: 1.25rem; }
    .grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(9rem, 1fr)); gap: 0.75rem; }
    .card { border: 1px solid color-mix(in srgb, CanvasText 18%, transparent); border-radius: 0.5rem; padding: 0.75rem 0.9rem; }
    .card .n { font-size: 1.75rem; font-variant-numeric: tabular-nums; font-weight: 650; }
    .card .l { opacity: 0.7; font-size: 0.8rem; }
    h2 { font-size: 1rem; margin: 1.5rem 0 0.5rem; }
    table { width: 100%; border-collapse: collapse; font-size: 0.9rem; }
    th, td { text-align: left; padding: 0.35rem 0.4rem; border-bottom: 1px solid color-mix(in srgb, CanvasText 12%, transparent); }
    th { opacity: 0.7; font-weight: 550; }
    pre { font-size: 0.8rem; overflow: auto; }
    .err { color: tomato; }
  </style>
</head>
<body>
  <h1>recomp-net-server</h1>
  <p class="sub">Live usage · auto-refresh 2s · <a href="/stats">/stats</a> · <a href="/metrics">/metrics</a></p>
  <div id="live" class="grid"></div>
  <h2>By game (live)</h2>
  <table><thead><tr><th>Surface</th><th>Game</th><th>Count</th></tr></thead><tbody id="games"></tbody></table>
  <h2>Match starts by game (since restart)</h2>
  <table><thead><tr><th>Surface</th><th>Game</th><th>Starts</th><th>Players</th><th>Avg seats</th></tr></thead><tbody id="starts"></tbody></table>
  <h2>Process totals</h2>
  <div id="totals" class="grid"></div>
  <p class="sub" id="updated"></p>
  <script>
    const liveEl = document.getElementById('live');
    const gamesEl = document.getElementById('games');
    const startsEl = document.getElementById('starts');
    const totalsEl = document.getElementById('totals');
    const updatedEl = document.getElementById('updated');
    const esc = (v) => String(v).replace(/[&<>"']/g, (c) => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));
    function card(label, n) {
      return `<div class="card"><div class="n">${esc(n)}</div><div class="l">${esc(label)}</div></div>`;
    }
    function rows(surface, map) {
      return Object.entries(map || {}).map(([g, n]) =>
        `<tr><td>${esc(surface)}</td><td>${esc(g)}</td><td>${esc(n)}</td></tr>`).join('');
    }
    function startRows(surface, map) {
      return Object.entries(map || {})
        .sort((a, b) => (b[1].starts || 0) - (a[1].starts || 0))
        .map(([g, t]) => {
          const starts = t.starts || 0, players = t.players || 0;
          const avg = starts ? (players / starts).toFixed(1) : '0.0';
          return `<tr><td>${esc(surface)}</td><td>${esc(g)}</td><td>${esc(starts)}</td><td>${esc(players)}</td><td>${esc(avg)}</td></tr>`;
        }).join('');
    }
    async function tick() {
      try {
        const r = await fetch('/stats');
        if (!r.ok) throw new Error('HTTP ' + r.status);
        const s = await r.json();
        liveEl.innerHTML =
          card('WS clients', s.ws_clients) +
          card('WS waiting', s.ws_lobbies_waiting ?? Math.max(0, (s.ws_lobbies||0) - (s.ws_matches||0))) +
          card('WS matches', s.ws_matches ?? 0) +
          card('HTTP rooms', s.http_rooms) +
          card('HTTP running', s.http_rooms_running ?? 0);
        const g = rows('ws', s.ws_lobbies_by_game) +
          rows('ws-match', s.ws_matches_by_game) +
          rows('http', s.http_rooms_by_game) +
          rows('http-running', s.http_rooms_running_by_game);
        gamesEl.innerHTML = g || '<tr><td colspan="3">none</td></tr>';
        const st = startRows('ws', s.ws_match_starts_by_game) +
          startRows('http', s.http_match_starts_by_game);
        startsEl.innerHTML = st || '<tr><td colspan="5">none</td></tr>';
        const t = s.totals || {};
        totalsEl.innerHTML = [
          ['WS connects', t.ws_connects],
          ['WS creates', t.ws_lobby_creates],
          ['WS joins', t.ws_lobby_joins],
          ['WS join fails', t.ws_lobby_join_failures],
          ['WS starts', t.ws_lobby_starts],
          ['HTTP creates', t.http_room_creates],
          ['HTTP joins', t.http_room_joins],
          ['HTTP starts', t.http_room_starts],
          ['TURN creds', t.http_turn_credentials],
        ].map(([l, n]) => card(l, n ?? 0)).join('');
        updatedEl.textContent = 'Updated ' + new Date().toLocaleTimeString();
      } catch (e) {
        updatedEl.innerHTML = '<span class="err">' + esc(e) + '</span>';
      }
    }
    tick();
    setInterval(tick, 2000);
  </script>
</body>
</html>
"#;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let debug_cli = parse_cli_debug_flag();

    let default_filter = if debug_cli {
        "info,tower_http=trace,recomp_net_server=debug"
    } else {
        "info"
    };
    let env_filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        default_filter
            .parse()
            .expect("embedded default EnvFilter directives are valid")
    });

    tracing_subscriber::fmt().with_env_filter(env_filter).init();

    let config = Config::from_env().context("invalid configuration")?;
    if config.server_host_available {
        info!(
            launcher = config.host_launcher.as_deref().unwrap_or(""),
            "server-hosted rooms: available"
        );
    } else {
        info!(why = %config.server_host_note, "server-hosted rooms: not available");
    }
    let db_url = config.effective_database_url();
    let pool = SqlitePoolOptions::new()
        .max_connections(5)
        .connect(&db_url)
        .await
        .with_context(|| format!("failed to connect database {db_url}"))?;

    /* Migrations are embedded at compile time, not read from disk. Reading them
     * from CARGO_MANIFEST_DIR only worked while every deployment was also a
     * build tree; a binary bundled on one machine and extracted on another
     * would have looked for the build machine's absolute path and failed to
     * start. sqlx::migrate! bakes migrations/ into the executable, so the
     * bundle is self-contained. */
    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .context("migrations run")?;

    recomp_net_server::chat_filter::init(
        config.chat_filter_enabled,
        config.chat_filter_extra_path.as_deref(),
    );

    /* Loaded once. There is no reload: a ruleset change means a restart, and
     * a restart is cheap next to a queue that half the pool is holding
     * different settings for. */
    let automatch_rulesets = std::sync::Arc::new(
        recomp_net_server::automatch::Rulesets::load(&config.automatch_rulesets_path),
    );
    let automatch_on = !automatch_rulesets.is_empty();

    let state = AppState {
        automatch_rulesets,
        automatch: recomp_net_server::automatch::Queue::default(),
        discord_logins: recomp_net_server::discord_auth::LoginStore::default(),
        discord_challenges: recomp_net_server::discord_auth::ChallengeStore::default(),
        http: reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(15))
            .build()
            .context("http client")?,
        pool: pool.clone(),
        config: Arc::new(config.clone()),
        rooms: Arc::new(Mutex::new(RoomRegistry::default())),
        signals: Arc::new(Mutex::new(SignalStore::default())),
        ws_relay: recomp_net_server::ws_relay::RelayHub::default(),
        rom_cache: recomp_net_server::rom_cache::RomCache::from_env(),
        ws_lobby: recomp_net_server::ws_lobby::WsLobbyHub::with_geoip(
            config.geoip_db_path.as_deref(),
        )
        .with_require_login(config.discord_required)
        .with_server_host(config.server_host_available)
        .with_capacity(recomp_net_server::capacity::CapacityConfig::from_env())
        .with_limits(config.lobby_limits),
        debug: debug_cli,
    };

    let janitor = state.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(5));
        loop {
            interval.tick().await;
            let mut rooms = janitor.rooms.lock().await;
            rooms.purge_stale(
                janitor.config.heartbeat_timeout_secs,
                janitor.config.room_idle_secs,
            );
        }
    });

    /* Room upkeep, once a second: the match budget's CPU / memory / relay
     * sample, and lead requests nobody answered. */
    {
        let st = state.clone();
        let cap = recomp_net_server::capacity::CapacityConfig::from_env();
        info!(
            budget_pct = cap.budget_pct, cores = cap.cores, max_running = cap.max_matches,
            max_server_hosted = cap.max_server_hosted, host_mem_mb = cap.host_mem_mb,
            "match capacity: CPU and memory budget"
        );
        tokio::spawn(async move {
            let mut sampler = recomp_net_server::capacity::Sampler::default();
            let mut interval = tokio::time::interval(Duration::from_secs(1));
            loop {
                interval.tick().await;
                recomp_net_server::ws_lobby::lobby_tick(&st, &mut sampler).await;
            }
        });
    }

    /* The queue driver: lapse dead offers, pair, push status. Spawned only
     * when automatch is actually on -- a 1 Hz task that can never have work
     * is a thing to explain in every log somebody reads. */
    if automatch_on {
        let am = state.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(1));
            loop {
                interval.tick().await;
                recomp_net_server::ws_lobby::automatch_tick(&am).await;
            }
        });
    }

    /* Automatch history prunes itself, starting now and then daily. Spawned
     * unconditionally: the tables exist whether or not this deployment runs
     * automatch, and a server that used it and then turned it off still owes
     * the rows a sweep. */
    recomp_net_server::automatch::spawn_sweep(
        pool.clone(),
        config.automatch_retention_days,
        config.automatch_rematch_cooldown_secs,
    );

    let turn_configured =
        recomp_net_server::turn_credentials::TurnCredentialConfig::from_env().is_some();

    metrics::describe();
    metrics::init_game_labels(&config.game_allowlist, config.metrics_game_label_limit);
    /* A path no route matched is labelled "unmatched", never by its text:
     * the exact-path fallback kept one set of series per distinct 404 path
     * forever (unbounded memory, and a /metrics page that grew with it). */
    let (prometheus_layer, metric_handle) = PrometheusMetricLayerBuilder::new()
        .with_endpoint_label_type(EndpointLabel::MatchedPathWithFallbackFn(|_| {
            "unmatched".to_string()
        }))
        .with_default_metrics()
        .build_pair();

    info!(
        bind = %config.bind_addr,
        require_auth = config.require_auth,
        jwt_configured = config.jwt_secret_current.is_some(),
        database = %db_url,
        turn_configured,
        automatch = automatch_on,
        allowlist_len = config.game_allowlist.len(),
        lobby_limits = ?config.lobby_limits,
        debug = debug_cli,
        "starting recomp-net-server"
    );

    let cfg_clone = config.clone();
    /* Operator and legacy routes: loopback only (ADMIN_BIND_ADDR). They
     * have no per-IP limits, and /stats, /metrics and /health describe the
     * deployment. */
    let admin_app = Router::new()
        .route(
            "/health",
            get(move || async move {
                Json(HealthResponse {
                    status: "ok",
                    require_auth: cfg_clone.require_auth,
                    jwt_configured: cfg_clone.jwt_secret_current.is_some(),
                    database_configured: true,
                    turn_configured,
                })
            }),
        )
        .route("/stats", get(stats_handler))
        .route("/stats/ui", get(stats_ui))
        .route(
            "/metrics",
            get({
                let metric_handle = metric_handle.clone();
                move |axum::extract::State(st): axum::extract::State<AppState>| {
                    let handle = metric_handle.clone();
                    async move {
                        refresh_gauges(&st).await;
                        handle.render()
                    }
                }
            }),
        )
        .merge(routes::v1_router())
        .layer(prometheus_layer.clone())
        .with_state(state.clone());

    /* Public: the lobby, the match relay and device sign-in -- what players'
     * clients call. Nothing else. */
    let mut app = Router::new()
        .merge(routes::auth_router())
        .merge(recomp_net_server::ws_lobby::ws_router())
        .merge(recomp_net_server::ws_relay::relay_router())
        .merge(recomp_net_server::rom_cache::rom_router())
        .layer(prometheus_layer)
        .with_state(state);

    if debug_cli {
        app = app.layer(TraceLayer::new_for_http());
    }

    let addr: SocketAddr = config
        .bind_addr
        .parse()
        .with_context(|| format!("invalid BIND_ADDR: {}", config.bind_addr))?;

    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("failed to bind {addr}"))?;

    if let Some(admin) = config.admin_bind_addr.as_deref() {
        let admin_addr: SocketAddr = admin
            .parse()
            .with_context(|| format!("invalid ADMIN_BIND_ADDR: {admin}"))?;
        if !admin_addr.ip().is_loopback() {
            tracing::warn!(%admin_addr, "ADMIN_BIND_ADDR is not loopback: /stats, /metrics and /v1 are reachable from the network");
        }
        let admin_listener = tokio::net::TcpListener::bind(admin_addr)
            .await
            .with_context(|| format!("failed to bind {admin_addr}"))?;
        info!(%admin_addr, "admin listening: GET /health /stats /stats/ui /metrics, /v1");
        tokio::spawn(serve_hardened(admin_listener, admin_app, usize::MAX));
    } else {
        info!("admin listener off (ADMIN_BIND_ADDR=off)");
    }

    info!(%addr, "listening");
    serve_hardened(listener, app, config.public_conns_per_ip).await;

    Ok(())
}

/// Accept loop for a listener: what `axum::serve` does, plus what it lacks.
///
/// - A request head must arrive within [`HEADER_READ_TIMEOUT`] (axum::serve
///   runs hyper with no timer, so its header timeout never fired and a
///   client sending nothing held a socket and a file descriptor forever).
/// - One non-loopback address holds at most `per_ip` connections (nginx
///   connects from loopback and has its own per-address limits).
/// - No Nagle: the match relay (ws_relay.rs) moves one small frame per
///   datagram, and a 40 ms coalescing delay is most of an input deadline.
async fn serve_hardened(listener: tokio::net::TcpListener, app: Router, per_ip: usize) {
    use axum::extract::ConnectInfo;
    use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
    use hyper_util::server::conn::auto::Builder;
    use std::collections::HashMap;
    use std::net::IpAddr;
    use tower::ServiceExt;

    const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(10);

    struct ConnSlot {
        ip: IpAddr,
        counts: Arc<std::sync::Mutex<HashMap<IpAddr, usize>>>,
    }
    impl Drop for ConnSlot {
        fn drop(&mut self) {
            let mut g = self.counts.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(n) = g.get_mut(&self.ip) {
                *n -= 1;
                if *n == 0 {
                    g.remove(&self.ip);
                }
            }
        }
    }

    let counts: Arc<std::sync::Mutex<HashMap<IpAddr, usize>>> = Arc::default();
    loop {
        let (tcp, peer) = match listener.accept().await {
            Ok(c) => c,
            Err(e) => {
                /* EMFILE and friends: back off instead of spinning. */
                tracing::warn!(error = %e, "accept failed");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let ip = peer.ip();
        let slot = if ip.is_loopback() {
            None
        } else {
            let mut g = counts.lock().unwrap_or_else(|e| e.into_inner());
            let n = g.entry(ip).or_insert(0);
            if *n >= per_ip {
                drop(g);
                drop(tcp);
                continue;
            }
            *n += 1;
            Some(ConnSlot { ip, counts: counts.clone() })
        };
        let _ = tcp.set_nodelay(true);
        let svc = app.clone().layer(axum::Extension(ConnectInfo(peer)));
        tokio::spawn(async move {
            let _slot = slot;
            let hyper_svc = hyper::service::service_fn(move |req: hyper::Request<hyper::body::Incoming>| {
                svc.clone().oneshot(req.map(axum::body::Body::new))
            });
            let mut builder = Builder::new(TokioExecutor::new());
            builder
                .http1()
                .timer(TokioTimer::new())
                .header_read_timeout(HEADER_READ_TIMEOUT);
            let _ = builder
                .serve_connection_with_upgrades(TokioIo::new(tcp), hyper_svc)
                .await;
        });
    }
}

