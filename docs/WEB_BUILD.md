# Browser build

The NHL 94 runner compiled to WebAssembly with Emscripten and played in a browser:
online through the lobby page (`web/index.html`, `web/app.js`; authority-sealed
netplay over the server's WebSocket relay) or offline against the CPU
(`web/offline.html`), deployed by `web/deploy/deploy_web.sh`. The roadmap is
in [WEB_ROADMAP.md](WEB_ROADMAP.md). How the game fiber runs on WASM is in
[segagenesisrecomp/docs/WASM_FIBER_SPIKE.md](../segagenesisrecomp/docs/WASM_FIBER_SPIKE.md).

The browser code lives on the normal branches (engine `nhl94-rollback`,
recomp-net `auth-netcode`, this repo `feat/netplay`), so an upstream sync rebases
it with everything else. Every native-runner change it makes is
`__EMSCRIPTEN__`-only. After a sync, rebuild and rerun the determinism gate below
before deploying.

The sections "What the player does" to "Measurements" describe the W1 offline
page as first built (2026-12-03); the online lobby page replaced its ROM picker
and seat choice, and the controls, persistence and runtime are the same.

## What the player does

1. Open the page and pick their own `NHL94.bin`. The page checks the size
   (1 MiB) and the CRC32 (`9438F5DD`), then stores the file in this browser's
   IndexedDB. The file is never uploaded, and later visits reuse the stored copy.
2. Choose Mode (Position lock or Classic), Format (6v6 or 4v4) and their own seat.
   These are saved in `localStorage` and written into `nhl94-control.ini` at
   launch.
3. Press **Play**. That click is the user gesture that lets WebAudio start.

Controls are the desktop defaults:

| Action | Key |
|---|---|
| D-pad | arrow keys |
| A / B / C | Z / X / C |
| Start | Enter |
| X / Y / Z | A / S / D |
| Mode | Backspace |

Up to four people can share one computer, in Practice and in rooms
(docs/LOCAL_PLAYERS_4_PLAN.md). Each has a card under Controls with their own
keyboard or gamepad, layout and buttons, written to `[input.p1]` to `[input.p4]`.
At most two use the keyboard; the second set of keys is by default I/K/J/L, N/M/Comma
and Right Shift for Start.

A standard-mapping gamepad (the browser Gamepad API through SDL) works after its
first button press. Settings, SRAM and states are kept in IDBFS under
`/persist`, and the page syncs them to IndexedDB every 10 s and when the tab is
hidden.

## Build

You need a native build first, because it runs the recompiler (the generated
C) and lists what to compile. Then build the wasm from the same checkout. Keep
build output off the main disk (~/nhl94-online-build).

```bash
# 1. native helper build: netplay off, roster read from the ROM at run time
cmake -S <NHL94Recomp> -B native -G Ninja -DCMAKE_BUILD_TYPE=Release -DGEN_ENABLE_TRACE=OFF \
      -DGENESISRECOMP_NETPLAY=OFF -DNHL94_ROSTER_RUNTIME=ON -DNHL94_COPY_ROM_TO_BUILD=OFF
cmake --build native
python3 <engine>/tools/wasm_spike/extract_sources.py native   # -> native/wasm_sources.json

# 2. the page build (Emscripten 7.0.1: source emsdk_env.sh first)
mkdir play && cd play
NATIVE=$PWD/../native NETPLAY=1 python3 <engine>/tools/wasm_spike/gen_ninja.py <NHL94Recomp> play
ninja               # -> nhl94play.js, nhl94play.wasm
```

`extract_sources.py` lists every source the native build links (its own objects
and those of the static libraries built in the tree: rbengine and the shared
cores), each with its own include paths and defines; `gen_ninja.py` compiles each
with those plus the web build's defines (no worker threads, no trace, no
launcher). `NHL94_ROSTER_RUNTIME=ON` makes the native roster table carry only the
layout and CRC, so no build output carries the ROM's names and ratings.
`NETPLAY=1` adds recomp-net (no ICE) and the runner's netplay bridge.

`ninja` compiles the objects, then:

1. Links an analysis wasm (no Asyncify).
2. Derives the Asyncify list from it with `tools/wasm_spike/asyncify_list.py`.
3. Links `nhl94play.wasm` with `-sASYNCIFY_ONLY`.

To build the hand-written W0a list instead, for comparison, set
`ASYNCIFY_LIST=hand`. The table under Measurements shows its cost.

### Deploy

```bash
web/deploy/deploy_web.sh <play build dir>
```

It stages the lobby page, the offline page and the two game files, refuses
anything ROM-, save- or log-like, and publishes a new release under
`/opt/nhl94-web/releases` (the previous ones stay for a rollback).

### Server-hosted rooms

The lobby server can run a room's match authority itself
(docs/HOST_AUTHORITY_PLAN.md §8). Build the `server` variant beside `play`:

