# One to four local players, any mode

Status: **live since 2026-12-10 (web release 20261210T210648Z, page web-9, lobby b4f92bb).** It extends
[LOCAL_PLAYERS_PLAN.md](LOCAL_PLAYERS_PLAN.md) (one extra person per computer,
not deployed) and replaces its limits "two people" and "no Position lock".

### Where it is

| Part | Files |
|---|---|
| Pads and input row | `runner/input_map.*`, `runner/gamepad.c`, `runner/main.c`, `runner/netplay/genesis_netplay*`; recomp-net compares `rx` and masks `stick_y` / `rx` on late rows |
| Who is here (runner to game) | `runner/local_people.h`; `GameSpec.local_pad_filter` |
| Shared view, d-pad reversal, tags, stars | `game/nhl94_view.c`, `nhl94_seats.c` (`nhl94_seats_steering`), `nhl94_tags.c` |
| Lobby | `recomp-net-server/src/ws_lobby.rs`, `docs/WS_LOBBY.md` |
| Controls cards, Practice | `web/keys.js`, `web/offline.js`, `web/practice_plan.js` |
| Rooms | `web/app.js`, `web/launch_env.js` |

### Settings

| Variable | Meaning |
|---|---|
| `GENESIS_LOCAL_PLAYERS=1..4` | People at this computer; person i uses `[input.p<i+1>]` |
| `GENESIS_LOCAL_PADS="1,0,-,2"` | Each person's gamepad, by connection order; `-` = none fixed |
| `GENESIS_LOCAL_PORTS="0,2,1,3"` | Offline only: the logical player each person plays. A list with a duplicate is refused and `0,1,2,3` used |
| `GENESIS_NET_SLOT_PORTS2` / `3` / `4` | Online: per wire slot, the logical player of its second, third and fourth person; 255 = none. The same on every peer, no gaps, auth mode only |

### Differences from the plan

- A leader who hosts Classic in their own browser can take any open seat
  (`nhl94.lead_place` in the room caps), but not move again once someone else sits in
  the lobby seat they swapped with: that person's pad would change under them.
- A leader on an older page ignores positions and picks sent for a local player; the
  local then keeps the default position.

### Testing notes

- `tools/net/local4_test.sh <exe>` needs a quiet machine. Under load the peers fall
  behind, late rows replace real presses, and the "pad reached the game" and control-run
  checks fail while the digests still agree. Look at `rate=` (should be near 60) and
  `subs=` in the logs first.
- Compare state hashes with no `NHL94.srm` next to the program: a save file left by an
  earlier run changes the hash.
- A hidden browser pane (or a background tab) runs about two animation frames a second, so
  the gamepad join on the controls cards never finishes there. Tests that drive fake pads in
  a hidden page replace `requestAnimationFrame` with a 16 ms timer first.

### Tested 2026-12-10

| Test | Result |
|---|---|
| `local4_test.sh`, quiet machine | 24/24 checks, rate about 59.9, subs 0 |
| State hash, lock4 script | `3A757BD7284A3095`, unchanged by the tag and label changes |
| Page tests | keys4 18, offline4 25, launch4 201, room4 26, launch_test; lobby 299 |
| recomp-net `ctest` | Same failures as unchanged code (`session_state`, `state_replay`, `rb_driver` timeout, `occ_*`, `latejoin`, `rb_boot_digest` come and go on both under `-j6`; `lobby_client` / `lobby_ws_backlog` do not build on this macOS, `u_short`). The tests for the changed code pass |
| Practice 6 vs 6, four fake pads | Join order, four tags in star colours, four stars, no puck caption; tags pushed past one edge stack in rows |
| Server-hosted 6 vs 6 room, two computers (4 + 2 people, one a goalie picked as Patrick Roy) | Every person's rows reach the authority; only away locals get the d-pad reversed; Roy applied; no desyncs; page about 75 rAF/s |
| Player-hosted Classic, leader on pad 4 (`lead_place`) + a local on pad 3, guest moved to pad 1 | Seat plan `ports=3,1,2,0 ports2=2,...`; each person drives their own pad; both computers on the same frame; no desyncs |

