# Roster sets

A room can play NHL Hockey '94 with another season's rosters. Every seat and the server-hosted
authority still run the retail cartridge (CRC32 9438F5DD). The other rosters come as a **roster pack**
that the game maps into memory before its first instruction.

Status (2026-12-08): the converter, the game side, the native tests and the web room setting are
done. The rooms offer **Original (NHL 94)** (the default) and **Legion of Doom (NHL 97)**.

## The pack

`tools/rosters/make_roster_pack.py` builds a pack from the NHL 94 ROM and NHL 97 (Genesis, USA/Europe,
2 MB, CRC32 F067C103):

```
python3 tools/rosters/make_roster_pack.py --rom94 game/NHL94.bin --rom97 "NHL 97 (USA, Europe).gen" \
    --out ~/nhl94-online-build/rosters/packs --summary rosters-nhl97.txt
```

With a directory as `--out`, the file is named `<pack id>.n94r`, the name the site serves it under.

The pack holds game data (names, ratings). It is never checked in (`*.bin` and `*.n94r` are ignored)
and never goes into the public snapshot, a web release or the host files (`publish.sh`,
`deploy_web.sh` and `deploy_host.sh` refuse `*.n94r`). Keep it next to the build output
(`~/nhl94-online-build/rosters/`).

### File layout

| Offset | Size | Content |
| --- | --- | --- |
| 0 | 8 | `N94RSET1` |
| 8 | 4 | image size (big endian) |
| 12 | 4 | CRC32 of the image |
| 16 | 32 | name, e.g. `1996-97 (NHL 97)` |
| 48 | ... | the image, mapped at `$400000` |

The image contains:

| Image offset | Content |
| --- | --- |
| +0 | 28 × u32 team record addresses. They replace `TeamList` at `$30E`. |
| +112 | 28 × u32 featured-picture list addresses. They replace `FeaturedPictures` at `$0F92F4`. |
| +224 | The team records, in NHL 94's layout (see `teamdata94.asm`), then the featured lists. |

The **pack id** is the CRC32 of the whole file.

### What the conversion does

For each NHL 94 team slot, the converter does the following:

- **Source team:** it takes the NHL 97 team with the same abbreviation. Quebec's slot gets Colorado and
  Winnipeg's gets Phoenix. NHL 97 calls them "Colorado" and "Phoenix"; the pack uses the nicknames
  Avalanche and Coyotes. NHL 97's extra teams (Canada, USA, Europe, EA Sports, Renegades) are not used.
- **Roster order:** NHL 97 lists goalies, defense, then forwards. Each player's position is a nibble in
  a table after the arena string: 0 G, 1 LD, 2 RD, 3 LW, 4 C, 5 RW. The pack reorders players to NHL
  94's order: goalies, forwards, defense.
- **Forward limit:** the forward count is one nibble (`srforwards`), so at most 15 forwards fit. The
  converter drops the extra forwards. It only drops players that no line set names, weakest first. The
  team limit is 26 players (`tmHotCold`).
- **Goalie fixes:**
  - The hand bit is flipped. NHL 97 sets it for goalies who catch left; NHL 94 sets it for goalies
    who catch right (Fuhr, Barrasso, Jablonski, Puppa).
  - Byte 5 is cleared. NHL 94 goalies have 0 there, and the build picker treats byte 5 == 0 as a goalie.
- **Line sets:** renumbered to the new roster order.
- **Palettes and scouting bytes:** these stay NHL 94's for the slot, because NHL 97's palettes use
  other colour slots. The forward and defense counts in scouting byte 3 are the new roster's.
- **Featured pictures:** the starting goalie, then as many skaters as the slot's NHL 94 list had. A
  player who had an NHL 94 photo card keeps it; the others get the silhouette.

Logos, team banners, the ice logo and songs stay NHL 94's. In the 1996-97 set, Colorado plays under
Quebec's logo and Phoenix under Winnipeg's.

## The game side

The game side is `game/nhl94_roster_sets.c`.

`NHL94_ROSTER_PACK=<path>` names the pack. If the variable is unset, the game uses the cartridge's own
rosters, and nothing changes: the same hashes, and the same session image as before.

### Applying the pack

`GameSpec.on_post_reset` runs once the ROM is in `g_rom`, before the game fiber runs an instruction. The
engine now calls it after `glue_init`, as `game_spec.h` documents. At that point the game side:

1. Checks the cartridge: the retail boot sum.
2. Checks that every featured picture is one the cartridge itself lists.
3. Maps the image as the expansion bank (`g_rom_ext`).
4. Repoints the two lists (`TeamList` and `FeaturedPictures`).
5. Keeps the boot checksum.