```bash
mkdir server && cd server
NATIVE=$PWD/../native NETPLAY=1 python3 <engine>/tools/wasm_spike/gen_ninja.py <NHL94Recomp> server
ninja               # -> nhl94srv.js, nhl94srv.wasm
```

Install `nhl94srv.js`, `nhl94srv.wasm`, `web/server/nhl94host.mjs` and
`web/launch_env.js` in one directory on the server (Node 22 or newer), put the
operator's own cartridge image in a root-only path outside any web root, and set
`NHL94_HOST_LAUNCHER`, `NHL94_HOST_ROM`, `NHL94_HOST_NODE` and
`NHL94_HOST_LOG_DIR` for recomp-net-server. Without them the create dialog does
not offer the choice and every room is player-hosted.

The launcher runs the authority with `NHL94_VIEW=off` and `GENESIS_NO_DRAW=1`:
nobody sees its picture, so it skips the per-player camera view and drawing
(about a third of the CPU). Server-hosted rooms set `GENESIS_NET_INPUT_FWD=1` on
every seat: the authority forwards each guest's input to the others (wire v9),
and the relay sends a guest's input to the authority only. Rooms on a roster
pack set (docs/ROSTER_SETS.md) need `rosters/<id>.n94r` beside the launcher or in
`/opt/nhl94-rosters`.

### Determinism gate

```bash
cd ..; mkdir node && cd node
NATIVE=$PWD/../native python3 <engine>/tools/wasm_spike/gen_ninja.py <NHL94Recomp> node && ninja
python3 <engine>/tools/wasm_spike/check_hash.py --native ../native/NHL94Recomp --wasm . \
    --rom <NHL94.bin> --input <long.input> --frames 12000 --probe 30:8
```

This runs the same scripted workload natively and under Node, and requires equal
`state_fnv1a64` values. It also requires a clean rollback probe on the wasm side.
Last run 2026-12-04 on the synced engine (upstream 7c6ce94): native = wasm =
`CFA5CCB8A9C4D6E9`, 399 probe passes, 0 divergences, wasm 1.7 ms per frame.

## Serving

The site is static files: the pages (`index.html`, `offline.html`,
`test.html`), their `.js` and `.css` files from `web/`, and the built
`nhl94play.js` and `nhl94play.wasm` (`deploy_web.sh` stages exactly these).
Roster packs, if any, are served from `rosters/<id>.n94r` (docs/ROSTER_SETS.md).

- **Never put a ROM on the server.** The page has no code path that fetches one.
  The wasm contains no ROM bytes: none of 243 sampled 64-byte ROM windows occur
  in it. The roster table is parsed from the player's ROM at run time
  (`game/nhl94_roster_runtime.c`, table CRC `B097E261`, the same value as the
  native table, so the wire is unchanged).
- The wasm *is* the game's 68000 code recompiled to C. Whether that may be
  hosted publicly is a decision to make before deploying. It is the same
  question as for the desktop release binaries.
- Serve `.wasm` as `Content-Type: application/wasm`, which enables streaming
  compilation.
- Compress with brotli or gzip. The wasm is 9.4 MB raw, 1.04 MB with brotli -q 11,
  and 1.8 MB with gzip -9. The JS is 184 KB raw, 48 KB with gzip.
- **No COOP/COEP headers are needed.** The build uses no threads and no
  SharedArrayBuffer (`GENESIS_ENGINE_WORKERS=0`, `GENESIS_HD_JOBS=0`). Add them
  only when a threaded build arrives (roadmap S3).
- Cache: the file names are not content-hashed. Serve them with
  `Cache-Control: no-cache` (revalidate), or put each release under a
  versioned path.
- The pages have no inline script or style, so a strict Content-Security-Policy
  works: `default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'`,
  plus `connect-src` for the lobby's `wss://` address.
- For local testing, any static server works, for example
  `python3 -m http.server 8094 --bind 127.0.0.1` in `site/`.

Dev knobs (query string; the page honours them only when it is served from
localhost, `site.js` `DEV_HOST`):

- `?pacer=timer` paces from a MessageChannel clock instead of
  requestAnimationFrame. It keeps full speed in a hidden or background tab and
  burns a core.
- `?GENESIS_*=...`, `?NHL94_*=...` and `?SDL_*=...` are passed through as
  environment variables, for example `?GENESIS_RB_PROBE=30:8`.
- In the console, `Module.webHost.stats()` gives host-frame ms (p50/p99), and
  `Module.ccall('genesis_web_audio_report','string')` gives the audio bridge
  counters. `Module.ccall('rb_probe_summary')` prints the probe summary.

## How it runs

- **One host frame per due tick.** `main()`'s loop calls `host_frame_yield()`
  (`runner/web_host.js`) at its top. That is an async import: `main` unwinds to
  JS through Emscripten's Asyncify. A requestAnimationFrame pacer rewinds it
  once for each 59.92 Hz tick that is due, at most 4 per rAF. After a hidden tab
  or a stall, the pacer resyncs instead of fast-forwarding.
