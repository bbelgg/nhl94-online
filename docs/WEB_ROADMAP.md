# NHL94 online in the browser: roadmap

Status: **plan** (2026-12-03). Nothing here is started.

Update (2026-12-08): the browser version is built and in public use. Done since the plan:
the authority-sealed netcode (wire v9, [HOST_AUTHORITY_PLAN.md](HOST_AUTHORITY_PLAN.md)), the
WASM build with the game fiber under Asyncify ([WEB_BUILD.md](WEB_BUILD.md)), rooms over the lobby
server's WebSocket relay behind TLS, server-hosted rooms (a headless authority per room, with a CPU
and memory budget for running matches), smooth play ([SMOOTH_PLAY_PLAN.md](SMOOTH_PLAY_PLAN.md)),
and roster sets ([ROSTER_SETS.md](ROSTER_SETS.md)). Since then (2026-12-09/10): direct WebRTC
connections in player-hosted rooms ([W2_DIRECT_PLAN.md](W2_DIRECT_PLAN.md), beta), Classic 2 vs 2
([CLASSIC_2V2_PLAN.md](CLASSIC_2V2_PLAN.md)) and up to four people per computer
([LOCAL_PLAYERS_4_PLAN.md](LOCAL_PLAYERS_4_PLAN.md)). Not done: a threaded build.
The rest of this file is the original plan.

**Goal:** open a link, pick your ROM once, join a room, and play everything the desktop build
plays today. That includes Position lock 4v4 and 6v6 with up to 12 humans and CPU fill. No login.

**Priority 1 is the netcode.** Today's rollback does not hold 12 seats on ordinary connections
(measured: [HOST_AUTHORITY_PLAN.md](HOST_AUTHORITY_PLAN.md) section 1). The browser adds a slower CPU
(WASM) and a new transport on top. If the netcode does not work natively, it will not work on the
web. So the netcode is fixed and accepted natively first, and the web work only takes
over the critical path after that.

## 1. What "everything we have now" means (parity list)

The web build is done when each item works there as it does on desktop:

| Area | Items |
|---|---|
| Formats | Classic control; Position lock; 4v4 (C, LW, LD, G) and 6v6; any seat human or CPU ([PLAYER_LOCK.md](PLAYER_LOCK.md), [FOUR_ON_FOUR_PLAN.md](FOUR_ON_FOUR_PLAN.md)) |
| Play | call for pass, aimed passing, line changes / substitutes / pulled goalie / penalty shots under lock |
| Presentation | per-seat view (attack up), own-skater camera with puck toggle, active-player marker, name tags |
| Rosters | roster builds and the build picker ([BUILDS.md](BUILDS.md)) |
| Rooms | lobby room list, waiting room with Ready / Swap, up to 12 seats, chat |
| Drop-in | dropped seat becomes CPU, join in progress by taking a CPU seat, spectators ([DROPIN.md](DROPIN.md)) |
| Platforms | current Chrome, Firefox and Safari on desktop; keyboard and gamepads |

Out of scope: phones and touch, accounts, ranked play. Solo play against the CPU can come
for free with the offline browser build (W1), but it is not a goal.

## 2. Where things stand

| Piece | Desktop today | Web blocker (from the code) |
|---|---|---|
| Netcode, 2 to 6 seats | works (rollback episodes, hub) | none of its own |
| Netcode, 12 seats | starts after two fixes, runs at 35-86 % speed on realistic links | the model itself (HOST_AUTHORITY_PLAN) |
| Game loop | game runs on a minicoro fiber (`runner/fiber_compat.c`), assembly mode, x86-64 / aarch64 only | **no wasm32 backend; and rollback snapshots copy the fiber's raw stack** (`glue_rb_exec_save`, `runner/glue.c:2954`), which WASM cannot do as-is |
| Main loop | `runner/main.c` owns `while (running)` loops (4048, 2768, 1950) with `SDL_Delay` | browser needs a per-frame callback or Asyncify |
| Threads | engine worker, replay writer, state writer (`SDL_CreateThread`), auth worker, launcher cover/prep (`pthread_create`) | work with `-pthread` (needs COOP/COEP headers) or run inline |
| Transport | UDP sockets + optional libjuice ICE; hub mode via seat 0 | browsers have no UDP: WebRTC DataChannels. `RNetTransport` already has `ice_send` / `ice_recv` hooks (`rnet_transport.h:32`) that a DataChannel can fill |
| Lobby | `ws://` to recomp-net-server on the VPS, no TLS | an https page may only use `wss://`; TURN needs TLS on 443 for strict networks |
| Launcher | Dear ImGui + SDL2 + OpenGL3, blocking pre-boot window, tinyfiledialogs, curl, desktop shortcuts | GLES2/WebGL path exists only for Android; file pickers and curl do not exist on the web |
| Video / audio | SDL2, GL; audio by SDL pull callback | SDL2 has Emscripten ports; callback audio works; check latency |
| Build | recompiler host tool → 16 MB of generated C (32 shards) → game | two-stage build: native generator, then `emcmake` for the game |
| ROM | file next to the exe; roster table **generated from the ROM at build time** into the binary | the ROM must stay on the player's machine (IndexedDB); the roster table must move to runtime before a public web host |