`ValidationRoutine` sums the longs below `$0FFAC0` and compares the sum with a compiled constant, so
step 5 writes a balancing value into `$380`. That long is inside the cartridge's first team record
(All Stars East), which nothing reads once `TeamList` points at the pack.

The game reads team data only through `TeamList`: the generated code has no direct reference to any
team record. It reads ROM through the bus at run time, so the records at `$400000` work like cartridge
ones.

### Validation

The pack comes over the network, so every byte the game reads is checked first:

- offsets inside the image;
- at most 26 players and 15 forwards per team;
- the goalie count (goalie word) matches the players whose byte 5 is 0;
- line sets name a goalie in the G column and skaters in the others, all inside the roster;
- featured roster indexes inside the roster.

A named pack that fails these checks stops the process. Playing the cartridge's rosters instead would
split a session.

### Online

The session image carries `nhl94.roster=<pack id>`, but only when a pack is active, so rooms without a
pack keep their old image. A guest with another pack, or with none, is refused with `mod_set_mismatch`
before the first tick.

### Build picker

When a pack is active, the picker lists the pack's players. Its table CRC, and so the token table id
`T4`, is the pack's. Records at `$400000` are valid team bases for the latch (`nhl94_rs_team_base_ok`).

## Tests

All tests below ran on 2026-12-08 against the native netplay build.

- **`tools/seats/test_roster_sets.c`:** run it through `builds_checks.sh` with `ROSTER_PACK=<pack>`.
  It covers:
  - tampered packs are refused (CRC, magic, size, a line set past the roster, a team pointer outside
    the image);
  - apply keeps the boot sum;
  - every `TeamList` record walks to the picker table's bytes;
  - the QUE and WPG slots are Colorado Avalanche and Phoenix Coyotes;
  - the session image and adoption;
  - the picker finds Dafoe, Gretzky (St. Louis) and Sakic (Colorado).
- **Headless runs:** without a pack, the demo hash is unchanged (8AF33DB206E2C56E, the same as earlier
  runs). With the pack, the demo and a Position-lock game run to the end. The default picks are
  1996-97 players (Turgeon, Dafoe).
- **Netplay:** two processes with the same pack: 66 checkpoints identical, 0 desyncs. With the pack on
  one side only: refused (`mod_set_mismatch`).

## Web rooms

`web/launch_env.js` `ROSTERS` lists the sets a room can pick:

| Key | Shown as | Pack |
| --- | --- | --- |
| `original` | Original (NHL 94) | none: the cartridge's rosters (the default) |
| `lod` | Legion of Doom (NHL 97) | `2EE01B1B` (702 players, table CRC 137E574A) |

The room caps carry `nhl94.rosters`. A room without the key, or with one the page does not know, plays
the original rosters. The leader picks the set in the create dialog and can change it in the room's
settings; the others see it there and in the room's summary line. The practice page has the same
choice.

- **Seats (pages):** each page fetches `rosters/<id>.n94r` from our server once, checks the CRC32
  against the id and the image CRC, and walks the teams the way the game does (`picker.js`
  `parsePackRoster`: same count, same table CRC). At launch it writes the file to `/rom/rosters.n94r`
  in the game's file system; `launchEnv` sets `NHL94_ROSTER_PACK` to that path. The leader can't start
  while its own page has not loaded the pack, and a seat that can't load it does not launch.
- **Player picks:** a token names a roster slot, so each set keeps its own picks
  (`nhl94.pick.S` / `nhl94.pick.G` for the original rosters, `nhl94.pick.<set>.S|G` for the others).
  `SIG_PICKS` carries the set (`;R=<set>`); the leader ignores picks made for another set, and the
  guests re-send theirs when the set changes. The picker lists the room's set.
- **Server-hosted authority:** `web/server/nhl94host.mjs` loads `<id>.n94r` from `rosters/` beside it
  or `/opt/nhl94-rosters`, checks it the same way and gives the game the real path (NODERAWFS). A
  missing pack stops the authority.
- **Serving:** `web/deploy/deploy_rosters.sh <id>.n94r...` installs packs into `/opt/nhl94-rosters`
  (only ever adds). nginx serves only `/rosters/<8 hex>.n94r` from there (`nhl94-web.nginx`).
- **Page version:** `web-6`, so pages without roster sets do not see these rooms.

Adding a set: build its pack, deploy it with `deploy_rosters.sh`, and add a `ROSTERS` entry with the
pack id, player count and table CRC (`test_roster_sets` prints them).

- **Practice page:** the same choice ("Rosters", kept with the page's settings), the same pack
  download and checks, and the same per-set picks; Play waits until the pack is loaded.

## Next

- **More sets:** other seasons' packs (the converter reads NHL 97 only).