- **Nothing blocks.** `genesis_host_wait_until` and `genesis_host_park_until`
  return at once on the web. `SDL_HINT_EMSCRIPTEN_ASYNCIFY=0` keeps
  SDL_Delay and GL swaps from sleeping. `emscripten_sleep` is replaced by an
  abort, so it is not an async import. `fsync` is replaced by a background
  `FS.syncfs` request: Emscripten's `fd_sync` is an async import on IDBFS, and it
  tore the host coroutine on the first SRAM save.
- **Exactly two async imports.** `gfib_yield` (the game fiber, inside a frame)
  and `host_frame_yield` (the host loop). The fiber unwinds on its own buffer,
  with Emscripten's Asyncify state Normal, so the two never nest.
- **Asyncify list, derived.** A function is instrumented if it can be on a
  suspendable stack at a suspension. That means it is reachable from the
  stack's bottom (`gfib_entry` or `main`) and can reach that stack's yield.
  Indirect calls resolve to every table function of the same signature, so the
  list is sound by construction. It must be derived from a link at the same
  optimisation level, because wasm-opt inlines before the Asyncify pass.
- **Presentation.** SDL2's WebGL (GLES2) renderer draws to `#canvas`, and the
  per-seat view, camera and name tags are drawn as on desktop. The canvas fills
  the viewport, and `object-fit: contain` keeps the runner's letterboxed aspect.
- **Audio.** SDL's audio device (WebAudio ScriptProcessor, 48 kHz, 1024 frames)
  is fed by the same DRC bridge as on desktop. The AudioContext is resumed on
  the Play click and on any later key, pointer or gamepad event.

## Measurements

Chromium (the Claude desktop app's built-in browser) on an Apple M2. Taken
while another session ran CPU-heavy netcode measurements, so these are upper
bounds. Host frame = one `host_frame_yield` resume to the next: the simulation
tick, the per-seat view's 2 speculative ticks, presentation, input and audio.

In a 6v6 Position-lock match against the CPU, with presentation on (per-seat
view, WebGL), 27-31 s per run (about 1650 frames):

| Run | Host frame mean / p50 / p99 / max (ms) | Late ticks | Resim p50 / p99 (ms) |
|---|---|---|---|
| Probe off | 9.4 / 9.7 / 12.5 / 14.1 | 0 (59.9 fps) | n/a |
| `GENESIS_RB_PROBE=30:8` | 16.6 / 14.9 / 48.1 / 59.4 | 34 (54 fps) | 2.2 / 4.3 |

- The probe-on run had 135 probe passes and 0 divergences.
- Snapshot save, load and digest were each at most 0.2 ms.
- Snapshot size was 158-161 KB.
- Probe-on frames also carry the probe's own re-simulation, 8 ticks every 30.
  The probe is a test harness, not something players run.
- For comparison, the W0a headless numbers on a quiet machine: Chromium resim
  p50 0.90 / p99 1.30, and Node 1.45-1.56 ms per tick.
- The fiber's peak at suspension: shadow stack 3920 B, Asyncify 1304 B.

Audio over about 63 s:

- 0 underruns, 0 overflow drops, 0 conceals.
- Ring fill about 40-45 ms (target 50).
- Output latency is roughly 100 ms: ring ~45 + device buffer 21 + WebAudio
  base 5 + output 32.

Asyncify list, measured under Node with 3000 frames of `long.input`. Same hash
`A3A72C6D40458BB2` for both, runs interleaved, load about 20:

| List | Functions instrumented | wasm size | ms/tick |
|---|---|---|---|
| hand (W0a: IGNORE_INDIRECT + ADD patterns) | Binaryen's propagation of 13 patterns | 8.99 MB | 2.30, 2.42 |
| derived (`asyncify_list.py`, ASYNCIFY_ONLY) | 1611 of 2258 | 9.38 MB | 2.75, 2.62 |

The derived list costs at most about 10 % here, within this machine's noise.
That buys an instrumented set that cannot miss an indirect hop. The extra
functions are mostly cold SDL, GL and stdio code, pulled in because type-based
resolution cannot tell the host's `() -> void` and `(i32) -> void` callbacks
from the game's.

The determinism gate passed with this exact build configuration:

- `check_hash.py`, 12000 frames, probe 30:8.
- native = wasm = `5A17C48871759ACB`.
- 399 probe passes, 0 divergences.

## Known gaps

- The page was tested with a synthetic gamepad (the Gamepad API standard
  mapping), not a physical one.
- The audio device is SDL2's ScriptProcessorNode, which Chromium has deprecated.
  An AudioWorklet backend would lower latency and survive its removal.
- A key tap shorter than one frame (keydown and keyup between two ticks) is
  lost. The runner samples key state per frame, as on desktop.
- There is no fullscreen button: use the browser's own fullscreen. No mobile
  touch controls.
