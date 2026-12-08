# Host-authoritative input timing (plan)

Status (2026-12-04): **in use on the web build** (`GENESIS_NET_MODE=auth`, recomp-net
`9113a51`, wire v7: sealing, substitution, local rollback, digest detection). This
revision adds section 3a (the audio-safe clock, which replaces the room slowdown and the
tick holds/bursts of the first version), an adaptive seal horizon, per-seat input
delay and desync repair (wire v8); see section 9 for what is done. The native lobby
(the desktop launcher's room screen) still launches the episode stack.

Originally a design (2026-12-03). Replaces recomp-net's peer-consensus
rollback episodes with one authority (seat 0) that decides every tick's final input
row. Goal: 12 human seats that play at full speed on ordinary home connections, where
a bad link hurts only its own player.

Part of the larger [WEB_ROADMAP.md](WEB_ROADMAP.md) (track N, priority 1), which moves the
headless authority (section 8) earlier because browser hosts need it.

Measured with `tools/net/rb12_measure.sh` (below). Code references are to
`segagenesisrecomp/external/recomp-net` (branch `nhl94-no-signin`) unless they name
another path.

## 1. Why

### What was measured

`tools/net/rb12_measure.sh <exe> <profile> [frames]` runs N NHL94Recomp processes
(default 12, Position lock 6v6) in one rollback session over the LAN hub on
127.0.0.1, paced in real time. Every seat has its own bot input
(`tools/net/rb12_inputs.py`: stick holds of 25-90 frames, a pass/shot/check tap
every ~3 s) and its own simulated link (`RNET_SIM_LATENCY_MS` receive delay per
process, plus jitter and loss). `tools/net/rb12_report.py` prints one row per seat
from `NETPLAY_DRIVER` / `NETPLAY_FIELDS`. "Speed" below = `live` ticks / wall frames:
how much of real time the game actually advanced.

12 seats, "mixed" ping spread (receive delays 8-70 ms, so RTT to the host up to
~80 ms):

| link | speed | measured RTT | auto D |
|---|---|---|---|
| perfect (lan) | 100 % | ~31 ms | 3 |
| ping spread only | 83-86 % | ~200 ms | **20** |
| + 10 ms jitter | **51 %** | ~220 ms | - |
| + 1 % loss | **35 %** | **~950 ms** | - |

Same "mixed" link (jitter 10 ms, 1 % loss) with fewer seats:

| seats | speed | measured RTT |
|---|---|---|
| 2 | 100 % | normal |
| 4 | 100 % | ~65 ms |
| 6 | 100 % | ~70 ms |
| 12 | 35-51 % | 200-950 ms |

A run with the worst seat in a visible window showed the result directly: slow
motion, about 8 ticks per second.

Limits: one Mac, localhost, receive-side delay only, simple bots, 20-60 s of
on-ice play per run. The 12-seat runs used a 512-entry control queue (bug 2 below).

### Root cause

A correction today is a **distributed transaction**. The peer that sees a
misprediction opens an episode (`RB_SYNC` BEGIN) and every expected peer must take
part: seal rows (`RB_SEAL_ROWS`), agree on post-load digests (`RB_BASELINE`), replay,
agree on post-replay digests (`RB_POST`), then commit; hash chains
(`RB_FRAME_COMMIT`) are confirmed only when every peer's chain has the tick, and the
admission scheduler paces on the slowest peer's tip (docs/rollback.md, "Rollback
episode orchestration", "More than two peers"). Control traffic grows with the
number of peer pairs, and any one late or lost packet holds every peer. The library's
own notes say "Loss scales with the seats". Past ~6 seats that compounds:
measured RTT inflates 3-10x, auto delay climbs to its cap, and the sim stalls.

The mechanisms, as the code has them:

- **Stalls during every episode.** `rnet_rb_driver_poll_admit` returns STALL while
  an episode is Sealing (waiting for all N-1 peers' `RB_SEAL_ROWS`) or Verifying
  (waiting for every peer's equal `RB_POST`) (`src/rollback/rnet_rb_driver.c`
  ~4294, ~3700-3760). The watchdog is 2 s; an abort adds a 30-tick cooldown.
- **A cushion rebuild after every commit.** `rnet_sched_note_episode_boundary` sets
  `g_cushion_rebuild` (`src/sched/rnet_sched.c` ~665). Until the remote lead is
  back to D, prediction is forbidden and the sim waits for real rows, paced on the
  **slowest** peer's tip (`rb_stats_slowest_tip`). With 11 remote seats episodes
  chain, so the room spends much of its time rebuilding.
- **Quadratic chatter through one process.** `RB_FRAME_COMMIT` goes out every live
  tick from every seat, and the hub relays everything to everyone
  (`hub_learn_and_forward`, `src/transport/rnet_transport.c`). The hub is seat 0's
  own process and forwards only when it pumps (`pump_recv` takes
  `32 * slot_count` datagrams per pump); an earlier backlog there already read as
  100-300 ms of RTT (`src/session/rnet_session.c` ~2360).
- **Auto delay sees the inflation.** One session-wide D, proposed by seat 0. The
  RTT sample is "tip sent -> ack seen", and the ack rides in the peer's own input
  bundle, so it includes the peer's stalls and the hub's pump delay. On a hub
  authority `rnet_session_link_rtt` **adds the two worst seats'** RTT and jitter
  (~7152). The link need `ceil((rtt/2 + jitter + 4 ms) / 16.7 ms) + margin` is
  clamped to [2, 20], which is the D = 20 seen above.
- **No repair but agreement.** Guesses for a missing row are made per peer
  (`rnet_ih_invent_hold_last`), so peers may guess differently, and only an episode
  reconciles them. A desync has no state-transfer repair; the only recovery is a
  replay episode from an agreed snapshot plus lockstep.

Classic rollback (GGPO) needs no agreement per correction: each peer rolls back
locally when a real input differs from its guess. What it still needs is one rule
for *when an input is final*. In a 12-peer mesh, "final" means "everyone has it",
which is the slowest-peer problem again. With one authority it means "the host
sealed it", and the host never waits.

### Two bugs found on the way (blocking 12 seats today)

1. **Fixed (uncommitted):** `game/nhl94_seats.c` `nhl94_seats_config_image` compared
   the readable seat list with the caller's buffer (512 bytes, `main.c` asks roomy on
   purpose) instead of `GenesisSessionConfig.game` (96). It never switched to the
   compact `*letters` form, so every Position-lock host with more than ~4 seats
   refused its own session. Now compares with the room's size.
2. **Open:** `RNET_RB_CTRL_QUEUE` (32, `src/session/rnet_session.c`) overflows at 12
   seats ("RB_SYNC dropped -- episode-control queue full", about 1000 drops per
   minute). The session collapses even on a perfect link: about 3 ticks per second,
   900 ms RTT. A 512-entry queue ran 12 seats at full speed on a perfect link (the
   experiment was reverted). Size it by seat count. This matters only while the
   episode stack is the baseline: the design below has no such queue.

## 2. Goals and non-goals

Goals:

- 12 seats, "mixed" link: every seat at >= 98 % speed, the host at 100 %.
- **A bad link hurts only its owner.** One seat at 200 ms / 5 % loss must not
  slow anyone else.
- No agreement round per correction; rollback is a local decision.
- Input delay chosen per seat from that seat's own link, not one room-wide D.
- A desync is repaired (state from the host), not fatal.
- Keep what works: the deterministic sim, snapshots, transport (LAN hub, ICE hub,
  TURN), lobby, session handshake (identity, mod set, boot digest, config image),
  the occupancy table and drop-in / late join, per-player views and camera.

Non-goals (for this plan):

- A mesh without the hub. The hub already relays everything; the authority lives
  where the relay is.
- Host migration (the match ends when the host leaves, as today).
- Protection against a malicious host. The host can substitute anyone's input.
  That is fine for friends' rooms; public rooms can later run the authority
  headless on a server (section 8).

## 3. The model

### Roles

- **Authority** = seat 0, the process that already runs the hub
  (`rnet_session_start_lan_hub` / ICE hub) and already decides the occupancy table
  (docs/DROPIN.md, stage B). It keeps the canonical input log and the canonical
  clock. It is also an ordinary player.
- **Clients** = every seat including the authority's own player loop. They
  simulate ahead, predict, and roll back locally.

### Ticks, rows and sealing

1. A client samples its pad for tick `T` and sends the row to the authority at once,
   with the last few unacked rows repeated in each packet (redundancy, as input
   bundles do today).
2. The authority **accepts** a row for `T` only while `T` is not sealed. It forwards
   each accepted row to every client right away (the hub forwards today anyway). An
   accepted row is final: nobody can change it later.
3. **Seal deadline.** When the authority's clock reaches `T + H` (H = seal horizon,
   in ticks), it seals `T`. Every seat whose row has not arrived gets a
   **substitute**, which the authority picks and announces. Rows arriving after the
   seal are dropped, and the sender is told (section 3, time sync).
