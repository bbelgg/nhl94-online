#!/usr/bin/env python3
"""make_roster_pack.py - build an NHL 94 roster pack from NHL 97 (Genesis).

A roster pack replaces the 28 teams of NHL Hockey '94 without changing the
cartridge: the game maps the pack's image at $400000 (the engine's expansion
bank) and points the team list ($30E) and the featured pictures list
($0F92F4) at it (game/nhl94_roster_sets.c, docs/ROSTER_SETS.md).

    make_roster_pack.py --rom94 NHL94.bin --rom97 "NHL 97 (USA, Europe).gen" --out rosters-nhl97.bin
    make_roster_pack.py ... --out <dir>     # writes <dir>/<pack id>.n94r, the name the site serves

The pack holds game data (names, ratings) taken from the ROMs: it is never
checked in (*.bin and *.n94r are ignored) and never published. Our server
serves it to the room's seats (web/deploy/deploy_rosters.sh).

What the conversion does, per NHL 94 team slot:
  * the NHL 97 team with the same abbreviation; Quebec's slot gets Colorado,
    Winnipeg's gets Phoenix. NHL 97's extra teams are not used.
  * players reordered from NHL 97's goalies, defense, forwards (LW, C, RW) to
    NHL 94's goalies, forwards, defense; forwards past 15 (one nibble in the
    scouting byte) dropped, only ones no line set names, weakest first.
  * goalie hand bit flipped (NHL 97: 1 = catches left; NHL 94: 1 = catches
    right) and goalie byte 5 cleared (NHL 94 goalies have 0 there, and the
    build picker treats byte 5 == 0 as the goalie class).
  * line sets renumbered to the new order.
  * the scouting bytes and palettes stay NHL 94's for the slot (NHL 97's
    palettes use other colour slots); the forward and defense counts in the
    scouting byte are the new roster's.
  * featured pictures: the starting goalie, then up to five skaters; a player
    who had an NHL 94 photo card keeps it, everyone else gets the silhouette.
"""
import argparse
import os
import struct
import sys
import zlib

ROM94_CRC, ROM94_SIZE = 0x9438F5DD, 0x100000
ROM97_CRC, ROM97_SIZE = 0xF067C103, 0x200000
TEAMLIST94 = 0x30E
FEATURED94 = 0x0F92F4
TEAMLISTS97 = (0x77E, 0x7FA)            # the two NHL 97 lists (31 teams each)
NTEAMS = 28
EXT_BASE = 0x400000
MAX_PLAYERS, MAX_FORWARDS = 26, 15
SLOT_SOURCE = {'QUE': 'COL', 'WPG': 'PHX'}          # NHL 94 slot -> NHL 97 team
NICKNAME_FIX = {'COL': 'Avalanche', 'PHX': 'Coyotes'}   # NHL 97 calls them "Colorado" / "Phoenix"
MAGIC = b'N94RSET1'


def be16(d, a): return struct.unpack_from('>H', d, a)[0]
def be32(d, a): return struct.unpack_from('>I', d, a)[0]


def strings(d, a, n):
    out = []
    for _ in range(n):
        ln = be16(d, a)
        assert 2 <= ln < 64, f'bad string length {ln} at {a:#x}'
        out.append(d[a + 2:a + ln].split(b'\0')[0])
        a += ln
    return out, a


def nibble_count(word):
    """GetGoalieCount: nibbles shifted out of the goalie word until it is 0."""
    n = 0
    while True:
        n += 1
        word = (word << 4) & 0xFFFF
        if not word:
            return n


