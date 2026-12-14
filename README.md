# NHL 94 Online

*NHL Hockey '94* (Sega Genesis, 1993) played online in a web browser, the way
EASHL plays: **every person controls one player on the ice for the whole game**:
a center, a winger, a defenseman or the goalie. Up to 12 people (6 a side), and
the computer plays every spot nobody takes, so 1v1, 3v2 or a full 6v6 all work.
There is also **Classic**: the cartridge's own game, where you run the whole
team, 1 vs 1 or the four-player 2 vs 2. Up to four people can play from one
computer. There is no login.

The game is a static recompilation of the original cartridge: the original game
logic, translated to C and compiled to WebAssembly for the browser (and to native
code for desktop builds). You need your own copy of the ROM. None is included,
and the page never uploads yours.

This is an unofficial fan project, not affiliated with or endorsed by EA, the
NHL or the NHLPA.

## Where it comes from

This project stands on other people's work. The short version:

| Part | Made by | What it gives this project |
|---|---|---|
| [NHL94Recomp](https://github.com/Mhopkinsinc/NHL94Recomp) | McMarkis (Mhopkinsinc) | The recompiled game itself: the configuration that turns the cartridge into C, playable with the original controls |
| [segagenesisrecomp](https://github.com/mstan/segagenesisrecomp) | Matthew Stanley | The Genesis recompiler and runtime (68000 to C, VDP, sound, input), the original rollback netplay integration |
| [recomp-net](https://github.com/RetroPortingToolKit/recomp-net), [recomp-net-server](https://github.com/RetroPortingToolKit/recomp-net-server), [recomp-ui](https://github.com/RetroPortingToolKit/recomp-ui), rbengine | RetroPortingToolKit | The netplay library (peer rollback, lobby client, NAT traversal), the lobby server, the desktop launcher UI |
| [NHL94Genesis](https://github.com/abdulahmad/NHL94Genesis) | abdulahmad, with chaos, StaticEck, McMarkis and Drezz | The reverse-engineered game source: how NHL 94 works inside, which every change here relies on |
| *NHL Hockey '94* | its original developers | The game |

The features in "What this project adds" below are built on top of those
projects. Changes to the engine, the netplay library and the lobby server are
commits on top of their upstream versions; this snapshot does not carry the
history, so the upstream repositories are the reference for what they contain.

## Playing in the browser

The site has two pages:

- **The lobby** (`index.html`): pick your ROM once (it is checked and kept in
  your browser's storage), set your name, then create a room or join one. A
  room's **invite link** brings a friend straight into it.
  - Modes: **Classic** (the cartridge's control: you run the whole team; 1 vs
    1 or 2 vs 2 in one four-seat room), **4 vs 4** and **6 vs 6** (one position
    each). Choose your seat or position, and in 4 vs 4 / 6 vs 6 your player
    "build", in the waiting room, then press Ready. Any seat nobody takes is
    played by the CPU.
  - **Local players:** **Add local player** seats up to three more people at
    your computer, each on a gamepad or the keyboard (at most two humans a side
    in Classic). A match still needs a second computer; alone in a room,
    **Play on this computer** opens the same teams in Practice.
  - The room creator chooses the **rosters** (below) and who runs the match:
    **this server** (no player is the host, best for big rooms) or **my
    browser**. The page shows how busy the server is; when it is full, a room
    can wait or be hosted by its leader's browser. A browser-hosted room can
    use **direct connections (beta)**: each guest's browser connects straight
    to the host's over WebRTC instead of through the server's relay, falling
    back to the relay when that does not work. Players in such a room can see
    each other's IP address.
  - The room's leader can hand the lead to another player, and the others can
    ask for it (it passes if the leader does not answer in 30 seconds). The
    leader can also remove a player from the room.
  - **Play the CPU now:** one click opens a Classic room the server hosts and
    starts it against the CPU. The room stays in the list: whoever joins waits
    in a free seat, and the player gets a "New match with …" button that ends
    the CPU match and takes both back to the room. If the match ends another
    way (the player leaves, or the game ends), the one who waited leads the
    room and can start at once.
  - In a match the room's chat stays beside the game (it can be hidden), and
    **Esc** or **Leave match** goes back to the lobby.
- **Practice vs CPU** (`offline.html`): any mode against the CPU, with any
  position, any player and either rosters, for one to four people at the
  computer, no room needed.
- **Testing** (`test.html`): a checklist for testers. While you play, the page
  keeps the frame timing and sound numbers in your browser; when you send a
  test from this page, they go with your answers.

Controls: the keyboard or a gamepad, both changeable on the page in the
**Players and controls** panel (one card per person at the computer), including the
camera and zoom keys. A gamepad shows up after its first button press; for one
the browser has no layout for (many Sega-style USB pads), **Set up gamepad** asks
for A, B, C, Start and Up once, and **Three-button layout** sets A, B and C to
Xbox/PlayStation buttons or a Sega-style pad in any order. F3 shows a small performance and network display.
The desktop builds also take pads SDL has no mapping for, and ship the community
`gamecontrollerdb.txt` beside the game.

Custom ROMs: import an NHL ’94 hack (1 to 4 MB) on the page. A check on import says
which modes it can play; a room passes it on to the players who join, and practice
plays it too. Hacks whose 6-button **Y** takes control of the goalie (NHL 11, the
2024 and 2025 AC editions, NHL 2026) get a Y row in the controls; it works in every
mode, including Position lock.

Four settings are worth knowing:

- **Rosters**: **Original (NHL 94)** (the default) or **Legion of Doom (NHL
  97)**, the 1996-97 rosters. A room uses one set for everyone; see "Other
  seasons' rosters" below.
- **Timing: Smooth play** (the default) gives the game's own code more CPU time,
  so the busy moments where the cartridge drops a frame play smoothly. **Original
  timing** keeps the cartridge's exact behavior. A room uses one setting for
  everyone.
- **Motion** (off by default) draws extra pictures between the game's 60 frames
  a second on 120 Hz and faster screens. It is your browser's own setting, on the lobby
  and the practice page.
- **Clock** (practice page): **60 Hz** (the default) runs the game 0.13 % faster
  than the console's 59.92 frames a second, so every frame meets a 60 or 120 Hz
  screen evenly; the music is about 2 cents higher, which nobody hears.
  **Console** keeps 59.92 Hz. Online rooms always run at 60 Hz.

Saves and settings stay in your browser.

## What this project adds

### One player per person (the EASHL mode)

In the cartridge, a human always controls whoever is nearest the puck. Here you
pick a position and play that skater or goalie all game.

- Line changes are automatic: you follow your position onto the ice. When your
  position is off the ice (a penalty, a short-handed line), you play a
  substitute and return when it comes back. If your goalie is pulled, the
  goalie's player skates as the extra attacker.
- Penalty shots and shootouts: the fouled player's human shoots, the goalie's
  human saves.
- 6v6 (the cartridge) or a 4v4 format (G, C, LW, LD a side).
- **Builds:** play as any player from the room's rosters (skaters and goalies),
  with his ratings and name in the game. Several people can pick the same one.
  Picks are kept per roster set.
- **Passing:** passes go where you aim, preferring human teammates. Without the
  puck, the pass button calls for a pass from a CPU teammate. Teammates calling
  for the puck show a ring and an icon.
- **Drop out:** a player who disconnects is replaced by the CPU and the match
  goes on, also when the room is hosted by a browser (only the host leaving
  ends it; the others go back to the lobby and are told why). In the desktop version, new players can also join a running match,
  and players can swap positions in the waiting room.

### Classic 2 vs 2

The cartridge's four-player game (its 4 Way Play adapter): pads 1 and 3 play
for home, 2 and 4 for away, and each human controls whoever is nearest the puck
on their team, as on one console. Online, the room's four seats are those four
pads; an empty pad is played by the CPU, so the same room also covers 2 vs CPU,
2 vs 1, 1 vs 1 and 1 vs CPU. Details: `docs/CLASSIC_2V2_PLAN.md`.

### Several people at one computer

Up to four people at one computer, in every mode and in Practice, each on their
own gamepad (or the keyboard). Online, all the people at a computer travel in
that computer's one input row, so a room with local players costs no more
network traffic than one without. In 4 vs 4 and 6 vs 6, two or more people at
one computer share one view that follows the puck with the normal zooms; the
ends stay fixed (the first person's team attacks up), and the other team's d-pad is turned at the
computer so everyone steers by the screen. Each person's name tag has the
colour of their star. Details: `docs/LOCAL_PLAYERS_4_PLAN.md`.

### Other seasons' rosters

Everyone still runs the original cartridge, but a room can play with another
season's teams. A **roster pack** holds the 28 teams' players, ratings and
lines in the cartridge's own format. The game maps it beside the cartridge (at
`$400000`) and points the cartridge's team list at it before the first
instruction runs, so the game code is unchanged. Every byte of a pack is checked
before it is used, and the pack's id is part of the session, so every player and
the server must load the same one.

- **Legion of Doom (NHL 97)**: the 1996-97 rosters from *NHL 97* (Genesis),
  converted to NHL 94's layout by `tools/rosters/make_roster_pack.py`: players
  reordered, at most 15 forwards a team (NHL 94's limit), goalie hand bits
  flipped, lines renumbered. Colorado plays in Quebec's slot and Phoenix in
  Winnipeg's, under the old logos. Players with an NHL 94 photo keep it.
- The site serves the packs to the players (`rosters/<id>.n94r`, named by the
  file's CRC32); players don't need the other game. **No pack is included
  here**: a pack holds game data, so build your own from your own copy of the
  other cartridge. Details: `docs/ROSTER_SETS.md`.

### Your own screen

- A camera that follows your own player, turned so your team always attacks up
  the screen, like modern hockey games. A key switches it to follow the puck.
- Name tags above every human-controlled player (in a small font of their
  own), with arrows for players off screen.
- Each player's view is drawn by running a throwaway copy of the game's next
  frame with that player's camera, so it costs some extra CPU. It is display
  only: the shared game is the same for everyone.

### The browser version

- The whole runner, recompiled game included, built with Emscripten. The game's
  code runs as a coroutine beside the browser's frame loop (Asyncify), and its
  full state, coroutine included, can be saved and restored for rollback.
- The browser build and the desktop build compute exactly the same game: a test
  runs the same long scripted game in both and compares the final state.
- Rooms go through the lobby server's WebSocket relay, so no player needs open
  ports, or, in browser-hosted rooms with direct connections on, over WebRTC
  DataChannels between the guests and the host (signaled through the lobby;
  `docs/W2_DIRECT_PLAN.md`).
- **Server-hosted rooms:** the lobby server can run a room's match authority
  itself, as a headless copy of the browser build under Node. Then no player's
  connection or computer holds the room up. The server's copy draws nothing
  (no camera view, no picture), which cuts its CPU to about a third, and it
  forwards every player's input to the others, so the relay sends each input
  once instead of to every player (wire v9).
- **Match capacity:** the lobby server starts a match only if its CPU and
  memory budget has room for it (an estimate per room size and host type,
  checked against the machine's measured load), and shows the players how busy
  it is.
- Slow computers present fewer pictures instead of slowing the game down.

### Smoother play

- A performance display (F3) with frame times, missed frames and network state.
- **Smooth play** timing (above), the same for every player in a room.
- Cheaper per-player views (their extra frames are drawn without rerunning the
  game).
- When the netcode corrects a remote player's position, the correction is
  eased in over a few frames on screen instead of snapping.
- In-between pictures for fast screens (the Motion setting).
- Frames locked to the screen: on a 60 Hz screen every refresh shows one new
  frame, on 120 Hz every frame shows for exactly two refreshes. Before, the game's
  59.92 Hz drifted against the screen and stuttered for a moment every 12-17
  seconds. Rooms run at 60 Hz (the Clock setting) so the two match; a leftover
  difference shows as a single repeated frame every few minutes.
- Less input delay: a player close to the authority (a LAN or a nearby server)
  plays with no extra input delay frame; the browser keeps less sound buffered
  (40 instead of 50 ms); the desktop build shows each frame as soon as it is
  drawn instead of holding it until the next frame starts.

## The netcode: what changed and how it plays

**Before.** The netplay we started from is peer rollback: every player runs the
game, guesses the inputs it has not received yet, and rewinds when a guess was
wrong. Deciding that an input is final, and repairing a wrong guess, needed
every player to agree. That works well for two players. With 12 the agreement
traffic grows with every pair of players, and any one late or lost packet holds
everyone. In our tests with 12 players on ordinary simulated home connections
(different pings, some jitter, 1 % loss), the game ran at only 35-86 % of its
normal speed.

**Now** (the browser version) one machine, the **authority**, keeps the official
timeline. It is either the room creator's browser or the server.

- Every player sends their inputs to the authority. A few frames after each tick
  the authority **seals** it: the inputs that arrived are final, and for anyone
  whose input is late it fills in a stand-in (their previous input). Nobody has
  to agree, and the authority never waits for anyone.
- Every player still runs the game ahead on their own machine and predicts the
  others. When the sealed inputs differ from a guess, that player rewinds and
  replays on their own, without sending a single message.
- Each player's clock is steered so their inputs arrive just in time for the
  seal, by running at most 0.4 % faster or slower. That stays inside what the
  sound can follow, so it is not heard. There is no room-wide input delay any
  more: each player gets their own (0 to 3 frames) from their own ping.
- The authority's clock runs at 60.000 frames a second, so each player's frames
  can lock to their screen's refresh. The clock steering follows the steady
  clock rather than the frame count, so the lock and the steering do not fight.
- A player whose game drifts out of sync is repaired by a copy of the
  authority's state, while everyone else plays on.

**What it means in play:**

- The game runs at full speed for everyone, at any room size. A bad connection
  hurts only its own player: their late button presses can be lost (they feel
  like a missed press), and others see that player a little less accurately.
  Nobody else is slowed down.
- Your own player responds after your own small input delay, whatever the
  others' pings are.
- Other players can be corrected after a rewind. Those corrections are eased in
  on screen, so they rarely snap.
- The game itself does not change: every machine computes the same
  deterministic simulation from the same sealed inputs. Cameras, name tags and
  the smoothing are display only.

The desktop launcher's online mode still uses the older peer rollback; the new
model is in the browser version. Design and measurements:
`docs/HOST_AUTHORITY_PLAN.md`, `docs/WEB_ROADMAP.md`, `docs/SMOOTH_PLAY_PLAN.md`.

## Running it yourself

### Build the browser version

You need a native helper build first (it runs the recompiler), then Emscripten
7.0.1 for the WebAssembly build. Copy your ROM to `game/NHL94.bin` first: the
build reads it to generate the code, and nothing built from it contains ROM
data. The full steps, including the server-hosted room variant and the
determinism check, are in `docs/WEB_BUILD.md`.

### Serve it

- The site is static files: `index.html`, `offline.html`, `test.html`, the
  `.js` and `.css` files from `web/`, and the built `nhl94play.js` and
  `nhl94play.wasm`. Serve
  `.wasm` as `application/wasm` and compress it (about 10 MB raw, 1-2 MB
  compressed). No special headers are needed. The pages have no inline script
  or style, so a strict Content-Security-Policy works; WebAssembly needs
  `script-src 'self' 'wasm-unsafe-eval'`.
- Roster packs, if you offer any, go in `rosters/` beside the pages (only
  `<id>.n94r` files) and in `rosters/` beside the server-hosted room launcher;
  `web/launch_env.js` lists the sets the pages offer.
- Run the lobby server from `server/` and forward the paths `/ws` and `/relay`
  on your site to it (port 8765 by default). The page connects to the same host
  it was loaded from, or to `?lobby=wss://host/ws`.
- Optional: test reports from `test.html` are POSTed to `/api/report`. Run
  `web/server/nhl94reports.mjs` (Node 22, no dependencies, port 8766) and
  forward that path to it; it appends each report to a JSON-lines file and
  stores no IP addresses.
- **Never put a ROM on a public server.** For server-hosted rooms, the lobby
  server needs its operator's own ROM in a private path; see `docs/WEB_BUILD.md`.

```sh
cd server
cargo build --release
BIND_ADDR=127.0.0.1:8765 ./target/release/recomp-net-server
```

See `server/README.md` and `server/docs/` for the lobby server's options.

### Desktop builds

The same game also builds as a native app for macOS, Windows and Linux, with
the launcher and online play through the lobby (older netcode, see above).
Requirements: CMake 3.20+, Ninja, a C/C++ compiler, Python 3 and SDL2.

```sh
cp /path/to/your/NHL94.bin game/NHL94.bin
cmake -S . -B build -G Ninja -DCMAKE_BUILD_TYPE=Release \
  -DGEN_ENABLE_TRACE=OFF -DGENESIS_REVERSE_DEBUG=OFF \
  -DGENESISRECOMP_NETPLAY=ON -DGENESISRECOMP_NET_ICE=ON
cmake --build build --target NHL94Recomp
./build/NHL94Recomp
```

Portable macOS and Windows builds: `docs/MAC_BUILD.md`, `docs/WINDOWS_BUILD.md`.

The ROM: the USA/EU *NHL Hockey '94* cartridge dump, 1,048,576 bytes, CRC32
`9438F5DD`.

## Repository layout

- `game/`: everything NHL 94 specific, written as small C hooks on the original
  code (the generated C is never edited). Positions: `nhl94_seats.c`; builds:
  `nhl94_builds.c`; views and their smoothing: `nhl94_view.c`; name tags:
  `nhl94_tags.c`; 4v4: `nhl94_format.c`; roster packs: `nhl94_roster_sets.c`.
- `tools/rosters/`: the roster pack converter (reads your own cartridges).
- `web/`: the browser pages (shared parts in `rom.js`, `game.js`, `keys.js`,
  `site.js` and `launch_env.js`), the server-hosted room launcher
  (`web/server/nhl94host.mjs`) and the test report service
  (`web/server/nhl94reports.mjs`).
- `segagenesisrecomp/`: the recompiler and runtime, with `external/recomp-net`
  (netplay, including the authority model) and the CPU cores.
- `recomp-ui/`: the desktop launcher and lobby UI.
- `server/`: the lobby server.
- `docs/`: design notes. `PLAYER_LOCK.md` (positions, substitutes, penalty
  shots), `BUILDS.md`, `DROPIN.md` (disconnects, late join, Ready/Swap),
  `VIEW_RESEARCH.md` (per-player camera), `WEB_BUILD.md`, `HOST_AUTHORITY_PLAN.md`,
  `SMOOTH_PLAY_PLAN.md`, `ROSTER_SETS.md`, `CLASSIC_2V2_PLAN.md`,
  `LOCAL_PLAYERS_4_PLAN.md`, `W2_DIRECT_PLAN.md`.

## Credits

- The recompiled game: [NHL94Recomp](https://github.com/Mhopkinsinc/NHL94Recomp)
  by **McMarkis (Mhopkinsinc)**.
- The engine: [segagenesisrecomp](https://github.com/mstan/segagenesisrecomp) by
  **Matthew Stanley**.
- Netplay, lobby server, launcher UI and rbengine: **RetroPortingToolKit**.
- The reverse-engineered NHL 94 source,
  [NHL94Genesis](https://github.com/abdulahmad/NHL94Genesis), by **abdulahmad**,
  with the work of **chaos**, **StaticEck**, **McMarkis** and **Drezz**, and
  thanks to **smozoma** and **kingraph** and the NHL 94 modding community.
- The original developers of *NHL Hockey '94*.

## License

Mixed, per directory; see `NOTICE.md`. The game code, engine and CPU cores are
[PolyForm Noncommercial 1.0.0](https://polyformproject.org/licenses/noncommercial/1.0.0/):
free to use, change and share for any non-commercial purpose. recomp-net,
recomp-ui, rbengine and the lobby server are MIT. No ROM or other game data is
included.
