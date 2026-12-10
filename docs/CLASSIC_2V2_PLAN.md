# Classic 2v2: up to four humans, two per team, cartridge control

Status: **live since 2026-12-09** (page web-8; see "Implementation" at the end).
Since 2026-12-10 the 2 vs 2 room is the four-seat Classic room, and people at one
computer can share it ([LOCAL_PLAYERS_4_PLAN.md](LOCAL_PLAYERS_4_PLAN.md)).

Scope: 2 vs 2, and from the start also 2 vs CPU, 2 vs 1, 1 vs 1 and
1 vs CPU, all from one four-seat Classic room (see "One room, any lineup").

"Traditional" 2v2 is the cartridge's own four-player game: two humans per
team, each running the skater nearest the puck and switching with B, exactly
as on a console with EA's 4 Way Play adaptor. It is not Position lock (one
fixed position per seat), and it is not the community's "2on2 ROMs", which
cut the number of skaters on the ice (see "Out of scope").

## 1. How the community plays it

Sources: the nhl94online.com getting-started page, the forum's RetroArch
netplay guide, the King of '94 / NYC / SoChel94 rule pages, the NHL '94
manual, libretro netplay docs (links at the end).

- **Online play is overwhelmingly 1v1.** Every league (classic, GDL,
  Dynasty, Blitz...) is 1v1. 2v2 with four humans shows up at live events
  (King of '94, consoles side by side) and as occasional brackets (a King of
  '94 "SEGA 2on2" round robin, 2022). No written 2v2-specific rule set was
  found.
- **Stack:** the community's packaged RetroArch with Genesis Plus GX,
  rollback netplay over the RetroArch relay, Discord to find opponents. For
  four players each peer requests pad slots ("Request Device N") and the
  core's port 2 is set to the EA 4-WayPlay device. Several forum reports say
  this is fiddly: the device option missing on some builds, old GPGX builds
  ignoring players 3-5 in netplay, same exact ROM/core/version on every
  peer, pausing ~10 s drops the session, recovery is the host re-hosting from
  a save state. Rollback "rewinds" get worse with every extra peer.
- **Settings borrowed from 1v1 rules:** 5-minute periods, offsides off,
  penalties on, line changes off, manual goalie allowed (optional), goalie
  pull allowed, coin flip for teams, restart from the last score on a
  disconnect.
- **Cartridge semantics (manual + disassembly, verified):**
  - Players = **Four**: pads 1 + 3 home, pads 2 + 4 away. **Three**: pad 3
    joins pad 1's team (2 vs 1). **Two - Teammates**: pads 1 + 2 together
    vs the CPU.
  - Star colours: pad 1 dark blue, 2 hot pink, 3 dark green, 4 yellow;
    off-screen arrows per human.
  - B on defence takes the skater nearest the puck, skipping one a teammate
    already controls: two humans never share a skater. Whoever presses first
    gets the nearest.
  - Passes: the receiver goes to the passer's pad; C one-timers work between
    the two humans.
  - Loose puck: only pads 1 / 2 are handed a skater by a loose puck; pads
    3 / 4 must press B (collide94.asm). A known cartridge quirk; keep it.
  - Goalie: B never selects him; B-hold takes him in manual goalie mode.
  - Faceoffs: pad 1 / pad 2 take them.

## 2. Where we are

- The engine emulates two plain ports (`genesis_bus.c` `io_read`,
  `sim_step.c` pushes `pad[0..1]` only). No 4 Way Play, so
  `Detect4WayPlay` (`fourway94.asm`, called from `Begin`) finds nothing,
  `FourWayPlay` ($FFD046) stays 0 and the Players menu never offers
  Three / Four.
- Our `ReadJoyData` replacement (writes `PadRaw1..4` from
  `genesis_sim_pad(0..3)`) only runs when a seat list is set
  (`nhl94_seats.c` hook switch: `if (!nhl94_seats_count()) return 0`).
  Classic keeps the cartridge's own 2-pad read.
- So a 4-seat Classic room today: seats 3 / 4 send input that never reaches
  the game. That is why the web `MODES['2v2']` entry
  (`web/launch_env.js`, `control: 'classic', seats: 4`) exists but its create
  option was removed from `web/index.html`.
- What already fits: lobby rooms take 2-12 slots; seat k = logical pad k+1,
  so the default seat order (host home, first guest away, ...) is exactly the
  cartridge's 1+3 home / 2+4 away; `drop_pause_orphan` already handles a
  pad 3 / 4 pause through `pausepad`; the `updateplayers` pad 3/4 swap code
  is the cartridge's and runs unchanged.
- The cartridge touches the controller ports in only two places:
  `Detect4WayPlay` and `ReadJoyData`. Both are hookable; nothing else needs
  port emulation.

## 3. Design

**Emulate the adaptor at the game level, not in the bus.** Two hooks in
`game.toml`, both gated on a new Classic-4 mode:

| site | routine | action |
|---|---|---|
| `Detect4WayPlay` | fourway94.asm | replaced: `FourWayPlay := 1`, rts (no port pokes) |
| `ReadJoyData` ($01A370) | sound94.asm | the existing `read_joy_data` path, now also on in Classic-4 |

Bus-level 4 Way Play emulation (port 2 select codes $0C-$3C, read through
port 1) would be more faithful but is engine work, needs both ports' TH
timing right, and buys nothing over the hook since no other code reads the
ports. Keep it as a fallback if a later ROM (e.g. NHL 95/96 support) needs it.

**Mode and session image.** Classic-4 is a control mode of its own, not a
seat list: `nhl94.seats=classic4` in the session image (fits the 48-byte
field; old builds refuse an unknown value rather than play a 2-pad game).
`nhl94_seats_adopt` / `image_seats` parse it; `nhl94_seats_count()` stays 0,
so none of the Position lock hooks (enforce, refused `setc1player`,
`doinput` remap, virtual pads) turn on. A predicate such as
`nhl94_classic4()` gates the two hooks above. Launcher: Mods -> Gameplay ->
Control mode gains **Classic, 4 pads** (`game/nhl94_mode.c`); env
`NHL94_SEATS=classic4` for scripts and the web launcher.

**One room, any lineup.** A Classic room always has four seats (pads 1-4)
and the lineup is simply who sits where; there are no separate 2 vs CPU /
2 vs 1 modes:

| humans seated | plays as |
|---|---|
| pad 1 + pad 3 (home), away empty | 2 vs CPU |
| pad 1 + pad 3 vs pad 2 | 2 vs 1 |
| pad 1 vs pad 2 | 1 vs 1 |
| pad 1 only | 1 vs CPU |
| all four | 2 vs 2 |

A team with no human is a CPU team, exactly as the cartridge's One - Home
leaves pad 2 at team 0. The room may start with open seats (as lock rooms
do), and a seat taken at a whistle turns e.g. 2 vs 1 into 2 vs 2.

**Players setting.** Always **Four** in Classic rooms: preselect it (write
`OptNOP` once after `Begin`) for every Classic room, any seat count. Do
not map lineups onto the cartridge's own Two - Teammates / Three: those
assume pads 1 + 2 together (Teammates) or a fixed pad 3, which does not
match our seat order (seat 2 is away). The host can still change it in the
menu; the absent-pad rule below then overrides `contNteam` for empty seats
whatever was chosen.

**Absent and late humans (the Classic drop-in rule).** In Classic an empty
pad still owns a skater who then stands still. Rule: every frame, a pad
whose seat is not in `human_mask` gets `contNteam := 0` (its skater released
as `restorepl` does, same as the lock's release path), and gets its team
back (1 for pads 1/3, 2 for pads 2/4) once present. Reads only RAM + sealed
input, so rollback-safe. The same rule gives every lineup in the table
above, at kickoff and after drops. Join admission stays at a whistle
(DROPIN stage C).

**Pads 1 / 2 first.** The cartridge gives loose pucks and faceoffs only to
pads 1 and 2 (`collide94.asm`, `ResetAndSelectPlayers`). A team whose only
human is on pad 3 / 4 would never get a skater from a loose puck. So each
team's first human must be on pad 1 (home) / pad 2 (away):

- waiting room: a lone home human taking pad 3 is moved to pad 1 (same for
  away 4 -> 2); "Take" on pad 3 / 4 only once pad 1 / 2 of that team is
  filled, or the move happens on its own;
- in game: if pad 1's human leaves while pad 3's stays, swap the two pads'
  seats at the next whistle (a seat->pad remap in `read_joy_data`, sealed
  per tick, so rollback-safe), or accept pad 3 playing without loose-puck
  pickups until a whistle. Recommended: the remap.

**Pause and leaving.** Existing `drop_pause_orphan` covers pads 3 / 4. Web
Leave / Esc and in-game chat need no change.

**Presentation.** Classic uses the shared cartridge camera (one console,
everyone sees the same screen): no per-seat rotation, no follow camera, no
extra marker; the cartridge's four star colours and off-screen arrows are the
identification. The waiting room labels seats "Home - pad 1 (blue)",
"Away - pad 2 (pink)", "Home - pad 3 (green)", "Away - pad 4 (yellow)" via
`nhl94_seats_label` for the classic4 image, so "Take" a seat = pick team.

## 4. Work items

1. **Hooks + mode (game).** `nhl94.seats=classic4` parse/emit/adopt,
   launcher option, env value; `Detect4WayPlay` replacement; `ReadJoyData`
   gate widened. Offline check: 4 scripted pads (`PLAYER 1..4`), Players =
   Four, each pad drives its own skater, B switching between teammates,
   pass to the teammate pad, one-timer between humans, star colours.
2. **Absent-pad release.** The `contNteam` rule above; offline checks for
   every lineup in the table at kickoff (2 vs CPU, 2 vs 1, 1 vs CPU), and
   pad 4 unplugged mid-game (its skater goes AI, comes back on reconnect).
   Verify an all-CPU team under Players = Four behaves as under One - Home:
   line changes, goalie AI, faceoffs, stats.
3. **Players preselect**: Four in every Classic room.
4. **Pads 1 / 2 first**: waiting-room seat moves, plus the in-game
   seat->pad remap when pad 1 / 2 leaves and pad 3 / 4 stays.
5. **Seat labels** for classic4 (`nhl94_seats_label`).
6. **Native netplay check.** 4 peers in a lobby room (two machines with two
   clients each is fine); rollback determinism under `GENESIS_NET_*` lag
   injection; drop + rejoin a pad 3 / 4 seat.
7. **Web.** Restore the "2 vs 2 – two per team, cartridge control" create
   option; `MODES['2v2']` launches with `NHL94_SEATS=classic4`; help text
   (B switches to the nearest skater, teammates never share one, loose pucks
   go to pads 1/2, empty seats are CPU). Starting with open seats allowed;
   one "Classic" mode with 4 seats can replace the separate `1v1` entry
   (keep `1v1` as an alias for old room caps). Server-hosted authority: 4 seats + authority slot, same
   match budget as a 4v4 lock room (check `dynamic-capacity` costs; the sim
   is the same, only input fan-in grows).
8. **Thin-guest load test** with 4 guests per room (`loadtest.mjs`), then
   deploy behind the usual rollback target.
9. **Docs.** PLAYER_LOCK.md "Configuration" (third control mode), BUILDS.md,
   this file -> status.

Items 1-2 are the core (one sitting); 3-5 are small; 6-8 are verification
and rollout.

## 5. Options and later

- **Room settings preset "League"** (5-min periods, offsides off, penalties
  on, line changes off) applied through the setup menu options, if/when
  rooms get a settings preset at all; today the host sets them in the menu.
- **Loose-puck fix for pads 3 / 4** as an opt-in toggle. Default off:
  cartridge-faithful is the point of "traditional".
- **2v2 automatch queue** in the lobby (automatch is 2-only today):
  pairs of solos into a 4-seat room, or a duo queue. Only if there is demand;
  the community finds 2v2 games by arrangement on Discord.
- **Mixed modes**: Classic pads + Position lock seats in one game (e.g. a
  locked goalie per team with two Classic skaters) — a real design question
  (who owns switching), defer.

## 6. Out of scope

- **"2on2" ROM format** (2 skaters + goalie a side). That is a skater-count
  format like our 4v4 (`FOUR_ON_FOUR_PLAN.md`); a 3v3 / 2-skater format
  would reuse that work, not this one.
- Bus-level 4 Way Play / Sega Team Player emulation (see Design).

## Sources

- https://nhl94online.com/html/getting-started.php
- https://forum.nhl94.com/index.php?/topic/18461-how-to-netplay-over-retroarch/
- https://nhl94.com/kingof94/rules.html, https://nhl94.com/nyctourney/rules.html,
  https://www.nhl94.com/sochel94/rules.html
- https://www.vice.com/en/article/nhl-94-is-still-playing-hard-online-thanks-to-these-superfans/
- https://kingof94.challonge.com/ko94_7_sega_2on2 (title/date only)
- NHL '94 manual, "Playing as Teammates" / 3-4 players:
  https://archive.org/download/SEGACDManuals/NHL%20%2794%20%28USA%29_text.pdf
- https://docs.libretro.com/guides/netplay-multiple-controllers/
- https://retropie.org.uk/forum/post/45704,
  https://forums.libretro.com/t/netplay-with-three-players-on-two-computers/647
- Disassembly: `engine/fourway94.asm`, `front/optsetup94.asm` (PlayersValues,
  OptionLimits4Way), `engine/setup94.asm` (`FigureJoy`), `logic94.asm`
  (`updateplayers` pad 3/4 swap, `passto`), `chgplayer94.asm`,
  `collide94.asm` (loose puck).

## Implementation (2026-12-09)

Game (`game/nhl94_seats.c` section "Classic 2v2", `nhl94_ram.h`,
`game.toml`, `nhl94_mode.c`):

- Mode: session value `nhl94.seats=classic4` (6v6 only; no `p<N>:` marker,
  so an older build refuses it). Local sources `NHL94_SEATS=classic4`,
  `--seats classic4`, launcher Mode "Classic, 4 pads" (ini `mode = classic4`;
  picking it forces Format 6v6, Format 4v4 switches it back to Classic).
  `nhl94_seats_count()` stays 0; `nhl94_classic4()` gates everything.
- Hooks: `Detect4WayPlay` ($0F6D5E) replaced (FourWayPlay := 1);
  `ReadJoyData` replaced through the seat->pad map; `updateplayers` runs
  `c4_enforce()`; the option store forces Players = Four (6; 10 in the
  playoff list); `GameSetUp` ($0F739E) and `GameOver` ($0172C8) clear the
  map (one game's map never leaks into the menus or the next game).
- Guest RAM: `$FFE310` u8[4] pad -> seat+1 ($FF nobody, 0 unset = identity),
  `$FFE314` u16 admitted seats. Map and admissions change only at a stoppage
  (whistle / faceoff, not during a penalty shot or shootout); a seat that
  leaves stops at once.
- On a remap, skaters follow seats, and the per-pad slots the cartridge's
  own pad 3/4 swap moves (lj, B/A hold timers, PadControlBits nibble) move
  with the seat; a pad left without a seat is reset to idle. goaliemode is
  per team in the cartridge, so it needs nothing.
- Waiting-room labels for classic4 images ("Home - pad 1 (blue)" ...).

Web (`web/launch_env.js`, `app.js`, `index.html`): "2 vs 2" create option,
`MODES['2v2'].control = 'classic4'` -> `NHL94_SEATS=classic4`, seat labels,
help text, a "Take seat" button (the lobby's own `seat_move`: a player moves
itself into an empty seat). In a room a player's browser hosts, the lobby only
accepts the host at seat 1, so the leader there stays home on pad 1 and only
the others move; in server-hosted rooms everyone can. Page version web-8.
Pages read the lobby's seat lists by each entry's `slot` (`seatTable` in
launch_env.js): the lobby sends only occupied seats, and indexing by list
position put everyone after a gap one seat too early (also for the launch's
occupied mask and the direct-connection handover).

Tests (offline, `tools/seats/run1.sh`, scripts `tools/seats/classic4_*.input`,
generator `gen_classic4.py`; `classic4_periods.input` plays a whole game with
START taps): every lineup passes with no shared skater, no stray joystick
flag and no team mismatch; drop / rejoin through `GENESIS_SIM_TEST_ABSENT`;
one admission per game over a full game; rollback probe (30:8) PASS with
zero divergences up to 16000 frames including leave / rejoin; Position lock,
Classic and `NHL94_SEATS=off` state hashes identical to the pre-change build.

Found while testing: the faceoff set-up (`puckfaceoff2` -> `forceblack`)
runs ~35 V-blanks inside one `updateplayers` pass, so no game state may be
inferred from "updateplayers has not run lately".

Open:
- A real 4-peer netplay session (native and web, lag injection), and a web
  room end to end (Take seat, Start with open seats, server-hosted).
- Web Start needs at least one other human, so a lone player cannot start
  1 vs CPU online (offline practice covers that).
- The lobby's `move` clears every ready flag; re-arm seen in code, not live.