def read_team(d, rec, positions_after_strings):
    hdr = [be16(d, rec + 2 * i) for i in range(6)]
    names, after = strings(d, rec + hdr[2], 4)
    players, a = [], rec + hdr[0]
    while be16(d, a) != 2:
        ln = be16(d, a)
        assert 4 <= ln <= 40 and ln % 2 == 0, f'bad player record at {a:#x}'
        players.append({'name': d[a + 2:a + ln].rstrip(b'\0'), 'r': bytearray(d[a + ln:a + ln + 8])})
        a += ln + 8
    lines = [list(d[rec + hdr[3] + 8 * i:rec + hdr[3] + 8 * i + 8]) for i in range(8)]
    team = {'rec': rec, 'hdr': hdr, 'city': names[0], 'abbr': names[1].decode(), 'nick': names[2],
            'arena': names[3], 'players': players, 'lines': lines,
            'pal': d[rec + hdr[1]:rec + hdr[1] + 64], 'sr': bytearray(d[rec + hdr[4]:rec + hdr[4] + 4]),
            'godds': d[rec + hdr[5]:rec + hdr[5] + 2]}
    if positions_after_strings:
        nib = [int(c, 16) for c in d[after:after + (len(players) + 1) // 2].hex()][:len(players)]
        assert nib == sorted(nib) and max(nib) <= 5, f'{team["abbr"]}: odd position nibbles {nib}'
        for p, n in zip(players, nib):
            p['pos'] = n                 # 0 G, 1 LD, 2 RD, 3 LW, 4 C, 5 RW
    return team


def skater_overall(r):
    n = [int(c, 16) for c in bytes(r).hex()]
    # agility, speed, off, def, shot power, checking, stickhandling, accuracy, passing
    return n[3] + n[4] + n[5] + n[6] + n[7] + n[8] + n[10] + n[11] + n[14]


def goalie_overall(r):
    n = [int(c, 16) for c in bytes(r).hex()]
    return n[3] + n[6] + n[7] + n[12] + n[13] + n[14] + n[15]


def norm(name):
    return bytes(c for c in name.lower() if 0x61 <= c <= 0x7A)


def string_bytes(s):
    body = s + b'\0' if (len(s) % 2) else s      # even total: 2-byte length + text (+ 0 pad)
    return struct.pack('>H', 2 + len(body)) + body


def convert(t94, t97, log):
    players = t97['players']
    goalies = [i for i, p in enumerate(players) if p['pos'] == 0]
    defense = [i for i, p in enumerate(players) if p['pos'] in (1, 2)]
    forwards = [i for i, p in enumerate(players) if p['pos'] >= 3]
    assert goalies == list(range(len(goalies))), f'{t97["abbr"]}: goalies not first'
    used = {v - 1 for line in t97['lines'] for v in line[:7] if v}
    dropped = []
    while len(forwards) > MAX_FORWARDS:
        spare = [i for i in forwards if i not in used]
        assert spare, f'{t97["abbr"]}: more than {MAX_FORWARDS} forwards, all in line sets'
        worst = min(spare, key=lambda i: skater_overall(players[i]['r']))
        forwards.remove(worst)
        dropped.append(players[worst]['name'].decode('latin1'))
    order = goalies + forwards + defense
    assert len(order) <= MAX_PLAYERS, f'{t97["abbr"]}: {len(order)} players'
    new_index = {old: new for new, old in enumerate(order)}       # 0-based

    out_players = []
    for old in order:
        p = players[old]
        r = bytearray(p['r'])
        if p['pos'] == 0:
            r[4] ^= 1              # hand bit: NHL 97 1 = catches left -> NHL 94 0
            r[5] = 0               # NHL 94 goalies: 0 (the picker's goalie class)
        elif r[5] == 0:
            r[5] = 0x11            # a skater must not read as a goalie (never seen in NHL 97)
            log.append(f'{t97["abbr"]} {p["name"].decode("latin1")}: byte 5 was 0, set to $11')
        out_players.append((p['name'], bytes(r), p['pos']))

    lines = []
    for line in t97['lines']:
        nl = [new_index[v - 1] + 1 if v else 0 for v in line[:7]] + [0]
        lines.append(bytes(nl))

    sr = bytearray(t94['sr'])
    sr[3] = (len(forwards) << 4) | len(defense)

    godds = t97['godds']
    if nibble_count(be16(godds, 0)) != len(goalies):
        raise SystemExit(f'{t97["abbr"]}: goalie word {godds.hex()} does not count {len(goalies)} goalies')

    nick = NICKNAME_FIX.get(t97['abbr'], t97['nick'].decode('latin1')).encode('latin1')
    return {'abbr94': t94['abbr'], 'abbr': t97['abbr'], 'players': out_players, 'lines': lines, 'sr': bytes(sr),
            'godds': godds, 'pal': t94['pal'], 'strings': [t97['city'], t97['abbr'].encode(), nick, t97['arena']],
            'counts': (len(goalies), len(forwards), len(defense)), 'dropped': dropped}


def record_bytes(t):
    """One team record in NHL 94's layout: six word offsets, palettes, scouting,
    goalie word, line sets, players, end marker, then the four strings."""
    pad, sr, godds, ls = 12, 12 + 64, 12 + 64 + 4, 12 + 64 + 4 + 2
    pld = ls + 64
    body = bytearray()
    for name, r, _pos in t['players']:
        ln = 2 + len(name) + (len(name) & 1)
        assert ln <= 40, f'name too long: {name}'
        body += struct.pack('>H', ln) + name + b'\0' * (len(name) & 1) + r
    body += struct.pack('>H', 2)
    tn = pld + len(body)
    head = struct.pack('>6H', pld, pad, tn, ls, sr, godds)
    rec = head + t['pal'] + t['sr'] + t['godds'] + b''.join(t['lines']) + body
    for s in t['strings']:
        rec += string_bytes(s)
    if len(rec) & 1:
        rec += b'\0'
    return bytes(rec)


def featured(t, t94list, cards_by_name, nopic):
    """Goalie first, then up to five skaters; NHL 94's photo card when the player had one."""
    entries = []
    goalies = [i for i, p in enumerate(t['players']) if p[2] == 0]
    starter = t['lines'][0][0] - 1 if t['lines'][0][0] else 0
    g = starter if starter in goalies else goalies[0]
    entries.append((cards_by_name.get(norm(t['players'][g][0]), nopic['goalie']), g))
    skaters = [i for i, p in enumerate(t['players']) if p[2] != 0]
    with_card = [i for i in skaters if norm(t['players'][i][0]) in cards_by_name]
    rest = sorted((i for i in skaters if i not in with_card),
                  key=lambda i: -skater_overall(t['players'][i][1]))
    want = max(1, len(t94list) - 1)
    pick = sorted(with_card, key=lambda i: -skater_overall(t['players'][i][1]))[:want]
    pick += rest[:want - len(pick)]
    for k, i in enumerate(pick):
        pic = cards_by_name.get(norm(t['players'][i][0]), nopic['skater'][k % len(nopic['skater'])])
        entries.append((pic, i))
    return entries


def main():
    ap = argparse.ArgumentParser(description=__doc__.split('\n')[0])
    ap.add_argument('--rom94', required=True)
    ap.add_argument('--rom97', required=True)
    ap.add_argument('--out', required=True)
    ap.add_argument('--name', default='1996-97 (NHL 97)')
    ap.add_argument('--summary', help='write a readable roster list here')
    a = ap.parse_args()

    d94 = open(a.rom94, 'rb').read()
    d97 = open(a.rom97, 'rb').read()
    for d, crc, size, what in ((d94, ROM94_CRC, ROM94_SIZE, 'NHL 94'), (d97, ROM97_CRC, ROM97_SIZE, 'NHL 97')):
        if len(d) != size or zlib.crc32(d) != crc:
            raise SystemExit(f'{what} ROM: expected {size} bytes, CRC32 {crc:08X}; got {len(d)}, {zlib.crc32(d):08X}')

    teams94 = [read_team(d94, be32(d94, TEAMLIST94 + 4 * i), False) for i in range(NTEAMS)]
    recs97 = []
    for base in TEAMLISTS97:
        for i in range(31):
            r = be32(d97, base + 4 * i)
            if r not in recs97:
                recs97.append(r)
    teams97 = {t['abbr']: t for t in (read_team(d97, r, True) for r in recs97)}

    # NHL 94's featured pictures: which picture each 94 player had, and the silhouettes.
    lists94 = []
    for i in range(NTEAMS):
        p, entries = be32(d94, FEATURED94 + 4 * i), []
        assert 0xF8000 <= p < 0x100000, 'featured pictures table not where expected'
        while be32(d94, p):
            entries.append((be32(d94, p), be16(d94, p + 4)))
            p += 6
        lists94.append(entries)
    anh, fla = lists94[0], lists94[8]                  # the two teams without photos
    nopic_pics = {pic for pic, _ in anh + fla}
    nopic = {'goalie': fla[0][0], 'skater': sorted({pic for pic, _ in fla[1:]})}
    cards_by_name = {}
    for i, entries in enumerate(lists94):
        for pic, idx in entries:
            if pic not in nopic_pics:
                cards_by_name.setdefault(norm(teams94[i]['players'][idx]['name']), pic)

    log, conv = [], []
    for t94 in teams94:
        src = SLOT_SOURCE.get(t94['abbr'], t94['abbr'])
        if src not in teams97:
            raise SystemExit(f'no NHL 97 team for slot {t94["abbr"]}')
        conv.append(convert(t94, teams97[src], log))

    # The image mapped at $400000: team pointers, featured pointers, records, featured lists.
    blob = bytearray(8 * NTEAMS)
    team_ptrs, feat_ptrs = [], []
    for t in conv:
        team_ptrs.append(EXT_BASE + len(blob))
        blob += record_bytes(t)
    feat_rows = []
    for t, l94 in zip(conv, lists94):
        feat_ptrs.append(EXT_BASE + len(blob))
        rows = featured(t, l94, cards_by_name, nopic)
        feat_rows.append(rows)
        for pic, idx in rows:
            blob += struct.pack('>IH', pic, idx)
        blob += struct.pack('>I', 0)
    struct.pack_into(f'>{NTEAMS}I', blob, 0, *team_ptrs)
    struct.pack_into(f'>{NTEAMS}I', blob, 4 * NTEAMS, *feat_ptrs)

    name = a.name.encode('ascii')[:31]
    pack = MAGIC + struct.pack('>II', len(blob), zlib.crc32(blob)) + name.ljust(32, b'\0') + bytes(blob)
    pid = f'{zlib.crc32(pack):08X}'
    # A directory: the file is named by its pack id (<id>.n94r), the name the
    # web page and the server's launcher look for (web/launch_env.js ROSTERS).
    out = os.path.join(a.out, f'{pid}.n94r') if os.path.isdir(a.out) else a.out
    open(out, 'wb').write(pack)

    print(f'{out}: {len(pack)} bytes, pack id {pid}, image {len(blob)} bytes')
    for t, rows in zip(conv, feat_rows):
        g, f, dd = t['counts']
        cards = sum(1 for pic, _ in rows if pic not in nopic_pics)
        extra = f'  dropped: {", ".join(t["dropped"])}' if t['dropped'] else ''
        print(f'  {t["abbr94"]:3} <- {t["abbr"]:3}  G{g} F{f:2} D{dd:2} = {g + f + dd:2}  photos {cards}{extra}')
    for line in log:
        print('  note:', line)

    if a.summary:
        with open(a.summary, 'w') as fh:
            for t in conv:
                city, abbr, nick, arena = (s.decode('latin1') for s in t['strings'])
                fh.write(f'== slot {t["abbr94"]}: {city} {nick} ({abbr}), {arena}\n')
                for k, (nm, r, pos) in enumerate(t['players'], 1):
                    fh.write(f'  {k:2} {"G LDRDLWC RW"[2 * pos:2 * pos + 2].strip():2} {nm.decode("latin1")}\n')
                for line in t['lines']:
                    fh.write('  line ' + ' '.join(str(v) for v in line[:7]) + '\n')
    return 0


if __name__ == '__main__':
    sys.exit(main())
