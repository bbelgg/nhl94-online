# W0a spike: the game fiber and rollback snapshots on WASM

Status: **done** (2026-12-03). Roadmap step W0a, plus the cheap parts of W0b (speed)
and W0c (size); gate G3 in the game repo's `docs/WEB_ROADMAP.md`.
Branch `spike/wasm-fiber` of the engine (`segagenesisrecomp`), based on `nhl94-rollback` 3b7b9d0.

**Answer: yes.** The game fiber runs on WASM under Asyncify, and a rollback snapshot
saves and restores the suspended fiber. Proven on the real game: 448 probe passes
(save, run 8 ticks, restore, replay, compare every tick) with 0 divergences, and the final
state hash is bit-identical to the native build after 3000 and 12000 frames. Emscripten's
stock fibers work but are about 10× too slow. JSPI cannot snapshot at all. What
works is a small **asymmetric Asyncify coroutine** (this branch) plus a **tuned
instrumentation list**. With both, WASM runs at about 2.6-2.8× native.

## 1. What holds a suspended fiber on WASM

WASM has no addressable native stack. A suspended Asyncify fiber is entirely in linear
memory, in three pieces:

1. **C shadow stack** `[sp, stack_top)`: address-taken locals, by-value aggregates, the
   recompiler's tail-frame list (`recomp_tail_frame_*`, absolute pointers into this
   stack). The engine owns the buffer and it never moves, so those pointers stay valid
   when the bytes are copied back into the same fiber. This is the same rule as native.
2. **Asyncify data buffer** `[start, cur)`: every wasm local of every frame on the
   fiber's chain, plus the call index each frame resumes at. It is written by the unwind
   at the yield.
3. **The small header**: the saved shadow-stack pointer and the Asyncify cursor/end.
   With Emscripten fibers, `rewind_id` is also stored there (an interned id of the bottom
   export, stable for the life of the instance).

Copying 1+2+3 back is enough. The toy (`tools/wasm_spike/toy/toy_asyncify.c`) tests
recursion 40-99 deep with live i32/f64 locals, an address-taken array and a
tail-frame-style linked list. It snapshots at 5 points, restores each 3 times, and
replays 200 frames each time: **identical** every time. Two negative controls:

| Restored | Result |
|---|---|
| shadow stack + Asyncify buffer + header | identical, 15/15 |
| shadow stack + header, no Asyncify buffer | control flow lost: the rewind follows stale call indices, the scheduler is never resumed, the process exits silently |
| Asyncify buffer + header, no shadow stack | diverges at the first replayed frame |

On the real game, the probe's negative control (`GENESIS_RB_NEGCTL_SKIP=exec`, the
fiber section not restored) crashes the replay (`function signature mismatch`).

**JSPI fails by construction** (`toy/toy_jspi.c`, Node 26 / Chromium 156 both have JSPI).
The suspended wasm frames live in the engine's own one-shot stack segment, not in
linear memory. Copying everything that is addressable (globals and shadow stack) still
diverges at the first replayed frame, and a JSPI continuation cannot be resumed twice. JSPI could run
the fiber but can never restore one. Emscripten 7.0.1 also has no JSPI fiber API
(`emscripten_fiber_swap` is Asyncify-only).

## 2. Three ways to run the game fiber, measured

Apple M2, Emscripten 7.0.1 (latest emsdk), Node 26.13 (V8). Headless (`GENESIS_WASM_HEADLESS=1`:
no window, no renderer, no audio device). The rb_probe gameplay workload: `tools/rb_probe.sh`'s
`gameplay` scenario, 3000 frames, `GENESIS_RB_PROBE=60:8`. "resim" is one replayed tick
(no presentation).

| Build | ms/frame | resim p50 | resim p99 | probe | final state hash |
|---|---|---|---|---|---|
| native (clang -O3, thin LTO) | 1.03 | 0.58 | 1.11 | 49/49 | `1636FE2E7EAF0C4B` |
| A. Emscripten fibers (`-DFIBER_WASM_EMFIBER`) | 9.2-10.1 | 4.8-5.4 | 25-26 | 49/49 | same |
| B. asymmetric coroutine | 6.27 | 2.39 | 17.9 | 49/49 | same |
| C. B + `-msimd128` | 5.10 | 1.89 | 16.9 | 49/49 | same |
| **D. C + tuned Asyncify list** | **1.18** | **0.66** | **1.16** | 49/49 | same |

Why A is slow: the game fiber is resumed **262 times a tick** (once per scanline,
`machine_run_frame_ex` -> `glue_run_game_chunk`). An Emscripten fiber swap is
symmetric: it unwinds the *current* context all the way out to JS and rewinds the
other one from its bottom export. So every scanline unwinds and rewinds `main()`, the
frame loop and `genesis_sim_step` twice. Measured: 7.0 µs in + 10.0 µs out per switch,
about 4.5 ms per tick. `main` alone was 25 % of the CPU profile.

