# Custom ROMs phase 0 spike (2026-12-11)

Results: `docs/CUSTOM_ROMS_PLAN.md` §3.1. Nothing here is built by default.

- `engine_spike.patch` - apply in `segagenesisrecomp/` (`git apply`). Environment switches:
  `GENESIS_SPIKE_LLE=1` (interpret the whole game), `GENESIS_SPIKE_ANY_ROM=1` (skip the identity
  gate), `GENESIS_SPIKE_EXACT_CYCLES=1` (interpreter charges the recompiler's cycle table),
  `GENESIS_SPIKE_PROF=<file>` (per-address instruction histogram). It was made against engine
  bb2fb72, before phase 2. Phase 2 replaced its handler-trampoline workaround with the real fix
  and its `GENESIS_SPIKE_LLE` / `GENESIS_SPIKE_ANY_ROM` switches with interpreted-ROM mode, so on
  a later engine apply only the cycle and profile hunks of `runner/m68k_interp.c`.
- `spike_run.sh` / `spike_node.sh` - native and Node (wasm `node` variant) benchmark runners. Paths
  at the top point at the 2026-12-11 build trees; edit them.
- `profsum.py PROF FRAMES [ROM] [JSON]` - instructions per frame per routine, and with a hack ROM
  what a per-function hybrid would still interpret.
