# Smooth play: a new picture every refresh, for every seat (plan)

Status: **research and plan** (2026-12-05). Nothing here is built yet.

**Goal:** every player sees a fresh, evenly paced picture at least 60 times a second
(and as smoothly as their display allows above that), with the lowest input latency the
netcode allows, in every room size up to 12 humans, on desktop and in the browser. The
game itself must play exactly as it does today: same physics, same speed, same
timing of passes, shots and checks.

Related: [HOST_AUTHORITY_PLAN.md](HOST_AUTHORITY_PLAN.md) (the netcode, section 3a the
clock), [WEB_ROADMAP.md](WEB_ROADMAP.md) (N6 polish: smoothing and the net HUD),
[VIEW_RESEARCH.md](VIEW_RESEARCH.md) (frame loop, lag frames, why views are speculative
ticks), and the disassembly's `docs/PERFORMANCE.md` (where the original's frame time goes).

## 1. What makes a frame look less than smooth today

Five separate causes. Only the first one comes from the game itself.

### 1.1 The original game hitches, and the recomp copies it faithfully

The engine runs the 68000 cycle-accurately: the game gets the real hardware's cycle
budget per frame (`runner/glue.c`, scanline scheduler, `check_cycle_budget`). On real
hardware NHL 94 overruns a frame in busy moments (tile DMA in VBlank, collision; see
`NHL94Genesis/docs/PERFORMANCE.md`). When `setvideo` has not finished by the VBlank, the
VBlank finds `dfok` clear and shows the previous picture again. When the whole logic
frame overruns, the next frame runs with `d7 = 2` (two vblanks of physics in one step).

**Measured (2026-12-05)**, native `authclock` build, `lock12.input` (12 seats, 6v6,
bots), 6000 ticks, views off, `--mem-write-log` on `Vcount`/`OldVcount`/`disflags`:

| live play (stoppages excluded) | count | share |
|---|---|---|
| VBlanks | 2972 | |
| VBlank with a new sprite list (`dfok` set) | 2933 | 98.7 % |
| VBlank that repeats the previous picture | 39 | **1.3 %** |
| ... of which single-frame hitches | 27 | one every ~2 s |
| logic frames with `d7 = 2` (a real lag frame) | 27 of 2933 | 0.9 % |

So in this build the game logic runs at a full 60 Hz, with a one-frame hitch about every
two seconds of busy 6v6 play (each one a real lag frame), plus a few 2-4 frame repeats at
transitions. No netcode or display work can remove those: the game never produced the
picture. (Stoppages, replays and intermissions run other loops and were left out; an
earlier count that included them read 3.7 %.)

Real hardware may hitch more than this: the disassembly's PERFORMANCE.md reads as if
busy play often falls to 30 fps, and VIEW_RESEARCH lists "how closely the recomp's DMA and
cycle timing matches hardware for lag frames" as unknown. That does not change the plan:
what players see is this build.

How to repeat: `--mem-write-log 0xFFB03E-0xFFB041,0xFFBF78-0xFFBF79` (`Vcount`,
`OldVcount`, `disflags`), `GENESIS_VIEWS=0`; a VBlank is fresh when `dfok` (bit 0 of the
byte at `$FFBF78`) was set since the previous one; `d7` is the step between successive
`OldVcount` writes from `DoGameFrame` (return address `$793C`).

### 1.2 Per-seat views cost two or three extra ticks per presented frame

Each player's own view (attack up, own camera, zoom) is made by speculative ticks
(`runner/multiview.h`, `view_ticks = 2` in `game/nhl94_spec.c`): snapshot, run 2 ticks
with the view's camera, render, restore, then run the real tick. The camera changes the
game's own timing (VIEW_RESEARCH section 5), so this cannot simply be a redraw. About
half the view frames need a third tick because the game's own frame was late (1.1):
the 12-seat run above with one view logged `view_frames=6000 late=2828`.

Cost: 1.4-1.8 ms per view natively; on the web the 6v6 host frame is 9.4 ms mean,
12.5 ms p99 on an M2 (WEB_BUILD.md). Slow machines cross the LOD threshold (14.5 ms)
and drop to presenting every 2nd or 3rd tick: 30 or 20 fps by design.

### 1.3 Ticks and display refreshes are not lined up

- Native: a pacer at 59.94 Hz, then a vsync-blocking `SDL_RenderPresent`. On a 60 Hz
  display that repeats one picture every ~17 s; on 144 Hz ticks land 2 or 3 refreshes
  apart (uneven, visible judder); a 120 Hz display slips a refresh every few seconds.
- Browser: `web_host.js` runs one tick per 1/59.92 s of rAF time. On 60 Hz that is a
  repeat every ~12 s; on 120 Hz the tick lands on alternate rAFs with a slip every few
  seconds; on 144 Hz it judders.