B, the asymmetric coroutine (`runner/fiber_compat_wasm_asym.inc` + `runner/fiber_wasm_asym.js`):
the scheduler resumes the fiber through a **plain import call** (`gfib_resume`). JS
switches the shadow stack, starts the rewind and calls the export `gfib_entry`. The game
yields through the only async import, `gfib_yield`, which starts the unwind. When
`gfib_entry` returns to JS, the unwind is stopped and the import returns normally. The
scheduler's own frames stay on the real wasm stack and are never unwound. Emscripten's
Asyncify JS state is not used.

D, the tuned list: by default Asyncify instruments every function that has an
indirect call, because such a call might unwind. That covers stdio (FILE callbacks),
ymfm (virtuals), the Z80 core, the VDP sinks, `main`, and so on: 1680 functions. D links with
`-sASYNCIFY_IGNORE_INDIRECT=1` plus `-sASYNCIFY_ADD` for the indirect hops of the game chain:
`gfib_entry`, `game_fiber_func`, `recomp_*`, `call_by_address`, `func_*`, `glue_*`, `own_*`,
`m68k_*`, `interp_*`, `exec_one`, `check_cycle_budget`, `nhl94_*`, `genesis_game_*`.
That alone took the build from 5.10 to 1.18 ms/frame. A wrong list did not fail
silently in these runs: a build whose list matched nothing aborted early in the run.
It is still unsound by construction (section 4, item 2).

Longer run, the one used for the ratios: 12000 frames of gameplay (menus, then 200 cycles of shoot/pass/
skate), `GENESIS_RB_PROBE=30:8`, 399 passes each. Run back to back. Another session was building on
the machine at the time (load ~5).

| Build | ms/frame | resim p50 | resim p99 | save / load / digest p50 | final hash |
|---|---|---|---|---|---|
| native | 0.59 | 0.33-0.34 | 0.42-0.50 (one 1.59 outlier) | 0.008 / 0.006 / 0.019 ms | `5A17C48871759ACB` |
| D, Node 26 | 1.43-1.56 | 0.86-0.95 | 1.20-1.47 | 0.010 / 0.007 / 0.021 ms | same |
| D, Chromium 156 (built-in browser, background pane) | 1.51 | 0.90 | 1.30 | (0.1 ms timer) | same |

So WASM D runs at about **2.6× native per frame and 2.8× per replayed tick**. Save, load and digest
cost about the same as native: they are memcpy and hash. Snapshot size is 158-161 KB on both,
and the fiber's share of it is small. The peak suspended state over 12000 frames was
**4064 B of shadow stack + 1168 B of Asyncify data**. The simulation is
**bit-identical to native**: the wasm and native builds reach the same state hash.

## 3. Size and load (W0c)

`.wasm` without a name section, SIMD on. The JS glue is 175-188 KB.

| Build | raw | gzip -9 | brotli -q 11 |
|---|---|---|---|
| no Asyncify (links; does not run) | 6.34 MB | 1.05 MB | 0.62 MB |
| Asyncify default (B/C) | 9.44 MB (+49 %) | 1.84 MB | 1.05 MB |
| **Asyncify tuned (D)** | **9.00 MB (+42 %)** | **1.74 MB** | **0.99 MB** |

The remaining +42 % is almost all generated code (1864 `func_*`), because every
generated function can reach a yield. Chromium went from script start to a ready
runtime in **44 ms**: localhost, uncompressed, V8 lazy/streaming compile. Over the network the
download is about 1 MB brotli. The compile cost on slow machines is not measured.

The emcc build compiled the runner and the 16 MB of generated C with **no source
changes** besides the fiber backend and the headless switch below: 98 objects, about 40 s
on 8 cores. Netplay OFF, `GEN_ENABLE_TRACE` OFF, launcher OFF, `GENESIS_ENGINE_WORKERS=0`,
`GENESIS_HD_JOBS=0`.

## 4. What W1 has to change in the engine

1. **fiber_compat wasm32 backend:** take `fiber_compat_wasm_asym.inc` and
   `fiber_wasm_asym.js` from this branch. They keep the `fiber_snapshot_*` contract:
   blob = header + shadow span + Asyncify bytes, valid only in the saving instance and
   fiber, like native. Shrink the defaults: the 32 MB game stack and the 4 MB Asyncify buffer
   are far above the measured 4 KB / 1.2 KB. Keep a generous margin. There are no guard pages in
   wasm, so use `-sSTACK_OVERFLOW_CHECK` in debug builds. Asyncify buffer overflow already traps.
2. **A sound Asyncify list.** The hand-written add-list is a spike shortcut and is
   unsound if any indirect hop on the game chain is missing. Have the recompiler emit the list (it
   knows its dispatch helpers and jump tables), or derive `ASYNCIFY_ONLY` from a call graph.
   CI for the web build: the rb_probe pass plus "wasm final hash == native final hash"
   on a long workload.