### Players panel (UI redesign, 2026-12-10)

After the user asked for a UX pass, both pages share one "Players and controls" panel
(`initPlayers` in `web/keys.js`), one card per person:

- Header: a dot in the person's in-game colour (blue, pink, green, yellow; CSS `--p1..--p4`),
  "You" / "Player N", the seat as a subtitle, and Remove for a local player in a room.
- Practice puts each person's position (or team) and "plays as" in their card; the Game card
  keeps mode, players, rosters, speed and display options, and Play comes last in its own card.
- Rooms: the seat table shows the people here as coloured "You" / "Player N" (no "'s guest"
  names on their own computer). "Add local player" and its explanation head the panel.
  Classic pad labels lost their colour words ("Home – pad 3"): the in-game tags never used them.
- A missing controller is said once in the person's card, plus one line by Play / Ready.
  Gamepad help and the long hints fold into "Help with gamepads and keys"; Motion moved to a
  "Display options" card in rooms.
- Page tests updated for the new structure (`keys4_test`, `offline4_test`, `room4_test`,
  `keys_test` call signature); the previous web folder is kept at
  `~/nhl94-online-build/localplayers/web-before-ux`.

### Two older problems found and fixed

- **A browser-hosted match ended when its last remote computer left**, even with two
  people still playing at the host ("Lost the connection to every player."). The
  guest's Leave reaches the host as silence, and in a browser `rnet_lobby_connected()` is
  0, so the host had no evidence that its own link was fine. Now the page answers for it:
  `Module.nhl94LinkOk` (the page's lobby websocket is open; `web/app.js`) is read by
  `genesis_netplay_match_should_end`. A silent guest becomes CPU after 2 s and the match
  goes on. Tested: leader + local vs a guest who leaves; the guest's seat is ABSENT (CPU)
  and both people at the host play on.
- **The page stayed black after the engine ended a match.** The web build links with
  `EXIT_RUNTIME=0`, so `Module.onExit` never ran. `runner/main.c` now calls
  `Module.onMatchOver(why)` when an online match is over; `web/game.js` saves IndexedDB
  first, and `web/app.js` reloads into the lobby with "The match ended: <why>". Tested:
  the host leaves, the guest's page returns with "The match ended: The host left the match."

## 1. What people get

- One to four people at one computer, in Practice and in rooms.
- Up to four gamepads, or the keyboard for one or two people and pads for the rest.
- Each person takes any free seat, on either side.
- Each person has their own controls: a ready-made layout or custom buttons.

Three modes, in rooms and in Practice (decided 2026-12-10; the separate 1 vs 1 and
2 vs 2 rooms become one Classic room):

| Mode | What it is | Local players |
|---|---|---|
| Classic | You run the whole team. Up to 2 people per side, CPU fills the rest | Up to 4, any split up to 2 + 2 |
| 4 vs 4 | One position each | Up to 4, any positions: all on one team, or split any way |
| 6 vs 6 | One position each | Up to 4, any positions: all on one team, or split any way |

A Classic room has a Seats setting: 4 (default), or 2 for a closed 1 vs 1 that nobody
else can enter. Rooms made by an older page (`1v1`, `2v2`) keep working. Practice keeps
Classic's 4 vs 4 format as an option inside Classic.

A room still has its own seat limit, and locals count toward it.

### The picture in 4 vs 4 and 6 vs 6

- **One person at the computer:** as today, their own camera, always attacking up.
- **Two or more:** one shared classic view. It follows the puck and
  has the usual zooms (1x, 1.25x, 1.5x, 2x; starts at 1.5x, the full rink width).
- This is per computer. Others in the same match keep their own cameras.
- **Ends never change on screen.** Locals on one team always attack up. With locals on
  both teams, player 1's team always attacks up and the other always down. (The game
  still changes ends underneath; only the picture turns, as in today's own camera.)

No split screen.

## 2. What was checked

| Question | Finding |
|---|---|
| Can the camera code make the shared view? | Yes. It is today's own camera switched to follow the puck. The non-turning variant (`home:puck:fixed`) was tried at 1x and 1.5x, 5000 ticks, with the same final game state as with no view |
| Cost | One view, like today's own camera: about 1.4 ms a tick native. Not yet measured in a browser |
| Do four pads fit in a computer's input row? | Yes, in the present 4 bytes (3.1). A longer row would switch off the late-join log (`RNET_LOG_ROW_BYTES`) |
| Directions in the shared view | One team: right as they are. Both teams: the other team's d-pad is reversed at the computer (3.2) |
| Input settings | The engine already reads `[input.p1]` to `[input.p6]` |
| Positions and player picks | Kept per person's id and per seat, so locals can have them, but the page only sends its own |

## 3. Design

### 3.1 Input row

| Wire byte | Today | New |
|---|---|---|
| 0 | Person 1 | Person 1 |
| 1 | Person 1's X, Y, Z, Mode | The same, or person 4 on a computer with four people |
| 2 | Person 2 | Person 2 |
| 3 | Unused | Person 3 |

- With four people, person 1 loses X/Y/Z/Mode. NHL 94 uses only X here, as a second
  "call for the pass" button; B does the same, and the web page never binds X.
- In the rollback row: person 3 in `stick_y`, person 4 in `rx`. `buttons` cannot
  hold person 4, because its top bit marks an absent seat.
- recomp-net must then compare `rx` wherever it compares the sticks
  (`rb_rows_equal`, the check in `rnet_rb_auth.inc`, `rnet_rb_decide_stick_replace`)
  and mask `stick_y` and `rx` on late rows as it does `stick_x`.
- `GENESIS_NET_SLOT_PORTS2` gets siblings `PORTS3` and `PORTS4`, sealed in the seat
  plan only when used. Same row size, so no wire version change is expected; a build
  that does not know them must refuse the match.
- `slot_port2`, `published2` and `staged_buttons2` become arrays of three.

### 3.2 Directions in the shared view

Position lock already makes "up" mean "toward the opponent's goal" for every human
(`remap_input`), in every period.

- **Player 1's team** attacks up on the shared screen, so their controls are right as
  they are. With all locals on one team, nothing changes.
- **The other team** always attacks down on that screen, so their d-pad is reversed
  180 degrees **when this computer reads it**, before it is sent or used.

The reversal is the same in every period, and the simulation does not change: peers
only ever see the resulting buttons, so it cannot cause a desync. It applies only while
Position lock is steering skaters, not in menus.

Rejected: a picture that changes ends as in the original. It needs a rule inside the
simulation that every peer agrees on.

### 3.3 Shared view

- `nhl94_view.c`: with two or more local seats, follow the puck with player 1's
  team attacking up.
- The zoom button works from anyone's pad. The camera button does nothing, since there
  is no single player to follow.
- Name tags: every local person gets the filled "this is you" tag in their seat
  colour. Today only one seat does, and opponents are hidden during play; in the shared
  view all local people always show. The edge arrow for someone off screen stays.
- The game's star marker goes under every local player, not only one.

### 3.4 Gamepads

`gamepad.c` and `input_map.c` go from two people to four: `GENESIS_LOCAL_PLAYERS=1..4`,
`GENESIS_LOCAL_PADS` and `GENESIS_LOCAL_PORTS` with up to four entries. A pad that
drops out returns to its own person.

### 3.5 Lobby and rooms

- `local_players` in the room caps goes from 0/1 to 0..3, in every room with more than 2 seats.
- `local_add` up to that limit. `local_remove` takes a `slot`, since an owner can have
  several. Leaving or being kicked still removes the whole computer.
- **Classic:** "Add local player" on any open seat; each can move.
- **4 vs 4 / 6 vs 6:** each local row gets its own position and player pick. The
  `role` and `picks` signals carry the local's seat; the leader accepts them only from
  that local's owner.
- **Player-hosted Classic:** the leader is fixed to seat 1 today. To allow any seat,
  the room caps carry the leader's place and `GENESIS_NET_SLOT_PORTS` maps it, as
  positions do in Position lock. Server-hosted rooms already allow any seat.
- **Only one computer in the room:** a network match needs two. Start then becomes
  "Play on this computer", which opens the same teams, seats and settings offline. It
  uses no server capacity, but friends cannot join that game later.

### 3.6 Controls page

One card per person, the same in Practice and in rooms:

1. **Join:** "Press a button on your gamepad". The first press takes player 1, the next
   pad player 2, and so on. A list and "Swap" remain for changing it by hand.
2. **Layout:** the present ready-made list (Xbox / PlayStation, Sega-style with C on LB
   or RB, each in six orders).
3. **Custom:** "Set up gamepad" (press A, B, C, Start, Up), or click one button and
   press its replacement.
4. **Test:** the card lights up what that pad is pressing, so people can tell whose
   pad is whose.

Rules:

- Controls belong to the person (player 1 to 4) and stay in the browser. Present
  player 1 and 2 settings carry over.
- A person with no saved buttons starts with the layout last used for that pad model.
  "Copy to everyone" applies one person's layout to all.
- Setting up listens only to **that person's** pad. Today any pad answers, and only
  the first pad is checked for an unknown layout; both must change.
- At most two people on the keyboard, so there are two sets of keys, as now.

### 3.7 Practice

Players 1 to 4, a seat or position for each, and the same cards. The mode choice is
the same three as in rooms.

## 4. Work order

| # | Step | Size | Done when |
|---|---|---|---|
| 1 | Pads for four (3.4) and the controls cards (3.6) | M | Four simulated pads each drive their own player, with different layouts |
| 2 | Directions and shared view (3.2, 3.3) | M | Both sides skate the way they press, in every period |
| 3 | Practice (3.7) | S | 1-4 people in every mode, offline |
| 4 | Input row (3.1) | M | Harness passes with 2, 3 and 4 people on one peer |
| 5 | Lobby (3.5) | M | `cargo test`, scripted rooms |
| 6 | Room page (3.5) | L | Two browsers, up to four people each |
| 7 | Full test, then deploy | S | Section 5 passes |

Steps 1-3 are useful alone. Steps 4 and 5 do not depend on each other or on 1-3; 6
needs all of them. Deploy as before: lobby first, then page, game and host script
together.

## 5. Tests without four gamepads

- **Simulated pads:** fake browser gamepads and SDL virtual joysticks, as in the
  two-person tests, now four. Includes same-model pads, an unknown layout, one
  unplugged and reconnected, and a different connection order.
- **Network:** 2, 3 and 4 people on one peer, and 4 on each of two peers, with lag and
  loss. All peers must agree on the game state. Each pad changing **alone** must reach
  the others, above all person 4 (`rx`).
- **Late rows:** held buttons of people 2-4 are not repeated; the d-pad is.
- **Line-ups in 4 vs 4 and 6 vs 6:** four locals on one team (home, then away), 3 + 1
  and 2 + 2.
- **Directions:** one team and both teams, all periods, menus and pauses, penalty shots, goalies.
- **Unchanged games:** matches without locals keep their state hashes.
- **Lobby:** limits, adding, moving and removing one of several, kick, leader change,
  positions and picks for a local, refusing them from anyone but the owner.
- **By hand, two real pads:** the pads as players 1-2, then as 3-4 with the keyboard
  and a simulated pad as 1-2.

What this cannot prove: four real pads at once in a given browser, over USB hubs or
Bluetooth.

## 6. Risks

- **Directions (3.2):** switching the reversal on and off at faceoffs, pauses, menus and
  penalty shots. A mistake gives briefly reversed controls, not a desync.
- **Person 4's input** uses a field this game has never used online. A missed
  comparison would lose presses only sometimes.
- **People far from the puck** go off screen, goalies most of all. The edge arrow and
  2x zoom help; that is the price of one shared picture.
- **Browser speed** with the shared view is expected to match today's, to be measured
  in step 2.