- The engine has an independent high-refresh path (`presentation_rate` plus
  `GameVideo.interpolate`, upstream 7acab99, used by Sonic 2's custom video), but NHL94
  has no `GameSpec.video`, and the path is switched off with multiview and online.

### 1.4 Corrections and catch-up arrive as bursts

- A rollback replays up to `P` ticks inline before the next present. The web run with the
  re-sim probe on shows what deep replays do: p99 48 ms, max 59 ms, 34 late ticks.
- A remote skater whose input was mispredicted jumps to the corrected spot in one frame.
- Catch-up after a stall runs ticks back to back with no presents (by design, 3a).

### 1.5 Latency stack

Own input: per-seat delay `d` (1-3 ticks by RTT), plus the game's own one-frame pipeline
(logic in frame N is shown at VBlank N+1), plus present (up to a refresh of vsync wait),
plus the display. The browser adds 1-2 frames of compositor latency. Sound is ~100 ms
behind in the browser (WEB_BUILD.md), which makes hits and shots feel late.

## 2. What other projects do

No NHL 94 project has done smoothing work. The leagues (NHL94 Online) play on RetroArch
with Genesis Plus GX over Discord, with "wired internet highly recommended"; before that
Gens + Kaillera. Mhopkinsinc/NHL94Recomp has nothing on pacing. The community does notice
game speed (a 2005 "hyper edition" ran PAL timing ~17 % fast on purpose), which is one
more reason to keep the speed exactly as it is.

The useful prior art is general, and two pieces are already in our engine:

| Project | Technique | Takeaway for us |
|---|---|---|
| segagenesisrecomp (upstream, our engine) | deadline-before-present pacer (b6dfcfed); independent high-refresh presentation with a per-game `GameVideo.interpolate` hook (7acab99, "one tick of visual latency, game and audio speed unchanged"); Sonic 2 "gameplay CPU headroom" (e27b35c) | B and F are mostly NHL94 adapters for seams that exist |
| Sonic 3 A.I.R. | frame interpolation of sprites and per-line scroll, experimental, many per-object fixes (no interpolation the first frame after a reset, fades) | sprite matching works on Genesis-style output but needs care at cuts |
| Zelda64Recomp / RT64 | matches draw calls between frames and interpolates transforms; "framerate has no effect on gameplay" | same idea in 3D: presentation-only, never touch the sim |
| RetroArch | run-ahead / preemptive frames, rollback netplay with input-latency frames, "sync to exact content framerate" + VRR, dynamic audio rate control (±0.5 %) | display lock with the audio absorbing the 59.92 vs 60 gap; VRR when present |
| GGPO | prediction + rollback, re-simulated frames not drawn, TIMESYNC slows a client that runs ahead | what our auth driver already does (3a rate steering) |
| Slippi (Melee) | 2-frame default delay + rollback | small fixed `d` plus rollback is the standard |
| Photon Quantum | the drawn entity is blended from the mispredicted spot to the corrected one over a few frames | lever E |
| Blur Busters / RetroArch | black-frame insertion / CRT beam simulation on 120/240 Hz | motion clarity without latency; optional extra |

Browser notes from the same pass: drive the fixed step from rAF timestamps with an
accumulator and a catch-up cap (what `web_host.js` does); Safari keeps pages at 60 fps on
ProMotion unless the user turns off "Prefer page rendering updates near 60fps", so 120 Hz
in Safari is mostly a non-case; DataChannels unordered with no retransmits avoid
head-of-line stalls (roadmap W2 already says so).

## 3. Levers, ranked

| # | Lever | Fixes | Changes the game? | Size |
|---|---|---|---|---|
| A | **Performance HUD** (on/off key, both builds) | makes every number below visible to players and tests | no | S |
| B | **CPU headroom in play** (`GameSpec.main_cpu_divisor`, the engine's opt-in from Sonic 2) | 1.1 hitches, half of 1.2's third ticks | timing only: no lag frames, game speed identical | S to build, M to validate |
| C | **Display-locked presentation** (built) | 1.3 | no (online rooms run 60.000 Hz, see below) | M |
| D | **Cheaper per-seat views** | 1.2, LOD drops on slow machines | no | M-L |
| E | **Draw-side correction smoothing** | 1.4 remote snaps | no (presentation only) | M |
| F | **High-refresh interpolation** for displays that are not a multiple of 60 | 1.3 at 144/165 Hz | no, adds about half a tick of latency, so opt-in | L |
| G | **Latency trims** (built) | 1.5 | no | S each |

### A. Performance HUD (built 2026-12-05)

<kbd>F3</kbd> shows or hides it, in the desktop game and in the browser. Desktop
remembers it in `settings.ini` (`[video] perf_hud`); the browser pages remember it in
`localStorage` (`nhl94.hud`, passed as `GENESIS_HUD`). `GENESIS_HUD=0/1` overrides
both. It is drawn by the host over the picture, top right, at 1 or 2 screen pixels per
font pixel; it is never part of the guest frame, a snapshot, a digest or the input
(state hashes are identical with it on and off). Code: `runner/perf_hud.c`, the
counters from `genesis_netplay_hud_stats()` (recomp-net `rnet_rb_driver_hud_stats`).
Numbers are per window of about half a second.

| Line | Meaning | Colour |
|---|---|---|
| `FPS 60 NEW 59 REP 1 MISS 0` | presents per second; new pictures per second; presents that showed the same picture again (the game's own hitch, or a pause); presents that came more than 1.5 ticks after the previous one (the host was late) | green; yellow when NEW is below the tick rate or a MISS happened; red below 90 % |
| `CPU 4.1 MAX 7.9 MS GAP 17 LOD 1` | host work per tick, mean and worst (before the pacing wait); the longest gap between presents; the slow-device level, or `SKIP n` ticks not presented while catching up | yellow above 60 % of a tick, red above 85 % |
| `TICK 59.94 HZ` | guest ticks per second | yellow below 99 % |
| `PING 42 JIT 3 D 1 SLACK 2` (guest) / `HOST PING 42 JIT 3 H 3 D 1` (player host) | round trip to the match host (a host shows its median guest); input delay; how many ticks before the seal this seat's inputs arrive; the seal horizon | ping yellow > 100 ms, red > 180 ms; slack yellow at 0, red below 0 |
| `RB 3.1/S DEPTH 4.0 MAX 9 CPU 1.2MS` | rollbacks per second, mean and worst depth in ticks, replay time per second | yellow when a rollback was deeper than 8 |
| `LATE INPUTS 0 HOLD 0 BURST 0 FIX 0` (guest) / `SUBS 0 FIX 0` (host) | own inputs that arrived after the seal and were replaced; clock holds and catch-up bursts; desync repairs | red on any late input or repair |

### B. CPU headroom in play (built 2026-12-05: "Smooth play", on by default)

**As built.** One setting, "Smooth play", on by default everywhere: headroom 2 on the ice,
native timing in menus; off = the console's original timing.

- Browser rooms: the create dialog's **Timing** choice (Smooth play / Original timing),
  carried in the room caps as `nhl94.timing` ("original"; a room without it is smooth).
  `web/launch_env.js` sets `NHL94_CPU_HEADROOM` (2 or 1) for every seat and the server's
  authority alike. Page version `web-4`, so an older page cannot join a newer room.
- Browser offline: the **Timing** choice next to the mode and position.
- Desktop: launcher **Mods > Control mode > Smooth play** (On / Off), saved as `smooth = on|off`
  in `nhl94-control.ini`. Online the host's value is used (`nhl94.cpu=<n>` in the session
  image, written before the seat list so the list compacts around it).
- `NHL94_CPU_HEADROOM=1..8` overrides all of them. The check batteries and the upstream-sync
  gate pin it to 1: their baselines are original timing (like `NHL94_BUILDS=off`).

The engine already supports this: `GameSpec.main_cpu_divisor()` compresses only
main-program 68000 time; VBlank/HBlank handlers, DMA stalls, the Z80, raster and audio
keep their native clocks (`runner/main_cpu_clock.h`, upstream e27b35c "gameplay CPU
headroom", Sonic 2 returns 4 during levels). NHL94 would return e.g. 2-4 while the game
is on the ice and 1 in menus.

Measured need (1.1): one lag frame every ~2 s in busy 6v6 play. What it changes:
`DoGameFrame` still waits for the real VBlank and runs one physics
step per tick, so speed, physics constants and the clock are untouched. Frames that
overran on hardware now finish in time: no repeated pictures, no `d7 = 2` steps. Game
state does differ from the cycle-accurate run (H/V counter reads used as a random source
land at other beam positions; `d7 = 2` steps become two `d7 = 1` steps), so:

- It is deterministic: every seat runs the same divisor, so netplay is unaffected as
  long as the divisor is part of the session config image (all seats or none).
- It is a room / match option ("Smooth: on" by default, "Original timing" for purists),
  like the other mods, not a hidden change.
- The view speculative ticks get cheaper too: the "third tick" exists because the
  game's own frame was late.

**Experiment (2026-12-05).** `game/nhl94_spec.c` `nhl94_main_cpu_divisor`: returns
`NHL94_CPU_HEADROOM` (1-8, default 1) while the on-ice VBlank handler is installed
(`VBint` = `$015D9A`), 1 elsewhere. Online the value rides in the session image as
`nhl94.cpu=<n>` (only when n > 1) and a guest adopts the host's.

Same run as 1.1 (`lock12.input`, 12 bot seats, 6000 ticks, views off):

| headroom | live VBlanks repeated | single-frame hitches | `d7 = 2` lag frames | host ms/tick (views off) | ms/tick views on (mean / p50 / p99) | late views |
|---|---|---|---|---|---|---|
| 1 (native) | 39 (1.31 %) | 27 | 27 | 0.66 | 1.81 / 1.59 / 2.67 | 2828 |
| 2 | 8 (0.34 %) | **0** | **0** | 0.78 | 1.93 / 1.51 / 3.03 | 2321 |
| 4 | 6 (0.26 %) | **0** | **0** | 0.92 | 2.30 / 1.93 / 3.57 | 2324 |

- The every-two-seconds hitch is gone at 2. What remains are a few 2-4 frame repeats at
  transitions (faceoff setup and the like), which 4 does not remove either.
- Speed is unchanged by construction: every logic frame is now `d7 = 1`, one physics
  step per real VBlank, the same total as before.
- Cost: the game spins in its VBlank wait for longer, so host time grows (+15 % at 2,
  +40 % at 4 with views off; +7 % mean at 2 with views on, where fewer views are late).
- Determinism: repeated runs give the same state hash at each setting; `rb_probe`
  (37:8, 6000 ticks) passes 161/161 at 1, 2 and 4; a two-process rollback session at 2
  has identical timeline digests on both peers; a host at 2 with a guest at 1 is refused
  at tick 0 (`mod_set_mismatch`), never desyncs.
- Default (unset or 1) is bit-identical to the build before the change (same hash).

Recommendation: 2, now the default (see "As built" above). Still open: a visible run
judged by a player.

### C. Display-locked presentation (built 2026-12-06)

Present every tick exactly once per refresh (60 Hz) or exactly twice (120 Hz),
never a beat pattern:

- **Tick rate follows the display, inside the audio budget.** A display at 60.00 Hz vs
  the Genesis 59.92 Hz is 0.13 %: the DRC bridge follows ±0.5 % and the net steering
  already uses up to ±0.4 % of that. Option 1: the room's clock (the authority) runs
  at exactly 60.000 Hz in online rooms. That is 0.13 % faster than hardware: not
  noticeable in play or music pitch (about 2 cents), and almost every 60 Hz and 120 Hz
  display then matches within a few hundredths of a percent; a repeat every few
  minutes instead of every 12-17 s. Option 2: keep 59.92 and accept a repeat every
  ~12 s on 60 Hz displays. Recommendation: option 1 for online rooms, a setting
  offline.
- **Schedule the tick against vsync, not a free-running timer**: native uses the swap
  (or `SDL_GetDisplayMode`-derived period plus measured swap times) to place each tick
  just before a refresh; the browser runs at most one tick per rAF on 60 Hz and one per
  two rAFs on 120 Hz, with the rate steering doing the small corrections it already
  does.
- **VRR displays** (G-Sync / FreeSync / ProMotion): present as soon as the tick is
  ready, vsync off; the display follows.

As built, 2026-12-06:

- **Room clock 60.000 Hz.** `GENESIS_TICK_HZ` (50-70) sets the tick rate, native and
  web (`main.c` `tick_hz_from_env`, `web_host.js` `host_set_hz`). Every online room
  sets 60 for every seat and the server-hosted authority (`web/launch_env.js`); it is
  pacing only, not part of the session config image. The practice page has a
  "Clock" setting, 60 Hz by default, "Console (59.92 Hz)" the other choice. The DRC
  bridge's nominal input rate is scaled by tick rate / 59.9227 (`audio_set_tick_scale`),
  so its +-0.5 % stays for the steering and the sound card; the pitch rises about
  2 cents. The time sync's authority estimate already counted 60 ticks/s.
- **Browser display lock** (`web_host.js`). The refresh period is measured over
  spans of 120 refreshes (a single rAF interval jitters by ~10 % at 120 Hz). When the
  refresh is k x the tick rate within 0.6 % (k = 1 at 60 Hz, 2 at 120 Hz, up to 4;
  1 % to stay locked), every k-th rAF runs one tick. `lag`, the ideal clock's
  position minus the ticks run, may wander over [-0.25, 1.25] ticks; outside that a
  rAF runs one tick more or one fewer (a slip, counted). On the timer clocks (hidden
  tab, Node authority) and at 144 Hz it runs unlocked as before. In-between pictures
  (lever F) at k >= 2 get the phase rAF index / k, so a 120 Hz display shows exactly
  one picture between ticks. `Module.webHost.stats()` shows `refresh_hz`, `lock_k`,
  `locked_rafs`, `slips_behind`, `slips_ahead`, `lag`; `?lock=0` turns it off.
  Simulated with 1 ms rAF jitter for 120 s (unlocked -> locked):
  60 Hz ticks on 60 Hz, worst phase: 3600 stutter rAFs (0 or 2 ticks) -> 0;
  59.92 Hz ticks on 60 Hz: ~320 -> 9 single repeats (one every 12.8 s);
  60 Hz on a 59.95 Hz display: ~290 -> 5; 60 on 120: 0 slips; 59.92 on 120: 18 half-tick slips.
- **Time sync with a locked clock.** Locked, the tick count moves in whole steps
  within that 1.5-tick window while the sync's proportional steering moves the clock
  (t0) smoothly. The browser now reports its clock against the tick being admitted
  (`host_clock_skew_q8`, recomp-net `rnet_rb_driver_set_clock_skew_q8`), and the sync
  filters the clock's position instead of the stepped count. Simulated, 600 s,
  authority at 60.000 Hz, display at 60.02 / 59.97 Hz: the slips are the same either
  way (11 / 21, set by the rate difference), and the mean steering nudge drops from
  about 440 to 150 ppm. Native seats do not report a skew (0, as before). 4 native
  seats, auth, links of 64-115 ms RTT, 60 Hz clock: 0 desyncs, 0 substitutions,
  nudges within +-0.33 %.
- **Native.** With vsync on and a display mode refresh within 0.5 % of k x the tick
  rate, the pacer runs at refresh / k (`[pacer] display lock` in the log; checked every
  128 ticks; not online, where peers' rates would differ; `GENESIS_DISPLAY_LOCK=0`
  off). The deadlines then keep one place against the vblanks instead of crossing
  one every 12-17 s. SDL2 reports whole-Hz refresh rates, so a 59.94 Hz mode may not
  lock. This is a rate match, not vblank-timestamp scheduling: the phase drifts with
  the two crystals (a crossing every few minutes).
- **VRR:** nothing to build. Native with vsync off presents at the pacer's deadlines
  and the display follows; a ProMotion browser gives 120 Hz rAFs (k = 2).

### D. Cheaper per-seat views

The biggest CPU cost per frame, and the reason slow machines fall to 30 fps. Options,
in order of size: (1) B removes most third ticks; (2) skip the view ticks when the
view's camera input equals the canonical one (same camera, same timing, the real tick
can be shown); (3) investigate rendering the view in one speculative tick by applying
the view's camera before `setvideo` instead of at `jmp setvideo`; (4) on the web, run
the game in a Worker with OffscreenCanvas so DOM / GC work on the page never delays a
tick. Measure each with the HUD; 6v6 web host frame p99 under ~10 ms is the target.

Browser findings 2026-12-05 (offline 6v6 position lock, Smooth play, M-series Mac,
`Module.ccall('genesis_web_phase_report','string')`): real tick 2.7-4.5 ms, own view
8-10 ms, present 0.2 ms; host frame mean ~13 ms, p99 ~16 ms. Zoom changes the view
cost by about 15 %. Original timing is about 20 % cheaper overall. Three web bugs
made this look far worse and are fixed in the runner:

- The native catch-up pacer ran under the browser's rAF clock, which never outruns
  it: after one hitch it skipped 4 presents in 5 for good (12 fps at a 60 Hz tick
  rate). On the web a present (and the view render) is now skipped only when another
  tick is already due in the same rAF (`host_tick_pending`).
- The LOD averaged picture and picture-less ticks into one number and stepped down
  under 8 ms: a level, once reached, never stepped down (30 or 20 fps for the rest
  of the session, plus the bug above: 4 fps). It now steps up only when more than
  25 % of ticks keep arriving late (their picture dropped because the next tick was
  due), steps down when the lower level's estimated cost stays under 15.5 ms (slow
  averages), and ignores the first 10 s while the browser compiles the game. A
  cost rule (15 ms per tick) still locked 13-16 ms seats at 30 fps that 60 Hz fits.
- The view of a tick whose picture would not be seen was still rendered.

As built, 2026-12-05: display rasters. A view of `view_ticks` = 2 ran
two full speculative ticks, the second only to draw the frame the first one's vblank
uploaded. Now the view's ticks run undrawn and the displaying sub-tick is a CPU-free
draw of the VDP (`machine_raster_frame`: the scanline loop without the 68K, Z80 or
interrupts). It runs as a full tick instead, and the view then continues exactly as
before, when that tick's own work reaches the picture:

- the game wrote the VDP outside its vblank in these ticks or in the last
  authoritative one (`gvdp_picture_writes`: data, DMA, register changes other than
  the per-line ones);
- the vblank handler is still running when the undrawn ticks end (its stalled DMA
  lands in the next tick's lines; the faceoff sprites);
- the title asks (`GameSpec.view_display_needs_tick`; NHL94: the view hook has not
  fired yet, i.e. menus and lag frames, or a held picture is fading with vb2).

Native lock12 6v6, 3000 ticks, one view: 2998 of 3000 view pictures identical to the
old path; the two left are one-off text changes the game draws mid-picture ("Period
Over" erased, a faceoff box border), shown one tick later. State hash unchanged;
`rb_probe` passes with a view on. View cost mean 2.4-2.6 -> 1.7 ms/tick, p99
3.8-4.6 -> 2.9 ms (menus run full ticks; in play about 3 in 4 views are rasters).
Browser, offline 6v6 in play: view 9.0-9.3 -> 6.0 ms/tick, whole tick 11.5 -> 8.8 ms.
`GENESIS_VIEW_RASTER=0` restores the old path.

### E. Draw-side correction smoothing

When a rollback moves a skater by more than a pixel or two from where it was drawn,
draw it at the old spot and close the gap over 4-6 frames (only on screen; the sim
has the corrected position at once). Needs a per-object map from game objects to the
sprites in the sprite table (`setsortcords` builds `Satt` in `OOlist` order, positions
via `find3d`), which F needs too. Not for the puck: a puck that visibly "slides" to
the right place reads worse than a puck that jumps. Not for the player's own skater:
own input is never mispredicted.

As built, 2026-12-05 (`game/nhl94_view.c`, CORRECTION). No sprite map was needed: the
offset is written into the view's discarded clone at the `jmp setvideo` hook, after
the frame's logic, as a change of the object's Xpos/Ypos. `setvideo` then draws
the sprite there, and the pad star and name tag follow it; the simulation never
sees it.
- **Measuring a correction exactly:** the authoritative ticks record every object's
  position after each tick, live and replayed alike, so a replay overwrites what it
  corrected. Each view remembers the true positions of the frame it drew last (tick
  D). The correction is drawn(D) - timeline(D). It is exactly zero for every object
  a rollback did not move: offline, 1,346 measured rounds read zero.
- **Gate:** the engine's `genesis_netplay_corrections()` (the replay count).
- **Closing the gap:** offset = offset * 0.6 per tick, at most 2 px per tick
  (`NHL94_VIEW_CORRECT_DECAY`, `_STEP`). Uncapped, a 15 px correction closing at 6 px
  per tick was a jerk of its own.
- **Not smoothed:** the view's own player; jumps over 64 px (`_MAX`). The puck keeps
  the offset of a skater it moves with (carried) and otherwise jumps.
- **Knobs:** `NHL94_VIEW_CORRECT=0` turns it off. `_TRACE=1|2` prints a summary or
  every correction. `_TEST=<tick>:<obj>:<dx>:<dy>` injects a made-up correction
  offline to check the drawing.

Measured with `tools/net/rb12_measure.sh` (4 seats, bot inputs, 4000 ticks; `RB12_LAT`
added for custom links). A "jerk" is a skater's on-screen motion changing by over
3 px from one tick to the next; normal play has about 2 per 28,000 skater-ticks.
- **Rollback mode, automatic delay:** no rollbacks at all.
- **Rollback mode, delay pinned at 0:** rollbacks one tick deep, corrections of 1-3 px.
- **Host-authoritative mode (the live site), one-way links 100/120/150 ms with
  jitter:** about 330 replays per client, mean correction 1.6-3.3 px, largest 18.6 px.
  Jerks on the three remote-linked seats went from 30/35/66 to 2/4/6.
- **Pictures and state:** state hash unchanged; offline pictures identical with it on
  and off.

### F. High-refresh interpolation

For displays that are not 60 or 120 Hz (144, 165, 240): draw in-between pictures by
moving sprites and the scroll between the last two ticks, through the engine's existing
`GameVideo.interpolate` seam. It shows the picture up to one tick late (16.7 ms, about 8 ms on
average; logic is 60 Hz, see 1.1), so it is a setting, off by default. Uses the same object-to-sprite map as E.
The engine path must first be allowed with multiview and online
(`main.c`, `high_refresh`).

As built, 2026-12-05 (engine `runner/multiview.c`, `genesis_machine.c`; game
`game/nhl94_view.c`, `nhl94_tags.c`). It does not use `GameVideo.interpolate`: that
seam re-runs guest code, and with per-seat views it would have to run once per view.
Instead no guest code runs for an in-between picture.
- **Saving a picture:** a hook at the last active line of each view's picture saves
  the VDP state (VRAM, CRAM, VSRAM, registers) and the presentation state. The live VDP
  is untouched.
- **Drawing an in-between picture:** a scratch copy of the saved VDP gets its sprite
  table and scroll edited by the game hook (`view_interp_edit`), is re-rastered with
  `machine_raster_frame`, and the live VDP is put back exactly.
- **Object-to-sprite map (NHL94):** a sprite belongs to the object whose tile range
  (VRCHAR) holds its tile: the 16 sorted objects plus the 7 pad stars, which follow
  their skater. Faceoff close-up sprites stay put on screen; every other sprite moves
  with the camera. Name tags follow their object's shift.
- **Modes (setting, off by default):** `interp` draws between the previous and the
  latest picture (t = phase - 1, one tick late). `predict` carries the last motion
  forward (t = phase, no added delay); a skater can then be drawn up to 8 px ahead of
  where it turns out to be.
- **Limits:** a move over 24 px in one tick is a jump (not blended); prediction moves
  anything at most 8 px; the camera shift is clamped to 8 px, the margin of rink rows
  the picture already holds.
- **Pictures written while drawn:** some views (away and turned views often) write
  the VDP during their own picture. These are kept, then checked once per round: the
  unshifted re-raster is compared with the real picture. A mismatch means the
  in-between pictures of that round are not used. Away-view demo: 98 checked, 2
  mismatched.
- **Only on fast displays:** on a 60 Hz display interp only added a tick of delay.
  Native: off when the display is below 75 Hz. Web: off unless the measured rAF
  interval is under 1000/75 ms.
- **Settings:** native `GENESIS_VIEW_INTERP=off|interp|predict`; web: the "Motion"
  select on the practice page (`localStorage` `nhl94.motion`), which online games read
  too. `NHL94_VIEW_INTERP_TRACE=1` prints the game hook's summary.
- **Rollback state bug found and fixed:** the re-raster moved the sound and Z80 line
  counters (`g_snd_line` is part of the rollback snapshot); online seats desynced 50
  times. `machine_raster_frame` now restores them: 0 desyncs.

Measured:
- **Accuracy:** an in-between picture at t = -1 matches the real previous picture at
  99.0-100% of pixels; the rest are animation poses (a pose changes only on a tick).
- **State:** hash unchanged in interp and predict (demo home and away, lock12);
  `rb_probe` aimpass1 (209 passes) and lock12 (133) PASS with 0 divergences.
- **Online, 4 seats, host-authoritative, links 5/60/25/90 ms + 20 ms jitter:**
  0 desyncs; each seat drew 818-852 in-between pictures.
- **Cost:** about 0.5 ms per in-between picture native, 1.2 ms for views with the
  check. Web at a simulated 144 Hz: 842 picture-only frames at 1.0 ms each, tick
  frames 7.6 ms (5.8 ms off), 59.9 ticks per second. Web at a real 60 Hz: no
  picture-only frames.
- **Not yet seen on a real fast display:** this Mac's screen is 60 Hz, so native
  could only show one picture per tick. A 120/144 Hz screen is needed to judge the
  look.

### Found while testing F: browser games slowed down over hours (fixed 2026-12-06)

A browser practice game left running for 10 hours had fallen to 8 pictures per
second: 30 ms per tick instead of 5.6 ms in a fresh tab on the same machine.
Memory had not grown.
- **Cause:** the game restarts its period loop with `movea.w #$FFFE,sp` and a jump
  to StartPer from deep inside updateplayers (`jsr (a0)` at $00AE98 reaches $017278,
  which jumps to StartPer). On the 68000 that simply discards the stack. The
  recompiled code never returns through the native frames of that chain, so every
  period start left about 300 bytes of dead frames on the game fiber stack. Natively
  that only costs memory. In the browser every fiber yield (262 per tick) unwinds and
  rewinds the whole stack through Asyncify, so every tick got slower with each
  period. After 10 hours the saved stack was 16.5 KB against 0.6 KB.
- **Fix:** engine `genesis_guest_stack_reset(pc)` (glue.c). The scheduler resets the
  game fiber in place and resumes it at `pc` with an empty native stack, in the same
  scheduler slice; guest state, cycles and scheduling are unchanged. NHL94 calls it
  from game hooks at the instruction after each of the game's three stack resets
  ($0076C0, $00787E, $017306), declared as function entries in game.toml.
- **Checked:** native state hash unchanged over 100,000 frames (`06F376ACFFE939AB`);
  the deepest stack stops at its normal peak instead of growing; rb_probe aimpass1,
  lock12 and a 27,000-frame run across a period change: 0 divergences; 4-seat online
  host-authoritative run: 0 desyncs. `GENESIS_STACK_RESET_TRACE=1` prints each reset.
- **Compatibility:** the rollback digest hashes the native call chain, so builds
  with and without the fix must not play each other online (deploy page and host
  together).

### G. Latency trims (built 2026-12-06)

- Sample the local pad as late as possible: right before the tick runs, not at the
  start of the host frame.
- Per-seat delay `d`: allow 0 for low-ping seats now that corrections are local and
  cheap (measure rollback rate with the HUD first).
- Browser audio: shrink the ring from ~100 ms towards 40-60 ms where the device allows.
- Runahead is already in effect for the own view (the view ticks run ahead), so no
  separate runahead.

As built, 2026-12-06:

- **Input right before the tick.** The browser already did this: DOM events reach SDL
  before the rAF callback, and the tick runs at the start of it. Native read input at
  the loop top too, but waited for the tick's deadline between drawing and presenting.
  Now it presents first and waits after (`present_first` in `main.c`;
  `GENESIS_PRESENT_FIRST=0` restores the old order). The ticks start at the same
  times, so input is still read right before each one; the picture reaches the
  display up to a period sooner (about 13 ms with a 3 ms tick).
- **`d` = 0 for low-ping seats** (recomp-net `au_pick_delay`): measured RTT <= 45 ms
  -> 0, <= 60 -> 1, <= 140 -> 2, else 3. The measured RTT includes about two ticks of
  message handling (33-36 ms on loopback), so 45 ms is a network round trip of about
  10 ms: a LAN or a nearby server. Cost, 4 busy seats on loopback, D pinned 1 vs 0:
  re-simulated ticks 2.5 -> 10.5 per second and corrections of other skaters about
  150 -> 270 a minute per seat; with auto D on loopback all seats picked 0, no
  desync, no substitution, rollback depth <= 4. The saving is one tick (16.7 ms) of
  own-input latency. `GENESIS_NET_DELAY` still pins D.
  2026-12-08: a row now leaves as soon as it is sampled (it used to wait a frame
  for the next pump), so loopback measures 16-18 ms instead of 33-36 and the
  cutoffs moved down with it to 29 / 44 / 124 ms, keeping every link's D as
  before.
- **Browser audio ring 50 -> 40 ms** (`audio.c`, `cfg.target_ms` on Emscripten). The
  device buffer stays 1024 samples (21 ms): WebAudio's callback runs on the main
  thread with the game, and a smaller one would underrun whenever a tick runs long.
  `GENESIS_AUDIO_TARGET_MS` (20-150) sets the target on either build. Not yet
  measured on a real visible page (the test page here was a background page).

## 4. Order

1. **A** HUD (native and web), using existing counters. Record a baseline table:
   1v1, 4v4, 6v6 with 12 humans, `region` and `mixed`, native and web.
2. **B** experiment, then the room option. Re-measure.
3. **C** display lock (60 and 120 Hz first), browser and native.
4. **D** view cost, guided by the HUD on a slow machine.
5. **E**, then **F** (both on the object-to-sprite map).
6. **G** items as the HUD shows where the time goes.

## 5. Acceptance

12 humans, 6v6 Position lock, `mixed` link, every seat, native and Chrome/Firefox/Safari:

| criterion | target |
|---|---|
| new pictures per second on a 60 Hz display | 60, with game repeats (REP) 0 in "Smooth" rooms |
| refreshes without a new picture (MISS) | < 1 per minute |
| host frame p99 | < 12 ms native, < 14 ms web (no LOD on a 2020-era laptop) |
| 120 Hz display | every tick shown for exactly 2 refreshes |
| own-skater latency | `d` + 1 tick + 1 refresh; no added frames |
| remote corrections | no visible snaps of more than 2 px in normal play |
| feel | the same game speed, physics and clock as today (state-hash checks for "Original timing") |

## 6. Sources

- Engine: mstan/segagenesisrecomp commits b6dfcfed (frame pacer), 7acab99d (high-refresh
  presentation), 28ff19a4 / f680e97a / 6148fa1d (follow-ups), e27b35c (CPU headroom);
  `runner/game_video.h`, `runner/main_cpu_clock.h`, `docs/ENGINE_HOST_PRESENTATION.md`.
- Disassembly: abdulahmad/NHL94Genesis `docs/PERFORMANCE.md`.
- Leagues: nhl94online.com getting-started page; forum.nhl94.com topics 17798 and 221.
- Sonic 3 A.I.R.: github.com/Eukaryot/sonic3air (frame interpolation sync mode).
- RT64 / Zelda64Recomp: github.com/rt64/rt64, github.com/Zelda64Recomp/Zelda64Recomp.
- RetroArch: docs.libretro.com guides on run-ahead, netplay and dynamic rate control;
  libretro.com "sync to exact content frame rate".
- GGPO: github.com/pond3r/ggpo (doc/README.md, ggponet.h). Slippi: project-slippi/Ishiiruka
  ConfigManager.cpp (`SlippiOnlineDelay` default 2).
- Photon Quantum: "Mispredictions and entity views".
- Gaffer On Games, "Fix your timestep"; WebKit bug 272226 (Safari 60 fps preference);
  web.dev articles on WebRTC data channels and audio output latency.
