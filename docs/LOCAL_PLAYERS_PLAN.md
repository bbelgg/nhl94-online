# Local players: two people on one computer, in any Classic seat

**Extended by [LOCAL_PLAYERS_4_PLAN.md](LOCAL_PLAYERS_4_PLAN.md)** (one to four people, every
mode); where the two differ, that one is current.

Status: **superseded** by [LOCAL_PLAYERS_4_PLAN.md](LOCAL_PLAYERS_4_PLAN.md), live since 2026-12-10
(up to four people, every mode). This file is the two-person step (plan from 2026-12-09). Differences from the plan:

- Rooms: 2 vs 2 only. In 1 vs 1 a local player would take the seat of the second
  computer a match needs, so that match could never start.
- Practice in 6 vs 6 uses the four-pad mode (classic4) for opponents too: the
  game's own menu starts at "One - Home", which leaves player 2 without a team.
  4 vs 4 has no four-pad mode, so the page names the menu choice to make.

Tested: `tools/net/local2_test.sh` (3 processes: lag and loss, a killed owner,
mismatched and invalid seat lists), and in browsers Practice (both team choices)
and 2 vs 2 rooms, server-hosted and player-hosted. Not tested: physical gamepads
(simulated ones only), direct connections, two networks.

`rn/` = `segagenesisrecomp/external/recomp-net/`, `runner/` =
`segagenesisrecomp/runner/`, `lobby` = `recomp-net-server/src/ws_lobby.rs`.

## 1. Goal