4. `SEAL(T)` lists only the substitutions: `(T, seat mask, rows)`. Most ticks have
   none, so it is a few bytes, carried cumulatively (every sealed tick since the
   client's last ack) until acked, like `OCC_EVENT`.
5. A client knows tick `T` is **confirmed** when it has `SEAL(T)` and every row
   `SEAL(T)` did not substitute.

The authority's own sim does not wait either. Its own row is always on time, and
everyone else's is decided by `T + H`.

### Clients: local rollback against one timeline

- The client runs its sim at its own tick, ahead of the confirmed frontier, using:
  its own input (known), every accepted row it has, and a **prediction** for the
  rest (repeat the seat's last known row, buttons released, section 4).
- When an accepted row or a substitution differs from what the client used, it
  restores the snapshot at that tick and replays to the present. **No messages, no
  agreement**: this is the snapshot ring plus a replay loop, the GGPO core.
- Prediction is capped at `P` ticks past the confirmed frontier. A client that hits
  the cap waits, **alone**. Nobody else is held.
- A client whose own row was substituted (it was late) sees the substitute differ
  from its own input and rolls back like any other correction. Its input for that
  tick is lost, which feels like a dropped press. Time sync exists to keep that rare.

### Time sync instead of one room-wide D

The authority reports, per seat, how early or late each row arrived relative to the
seal deadline (in the `SEAL` stream or its acks). Each client steers its own clock
so its rows land with a target slack, for example 1 tick early at p95. It does that
by running slightly fast or slow, not by stalling. The rate limit is ±0.4 %, not the
±1-2 % this section first said: the audio bridge follows at most ±0.5 % (section 3a).

- Result: each client runs ahead of the authority by about its own one-way latency
  plus the slack. A 10 ms seat runs barely ahead; a 70 ms seat runs ~5 ticks ahead.
- Local input delay `d` is per client and optional (0-3 ticks). It trades
  rollbacks of remote corrections for responsiveness. The default is small (1-2);
  there is no room-wide D and nothing for an auto-delay controller to inflate.
- The seal horizon `H` is room-wide (sealing is per tick). It bounds how late a slow
  seat may be before it gets substituted. Start with 2-3 ticks plus a measured
  margin; adapt from the room's arrival-lateness distribution within [1, 6].
  Implemented (wire v8): H starts at 3 and moves within [2, 6]. The authority raises
  it by one when seats that are keeping up still had more than 0.5 % of their rows
  substituted over 10 s, and lowers it by one after 30 s without any such
  substitution. It reports each seat's **slack** (ticks before the deadline) instead of
  a raw lead, so clients need not know H.
- Per-seat `d` is implemented: a guest no longer adopts the host's D. Each seat
  picks its own from its measured link RTT once, about 3 s into the session (still in
  the menus): RTT <= 45 ms -> 0, <= 60 ms -> 1, <= 140 ms -> 2, else 3 (the measured
  RTT includes about two ticks of message handling: 33-36 ms on loopback).
  `GENESIS_NET_DELAY` pins it.

## 3a. The audio-safe clock (2026-12-04)

The game loop drives everything: one tick makes one frame of picture and one frame
of sound. The sound goes through the DRC bridge (`recomp_audio_drc.h`): a ~50 ms
ring whose rate control stretches or squeezes playback by at most **±0.5 %**
(`max_correction = 0.005`), about 5 ms of drift per second. Anything bigger drains
or overfills the ring. An empty ring is concealed by looping recent audio for up to
80 ms, then fading: that loop is the "garbled" sound. So every tick the netcode
holds back, and every burst of ticks it runs to catch up, is heard.

The first auth version paced exactly that way: a client too far ahead held whole
ticks, one behind ran 8-20 extra ticks, and the authority's **room slowdown**
dropped the whole room to 80 % speed in 5 % steps when the median guest lagged.

The rule now: **each machine runs its ticks on its own steady clock; the network
decides only which inputs go into a tick, and at most nudges the clock rate within
what the audio can follow.**

- **Rate steering.** A client's offset from the authority (estimated authority tick
  versus its own, against its target lead) is filtered over about a second and turned
  into a rate request of at most **±0.4 %** (`rnet_rb_driver_rate_ppm`, ppm). The
  host scales its tick period by it: native `frame_pacer`, browser `web_host.js`.
  That moves about one tick every four seconds, enough for clock skew and slowly
  changing latency. The 0.1 % left over is the sound card's own clock skew.
- **Silent catch-up for big gaps.** A client more than 3 ticks behind its target (a
  hidden tab, a GC pause, the start of a match) still runs the missing ticks fast,
  but the extra ticks' **sound is discarded**: the ring keeps being fed at wall-clock
  rate, so the music skips forward once instead of looping or overfilling.
- **Holds only past 6 ticks ahead.** That happens only when the authority itself
  stopped; the client then waits and the bridge fades out cleanly.
- **The authority never waits.** It runs at 60 Hz on its own clock whatever the
  guests do.
- **Two loops, the outer one waits for the inner.** The target lead itself moves
  from the slack the authority reports (half the error per step). The first
  version stepped every 45 ticks, up to 4 ticks at a time. The rate needs about
  4 s per tick, and the slack it reacts to lags by a lead window and a round
  trip, so steps stacked up, the offset passed 6 ticks, and holds stalled the
  sim: 300-450 holds per client in a 3000-tick 4-seat run. Now a step waits
  until the rate has held the last target (within a tick, raw and filtered) for
  a whole lead window. A lower moves one tick at a time (too much lead costs
  only rollback depth). A raise stays fast (up to 4 ticks, a silent burst),
  because late rows get substituted. Same run after the change: 0 holds, 4-5
  target moves instead of about 30. At 12 seats on `mixed`: 0 holds on every
  seat.

Browser check (2026-12-04, two tabs in one browser pane, live lobby and relay,
about 160 s): the focused tab (authority) had 0 underruns, 0 concealments and
0 discarded ticks, with LOD at level 0 (2 ms/tick). The unfocused tab got only
about 37 rAF/s, with gaps up to 185 ms, because the browser throttles it. It
behaved like a device that cannot hold 60 Hz: 42 silent bursts (246 ticks), 43
concealment events. The authority raised H to 6 for it. That is the slow-device
path working as designed, but it means a guest's own audio can only be judged
with each player's tab in front, so two machines.

### The room slowdown is removed

Slowing everyone for the slowest players breaks the goal that a bad setup hurts
only its owner, changes the pace of play mid-match (passes, one-timers and checks
are timed by feel) and, at up to 20 % slower, garbles everyone's sound. Instead:

1. **A slow client sheds its own picture work, never game speed.** When its
   frame cost stays near the 16.7 ms budget, it presents every other tick (and runs
   the per-seat view's speculative ticks only for presented ticks), then every
   third; it steps back up when the cost falls. The sim and the sound stay at 60 Hz.
   This only touches that player's screen.
2. **If it still cannot keep up**, its rows arrive late and are substituted, so
   only its own skater suffers. A client that falls past the rows the others keep
   ends with a clear message that the device could not keep up (the existing
   fell-behind exit, reworded); a seat that goes silent becomes CPU by the drop rule.

### What a correction costs

A remote seat k's input for tick `T` reaches client j after roughly
`latency(k -> host) + latency(host -> j)`. Rollback depth for j is that time minus
`d_j`, the same order as today for two peers. What changes is that nothing
**stalls**: a lost packet costs a deeper rollback for whoever needed it (or one
substitution for the sender), never a room-wide wait.

## 4. Substitution and prediction rules (NHL94-aware)

The authority's substitute is announced, so clients never have to reproduce the
rule. Any rule is deterministic as far as the sim is concerned. The rule only has
to play well:

- **Stick:** repeat the seat's last sealed direction. Hockey input is mostly held
  directions; that guess is right most of the time.
- **Buttons:** release A, B, C. Repeating a press would repeat a shot, a pass or a
  check, and with call-for-pass B it would keep calling. A missed tap is the lesser
  evil.
- **START:** never repeated (pause).
- **Seat substituted for >= `GENESIS_NET_DROP_MS`:** the existing drop path
  (occupancy event, the seat becomes CPU). Substitution covers jitter; the drop
  covers a gone player.

Client-side prediction keeps `rnet_ih_invent_hold_last` (the whole previous row,
buttons included); this plan first said to release buttons there too. Decided
against (2026-12-04): NHL 94 uses held buttons (holding shoot winds up a slapshot),
and a held button predicted as released mispredicts on every tick of the hold,
where hold-last mispredicts only at the press and the release. Holding a press is
not a repeated press: actions trigger on the edge. Substitution is different, because
it is final and nobody can correct it: there a missed tap is the lesser evil, so
substitutes keep releasing the buttons.

## 5. Desync detection and repair

- Clients send a state digest for a confirmed tick every N ticks (N = 60) to the
  authority only. Compare one pair, not every pair.
- A mismatch makes the authority push its snapshot for a recent confirmed tick to
  that client. The client loads it and replays its retained confirmed rows. The
  match goes on; the event is logged and counted. This is new: the state
  transfer exists (`RNET_STATE_*`, 1120-byte chunks, up to 8 MiB, used for SRAM and
  boot), but today it is a host-to-all barrier and rollback never uses it for a
  desync. It needs a host-to-one variant that does not stop the other seats.
  A Genesis snapshot is small, so the transfer takes a fraction of a second.
- The boot digest gate, identity, mod-set and config-image checks stay as they are:
  they refuse mismatched builds before tick 0, which is still the right place.

### As built (2026-12-04)

- **Report.** Unchanged: a client's AUTH_ACK carries the digest of the newest
  confirmed tick 60k (the state after it ran = the snapshot taken before 60k+1).
- **Pin.** A snapshot ring holds 40 ticks; a report, its round trip and the
  transfer take longer. So every seat, authority included, copies the ring
  snapshot of tick C = 60k+1 as soon as every seat has confirmed it (`conf >= C`;
  no later replay starts before `conf`, so the copy is final). Six pins are kept
  (6 s). Cost: one ~160 KB memcpy per second.
- **The fiber is process-local.** A snapshot's `exec` section holds the game
  fiber's host addresses (stack pointers, resume targets), which mean nothing in
  another process and differ between the wasm and native builds. So each pin
  also records the fiber's address-free digest (`glue_rb_exec_digest`: yield
  site, resume PC, tail-frame chain), taken when the ring captured that tick.
- **Repair.** On a mismatch the authority sends that seat its pin of C, with its
  exec digest as the tag, over a new targeted transfer (`REPAIR_BEGIN/CHUNK/ACK`,
  packets 36-38). It stalls nobody: no barrier, paced at 200 chunks/s (bursts of
  16), nothing new while the relay link is congested. 160 KB takes about 0.75 s
  on a clean link and about 1-1.6 s at 10 % loss. In hub and relay modes every
  seat sees the chunks; only the target keeps them.
- **Adopt.** The client checks that its own pinned exec digest equals the
  authority's (the two fibers stand at the same place), loads its own pin
  (fiber and all), then loads every *other* section from the authority's blob
  over it (`genesis_rb_load_portable`). It then replays its retained confirmed
  rows from C to its tip, with no snapshot load. If the exec digests differ, it
  refuses and nothing changes. If the authority's blob does not load, it puts
  its own pin back and replays from it.
- **Limits.** Mismatch reports from a seat are ignored while its repair is in
  flight and for 60 ticks after the authority sees the ACK (they predate the
  repair). After 5 repairs in a match the seat is only logged. The replay must
  fit the 256-row ring: a client more than 248 ticks past C refuses.
- **Counters.** `resyncs` in the AUTH summary: repairs sent (authority) or
  adopted (client). Log lines start with `AUTH repair:`.
- **Validation knob.** `GENESIS_NET_RB_CORRUPT=<seat>:<tick>:<wram offset hex>`
  flips one work-RAM byte on that seat whenever that tick is admitted, live or
  replayed, until a repair is adopted. This gives a real divergence, not just a
  faked digest (`RB_FORCE_BOOT_FORK` only fakes tick 0).
- **Not covered.** A desync in the fiber itself (exec digests differ) cannot be
  repaired this way. It would need the game fiber to be rebuilt from portable
  state. A seat that keeps desyncing is only logged.

## 6. What stays, changes, goes

| | Module (recomp-net unless noted) |
|---|---|
| **Stays** | transport (UDP, LAN hub, ICE hub, TURN, `rnet_netsim`), session handshake (HELLO/START, identity, mod set, boot digest, SRAM sync), lobby, INPUT bundles with their redundancy, acks and rings, input history (`RNetInputHist`), wire frame (`RNetRbWireFrame`), snapshot ring (retcomm-rbengine) and the driver's replay plumbing, occupancy table and drop-in (`OCC_EVENT`/`OCC_ACK`/`SEAT_CLAIM`/`SEAT_GRANT`), observers |
| **Changes** | hub: accept/forward against the seal deadline; input history: rows become *accepted*, *substituted* or *predicted* (no promote by agreement); the row log (`rlog_put`, today only with `late_join`) becomes the always-on sealed log, and late join reads it; `rnet_sched.c`: pace against the authority's sealed tick, no slowest-peer pcap, no cushion rebuild, no lockstep; state transfer: a host-to-one resync; hash confirm: digests to the authority only, as a detector; runner bridge (`runner/netplay/genesis_netplay_rb.c`): a new driver behind the same hooks (save/load/advance/digest) |
| **Goes** (in the new mode) | episodes and their FSM (most of `rnet_rollback.c`, the episode paths of `rnet_rb_driver.c`), `RB_SYNC` BEGIN/NACK/ABORT/COMMIT/QUIESCE, `RB_SEAL_ROWS`, `RB_BASELINE`, `RB_POST`, `RB_RESOLVED`, epoch arbitration, early-answer holds, prefix/NACK, tip-hold and tip-extend, the 64-row seal mask, the room-wide auto-delay controller, the `RNET_RB_CTRL_QUEUE` queues. (`rnet_rb_quorum.c` is already used only by its test.) |

The new code is a new driver (`rnet_auth_driver`, working name) next to the episode
driver, selected per session (`GENESIS_NET_MODE=auth`), so the episode stack stays
the baseline until the new one passes the acceptance runs.

## 7. Wire

- Wire **v7** (then **v8**: SEAL slack = lead + H, adaptive H, per-seat delay, `REPAIR_*` 36-38;
  now **v9**: `INPUT_FWD` 39, the authority forwards guest input in server-hosted rooms, see §8). Identity and session handshake already refuse a different wire
  version; v6 and v7 builds never meet in a match.
- New packets: `SEAL` (authority -> all: cumulative substitutions since the
  receiver's ack, plus the sealed-through tick), `SEAL_ACK` (client -> authority:
  sealed-through it holds; carries nothing else), `ARRIVAL` (authority -> client:
  its rows' slack vs deadline, for time sync; can ride in `SEAL`), `DIGEST`
  (client -> authority).
- `INPUT` rows keep their frame; the hub forwards only accepted rows.
- `RB_FRAME_COMMIT` (or its successor `DIGEST`) goes to the authority only, never
  fanned out; that alone removes most of today's O(N²) hub traffic.
- Bandwidth at 12 seats: a row is 9 bytes on the wire (`RNetRbWireFrame`;
  docs/rollback.md still says 7, which is stale). 11 remote rows × 60 ticks ≈
  6 KB/s per client before redundancy; the authority's upload is ~11 times that,
  ~0.5-2 Mbit/s with redundancy. Sending only changed rows (inputs change a few
  times a second) cuts it several-fold. Worth doing before public rooms, not
  before the first test.

## 8. Server-hosted rooms (headless authority)

Nothing in the authority's job needs a screen or a player: seal, forward, keep the
log, answer digests, send snapshots. A room can now have the server run it: the
creator picks **Match host: This server** (the default where the server offers
it) or **Me** in the create dialog.

### As built (2026-12-04)

- **Who is where.** Wire slot 0 is a headless game process on the server that
  plays no player (`GENESIS_NET_SLOT_PORTS=255,0,1,…`: the runner skips ports
  >= `GENESIS_SIM_MAX_PLAYERS`). Lobby seat k is wire slot k + 1 and plays
  logical player k, so `NHL94_SEATS`/`NHL94_BUILDS` stay indexed by lobby seat.
  `GENESIS_NETPLAY_MAX_SLOTS` is 13 (12 humans + the authority).
  `web/launch_env.js` builds this environment for the page and the server alike.
- **Lobby (recomp-net-server).** `match_caps.host = "server"|"player"`;
  `welcome.server_host` says whether hosting is available (`NHL94_HOST_LAUNCHER`
  and `NHL94_HOST_ROM` set and present). On start it mints the slot-0 ticket and
  spawns `$NHL94_HOST_NODE --no-warnings $NHL94_HOST_LAUNCHER` (env: PATH and
  HOME only) with the launch on stdin, logging to
  `$NHL94_HOST_LOG_DIR/room-<lobby>-<session>.log`. `launch.server_host` tells
  the seats to shift. How many matches may run is a CPU and memory budget
  (2026-12-08, replacing a fixed cap of 2): a cost model per room size and host
  type, checked at Start against the machine's measured load (recomp-net-server
  `docs/WS_LOBBY.md`, "Match capacity"). A Start that does not fit is refused with
  `server_host_busy` (the leader can host from their browser instead) or
  `game_limit`, and the room stays open. Waiting rooms cost nothing.
- **Input forwarding (wire v9, 2026-12-08).** Every seat of a server-hosted room
  sets `GENESIS_NET_INPUT_FWD=1`. The relay sends a guest's `INPUT` to the
  authority only, and the authority forwards the rows (`INPUT_FWD`) as they
  arrive. Measured with 4 rooms of 12 seats: relay messages -47%, bytes -64%,
  remote rows about 2 ms later, 0 desyncs.
- **Nothing drawn (2026-12-08).** Nobody sees the authority's picture, so the
  launcher runs it with `NHL94_VIEW=off` (no per-player camera view, which
  replays ticks on a copy of the state) and `GENESIS_NO_DRAW=1` (live ticks run
  without drawing). On the one-core VPS a 6v6 authority went from 36-47% to
  11-16% of the core, with the same boot digest and 0 desyncs.
- **Rosters.** A room on a roster pack set loads the same pack as every seat
  (docs/ROSTER_SETS.md); the launcher finds it beside itself or in
  `/opt/nhl94-rosters` and stops if it is missing.
- **Lifecycle.** The process dies with the room (killed and reaped) and is
  replaced on a re-start. The creator leaving a server-hosted room hands it to the
  next seated player instead of closing it, so the match goes on (the creator's
  seat turns CPU); the room closes with its last seated player.
- **Launcher.** `web/server/nhl94host.mjs` checks the operator's cartridge image
  (size and CRC; it is read locally and never served), builds the environment and
  runs `nhl94srv.js` (gen_ninja.py `server` variant: Node, NODERAWFS, the 'node'
  pacer holding 60 Hz on the wall clock) in its own process, since the lobby
  stops rooms with SIGKILL. A match stops after `NHL94_HOST_MAX_HOURS` (4).
- **Measured (Apple M-series, local loopback).** 1v1: about 10% of one core for
  the host process; client and server agree on the boot digest, 0 holds.
  12 humans + host as 13 processes on one 8-core Mac: correct (13 slots, digest
  agreed, no desync), but the overloaded clients' inputs arrive 8-10 ticks late
  and H climbs to 6 — a limit of the test machine, not of the design (4 humans on
  the same machine: slack 2-3, 0 holds, H stays 3).
- **Not yet.** Spectators in a server-hosted room (the gallery's wire slot does
  not add the +1); a "match ended" message instead of "the host left" when the
  server stops; solo start (one human against the CPU) is now possible in
  principle but the lobby still requires two players.

## 9. Phases

1. **Baseline.** Commit the seats-image fix; size `RNET_RB_CTRL_QUEUE` by seat
   count. Rerun the matrix (section 10) on the episode stack so the comparison is
   against a stack that at least starts at 12 seats.
2. **Toy driver.** `rnet_auth_driver` with the toy engine in the style of
   `tests/rb_driver_test.c` (forked processes, `rnet_netsim`): sealing,
   substitution, local rollback, time sync, digest + resync. Grade timelines per
   process against the authority's.
3. **NHL94.** Runner bridge, `GENESIS_NET_MODE=auth`, the rb12 harness reads the
   new counters. Acceptance matrix.
4. **Drop-in / late join** on the new driver (occupancy events unchanged; catch-up
   from the sealed log). Lobby launches 3+ seat rooms in auth mode.
5. **Polish.** Changed-rows-only encoding, presentation smoothing of remote skaters
   after a correction (draw-side only, the sim is untouched), an in-game netplay
   HUD (own slack, substitutions, rollback depth).

Effort is not estimated here: phase 2 decides it. It is the first point where the
time-sync behaviour can be measured.

### Status (2026-12-04)

| Phase | State |
|---|---|
| 1 Baseline | done |
| 2 Toy driver | done (`rb_driver_test` auth cases) |
| 3 NHL94 | done; in use on the web build. Added since: audio-safe clock (3a), room slowdown removed, slow-device LOD, adaptive H, per-seat input delay, desync repair (5), input forwarding in server-hosted rooms (§8). Wire v9 |
| 4 Drop-in / late join | the browser lobby launches auth rooms; the native lobby (desktop app) still launches the episode stack |
| 5 Polish | open: changed-rows-only encoding, remote-skater smoothing, netplay HUD |

## 10. Acceptance (rb12 harness)

Profiles: `lan`, `region` (8-30 ms, jitter 4), `mixed` (8-70 ms, jitter 10, 1 %
loss), `far` (10-120 ms, jitter 15, 2 % loss), plus a new **`one-bad`**: everyone on
`region` except one seat at 200 ms / 5 % loss. Inputs `calm` and `busy`. At least
90 s on ice per run, two runs per cell.

| criterion | lan | region | mixed | far | one-bad |
|---|---|---|---|---|---|
| authority speed | 100 % | 100 % | 100 % | 100 % | 100 % |
| every other seat's speed | 100 % | >= 99 % | >= 98 % | report | >= 98 % (all but the bad seat) |
| substitutions | 0 | ~0 | only seats whose own slack failed | report | only the bad seat |
| desyncs | 0 | 0 | 0 (resyncs counted, expected 0) | report | 0 |
| own-skater input delay | <= d | <= d | <= d | <= d | <= d |
| rollback depth p95 / corrections per min | report | report | report | report | report |
| audio conceal events / underruns during play (every seat) | 0 | 0 | 0 | report | 0 (all but the bad seat) |
| tick rate vs wall clock (every seat but the bad one) | 100 % ± 0.4 % | same | same | report | same |

Also: 2 seats must be no worse than the episode stack on every profile (latency,
corrections, speed), and the visible worst-seat run (`RB12_WINDOW=1`, the default)
must look like normal speed on `mixed`.

The harness needs new counters from the driver: substitutions per seat, rollback
depth histogram, arrival slack per seat, resyncs. It already reports speed, RTT and
corrections.

## 11. Risks and open questions

- **Dropped presses.** A client that misses the seal loses that tick's input. Time
  sync must hold the slack; the harness counts substitutions per seat to show it.
- **Host advantage.** The authority's own input is never late. `H` is small, and a
  headless authority removes the advantage entirely (section 8).
- **Deep rollbacks at high ping.** A 120 ms seat's inputs reach others late, so
  everyone corrects its skater more often and deeper. That is physics; the gain is
  that it no longer *stalls* the room. Draw-side smoothing (phase 5) is the answer
  for what it looks like.
- **Replay cost.** A rollback replays up to `P` ticks within one frame. The toy and
  NHL94 numbers today (replay p99 ~0.5-1 ms per tick here) leave room, but WASM
  (the browser idea) is slower; measure there before promising browser 12-seat.
- **Pause, menus, intermissions.** Every pad press there goes through the same
  sealing. The rules in section 4 must not eat a menu START. Menus may need "never
  substitute buttons, wait instead" (stall-at-the-authority is acceptable outside
  play), to be decided in phase 3.