3. **Split `fiber_switch` into resume and yield on wasm.** Today one function holds both,
   so the scheduler (`main`, `genesis_sim_step`, `machine_run_frame_ex`) is still
   instrumented, which costs a little. Removing them with `ASYNCIFY_REMOVE` is only safe when
   nothing else on that side can unwind. The spike tried it, and an early `SDL_Delay` (an
   Emscripten async `emscripten_sleep` under `-sASYNCIFY`) then corrupted the uninstrumented `main`.
4. **Per-frame main loop** (already in W1): `main.c` owns blocking `while (running)`
   loops with `SDL_Delay`. Run one `host_frame()` per `requestAnimationFrame`, with no
   sleeps. This also removes `emscripten_sleep` from the build, so the only async
   import is `gfib_yield`.
5. **Video and audio.** The spike's `GENESIS_WASM_HEADLESS` (Node has no canvas, and the
   Emscripten SDL2 port has no dummy video driver) only makes window/renderer/texture
   optional. W1 needs the real canvas/WebGL present path and the audio device.
6. **Threads.** The build used `GENESIS_ENGINE_WORKERS=0` / `GENESIS_HD_JOBS=0`, and the
   feedback-replay background writer just reports "cannot start". Decide between running
   these inline and `-pthread` with COOP/COEP.
7. **Timing.** SDL's performance counter has 1 ms resolution on Emscripten, so `rb_probe.c`
   now uses `emscripten_get_now()` there. Other host timing that uses SDL counters
   (pacer, benchmark) needs the same check.
8. **Not blocked: cross-play determinism.** The WASM simulation matches native bit for bit,
   so a browser and a desktop peer can share a simulation (W4). The build
   fingerprint and source identity must then treat the two builds as one.

## 5. Gate G3

- **G3(a), fiber snapshot on WASM: PASS.** It works with Asyncify, using the asymmetric coroutine on
  this branch. It does not work with JSPI (one-shot, non-addressable stacks). Emscripten's stock fibers can
  snapshot too, but are too slow to use. The stackless fallback is not needed.
- **G3(b), a 12-seat rollback window inside one frame: PASS on M2-class hardware, NOT YET
  SHOWN on slow machines.** The seat count does not change the cost of a tick (one console);
  it changes how often and how deep rollbacks go. Frame budget = one live tick + `P`
  replayed ticks, using Chromium's numbers (live 1.51 ms headless, resim p99 1.30 ms):

  | P | M2 (ms of 16.7) | spare | machine 2.5× slower |
  |---|---|---|---|
  | 4 | 6.7 | 10.0 | 16.8 (over) |
  | 6 | 9.3 | 7.4 | 23.3 (over) |
  | 8 | 11.9 | 4.8 | 29.7 (over) |
  | 10 | 14.5 | 2.2 | |

  Presentation (WebGL texture upload and draw) and audio are not included. Room to spare
  holds on an M2 for `P` up to about 8. On a low-end laptop it holds only for a small `P` (about 3).
  W1 should repeat the 12000-frame probe with presentation on a slow reference machine. If
  that misses, the roadmap's fallbacks apply: lower `P` in the browser, or a headless
  authority (N5) with a short input delay. One cheap speed-up for replays, on any platform:
  sprite evaluation for the VDP status flags without building pixels. VDP plane rendering
  (`fetch_plane_span`, `native_row_prepare`) was about 25 % of the build-B profile, and it also runs in
  replayed ticks.

## 6. Reproduce

Two-stage build (paths are examples; build output goes on `~`):

```bash
# 1. native configure + build: runs the recompiler and the roster generator
cmake -S <NHL94Recomp> -B native -G Ninja -DCMAKE_BUILD_TYPE=Release -DGEN_ENABLE_TRACE=OFF -DGENESISRECOMP_NETPLAY=OFF
ninja -C native NHL94Recomp
python3 <engine>/tools/wasm_spike/extract_sources.py native
# 2. emcc (source emsdk_env.sh first); variant node or web
NATIVE=$PWD/native python3 <engine>/tools/wasm_spike/gen_ninja.py <NHL94Recomp> node && ninja
# 3. run the probe under Node (the ROM and an input script next to it)
GENESIS_WASM_HEADLESS=1 GENESIS_NO_LAUNCHER=1 GENESIS_RB_PROBE=30:8 node nhl94.js NHL94.bin --benchmark 12000 --input-script long.input
```

`ASYNCIFY_DEFAULT=1` gives build C, and `EXTRA_CFLAGS=-DFIBER_WASM_EMFIBER ASYNCIFY_DEFAULT=1`
gives build A with SIMD (not re-run through this script; the table's A had no SIMD). W1 removed the `web` variant
(`web_pre.js`, `index.html`): it fetched `NHL94.bin` from the serving origin. The playable page,
its build and the hash gate (`check_hash.py`) are in the top-level docs/WEB_BUILD.md. Toys: `emcc -O2 -sASYNCIFY toy/toy_asyncify.c`,
and `emcc -O2 -sJSPI -sJSPI_EXPORTS=game_run --post-js toy/toy_jspi_driver.js toy/toy_jspi.c`.