In a **2 vs 2** (Classic, four pads) web room, each seat is an online player, a
**local player** (a second person at somebody's computer) or the CPU. Any mix, either team. The Practice page gets the same for
two people at one computer with nobody online.

Rules:

- Local players may sit on **either team**. Classic shows everyone the same
  cartridge picture, so nothing ties people at one screen to one side.
- One local player per computer at first (two people in all). The lobby data
  model allows more.
- A computer is one connection. Ready, leave, kick and a dropped connection
  apply to everybody at it. If it drops in a match, the CPU takes both seats.
- A match still needs **two computers**. Two people at one computer use
  Practice (one-peer netplay is unsupported: boot digest gate, 2+ slots).

Out of scope: Position lock (a camera per player, so split screen), desktop
launcher rooms, automatch, spectating owners, three or more at one computer.

## 2. What exists

| Part | Today |
|---|---|
| Local input | `runner/input_map.c`: 6 players, each with device, keys and pad buttons. P2 is `INPUT_DEV_NONE` by default, with a key set ready (IJKL, N M , and right Shift) |
| Settings | `[input.p1]`..`[input.p6]` in `settings.ini`, `device` = 0 none, 1 keyboard, 2 gamepad, 3 both (`app_config.c`). The page writes only `[input.p1]` keys and buttons (`web/keys.js writeKeysIni`) |
| Gamepads | `gamepad.c open_pad_index`: a pad takes the first empty player, whatever that player's device is. One pad is always P1's |
| Net sampling | `main.c` stages one mask: `collect_pad_mask(genesis_netplay_input_player())` (two call sites) |
| Input row | 4 bytes per wire slot; bytes 0-1 are the pad, **bytes 2-3 are always zero** (`genesis_netplay.c encode_pad`) |
| Row in the driver | `RNetRbFrame.buttons` = the pad, bit 15 = absent; `stick_x` / `stick_y` are zeroed by `h_decode` / `h_sanitize`, but stored, compared and sent in SEALs |
| Slot -> player | `GENESIS_NET_SLOT_PORTS`, one logical player per wire slot, part of the sealed seat plan |
| Classic 2v2 | `NHL94_SEATS=classic4`: seats 0/2 home, 1/3 away. Reads pads and `human_mask` by logical player, so it does not care which computer a pad came from |
| Lobby | one `Slot` per `player_id`; `seat_of()` returns the first match |

## 3. Design

### 3.1 Wire: two pads in one row

The second pad goes into **byte 2 of the row the computer already sends**.

- No extra packets, bytes, relay connection or ticket. Input forwarding and the
  late-join row log (max 4 bytes a row) carry it as they are.
- Both people's input for a tick arrives, or is late, together.
- **No wire version bump is expected**: the row keeps its size. An older build
  that ignored byte 2 would desync, so the seat plan (below) must make it
  refuse the match instead.

Rejected: a second wire slot driven by the same process. Acks, HELLO, hashes,
liveness and tickets are all per slot, so every one of them would need a
"companion" case.

Eight bits are enough (d-pad, A, B, C, Start). Six-button extras are not sent
for a local player. Byte 3 stays free for a third person.

### 3.2 Engine

1. **Config.** `GENESIS_NET_SLOT_PORTS2="255,3,255,..."`: the second logical
   player of each wire slot, 255 = none. Every peer and the server's authority
   get the same list. Reject a player that appears twice across both lists.
2. **Seat plan.** Append ` ports2=...` to `s_seat_plan` **only when some slot
   has one**, so ordinary rooms keep today's image. The buffer is 160 bytes:
   enlarge it, and check `s_config_image` (1024) still fits.
3. **Sampling.** Both `main.c` call sites stage `collect_pad_mask(0)` and, when
   this slot has a second player, `collect_pad_mask(1)`.
4. **Encode / decode.** `encode_pad` writes byte 2. `h_decode` puts it in
   `stick_x`, `h_sanitize` keeps it, `h_publish` passes it on. All three force
   it to zero for a slot without a second player and for an absent row.
   `stick_x` is signed: convert through `uint8_t` everywhere.
5. **To the game.** `genesis_netplay_sim_input` fills `pad[]` and `human_mask`
   for both players of a slot. An absent slot clears both.
6. **Late rows.** When a row is late the authority repeats the last one but
   keeps only the d-pad (`auth_hold_mask = 0x000F`), for `buttons` only.
   `au_substitute` must mask `stick_x` too, or the second player's held shot or
   pass button repeats where the first player's does not. Add a separate config
   mask for it, default "keep all", so other games do not change.
7. **Auth mode only.** The older rollback path compares sticks with a deadband
   (`rnet_rb_decide_stick_replace`), which would ignore small changes in a
   button byte. Web rooms always run auth mode. Refuse `SLOT_PORTS2` in any
   other mode.
8. **Test pad.** Extend `GENESIS_NET_TEST_PAD` (or the input script's player 2)
   to drive the second pad for harness runs.

### 3.3 Controllers

- **Assignment.** With two local players on, a gamepad goes to the first empty
  player **whose device includes gamepad**. Keyboard + one pad then works either
  way round. Only behind the new setting: P3-P6 default to "gamepad", so as a
  general rule a second pad would become a third human in today's games.
- **P2 bindings.** A second set of keys and buttons, written to `[input.p2]`
  with `device` for both players. A key may have one job across both players
  and the hotkeys. P1's `device` goes back to 3 when the second player is off.
- **Two pads.** They follow connection order; a "Swap controllers" button
  exchanges them. Better is "press a button to join", but the page knows a
  browser gamepad index and the engine an SDL device: **check first** whether
  the web build can match the two. If not, ship with swap.
- **Reconnect.** A pad that drops out returns to the empty player it left.
- Camera, zoom and the quicksave shoulders stay P1's.

### 3.4 Lobby

A local player is a `Slot` with **its own generated `player_id`** and a new
field `local_of: Option<String>` (the owner). A separate id keeps every "which
seat is this player in" lookup right; reusing the owner's would make
`seat_of()` ambiguous.

New ops, waiting room only:

| Op | Effect |
|---|---|
| `local_add {to_slot?, display_name?}` | Seats a local player in that empty seat, else the first. Max 1 per owner. Name sanitised and made unique like any other, default "`<owner>`'s guest" |
| `local_remove` | The owner frees the seat |
| `seat_move {slot, to_slot}` | Optional `slot`: the owner moves its local player |

Adding or moving clears ready flags, as joins and moves do today. `slot_json`
adds `local_of`. Only rooms whose `match_caps` carry
`local_players` (the page sets it for 2 vs 2) accept `local_add`; the limit comes from the room, not the client.

What must tell connections from seats:

| Place | Change |
|---|---|
| `start_lobby` `n < 2`, `all_ready` | Count owners only; a local player is as ready as its owner |
| `member_ids`, `match_members` | Owners only: broadcasts, capacity budget, "room is empty" |
| `player_count`, full check | Keep counting seats |
| `client_leave`, `handle_kick` | Remove the owner **and** its local player; kicking either seat removes the computer |
| Next leader, `transfer_host`, `may_lead`, lead requests | Never a local player |
| `seat_swap_request`, move to the gallery | Refused for a local player, and for an owner who has one |
| `host_relay_decision`, path reports | Skip local players |
| Relay tickets | Owner only, unchanged |

`seat_move` replaces the relay seat of a mover; a local player has none.
A player-hosted room still needs its leader in seat 1. `pass_lead` swaps seats
by index, so the old leader's local player stays where it is.

### 3.5 Web page

- **Room.** Open seats in 2 vs 2 get "Add local player" beside "Take
  seat". Your local player's row has "Move here" targets, "Remove" and its
  device. Others see "local, with `<owner>`". The leader's "Make leader" is
  hidden on local rows, and "Remove" says that it removes both.
- **Devices.** A small "Who plays with what" picker when a local player is
  added: you and your guest each get Keyboard, Gamepad 1 or Gamepad 2. Default:
  one pad connected = guest on the pad, you on the keyboard; two = one each.
  Warn, don't block, when a chosen pad is not connected.
- **`launchEnv`.** Leave local seats out of `GENESIS_NET_OCCUPIED` and set
  `GENESIS_NET_SLOT_PORTS2` at the owner's wire slot (seat, or seat + 1 when
  server-hosted). `nhl94host.mjs` uses the same function, so the authority
  agrees. Local seats exist as wire slots but nobody connects to them.
- **Connections.** `humans()` is used for "who must be ready" and "who do I
  connect to" (direct connections, `direct.release`, path badges). Those need
  an owners-only list, or a direct room waits forever for a local player.
- **Version.** `web-9`. Page, game files and host script ship together.

### 3.6 Practice

- Players: 1 or 2, the same device picker, and a seat for each person:
  Classic with two pads, or four pads (`mode = classic4`) for the same team.
- The input map index is the logical player offline, so two people on the home
  team would be P1 and **P3**. Add `GENESIS_LOCAL_PORTS="0,2"`: local person
  *i* plays logical player *n*, applied in `collect_sim_input` to pads and
  `human_mask`. Bindings then stay `[input.p1]` / `[input.p2]` everywhere.
- In plain Classic the game's own menu decides teams, so `0,1` is today's
  behaviour.

## 4. Work order

| # | Step | Size | Done when |
|---|---|---|---|
| 1 | Controllers and Practice (3.3, 3.6) | M | Two people play 1v1, and together vs the CPU, with pad + keyboard either way round and with two pads |
| 2 | Engine rows (3.2) | M | Harness checks below pass natively |
| 3 | Lobby (3.4) with unit tests, `docs/WS_LOBBY.md` | M | `cargo test`; a scripted room adds, moves, removes, kicks and starts |
| 4 | Room page (3.5) | M | Local lobby: two browsers, three and four people |
| 5 | Full test, deploy | S | Section 5 passes |

Step 1 ships alone and is useful alone. Steps 2 and 3 are independent of each
other; 4 needs both.

Deploy order for 2-4: **lobby first** (its changes are additive, `web-8` pages
keep working), then web and host script together. Rolling back the web release
alone is safe; with the old page nobody sends `local_add`.

## 5. Tests

Engine:

- Rooms without a local player: same config image and state hashes as before.
- 3 peers, 4 players, local player on the same team and on the other: timeline
  digests agree on every peer for a whole game.
- The second pad alone changing causes a replay (compare on `stick_x`), with
  lag and loss injected. Include Start alone, byte value `0x80`.
- Late rows: a held B or C on the second pad is not repeated, the d-pad is.
- The owner drops: both seats go to the CPU on the same tick everywhere.
- A peer with a different or missing `SLOT_PORTS2` is refused.

Lobby: leave, kick by either seat, leader leaves with a local player, start
refused with one computer and two people, a full room, a second `local_add`,
`local_add` in a Position lock room, name clash, capacity counts.

By hand: server-hosted, player-hosted over the relay, and direct; Chrome,
Firefox and Safari with two pads; a pad unplugged mid-game; a rematch after
changing seats.

## 6. Risks

- **Gamepad identity in the browser** is the least certain part. Browsers show
  a pad only after a button press, so connection order can surprise people.
  The swap button is the safety net.
- **Two people on one keyboard** works in principle, but many keyboards drop
  keys when several are held. Allow it without promoting it.
- **Missed owners-only cases** in the lobby or page show up as a room that never
  becomes ready or never connects. The table in 3.4 is the checklist.
- **Shared engine code**: 3.2 item 6 touches recomp-net, so it joins the local
  patch series (`docs/UPSTREAM_SYNC.md`). Everything else is in the runner.

## 7. Later

- Three or four people at one computer, Position lock, and starting from a room with
  one computer: built, see [LOCAL_PLAYERS_4_PLAN.md](LOCAL_PLAYERS_4_PLAN.md).
- Desktop launcher rooms.