## 3. Tracks

Three tracks. N is on the critical path until it passes its gate. W0 and S1 are research and
infrastructure that do not touch N's files, so they run beside it.

### Track N: netcode (priority 1)

This track is [HOST_AUTHORITY_PLAN.md](HOST_AUTHORITY_PLAN.md), done natively, judged by the rb12 harness.

| Step | Content | Gate |
|---|---|---|
| **N1** Baseline | commit the seat-image fix and rb12 harness; size `RNET_RB_CTRL_QUEUE` by seat count; rerun the matrix on today's stack | numbers to beat, recorded |
| **N2** Toy driver | `rnet_auth_driver` on the toy engine: sealing, substitution, local rollback, time sync, digest + resync | **G1:** toy 12 seats at 100 % authority speed and >= 98 % for others on `mixed`; zero unexplained desyncs |
| **N3** NHL94 | runner bridge, `GENESIS_NET_MODE=auth`, harness counters | **G2:** acceptance matrix (plan section 10), and a visible run that looks normal |
| **N4** Rooms | drop-in, late join, spectators on the auth driver; the lobby launches 3+ seat rooms in auth mode (all rooms once 2 seats are no worse) | late_rooms / drop_rooms batteries pass on auth |
| **N5** Headless authority | the authority runs on the VPS: no host advantage, and a player's background tab can no longer stall the room (see W risks) | 12 browser-free seats against a VPS authority pass `mixed` |
| **N6** Polish | changed-rows encoding, draw-side smoothing after corrections, in-game net HUD | playtest feedback |

After G2 the desktop game is already better for everyone. That is a release point on its own.

N5 moves earlier than in HOST_AUTHORITY_PLAN because the browser needs it (W risks below).

### Track W: the browser build

| Step | Content | Size |
|---|---|---|
| **W0** Spikes (beside N2-N3) | **a) Fiber on WASM:** run the game fiber on Emscripten fibers (Asyncify) or JSPI, and prove a rollback snapshot can save and restore the suspended fiber. Its state then lives in linear memory: the C shadow stack plus the Asyncify buffer. **b) Speed:** WASM frame time and replay time per tick at 12 seats, against the rollback budget (prediction cap `P` replays inside one frame). **c) Size:** wasm size and load time of the 16 MB of generated C. | M |
| **W1** Offline browser build | Emscripten CMake branch (`-sUSE_SDL=2`, WebGL2/GLES path, no `GEN_ENABLE_TRACE`), per-frame main loop, ROM picker into IndexedDB, saves and settings in IDBFS, gamepad, audio. Single player and local multiplayer vs CPU in Position lock 4v4 / 6v6. | L |
| **W2** WebRTC transport | DataChannel (unordered, no retransmits) behind `ice_send` / `ice_recv`; signaling (SDP, candidates) through the lobby over `wss://`; TURN credentials from the lobby. Two browsers play a 1v1 room. | M |
| **W3** Web front end | HTML page instead of the ImGui launcher: ROM check (CRC), room list, waiting room (Ready / Swap, seat labels, build picker), chat, settings and key binds. Uses the same lobby protocol. | M-L |
| **W4** Cross-play | desktop and browser in one room. libjuice speaks ICE only, browsers need DTLS + SCTP, so desktop gets the same WebRTC transport (libdatachannel) and libjuice is retired after a soak period. | M |
| **W5** 12 seats in browsers | rb12 for browsers: N headless Chrome/Firefox instances with the simulated-link knobs compiled in; the same acceptance table as G2, plus Safari spot checks | M |
| **W6** Launch | public static hosting, versioned assets, the wire version checked on join, crash and desync reports (opt-in), a short how-to | S |

