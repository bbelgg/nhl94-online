# Custom ROMs: plan

Goal: a player can bring a community NHL '94 ROM (league ROM, yearly roster ROM, 2 MB / 3 MB / 4 MB
expansion, gameplay patches) and play it with every web feature: rooms, server-hosted authority,
Position lock, 4v4, Classic 2v2, local players, tags, views. The game studies the ROM when it is
loaded, adapts what it can, and says clearly what it cannot.

Status (2026-12-11): research and plan only. Nothing is built. The survey tool is
`tools/roms/romscan.py`.

## 1. What we found

### 1.1 What the community ROMs are

Fourteen sample ROMs, downloaded from the community's own hosting (forum.nhl94.com attachments,
nhl94online.com, GitHub: Europia79/NHL94 patches, Chaos81/nhl94-patches). They are kept outside every
repo in `~/nhl94-online-build/hackroms/`. `romscan.py` diffs each one against retail
(CRC32 9438F5DD) using our disassembly's code map (`game/nhl94.code_addrs.txt`).

| ROM | Size | Teams | Code bytes changed | Routines changed | Calls out to new code | Our hook sites changed |
| --- | ---: | ---: | ---: | ---: | --- | --- |
| nhl94online Playoffs (99-min OT) | 1 MB | 28 | 86 | 8 | – | – |
| No Weight Bug | 1 MB | 28 | 2 | 1 | – | – |
| wboy 30-team v1.0b (2006 template) | 2 MB | 30 | 267 | 46 | – | – |
| NHL 11 (clockwise) | 2 MB | 30 | 654 | 58 | $1E2AF2.., $1FFB20 | ReadJoyData |
| Classic30 v2 | 2 MB | 30 | 431 | 52 | $1E2AF6.. | – |
| NHL19 tourney V3 / NHL20v2 / 2022 vPO | 2 MB | 32 | 340–446 | 58–61 | $1EFB58.. | – |
| AC 2024 Edition v3.0 | 2 MB | 32 | 877 | 82 | $1FFB20.. | ReadJoyData |
| AC 2025 Edition v3.9 | 2 MB | 32 | 964 | 104 | $1FF320.. (13) | ReadJoyData |
| chaos Fight Edition v1.01 | 3 MB | 28 | 277 | 30 | $1F9A00, $20011A.. | Begin $0076C0, option store $0F7ABA |
| NHL 2026 '94 Edition 5.0S / 5.1W | 3 MB | 32 | 779 / 871 | 90 / 111 | both of the above | $0076C0, ReadJoyData, $0F7ABA |
| Underground X001 (fight based) | 4 MB | 28 | 284 | 32 | as Fight | $0076C0, $0F7ABA |

Not downloaded: AdamCatalyst's **NHL 94: EVO**, 4 MB with 64 teams. Its retail code has moved, and
its members-only beta thread asks people not to redistribute it.

What the numbers mean:

- **Every hack changes code.** Even "No Weight Bug" swaps two bytes in `CheckingCalc`. A pure data
  hack is the exception, so "run unchanged recompiled code over new data" is not a plan on its own.