### Track S: server and infrastructure

| Step | Content | Size |
|---|---|---|
| **S1** TLS | `wss://` for the lobby behind nginx (the VPS already runs nginx for another site: add a vhost, touch nothing else); coturn `turns:` on 443/TCP+TLS | S |
| **S2** Signaling | lobby relays WebRTC offers/answers/candidates (extends today's ICE exchange in `rnet_ice_xfer` / `rnet_sig_hold`) | S-M |
| **S3** Static host | the web build served with COOP/COEP headers (needed for WASM threads), cache-busting, gzip/brotli | S |
| **S4** Authority hosts | process manager for headless authorities on the VPS (N5): one process per room, limits, logs | M |

## 4. Order

```
N1 ─ N2 ─[G1]─ N3 ─[G2]─ N4 ─ N5 ─ N6
      │                    │     │
      W0 (spikes) ─[G3]─ W1 ─ W2 ─ W3 ─ W4 ─ W5 ─[G4]─ W6
      S1 ──────────────────── S2      S3       S4 (with N5)
```

- **Now:** N1. In the same stretch, W0a, the fiber spike. It is the single biggest unknown
  of the web port, and its answer can change W1 a lot.
- **G3 (after W0):** the web port is feasible as planned if (a) the fiber state
  snapshots and restores in WASM, and (b) WASM replays a 12-seat rollback window inside
  one frame with room to spare.
  If (a) fails, the fallback is to make the frame step stackless at the frame boundary: the game
  yields only at VBlank, so the snapshot point could be a state with no live native frames. That is
  an engine change, L, and goes to the engine maintainers first. If (b) fails, lower `P` in the
  browser, or require a headless authority (N5) plus a shorter input delay.
- **W1 can start after G3 even while N3 runs.** It does not touch the netcode.
- **W2 waits for N3.** Building a WebRTC transport against the old episode driver would be
  tested on the wrong protocol.
- **G4 (12 browsers):** same numbers as G2 on `region` and `mixed`. Launch after that.

## 5. Browser-specific risks

- **Background tabs.** Browsers throttle timers and stop `requestAnimationFrame` in hidden
  tabs. A hidden player only hurts themself under the auth model (their rows are substituted).
  A hidden **host** stalls the room, so seat 0 in a browser needs either the authority in a
  Worker with audio-clock timing, or the headless authority on the VPS (N5, recommended).
- **Fiber snapshots** (see W0a). Asyncify also makes code bigger and slower, often by tens of percent.
  JSPI avoids the instrumentation, but browser support has to be checked when W0 runs.
- **CPU.** WASM is slower than native, and a rollback replays up to `P` ticks in one frame. W0b
  measures it before anything is promised.
- **Input latency.** The browser adds about 1-2 frames between input and display. Time sync and
  local delay `d` must take that into account. Measure it in W1.
- **Safari.** WebRTC and WebGL quirks, and its own storage eviction rules: the ROM in
  IndexedDB may need re-picking.
- **ROM and legal.** The ROM is picked locally, checked by CRC, kept in IndexedDB, and never
  uploaded or served. The generated code is the same as in the desktop release. The roster
  table baked in at build time is ROM data: generate it at runtime from the player's ROM
  before the web build is hosted publicly (desktop releases have the same issue today).
- **Bandwidth through the host.** A 12-seat hub relays every row through seat 0. Plan
  section 7 sizes it (small), but browser TURN relaying doubles the hops; N5 removes it.

## 6. First concrete steps

1. N1: commit the seat fix and the rb12 harness, fix the control-queue sizing, record the baseline matrix.
2. W0a spike in its own branch: Emscripten hello-fiber with the game's snapshot pattern, then the real fiber.
3. S1: `wss://` and `turns:` on the VPS (small, no code dependency; deploy only on request).
4. N2: the toy auth driver.