- **The changes are small and in place.** The community tools (NOSE, NOSE4Web, chaos's expander)
  never move retail code. They do three things:
  - change immediates, such as menu team limits, period length and rules tables;
  - replace an instruction with `jsr/jmp $1Fxxxx` plus NOPs, calling new code above 1 MB or in the
    retail free space at `$0FFAC0-$0FFFFF`;
  - repoint tables. The 2-4 MB ROMs move the team records to about `$1DCA42-$1F1000`; `TeamList`
    stays at `$30E` and simply grows to 30 or 32 longs.
- **Most changed routines are menus and graphics** that loop over teams: logos, banners, playoff
  screens, the setup screen. **About a dozen are hot gameplay routines** in the bigger hacks:
  `updateplayers` (1 byte in AC 2025), `doinput`, `find3d`, `checkwindow`, `puckfaceoff2`,
  `CheckingCalc`, `uppads` and `a2touchpuck`.
- **Size and mapper.** 2 MB needs no mapper. All 3 MB and 4 MB samples switch SRAM in and out with
  `$A130F1` (10 references each). Their header ROM-end is unreliable (Fight says `$02FFFF`), so
  trust the file size. Odd sizes (2,096,884 / 2,117,988 bytes) and SMD-interleaved files exist. No
  NHL 94 ROM uses SSF2 bank switching (> 4 MB).
- **Boot checksum.** Every expanded ROM NOPs the call at `$300`. The one 1 MB patch that keeps it
  must have rebalanced the sum.
- **Product code marks.** `GM T-50656 -30/-32/-3V/-F3V/-0F`. The ratings scale (`-F` = 0-15),
  team count and fight ROMs are visible here, but don't depend on it.
- **Players per team:** at most 26 in every sample.

### 1.2 What our build assumes today

The full report is in the session notes. In short:

- **One identity gate.** `runner/main.c:3979` refuses to start unless the size is `0x100000` and the
  CRC is 9438F5DD. The page (`web/launch_env.js romProblem`), the server authority
  (`nhl94host.mjs`) and every tool repeat this check.
- **Recompiled code has no byte guard.** If the gate were simply removed, native C would run
  retail instructions over hack data, with no detection.
- **The interpreter floor exists but is narrow.**
  - It only runs computed-dispatch misses below `expected_rom_size` (1 MB). Misses at
    `$100000-$3FFFFF`, where hack code lives, are skipped as no-ops (`glue.c:2687`).
  - It interprets a whole call tree to the depth-0 return and never calls back into native code.
  - An interpreter-only build exists (`GENESIS_EXECUTION_PROFILE=lle`), but it is a build-time
    profile with no speed numbers.
- **The glue holds about 71 fixed ROM addresses** (39 hook PCs plus data tables) and 98+ fixed RAM
  addresses. It reserves its own guest RAM at `$FFDF00-$FFE33F`, in the stack bottom.
- **28 teams and 26 players are hardcoded** in `nhl94_roster_runtime.c`, `nhl94_builds.c` (tokens
  are base 32, so at most 32 teams), `nhl94_roster_sets.c`, `web/picker.js` (`ROSTER_CRC`, 684
  players), `tools/builds/gen_roster.py` and the tests. The roster-sets and builds code also
  rejects team records at or above `$100000`.
- **Netplay is already content-addressed.** Seats compare the SHA-256 of the raw ROM (plus the
  sealed config) and refuse a mismatch (`mod_set_mismatch`). The lobby `disc_fp` is the ROM SHA.
  This part needs no redesign.
- **The engine already has the right building blocks:**
  - an expansion window at `$400000-$7FFFFF` (`g_rom_ext`);
  - `$A130F1` SRAM gating;
  - a 6-button pad type per port (`machine_set_pad_type`);
  - `GameSpec.sram_filename`;
  - `dispatch_override`;
  - cosim tooling (interpreter vs recompiled).

### 1.3 Collisions the samples already show

| Hack | Collides with | Effect if ignored |
| --- | --- | --- |
| Y-button goalie / 6-button (`$1A49A` → `$1FFB20`) in NHL 11, AC 2024/25, NHL 2026 | our REPLACED `ReadJoyData` `$01A370` | The hack's 6-button pad code never runs; Y-goalie and similar features do nothing |
| Fight: `Begin` clears RAM to `$FFDF02` instead of `$FFDEF4` | our `NHL94_SEATREQ` `$FFDF00` | Fight variables share our seat-request RAM |
| Fight menu option: `jsr $2095D6` replaces `move.w d3,0(a2,d7.w)` | our option-store hook `$0F7ABA` (Classic 2v2, options) | The hook never fires |
| "W" wide-mode hacks (H40, 320 px) | our view features, which assume H32 (rotation, wider view, tags) | Wrong sprite and camera maths |
| 30/32-team ROMs | 28-team constants, builds, picker, roster sets | Picks and the line editor are disabled or wrong |

## 2. Design

### 2.1 Three ROM classes

The analyser sorts every ROM into one class. The class sets the execution path and which features
can be offered.

| Class | Meaning | Path | Samples |
| --- | --- | --- | --- |
| **R** retail | CRC 9438F5DD | today's build, unchanged | – |
| **P** patched in place | Retail code stays at retail addresses; changes are immediates, splices and new code; `TeamList` at `$30E`; ≤ 4 MB | **hybrid**: unchanged routines run native, changed routines and new code run in the interpreter | all 14 samples |
| **M** moved code | Retail routines no longer at their addresses (EVO, ROMs built from source with insertions) | not supported in phase 1; later a per-ROM native build (§2.6) | EVO |

### 2.2 The ROM profile (the "study it" step)

A pure function from ROM bytes to a profile. It runs in the browser on import, in the native
launcher, on the server, and in `tools/roms/`. Write it once in C, so it compiles to wasm and native
and is the same code everywhere.

**Identity.**
- SHA-256 (the netplay key, as today), size, CRC32.
- Header name, product code, ROM end.
- Converts SMD-interleaved files to BIN.
- Pads odd sizes with `$FF` to an even length of at most 4 MB.

**Class.** Compare against the retail code map. The build ships one compact table: each generated
C function's source byte ranges and their hash. That table is the build's own truth, better than
the annotation-based estimate `romscan.py` uses today.

**Dirty set.** The generated functions whose source bytes differ.

**New-code entry points.** Targets of `jsr/jmp abs.l` found in changed code, plus a recursive walk.
These are leads for the interpreter's statistics, not a requirement.

**League data.**
- Team count: walk `TeamList` until the first invalid record (the method `romscan.py` uses).
- Per-team players: abbreviations, names, goalie and position split.
- Ratings scale (0-6 or 0-15, from the product code or from values above 6).
- Lines.

**Hardware needs.**
- SRAM mode: direct, or switched with `$A130F1`.
- 6-button use: the pad routine is spliced, or `$A10003` TH toggling appears in new code.
- Screen mode: an H40 write (`$8C81`) in changed code means wide mode.

**Hook and table check.** Every hook PC and every ROM table the glue reads gets a **signature**: the
retail bytes of a window around it (for example ±12 bytes, chosen per hook so it covers what the C
relies on). Each site's verdict is one of:
- *intact*: the window matches;
- *displaced*: the bytes moved; search for the unique signature;
- *lost*: neither.

**Feature matrix.** Every web feature declares the hooks, tables and RAM it needs, and the profile
marks it *available* or *unavailable (reason)*. Examples: Position lock needs `$01A370`,
`$00A9D6`, `$00B0E8`, `$00C0BC/DA`, `$00D462` and `$0F7ABA`; Classic 2v2 needs `$0F6D5E`,
`$0F739E` and `$0172C8`.

### 2.3 Engine: hybrid execution (the core piece)

> Phase 0 (§3.1) showed that interpreting the whole game is fast enough, so this section is now a
> later optimisation. Phase 2 is interpreter mode.

1. **Entry guard per generated function.**
   - The generator emits `if (g_fn_redirect[N]) return genesis_redirect(N);` at the top of every
     function.
   - It is a byte load and a branch, about 1-2 % at most; measure it.
   - At load, the profile's dirty set fills `g_fn_redirect`.
   - This also catches direct C calls from clean callers, which bypass the dispatch table.
2. **The interpreter runs the redirected function** from its entry to the depth-0 return, using the
   existing framed capsule (`m68k_interp_run_framed`), so the loose-A7 contract is unchanged.
3. **Interpreter → native calls.**
   - When interpreted code JSRs to an address that is a clean native entry, call native instead of
     interpreting it. Mirror the generated JSR site: push the return address, call, apply the single
     A7 pop, then honour `g_rte_pending` and the skip-return / dynamic-return-slot flags.
   - Without this, one changed byte in `updateplayers` interprets the whole player update tree every
     frame.
   - This is the riskiest engine change. Build it behind cosim (point 6).
4. **Full ROM range.**
   - The floor and interpreter fetch from all of `g_rom` (up to 4 MB, the loaded length), not just
     `expected_rom_size`. Misses at `$100000-$3FFFFF` are interpreted instead of skipped.
   - The identity gate becomes "class R or a qualified class-P profile". It no longer means "exactly
     this CRC".
5. **Hooks inside interpreted code** keep working: the interpreter already calls
   `genesis_game_instruction_hook(pc)` at the same PCs.
6. **Qualification harness.** A headless run of N frames (attract mode and a scripted CPU-vs-CPU
   game) in two arms, all-interpreter (LLE) and hybrid. Compare RAM, VRAM and CRAM digests per frame
   with the existing cosim tooling. Any mismatch blocks netplay for that ROM.
7. **Speed budget.** Measure, natively and in wasm:
   - interpreter instructions per frame for each sample ROM;
   - the frame-time cost against our 60 fps and server CPU budget (2 rooms ≈ 55 % today).

   If a ROM's hot routines are expensive, §2.6 is the fallback.

### 2.4 Game glue: from constants to the profile

- **Team and roster numbers.**
  - `NHL_NTEAMS`, `NHL_NPLAYERS`, `MAXROS 26`, `BLD_SLOTMAP[2][26]`, the 28s in `picker.js` and
    `ROSTER_CRC` come from the profile at run time.
  - Builds tokens stay base 32, so up to 32 teams; more than that needs a token v2.
  - Lift the `< $100000` team-record checks to "inside the loaded ROM".
- **Hook sites.**
  - *Intact* sites keep their C unchanged.
  - *Displaced* sites get their PC relocated: the hook table becomes run-time data, not constants.
  - *Lost* sites switch off their feature, and the room UI says why ("Classic 2v2 isn't available
    with this ROM: its options menu is changed").
  - Special case `$0F7ABA` in the Fight ROMs: the original `move.w` now lives inside the hack's
    routine at `$2095D6`. Signature search over new code finds it.
- **Pads.**
  - For ROMs that splice the pad routine (6-button), do not replace `ReadJoyData`. Feed the seats'
    sealed pad state through the 6-button port emulation (`machine_set_pad_type`) and let the hack's
    own reader run.
  - Seats 3-12 keep using our virtual-pad path (`VPAD`); check it per ROM in qualification.
  - The keyboard and gamepad maps gain X/Y/Z/Mode.
- **Our reserved RAM.**
  - Move the glue's private guest RAM (`$FFDF00-$FFE33F`) to a profile-chosen block. Qualification
    finds it: the dynamic run records RAM writes and stack low-water, and picks a range the ROM
    never touches.
  - The Fight ROM proves the current block is not safe for every ROM.
- **Wide (H40) ROMs.** Views, rotation and tags work at 320 px since phase 3b (§3.4); zoom stays
  at 1x on a wide screen (the rink map has no spare columns).
- **SRAM.**
  - `GameSpec.sram_filename` is keyed by ROM SHA, so saves never mix.
  - Web: IndexedDB per SHA.
  - 3/4 MB ROMs rely on the existing `$A130F1` gate.
- **Boot checksum.** Class-P ROMs skip `ValidationRoutine` through a hook (most have already NOPed
  it). The roster-pack checksum rebalance applies only to retail.
- **Roster sets (`lod`).** Only for class R in phase 1. A custom ROM is its own roster set.

### 2.5 Web, lobby and server

- **ROM library.**
  - IndexedDB stores several ROMs keyed by SHA, each with its profile and a display name. Today it
    holds one key, `NHL94.bin`.
  - Import: pick file → convert/pad → profile → show a card (name, size, teams, class, what works,
    what doesn't) → keep.
  - Retail stays the default.
- **Rooms.**
  - The room setting "ROM" lists the creator's library.
  - The caps carry `nhl94.rom = <sha256>`, plus the display name and team count for the room list.
  - `disc_fp` already carries the SHA, and the room's feature set is the intersection of what the
    profile allows.
- **Joiners.**
  - The page checks the joiner's library for the SHA. If it is missing, it says "This room plays
    <name> (<size>). Load that ROM to join," and matches by SHA after the file is picked.
  - Decided (D1): the room creator's browser sends the ROM to joiners who lack it; the joiner checks
    the SHA before keeping it. Built (§3.5) as an upload to the lobby server and a download from it,
    not over the players' own connection: the lobby's signal path is too small for 4 MB, and a joiner
    without the image could not take a seat to open one.
- **Server-hosted rooms.**
  - Decided (D2, revised 2026-12-12): custom ROMs in server-hosted rooms too. The creator's browser
    uploads the room's ROM to the server, the same way it sends it to joiners (D1); the authority
    (`nhl94host.mjs`) runs the room on those bytes after checking the SHA-256.
  - The server keeps a ROM only while a room uses it (plus a short cache keyed by SHA, so a rematch
    does not re-upload), never in a public place, with a size cap (4 MB) and a per-room limit.
  - The host keeps a profile/qualification verdict keyed by SHA, so a ROM is checked once.
  - Capacity: an interpreted ROM costs the authority about 1.6x the original's CPU (measured in
    phase 4, §3.5), so the dynamic match budget counts a custom-ROM match accordingly.
- **Versioning.** The page version and the netplay content fingerprint include the profile-format
  version, so a profile change can't desync rooms.

### 2.6 Later: per-ROM native builds (class M and the speed fallback)

- Run the recompiler on the hack ROM itself, offline or as a server job, cached by SHA. Seed it with:
  - the retail code map for unchanged regions;
  - the profile's new-code entries;
  - floor-coverage evidence from qualification runs.
- The output is either a full build, or a small **patch module** (wasm side module or native plugin)
  holding only the dirty functions and new code, plugged in through `g_fn_redirect`.
- This gives full native speed for popular league ROMs, and it is the only route for EVO-style
  moved-code ROMs.
- Hooks for class M need signature relocation across the whole image.

### 2.7 Making our own code fail safe

Worth doing for the retail ROM too: it guards against address drift after upstream syncs and
disassembly re-exports. The aim is that a changed ROM turns "wrong behaviour" into "feature off,
with a reason".

1. **One hook table, checked at startup.**
   - Today hook addresses live in `game.toml`, `nhl94_ram.h`, the hook switch statements and
     `nhl94_spec.c`.
   - Replace that with one table holding each hook's address, the exact bytes its C relies on
     (its *contract*), its feature and its kind (observe, modify or replace).
   - At startup, compare every contract against the loaded ROM. A mismatch turns off the whole
     feature, never half of it. The engine stack resets are load-bearing, so a mismatch there
     refuses to start.
   - Contracts are exact byte spans, not a blanket ±N: the Fight ROM changes a byte 9 bytes past
     the `$0076C0` hook without touching it. A hook that replaces a whole routine owns that whole
     routine.
2. **Find data through code.** Take table addresses (`TeamList`, `FeaturedPictures`, `RevFrameTbl`,
   rink tile lists) from the operand of the instruction that loads them, at a checked site. Bound
   every `g_rom` read by the loaded size.
3. **Read counts from the ROM:** 28 teams, 684 players, 26 per roster, `TMSIZE`, `ROSTER_CRC`. Keep
   the retail values as a test check.
4. **Check registers and pointers in hooks** (`a3` inside the player array, `d7` within the option
   table). On failure, let the game's own code run and count it. Prefer acting around a routine
   to replacing it.
5. **Movable, guarded private RAM.** Put every block behind one base address, with a per-frame
   canary check in tests and a write watch in debug builds.
6. **Switch features off instead of exiting.** Replace `exit(1)` in the roster-set loader with a
   per-feature status reported to the page and lobby. Put the status into the session config
   image, so seats with different verdicts refuse to start instead of desyncing.
7. **Make engine fallbacks loud online.** A skipped dispatch miss in a netplay session is an
   error, not a log line.
8. **Tests:**
   - Check the contracts against retail in the upstream-sync gate.
   - Mutation tests: change bytes at each hook and expect a clean feature-off.
   - Run the seats harness against the sample hack ROMs.

Status (2026-12-11): **item 1 done, uncommitted.**

- **The table.** `tools/hooks/gen_hook_contracts.py` writes `game/nhl94_hook_contracts.inc`, 39
  contracts stored as CRC32 only, so no ROM bytes are committed. `--check` also confirms that
  `game.toml` lists the same sites.
- **The check.** `game/nhl94_hooks.c` verifies the contracts at reset. Any feature with a failed
  contract stays off:
  - the hook dispatcher skips its sites;
  - Position lock and Classic 2v2 are switched off in `nhl94_seats.c` load;
  - 4v4 falls back to 6v6 in `nhl94_format_effective`;
  - builds are switched off in `nhl94_builds.c` `effective_on`.

  A CORE (stack reset) failure refuses to run.
- **Tests.**
  - `tools/seats/test_hooks.c`: retail passes; flipping a byte inside each contract turns off
    exactly that site's features (39/39); flipping a byte just outside is harmless (76/76).
  - It is wired into `builds_checks.sh` and the upstream-sync `gate.sh`.
  - An A/B against the binary without the change gave identical state hashes in 10
    configurations.
- **Verdicts on the sample ROMs.**
  - Every feature stays available: retail, the 1 MB patches and all 2 MB roster ROMs.
  - Position lock, Classic 2v2 and builds go off with a reason:
    - AC 2024/2025 and NHL 2026: their 6-button change to `ReadJoyData`;
    - Fight and Underground: their `$0F7ABA` option-store change.
  - Zoomed views go off on AC 2025 and NHL 2026 W (they change `find3d`).
- **Limits.** The CRC gate still admits only retail, so the off path has only run in the unit test,
  not end to end. Wide (H40) ROMs pass the contracts; screen mode belongs to the ROM profile
  (section 2.2).

## 3. Phases and gates

| Phase | Work | Gate |
| --- | --- | --- |
| **0. Spike** (1 session) | LLE build of today's game. Hack-load the AC 2025 and Fight ROMs with the CRC gate off and the floor range widened. Count interpreter instructions per frame and the frame-time cost, natively and in wasm. Prototype the entry guard on 2-3 functions and measure its cost. | **Done 2026-12-11: passed** (§3.1). Whole-game interpretation is fast enough, so phase 2 is interpreter mode, not hybrid |
| **1. Profile** | C analyser plus wasm/JS binding; the build emits a function-span table; `romscan.py` moves onto it; unit tests on all 14 samples | Profiles of all samples match the hand survey above |
| **2. Interpreter mode** (was: hybrid engine; built 2026-12-11, §3.2) | Run-time interpreter selection from the profile, the handler-trampoline fix, new identity gate, mode in the content fingerprint, coverage/qualification runs | Every sample: no unimplemented instruction across menus and a full CPU-vs-CPU game, clean rollback probe, native hash = wasm hash |
| **3. Glue** | Profile-driven team/roster counts, hook signatures with relocation and feature gating, 6-button pass-through, relocatable private RAM, SRAM per SHA, H40 gating | Natively: all 2 MB and 3 MB samples play 1v1, Position lock 4v4 and 6v6, and a seats test with no desync; features marked unavailable are really off |
| **3b. Wide screen** (owner 2026-12-12: look into it; built 2026-12-12, §3.4) | Views, zoom and name tags for H40 (320 px) hacks: camera and rotation maths, sprite list, tag positions at 320 px; until then these frames show the game's own picture | AC 2025 and NHL 2026 W: rotated per-player views and tags in play, native hash unchanged |
| **4. Web** (built 2026-12-12, §3.5) | ROM library, import card, room ROM setting (server-hosted and player-hosted rooms), joiner matching, ROM sent from the creator's browser to joiners and to the server authority, interpreted-ROM cost in the match budget | Browser e2e: a server-hosted room and a player-hosted room on a 32-team ROM, a joiner without the ROM receives it, 4 scripted seats, 0 desync, ≥ 60 fps |
| **5. Later** | Per-ROM patch modules for popular ROMs, class M (EVO) support, builds on hacks (roster read from the ROM) | – |

### 3.1 Phase 0 results (2026-12-11)

Measured on an Apple M2 with the 4000-frame demo script (`tools/seats/demo.input`: menus, then a
CPU-vs-CPU game). The spike patches are environment switches in the engine, uncommitted:
`GENESIS_SPIKE_LLE=1` forces the interpreter from reset, `GENESIS_SPIKE_ANY_ROM=1` skips the identity
gate, `GENESIS_SPIKE_EXACT_CYCLES=1` charges the recompiler's cycle table, `GENESIS_SPIKE_PROF=<file>`
writes a per-address instruction histogram.

**Speed, ms per frame (lower is better):**

| Build | Native, drawing | Native, no draw | wasm (Node), no draw |
| --- | --- | --- | --- |
| Recompiled (today) | 0.60 | 0.44 | 1.03 |
| Whole game interpreted, retail | 1.17 | 1.01 | 1.61 |
| Whole game interpreted, AC 2025 | 1.22 | 1.02 | 1.62 |
| Whole game interpreted, Fight | 1.19 | – | 1.60 |

- "No draw" is what the room server and rollback replays pay (`GENESIS_NO_DRAW=1`).
- The interpreter runs about 10,700 68000 instructions per frame, and every hack runs about the
  same. Interpreting the whole game costs 2.3× natively and 1.56× in wasm. In absolute terms that
  is 0.6 ms of a 16.7 ms frame.
- With the rollback probe (8 replayed frames every 30), AC 2025 averages 1.50 ms per frame natively
  and 2.48 ms in wasm.

**Correctness:**

- All 11 sample ROMs (playoffs, NoWgtBug, Classic30, 2022vPO, NHL20v2, AC 2024, AC 2025, NHL 2026 S
  and W, Fight, Underground) ran all 4000 frames with no halt and no unimplemented instruction. Each
  one reached the game (`updateplayers` runs about 900 instructions per frame in every one).
  Screenshots show each hack's own content: AC 2025 in its wide view with the crowd, Fight in a
  LA-MTL game, NHL 2026 W on its matchup screen.
- Interpreter mode is deterministic across platforms. The native and wasm state hashes are
  identical: retail `F85092BA18ED579F`, AC 2025 `70EB3C1C8A7F1BFB`, Fight `50AD09FF8A91AEF8`.
- Rollback in interpreter mode: the probe ran 133 passes with 0 divergences, natively (retail and
  AC 2025) and in wasm (AC 2025).
- The hook contracts did their job on the hacks. Every core hook held, and the features each ROM
  overlaps turned themselves off, with the reasons in §2.7.
- Interpreter mode's hash differs from the recompiled build's on retail (`8AF33DB206E2C56E`),
  because the interpreter's cycle accounting is not identical. A room is therefore all-native or
  all-interpreted, and the mode belongs in the content fingerprint.

**Engine bug found.** The LLE profile did not run NHL94 at all. At frame 129 the V-int handler ran
away, and at frame 602 the game halted at `$040024`. The cause: `m68k_interp_run_handler` ends a
handler at a depth-0 `RTS`, but EA's handler dispatches through a `move.l (ptr),-(sp); rts`
trampoline. The spike patch only stops counting below depth 0. This needs a proper engine fix and is
worth sending upstream.

**What a hybrid would save.** The histogram, attributed to the routines each ROM changes, gives
what a per-function hybrid would still interpret:

| ROM | Changed routines run (insn/frame) | Share of the frame |
| --- | --- | --- |
| playoffs, NoWgtBug | 0 | 0 % |
| Classic30, NHL20v2, 2022vPO | 47-93 | ≤ 1 % |
| AC 2024, Fight, Underground, NHL 2026 S | 500-780 | 5-7 % |
| NHL 2026 W | 1,300 | 12 % |
| AC 2025 | 2,000 | 19 % (`updateplayers` and `find3d` are patched) |

**Entry guard.** Not prototyped. The recompiled build makes about 400 direct calls and tail calls
per frame (`native_direct_calls` + `native_direct_tails` over 4000 frames). A byte load and branch
on each is well under 1 µs per frame, so the guard's cost is not the question.

**Verdict: go, but simpler than planned.** Interpreting the whole game is cheap enough for every
sample: native and wasm frames stay far inside 60 fps, rollback stays clean, and both platforms
agree. The hybrid engine (§2.3, points 1-3) saves at most 0.6 ms per frame. It needs the riskiest
engine change in the plan (interpreter → native calls with EA's return-slot tricks), so it moves to
"later, if server capacity needs it". Phase 2 becomes **interpreter mode**:

- Non-retail ROMs run the whole 68000 program in the interpreter, selected at run time from the ROM
  profile. Retail stays recompiled.
- Fix the handler trampoline bug properly. Take the full ROM range (already true for the
  interpreter's fetch). Gate identity on "retail, or a profiled non-retail ROM in interpreter mode".
- Qualification is simpler: no hybrid-vs-LLE cosim. A ROM qualifies when coverage runs (all menus,
  a full CPU-vs-CPU game, a shootout) hit no unimplemented instruction, the rollback probe is clean,
  and native and wasm hashes are equal.
- Server: count a hack-ROM room as about 1.6 retail rooms in the dynamic capacity budget (the wasm
  no-draw ratio). Measure this on the VPS in phase 4.
- Browser worst case: an 8-frame rollback replay costs about 13 ms in wasm on an M2 (8 ms
  recompiled). Slower phones may need a smaller rollback window in hack-ROM rooms. Measure this in
  phase 4.

Not covered by the spike: a real browser (Chromium) and the VPS, only Node on the M2; menu paths
outside the demo script; the 6-button pad; SRAM saves past 2 MB.

### 3.2 Phase 2 status (2026-12-11): interpreted-ROM mode built

Uncommitted, in the `feat/netplay` working tree and the engine submodule (`nhl94-rollback`).

**Engine** (`segagenesisrecomp/runner`):

- `GameSpec.accept_interpreted_rom(rom, len, why, cap)`: a ROM that fails the identity check may
  still run, interpreted. The identity gate in `main.c` asks the game, and prints the game's
  reason either way.
- `genesis_set_rom_interpreted()` / `genesis_rom_interpreted()`; `genesis_force_interp()` is
  true for the named LLE build or an interpreted ROM. `g_rom_loaded_len` holds the image length.
- **Handler fix:** `m68k_interp_run_handler` now ends a handler at the RTE taken at its entry
  stack position, as the framed capsule does. It no longer counts JSR/RTS, which EA's
  `move.l (table),-(sp); rts` dispatch broke. This also makes the named LLE build run NHL94.
- Lobby identity: an interpreted run mixes `genesis-execution:interpreted:v1` into the content
  fingerprint, so interpreted and recompiled runs never share a room. The original ROM in the
  default build keeps its plain SHA-256 (deployed clients are unaffected).
- Host save files check the CRC of the loaded image length for interpreted ROMs.

**NHL94** (`game/`):

- `nhl94_accept_interpreted_rom`: a 1-4 MB image with the original reset vector ($FFFFF6 /
  $000200), the "SEGA" header, and every core hook contract intact. The reason line names the
  features that will be off. Anything else is refused with a reason, for example "An NHL 94 hack
  is 1-4 MB", "It does not start like NHL 94", or "It changes code the game needs ($0076C0 ...)".
- Roster packs are inactive on interpreted ROMs: a hack keeps its own teams. Previously the pack
  loader would have exited.

**Checks:**

- The original ROM is unchanged. Ten scripted configurations give identical state hashes to the
  binary before phase 2, and `builds_checks.sh` passes in full.
- `tools/roms/qualify.sh BUILD OUT ROM...` (with `NODE_DIR=` for wasm) qualifies a ROM. It
  requires: it boots interpreted; `demo.input` with the rollback probe has 0 divergences;
  `tools/roms/qualify_game.input` (60,000 frames: a whole head-to-head game, with intermissions
  and end screens) runs with no halt, crash report or declined floor run; and the wasm state hash
  equals the native one.
- The game script is the 8-pad `obs_long.input`, then pad 1 pressing C every 5 seconds. The
  original script forces 30-second periods through an option write in RAM, which Fight ignores
  (it keeps 5-minute periods and its own option store). It then waited at an intermission menu,
  which looked like a stall but was the script's timing. With the C presses, Fight reaches the
  third period by frame 35,000 and is back in the setup menus by 60,000.
- The upstream-sync gate (`tools/upstream-sync/gate.sh`) now qualifies AC 2025 and Fight natively
  when the samples are on the machine.
- Two-process rollback netplay on localhost: Playoffs with Position lock seats `home:C,away:C`
  and AC 2025 in Classic each played 4,000 frames with identical timelines and 0 desyncs.
  AC 2025 against the original ROM was refused (`mod_set_mismatch`).

**Qualification, all 11 samples: PASS** (native and wasm state hashes equal for every ROM; features
off as listed):

| ROM | Whole-game hash (native = wasm) | Features off |
| --- | --- | --- |
| Playoffs | `2AC60C5CECA26962` | – |
| NoWgtBug | `B9EDEA9B41E88B12` | – |
| Classic30 v2 | `893D292F1ECF4652` | – |
| 2022 vPO | `3B7AFD7B708BE158` | – |
| NHL20 v2 | `522B5168B8F97686` | – |
| AC 2024 | `0425AA025F410F69` | Position lock, Classic 2v2, builds |
| AC 2025 | `9D08E082104312CD` | zoomed views, Position lock, Classic 2v2, builds |
| NHL 2026 S | `FD01A628EAA21281` | Position lock, Classic 2v2, builds |
| NHL 2026 W | `C176181F1D2252E9` | zoomed views, Position lock, Classic 2v2, builds |
| Fight | `1783725D15010893` | Position lock, Classic 2v2, builds |
| Underground (4 MB) | `5298FAD993735BB4` | Position lock, Classic 2v2, builds |

Position lock, Classic 2v2 and builds are off on six hacks because they change `ReadJoyData` or the
option store. Phase 3 brings Position lock and Classic 2v2 back on all six (§3.3); builds stay off
on every sample, because their rosters are not the original's.

**Still open in phase 2:**

- The native launcher's ROM picker still asks for the original CRC. CLI, headless and the
  server pass. The picker and the web page's ROM import belong to phase 4.
- Menu paths outside the two scripts (season, playoffs mode, stats screens, the hacks' own new
  menus) and the 6-button pad.
- The named LLE build itself was not rebuilt. Interpreted-ROM mode runs the same code path.

### 3.3 Phase 3 status (2026-12-12): glue built

Uncommitted, in the `feat/netplay` working tree (no engine change).

**Private RAM moves on hacks.** `NHL94_RAMWATCH=1` (host-side diagnostic, `nhl94_spec.c`) counts
every guest write from `$FFDE00` to the top of RAM and prints the spans at exit, without the
boot-time clear. Over a whole game:

- The original and the 1 MB hacks write up to `$FFDEF6`. Classic30, NHL20 and NHL 2026 W also
  write `$FFDEF8-$FFDF1F` now and then (code at `$1E2B6C` / `$1EFC32`), and Fight, Underground and
  NHL 2026 S/W clear up to `$FFDF03`: inside our block.
- The stack reaches down to `$FFFEB6`. Nothing writes `$FFE340-$FFFEB5`.

So on an interpreted ROM the whole block moves up `$1100`, to `$FFF000-$FFF43F`
(`g_nhl94_priv_delta`, `NHL94_PRIV_AT()` in `nhl94_ram.h`; set at reset, the same on every peer).
The original keeps its addresses.

**Alternative contracts.** A contract may name an alternative group: a feature loses it only when
no contract of the group holds (`nhl94_hooks.c`). Two stand-ins bring Position lock, Classic 2v2
and 4v4 back on the six hacks that lost them:

- `$01A50E` (MusicVB, after `bsr ReadJoyData`), group with `$01A370`. AC 2024/2025 and NHL 2026
  S/W replace `ReadJoyData` with their own 6-button reader (`jsr $1FFB20`). Their reader runs; the
  seats' pad bytes then overwrite PadRaw1..4 in the same V-blank, before anything reads them. On
  the original the `$01A370` replacement already did it and this hook does nothing.
- `$0F7AC0` (ChangeOption, the `beq` after the store), group with `$0F7ABA`, with a **splice
  contract**: either `move.w d3,0(a2,d7.w); tst.w d2` is still in place at `$0F7ABA`, or there is a
  `jsr abs.l T` there and T's first 64 bytes hold those instructions in order with `rts` right
  after. Fight, Underground and NHL 2026 S/W moved the store into such a subroutine (rows above
  `$10` stored `$EA6` further on). The option rule (Line changes Off under Position lock, Players
  Four in Classic 2v2) rewrites the stored word and d3 after the store; the flags of `tst.w d2`
  stay.

**Saves.** An interpreted ROM saves to `NHL94-<CRC32 of the image>.srm`
(`GameSpec.sram_filename`). The web build mounts every cartridge as `NHL94.bin`, so before this
every hack would have shared (and overwritten) the original's save. The original keeps
`<rom name>.srm`.

**Builds** are off on an interpreted ROM whose rosters differ from the picker's table (all eleven
samples), with the reason "this cartridge's rosters are not the original's". The latch reads the
cartridge's records, so the picked name and the player in the seat would differ.

**Feature gates in the views.** Zoom checks the ZOOM feature and views/tags the VIEW feature, so a
failed `find3d` contract (AC 2025, NHL 2026 W) really means 1x. (Phase 3 first made views and tags
stand down on a 320 px screen; phase 3b replaced that, §3.4.)

**6-button pads** already pass through for 1v1: the seat's controller type is sealed into the
input and the ports emulate a 6-button pad. Under Position lock our pad bytes carry the standard
buttons; X/Y/Z reach a hack only from ports 1-2. (Fixed 2026-12-12 for the one 6-button reader
in the samples, §3.7.)

**Checks:**

- The original ROM: the ten A/B configurations give the same hashes as before phase 3, and
  `builds_checks.sh` passes (rb_probe 139 passes, 0 divergences; netplay timelines identical).
- `test_hooks.c`: every contract flipped inside/outside, with alternatives and splice spans in
  the expected verdict; AC-style own `ReadJoyData` keeps every feature, plus a changed MusicVB
  call loses Position lock; a Fight-style spliced store keeps every feature; a changed store
  register (both copies), no `tst.w d2`, no `rts`, or a `jsr` elsewhere loses it.
  `builds_checks.sh` now fails when `test_hooks` fails (it used to print the last line only).
- Movement: `lock4.input` (four seats, four directions) on the original, AC 2024, AC 2025 and
  NHL 2026 W: every seat moves the same way, including seat 2 on game pad 3, which only the
  `$01A50E` hook fills on these hacks.
- `lock2.input` stores Line changes Off on the original, Fight and NHL 2026 S (the menu default is
  On, so on the hacks only the `$0F7AC0` rewrite can have stored it). Underground's menus are
  slower and this script does not reach its options screen.
- `qualify.sh` with `LOCK=1` adds, when Position lock is available: a whole 6v6 game with 12 seats
  (lock active, virtual-pad input reached seats 5-8), a whole 4v4 game with 8 seats (4v4 frames
  counted by `NHL94_FORMAT_TRACE`), 12,000 frames under the rollback probe (0 divergences), and
  two processes in rollback netplay with seats `home:C,away:C` (identical TIMELINE digests). The
  upstream-sync gate runs it on AC 2025 and Fight.

**Underground needs its own script.** Its head-to-head flow adds a Name Entry screen for pad 2's
team, so the common script stopped there (the batch reported no virtual-pad input and no 4v4
frames: the games never left the menus). `qualify.sh` now takes `tools/roms/games/<CRC32>.input`
over `qualify_game.input` when it exists; `games/A113612B.input` enters a name with pad 2. Other
hacks with new menus get their own file the same way.

**The web build's roster check.** The browser build reads the build picker's table from the ROM
at run time and leaves it empty when the ROM's rosters are not the original's. The check treated
an empty table as a match, so on the web build builds stayed on for a hack: it wrote its tag block
in guest RAM and native and browser states parted (AC 2025 with 12 seats, frame 1200). An empty
team or a roster outside the original's map is now no match. Native and browser builds give the
same verdict.

**Qualification (`qualify.sh` with `LOCK=1`, 2026-12-12).** Every 2 and 3 MB sample and the 4 MB
Underground. "6v6" and "4v4" are the end-state hashes of the whole games with 12 and 8 seats.
Every row also had the rollback probe (0 divergences) and the netplay pair (199 identical
TIMELINE lines).

| ROM | game (1v1) | 6v6 (12 seats) | 4v4 (8 seats) | notes |
|---|---|---|---|---|
| AC 2024 | `0425AA025F410F69` | `9DFF2BEDEA249234` | `8AC6B68666E8DE3C` | |
| AC 2025 | `9D08E082104312CD` | `B22D9D3C73EACBB9` | `D1AFD51497624FF1` | zoomed views off |
| NHL 2026 S | `FD01A628EAA21281` | `C4D8A4C025A6400C` | `1ACDEF151448BF2E` | |
| NHL 2026 W | `C176181F1D2252E9` | `7A9B8744DC460C48` | `EF18A35E53176177` | zoomed views off |
| Fight | `1783725D15010893` | `D1CD8E0E189E5D39` | `F8969BD32617FA18` | |
| Underground (4 MB) | `FACB230CAF137EF9` | `ADD6B8551CAF061B` | `F629B261BC1BD366` | own script |
| Playoffs | `2AC60C5CECA26962` | `BB2159321A0C9A76` | `03312E87A4947D32` | |
| NoWgtBug | `B9EDEA9B41E88B12` | `5B618707E299D005` | `6964268AEFA81E6A` | |
| Classic30 v2 | `893D292F1ECF4652` | `7254D30785DD8711` | `8A35196BABFFCDAF` | |
| 2022 vPO | `3B7AFD7B708BE158` | `2320DA1282740489` | `82AD9237C600E0BE` | |
| NHL20 v2 | `522B5168B8F97686` | `C7AB370162279391` | `D65651E056A73B21` | |

The 1v1 game hashes are the phase 2 table's (phase 3 changed nothing a seatless game runs), except
Underground's: phase 2's script never got it past Name Entry.

**Native = browser.** The whole 12-seat game (Position lock, virtual pads) under Node (the wasm
build) ends in the same state hash as natively on all eleven samples (the 6v6 column), after the
roster-check fix above. The browser client variant (`gen_ninja.py` `play`, netplay on) builds.

**Still open after phase 3:**

- Underground's options screen is not reached by `lock2.input`, so its Line changes rewrite is
  unchecked (its store contract holds).
- 6-button pads under Position lock: X/Y/Z reach a hack only from ports 1-2 (fixed, §3.7).
- Builds on hacks (needs a picker table read from the cartridge; deferred, decision D5).

### 3.4 Phase 3b status (2026-12-12): wide-screen views

Uncommitted, with phase 3. The views already run the cartridge's own camera and `setvideo` on a
discarded clone, and a view image carries its own width, so most of the 320 px picture came for
free. What did not:

- **The camera clamp.** Our framing clamped Hpos to the original's ±60, which is right for 256 px.
  The cartridge's own follow routine is `cmp.w #m,d1; ble.w; move.w #m,d1` at `$00B0C6`; the
  original has m = 60, AC 2025 28 (60 - 32), NHL 2026 W 16. Views now read m from the cartridge
  (`game_hpos_max()`, `nhl94_view.c`), falling back to 60 - (width - 256) / 2 when that code is
  not there. With ±60 a 320 px view showed about 30 px of crowd past the boards.
- **Zoom** stays 1x while the screen is 320 px: the rink map is 384 px, so a wider window has
  nothing to show. (Both wide samples also fail the `find3d` contract, so zoom is off there anyway.)
- **Tags** measure from the image centre (`im->w / 2`) and the HUD from the bottom, so they needed
  no change.

Phase 3's stand-down (views and tags showing the game's own picture on a 320 px screen) is gone.

Checked with screenshots of AC 2025 and NHL 2026 W, two seats with their own views (home
unrotated, away rotated), in play and at a faceoff: boards and crowd where the game's own picture
has them, seat markers on their players, off-screen arrows at the edges, HUD intact. The original
ROM keeps m = 60: the ten A/B configurations give the same hashes.

Views are presentation only: AC 2025 and NHL 2026 W, 8,000 frames with two seats, end in the same
state hash with two views as with none (`33BC0E658012285E`, `F7E4130F9C452A95`).

### 3.5 Phase 4 status (2026-12-12): custom ROMs on the web

Committed as c2dca15 (lobby 35f9a7c). Gate passed in a local test (lobby, page and server
authority on this Mac, AC 2025 v3.9, 32 teams). The pre-deploy review changed several rules
below; §3.6 has them. Live since 2026-12-12.

**Profile in the browser.**
- `web/rom_profile.js` checks a ROM the way the engine does: size and header, the hook contracts
  (generated with the C table by `tools/hooks/gen_hook_contracts.py` into `web/rom_contracts.js`,
  so the two can't drift; `--check` covers both), alternative groups and splices.
- It also reads the name, the team count (TeamList at `$30E`) and whether player picks work.
- It gives the same verdicts as the native "ROM:" lines on the original and all 11 samples.
- Every sample allows every mode. Zoom is off on NHL 2026 W and AC 2025. Player picks are off
  except on NoWgtBug and Playoffs.

**Library.**
- IndexedDB `nhl94-web` v2 adds `roms` (SHA → bytes) and `rommeta` (SHA → name and profile).
- The "Get ready" card has an import button, a list with what each ROM plays and lacks, and
  Remove. SMD files are de-interleaved and an odd length is padded.
- The retail file stays where it was.

**Rooms.**
- The create dialog gets a "ROM" menu: the original, or a custom ROM from the library.
  - Modes the ROM can't play are disabled and marked "(not with this ROM)".
  - Rosters are the ROM's own (the Rosters row is hidden), and player picks are off (D5).
- The caps carry `nhl94.rom = {sha, name, size, teams}` and the room's `disc_fp` is the ROM's
  SHA-256.
- The lobby treats a room as a custom-ROM room only when the two agree. Its list row then carries
  `rom`, so the page shows a badge and lets a player without the original join.
- The page version is `web-10`.

**Passing the ROM (D1, D2).** The ROM always goes through the lobby server, whoever hosts.
1. The leader asks for an upload ticket (`rom_ticket` `want: upload`) and sends the bytes with
   `PUT /rom?t=<ticket>`.
2. The server checks the size (1–4 MB), "SEGA" at `$100` and the SHA-256 against the room's, then
   keeps the file in `ROM_CACHE_DIR` (0700, emptied at start).
3. Members ask for a download ticket (`want: download`; `rom_pending` until the upload is in) and
   `GET /rom?t=`. The page checks the SHA-256 before keeping the ROM.

The ticket rules:
- Tickets are single-use and last 120 s.
- Only the room leader may upload, and only for the room's own SHA.
- A room's leader sends the bytes once, even when the file is already cached for another room
  (§3.6: downloads are bound to the room); after that the room is not asked again.

The cache keeps a file while a room uses it, then `ROM_CACHE_KEEP_SECS` (3600 s), with at most
`ROM_CACHE_MAX_FILES` (24) files and `FILES_PER_ADDRESS` (3) per uploading address.

Start is refused while the room's ROM is not uploaded (`rom_not_uploaded`) or the caps and
fingerprint disagree (`rom_mismatch`). The page also disables Start and Ready until the bytes are
in hand.

**Server authority.** `spawn_host_child` copies the cached file into the authority's scratch
directory. `nhl94host.mjs` runs it only when its SHA-256 equals the caps' SHA (the original's CRC
check is skipped for these rooms) and only inside Node's permission sandbox (§3.6).

**Capacity.** I measured a server authority (Node wasm, headless, views off, no draw) for 18,000
frames. This replaces phase 0's estimate.

| ROM | Time | vs the original |
| --- | --- | --- |
| Original | 25.4 s | 1x |
| AC 2025 | 40.4 s | 1.59x |
| NHL 2026 S | 39.7 s | 1.56x |

- `capacity.rs` multiplies the host's base cost by `MATCH_COST_CUSTOM_ROM` (default 1.6) for
  server-hosted custom-ROM matches only.
- The room list's capacity carries `server_max_rom` / `server_why_rom` beside `server_max`: the
  largest custom-ROM room the server could host now. The page uses them for custom-ROM rooms
  (create dialog, room note, Start), and `server_max` when the lobby is older.
- Not yet measured on the VPS under real load.

**Deploy.**
- `nhl94-web.nginx` adds `location = /rom` (GET/PUT, 5 MB body, 12 requests a minute per IP with
  burst 4, no access log, no-store). §3.6 adds a site-wide limit, a connection limit and a body
  timeout.
- `deploy_host.sh` adds `ROM_CACHE_DIR` to the lobby's `.env`. Its preflight needs Node with the
  permission model (22.13+).
- The lobby needs the new build and the web the new page.

**Practice.**
- A "ROM" menu (first called "Cartridge") picks the original or a library ROM. Practice
  remembers the choice.
- The Play button is checked again when the mode or line-up changes.
- Also fixed: the practice canvas took the room page's 300 px chat-panel width off the picture.
  That squeezed it to a strip in a narrow window and moved it off-centre in a wide one.

**Results** (local: one lobby, the page in two browser origins, so two separate libraries).

| Test | Result |
| --- | --- |
| Server-hosted, 6 vs 6, browser leader imports and creates; second browser without the ROM joins ("Join and get it"); 2 scripted seats join and download | ROM uploaded once, every download SHA-checked. 4 seats, 4,000 frames each, `desyncs=0`. Authority: 0 repairs, interpreted, 39 of 41 contracts. Leader's browser: 60 fps (1,199 frames in 20 s), p99 frame 5.5 ms |
| Player-hosted, Classic 4 seats, browser leader hosts; second browser (ROM removed first) joins and downloads; 2 scripted seats | 4,000 frames each, `desyncs=0`, host 0 repairs. Host browser 60 fps (600 frames in 10 s on a 75 Hz screen), p99 2.3 ms |
| Headless (`e2e10.mjs`, 4 scripted seats, none with the ROM): server-hosted 6 vs 6 and player-hosted 4 vs 4 | 3,000 frames each, `desyncs=0` in all 8 seats |
| Lobby unit tests | 308 pass. New: rom_ticket rules, ROM cache (4), custom-ROM cost |

Not covered:
- **Two real networks.** The test was on one machine.
- **The VPS.** Both the 1.6x cost and nginx's `/rom` are untested there. (§3.6: deployed, live
  e2e passed; the cost under real load is still unmeasured.)
- **Interactive play.** Nobody played a match by hand on the hack in a room. The scripted pads
  and the CPU drove the matches.
- **Phones.**

### 3.6 Pre-deploy review and deploy (2026-12-12)

Before the deploy, the work had code, security and UX reviews. The fixes are NHL94Recomp
d00a9a0 and lobby 71fdb4d. They went live on 2026-12-12 as web release 20261212T090225Z.

**Lobby: ROM transfer.**
- *Downloads are bound to the room.* Knowing a SHA no longer fetches a cached ROM. A download
  ticket is given only to a member of a room whose own leader uploaded the bytes for that room
  (`room_ready`); until then the answer is `rom_pending`. A leader whose ROM is already cached
  for another room still sends it once, which proves they have it.
- Tickets:
  - one live ticket per member and direction (a new one replaces the old);
  - the ticket is checked before the body is read;
  - the body is read with a 60 s timeout.
- Refusals:
  - `original_rom` (422): the original NHL '94, which is never redistributed;
  - `rom_quota` (429): more than `FILES_PER_ADDRESS` (3) cached files from one address;
  - `too_big` (413) and `timeout` (408).
- Concurrent uploads write unique `.part` files.
- `GET /rom` adds `Content-Disposition: attachment`.
- *The cache directory.* At start the lobby empties `ROM_CACHE_DIR` of its own files only
  (`<sha>.bin`, `.part`). A directory that holds anything else turns custom ROMs off with a
  warning and is left alone.
- *Telling the page.* `welcome` carries `custom_roms`, and when it is false the page offers no
  custom ROM rooms. Start in such a room is refused with `rom_off`.
- Room-list ROM names pass the same name filter as room names.

**Lobby: server authority sandbox.**
- The authority runs under Node's permission model: `--permission`, read access only to the
  launcher, its scratch directory, `launch_env.js` and the roster packs, and write access only to
  the scratch directory.
- `--allow-net` is added only when the Node version knows it (v25+). Older Node does not
  restrict the network, so the VPS's Node 22 runs with `allow_net=false`.
- The ROM is copied into the scratch directory (`<host_log_dir>/scratch-<room>-<session>`, 0700),
  which also closes a check-then-use race on the cache file. The directory is removed when the
  authority exits, and leftovers older than 6 h are pruned.
- `NHL94_HOST_SANDBOX` (default on; `0` turns it off): without the sandbox, custom-ROM rooms are
  never server-hosted.

**nginx `/rom`.**
- A site-wide ceiling (120 requests a minute), 2 connections per address and a 15 s body
  timeout. Refusals are logged at info level.
- No `add_header` in the location, so the server's security headers apply.

**Web.**
- ROM transfer:
  - a 10 s reply timeout and up to 12 retries with backoff, then a "Try again" button;
  - `rom_pending` polls every 3 s with a waiting text that names the leader;
  - downloads are SHA-checked;
  - a new leader uploads after downloading;
  - Ready and Start wait for the ROM.
- IndexedDB: one cached connection, and a message when another tab blocks the upgrade.
- Texts: plain-language import errors (size, header, unzip, patch first), the profile line
  ("Plays: … · Not available: …"), "Download and join". Importing the original as a custom ROM
  makes it the game file. Remove asks first. A "What's new" entry was added.

**Engine.**
- Views read the Hpos clamp at `$00B0C6` (the operand, not the opcode). Retail still gives 60.
- Rink-plane reads are bounds-checked against the ROM.
- A mapped ROM whose team table is empty is not a roster match, so builds stay off.

**Checks.**
- Lobby: 312 tests pass.
- Local server-hosted, sandboxed:
  - AC 2025 6 vs 6 with 4 players: 0 desyncs;
  - `builds_checks` ALL OK;
  - the sandbox denies reads of `/etc/passwd` and `~/.ssh` and writes outside scratch.
- Live, scripted players, after the deploy:
  - AC 2025 server-hosted 1 vs 1: the ROM uploaded and downloaded, the authority ran sandboxed
    on Node 22, 2,400 frames, 0 desyncs, 0 holds;
  - the original server-hosted 4 vs 4 with 3 players: 0 desyncs, 0 holds;
  - scratch directories removed.

**Still open.**
- 6-button pads under Position lock: fixed in §3.7, with Y on the web page.
- Online, the 2nd-4th person at one computer sends 8 buttons (the wire's extra-pad byte), so
  their Y does not travel; the first person's does.
- Alternative and splice contracts could be checked more tightly.
- If the lead moves before the upload, the new leader must have the ROM to send it.
- Two real networks, interactive play, phones, and the VPS cost under real load.

### 3.7 6-button Y under Position lock and Classic 2v2 (2026-12-12)

**What the hacks do.** Five samples (NHL 11 from its .bps, AC 2024, AC 2025, NHL 2026 S and W)
carry the same 6-button reader, byte for byte. Their release notes call it goalie control:
"pressing (Y) with a six-button controller" takes control of the goalie at once. `ReadJoyData` (`$01A370`) is `jsr $1FFB20`. The port read at
`$1A49A` calls `$1FFBC4`, which reads the 6-button protocol. The reader gives meaning to Y only.
While a pad holds Y, the pad's byte reads B pressed (`bclr #4`), and that pad's B-hold timer
byte keeps bit 0 only (pads 1/2: `$FFBF06/7`, pads 3/4: `$FFBF08/9`). X, Z and Mode are unused.
The other samples keep the original reader.

**Why it failed.** When seats or Classic 2v2 own the pads, our `read_joy_data` writes
PadRaw1..4 from the seats after the hack's reader (MusicVB `$01A50E`).
- The hack reads only the two ports, so Y reached only seats 0 and 1.
- Our PadRaw then dropped the B that Y gave them.

**The fix** (`nhl94_seats.c`, "a hack's 6-button Y"):
- *Detection.* The reader is recognised by CRC32 of `$1A370` (16 bytes), `$1A498` (8) and
  `$1FFB20..$1FFC66`. The log says "this ROM's 6-button reader".
- *Real pads.* Every seat's own Y (bit 9 of its sealed pad) gets the reader's meaning on the pad
  that seat plays: B in its PadRaw byte, and the timer rule on its pad. Inside a virtual-pad swap,
  pads 3/4's timers are in the parked copy.
- *Virtual pads.* Seats 4-11 get the rule when they are swapped in.
- *Calls for the pass.* Y also calls for the pass, as B does; Y while B is held is no new press
  (`call_bits` reads Y as B).
- *Classic 1v1.* With no seats the hack's reader runs alone and sees Y only on a 6-button port.
  `classic_six_y` (MusicVB hook) gives pads 1-2 the same meaning from the sealed pads, so Y also
  works when the session's ports are 3-button (a server-hosted room's authority).
- *Other ROMs.* Nothing changes on the original or on other hacks.
- *Classic 2v2* turns 4 Way Play on, so the hack's own burst reads port 1 for pad 1. A native
  6-button pad on seat 0 also applies the timer rule to pad 1 while another seat plays it, until
  the next whistle's map. Web pads never do: their ports stay 3-button (below).

**Engine.** Input scripts take X, Y, Z and MODE (`input_script.c`; 12-bit masks). They reach
players 1-2 only on a 6-button port, and players 3-12 as given.

**Checks.**
- AC 2025, 12 seats: Y on seat 2 (pad 3) and seat 6 (virtual) gives the same PadRaw byte and
  timers as B. Before the fix Y did nothing.
- Y pressed on and off for 4,500 frames under the rollback probe: 149 passes, 0 divergences.
  Native and wasm give the same state hash.
- Without Y, the state hashes match the previous binary: the original with 4 and 12 seats, and
  AC 2025 with 12 seats.
- `builds_checks.sh`: ALL OK.
- The script parser unit test covers Y and MODE.

**Web page.** `rom_profile.js sixButtonY` finds the same reader by the same CRC32s (the ROM
profile has `sixY`, profile version 2). For those cartridges only:
- The controls show a row "Y (take control of your goalie)" (keyboard S, P2 keyboard Period,
  gamepad Y / Triangle) and a help line (`initPlayers().setY`: practice from the chosen ROM,
  rooms from the room's ROM). Online the row is on the first person's card only, and the help
  says so. "Set up gamepad" asks for Y too.
- `writeKeysIni` writes `pad_type = 2` (engine `PAD_3BUTTON_EXTRAS`): the console's ports stay
  3-button, so the hack's own reader never sees a Y and only our glue applies it, the same in
  every mode; the gamepad shortcuts are the 3-button ones. X, Z and Mode are unbound.
Every other cartridge: no Y row, `pad_type = 0`; a Y bound to a shoulder or stick click does not
turn off quicksave or the view hotkeys there. People not playing get `pad_type = 0`.
Y's new defaults never take a key or button somebody saved for another row (saved rows first;
a taken S falls to a free spare key, a taken Triangle to none).

**Checks, part 2** (before the review, when the web page still wrote `pad_type = 1`):
- Classic 1v1 on AC 2025, Y held: PadRaw1 reads B and the timer is 0, both offline (6-button
  port) and in a 2-process rollback match with 3-button ports pinned (`GENESIS_NET_PAD_TYPES=0,0`).
  The peer that did not press Y saw the same; TIMELINE identical, 0 desyncs.
- Native == wasm with Y in Classic 1v1 and in 12-seat Position lock.
- Browser practice: the Y row shows; AC 2025 writes `pad_type = 1` and logs the reader; the
  original writes `pad_type = 0` and `original` shortcuts.

**Review (code, security, UX; 2026-12-12).** No security issue (guest addresses are bounded,
detection is not a trust boundary, no ini injection). Fixed from it: the web 6-button ports
(the Classic 2v2 quirk above and lost gamepad shortcuts) replaced by `pad_type = 2`; stale
`pad_type` for people not playing; new defaults taking saved keys; `camera_key = undefined`;
Y counted against shortcuts on every ROM; Y+B making a second pass call; a Classic 2v2 seat map
byte above 12 (now no seat); the Y row on every ROM, its label and help text.

**Checks, part 3** (after the review):
- The original and AC 2025 without Y: state hashes identical to the build before Y (4 and 12
  seats, Classic 1v1).
- AC 2025, `pad_type = 2`, Y held, Classic 1v1: B and the timer rule, offline and in a
  2-process rollback match whose session pinned 3-button ports by itself; 0 desyncs.
- Native == wasm (Classic 1v1 and 12-seat lock with Y); rollback probe 149 passes, 0 divergences.
- Browser: practice shows the Y row for AC 2025 only; a room on AC 2025 shows it on the first
  person's card only, with the online line; leaving the room hides it.

**Not covered:** Y online for the 2nd-4th person at one computer (8-bit extra pads on the wire).
The bus's 6-button emulation is no longer used by the web page.

## 4. Decisions for the owner (decided 2026-12-12)

- **D1: passing the ROM along.** Decided: the room creator's browser sends the ROM to joiners who
  lack it (not "everyone brings the file"). The joiner checks the SHA-256 before keeping it. This
  distributes ROM bytes between players, as the roster packs already do with roster data.
- **D2: server-hosted rooms.** Decided (revised 2026-12-12): custom ROMs in both server-hosted and
  player-hosted rooms. For a server-hosted room the creator's browser uploads the ROM to the server
  for that room (as D1 sends it to joiners); the server holds it only while needed. (The first answer,
  player-hosted only, was withdrawn: it would have tied custom ROMs to W2 direct connections.)
- **D3: first-release scope.** Decided: class P up to 4 MB and 32 teams. EVO-style (class M) later.
  Wide-screen views are to be looked into (phase 3b), not left to "later".
- **D4: features that the ROM's own patches overlap.** Decided: our features win where they hook,
  and the import card says so.
- **Builds on hacks:** off where the cartridge's rosters differ from the original's, for now.
- **ROM priority:** none; the 11 samples stay the qualification set.

## 5. Risks

- **Interpreter speed.** Measured in §3.1 (1.56× in wasm without drawing). What remains is slow
  phones during long rollback replays, and server capacity. The hybrid (§2.3) and §2.6 are the
  fallbacks.
- **Interpreter → native transitions** combined with EA's dynamic return slots (`addq #4,sp`
  dispatcher exits, `pea Cont; bra`). Cosim must cover them before netplay.
- **Determinism.** Every seat and the authority must pick the same dirty set and the same paths.
  The profile is a pure function of the ROM bytes plus the build, and the content fingerprint
  already includes the ROM SHA. Add the profile version.
- **Hidden RAM use by hack code** outside our blocks. Qualification catches the frames it runs; it
  can miss a menu path nobody visits.
- **Hacks that read ROM data our glue also rewrites** (roster sets, builds). Gate those per class.

## 6. Credits

The disassembly this work builds on, and its expansion notes (`NHL94Genesis/docs/EXPANDING_THE_ROM.md`),
are by abdulahmad and contributors. The README already carries the required credit. Community
references used:
- NOSE4Web (nhl94dotcom, GPL-3): patch catalogue, offsets, size conventions.
- chaos's `nhl94-patches` (MIT): the 3/4 MB expander and SRAM switching.
- Europia79/NHL94: patch archives.
- smozoma: the weight-bug research.

Any shipped importer that reuses their catalogue data must keep those licences and credits.
