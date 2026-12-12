#!/usr/bin/env python3
"""Generate game/nhl94_hook_contracts.inc (and web/rom_contracts.js): what each game_hook site relies on.

Every game.toml game_hook site gets a *contract*: the exact ROM byte span its C
code relies on (the instruction at the hook, the neighbours whose registers or
branches the hook uses, or the whole routine when the hook replaces it), stored
as offset + length + CRC32. No ROM bytes are written, only checksums.
game/nhl94_hooks.c checks every contract against the loaded cartridge at start
and turns a feature off when any of its contracts fails
(docs/CUSTOM_ROMS_PLAN.md section 2.7).

    python3 tools/hooks/gen_hook_contracts.py --rom game/NHL94.bin            # write the .inc
    python3 tools/hooks/gen_hook_contracts.py --rom game/NHL94.bin --check    # compare only

--check also verifies that the table and game.toml list the same hook sites.
Instruction boundaries come from game/nhl94.code_addrs.txt, routine extents
from game/annotations_from_disasm.csv (the next top-level function).
"""
import argparse, os, re, sys, zlib

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
GAME = os.path.join(ROOT, 'game')
OUT = os.path.join(GAME, 'nhl94_hook_contracts.inc')
OUT_JS = os.path.join(ROOT, 'web', 'rom_contracts.js')
RETAIL_CRC, RETAIL_SIZE = 0x9438F5DD, 0x100000

# Features (game/nhl94_hooks.h). A feature is available only when every
# contract that names it holds.
CORE, VIEW, ZOOM, LOCK, C4, FMT4, BUILDS = ('CORE', 'VIEW', 'ZOOM', 'LOCK', 'CLASSIC4', 'FMT4V4', 'BUILDS')

def ins(before=0, after=0):
    """The instruction at the hook, `before` instructions before it and `after` after it."""
    return ('ins', before, after)

ROUTINE = ('routine',)              # entry .. next top-level function (hook replaces the routine)

# (pc, features, kind, span, what). kind: observe = reads only; modify = changes
# registers / RAM and lets the instruction run; replace = may skip the routine (rts).
HOOKS = [
    # Guest stack resets: the instruction before the hook must be `movea.w #$FFFE,sp`.
    (0x0076C0, [CORE], 'modify', ins(1, 0), 'stack reset after movea.w #$FFFE,sp (Begin)'),
    (0x00787E, [CORE], 'modify', ins(1, 0), 'stack reset after movea.w #$FFFE,sp (StartPer)'),
    (0x017306, [CORE], 'modify', ins(1, 0), 'stack reset after movea.w #$FFFE,sp (sub_172FA)'),
    # Per-player views (presentation only).
    (0x007998, [VIEW], 'modify', ins(), 'DoGameFrame: jmp setvideo'),
    (0x015F28, [VIEW], 'observe', ins(), 'setvideo: bset #dfok,(disflags).w'),
    (0x015DB2, [VIEW], 'observe', ins(), 'VBlank: bsr DumpSprites'),
    (0x016920, [ZOOM], 'replace', ROUTINE, 'find3d (zoomed views)'),
    (0x016480, [ZOOM], 'replace', ROUTINE, 'checksso (zoomed views)'),
    # Player lock / Position lock, virtual pads, call for pass.
    (0x01A370, [LOCK, C4], 'replace', ('range', 0x01A4EE), 'ReadJoyData + pad readers (replaced)'),
    # The same pads written after the cartridge's own reader, for hacks that rewrite ReadJoyData
    # (6-button readers): MusicVB's bsr ReadJoyData and the instruction after it. ALT below.
    (0x01A50E, [LOCK, C4], 'modify', ins(1, 0), 'MusicVB after bsr ReadJoyData (pads when $01A370 is changed)'),
    (0x00A9D6, [LOCK, C4], 'modify', ins(0, 1), 'updateplayers entry'),
    (0x00B0E8, [LOCK], 'modify', ins(0, 1), 'doinput entry'),
    (0x00C0BC, [LOCK], 'replace', ROUTINE, 'setc1player (refused)'),
    (0x00C0DA, [LOCK], 'replace', ROUTINE, 'setc2player (refused)'),
    (0x00D462, [LOCK], 'modify', ins(1, 0), 'assgoaliectrl .cont2'),
    (0x0F7ABA, [LOCK, C4], 'modify', ins(), 'ChangeOption .set: move.w d3,0(a2,d7.w)'),
    # The same store rewritten after it ran, for hacks that move `move.w d3,0(a2,d7.w); tst.w d2`
    # into a jsr subroutine (SPLICE below): the beq it returns to. ALT below.
    (0x0F7AC0, [LOCK, C4], 'modify', ins(), 'ChangeOption .set: beq after the store (store moved by a jsr)'),
    (0x00AD42, [LOCK], 'modify', ins(0, 1), 'updateplayers .t1: cmp.w #$B,d6'),
    (0x00AE7C, [LOCK], 'modify', ins(), 'updateplayers .t1cont'),
    (0x00E456, [LOCK], 'modify', ins(0, 1), 'chk4pass: cmp.w #$C,d0'),
    (0x00E464, [LOCK], 'modify', ins(0, 1), 'chk4pass: cmpi.w #6,SCnum(a3)'),
    (0x00E4F8, [LOCK], 'modify', ins(0, 1), 'chk4pass: eor.w d0,d1'),
    (0x00E502, [LOCK], 'modify', ins(0, 1), 'chk4pass .oko: cmp.w #$58,d0'),
    (0x00BD5E, [LOCK], 'modify', ins(0, 1), 'dopass: tst.l d4 after the receiver loop'),
    (0x015788, [LOCK], 'observe', ins(), 'setpersonel entry'),
    # Classic 2v2 (plus ReadJoyData, updateplayers and ChangeOption above).
    (0x0F6D5E, [C4], 'replace', ROUTINE, 'Detect4WayPlay (replaced)'),
    (0x0F739E, [C4], 'observe', ins(), 'GameSetUp entry'),
    (0x0172C8, [C4], 'observe', ins(), 'GameOver entry'),
    # 4v4 format.
    (0x007806, [FMT4, BUILDS], 'modify', ins(1, 0), 'restoreteams .r: moveq #50,d0 after move.w #6,tmap(a2)'),
    (0x015842, [FMT4], 'modify', ins(1, 0), 'SetPlList: after movea.l #priolist,a0'),
    (0x012A06, [FMT4], 'modify', ins(1, 0), 'releasepl: after movea.l #priolist,a0'),
    (0x012ECA, [FMT4], 'modify', ins(1, 0), 'getlinee: after movea.l #priolist,a0'),
    (0x00FA7A, [FMT4], 'modify', ins(1, 0), 'puckfaceoff2 .t0: adda.w d4,a1 after movea.l #.apl,a1'),
    (0x0123DE, [FMT4], 'replace', ROUTINE, 'InProgress_ap (replaced)'),
    (0x01284E, [FMT4], 'modify', ins(0, 1), 'PenGoalStuff: cmpi.w #6,tmap(a1)'),
    (0x012A50, [FMT4], 'replace', ins(0, 1), 'GetLowestPen .endoflist: cmpi.w #6,tmap(a3)'),
    (0x00F9D8, [FMT4], 'modify', ins(1, 0), 'puckfaceoff2 after bsr ResetBench'),
    (0x01211A, [FMT4], 'replace', ROUTINE, 'PenShotChk (replaced)'),
    (0x0157E4, [FMT4], 'modify', ins(0, 1), 'setpersonel pass 2: moveq #5,d4'),
    # Per-player builds.
    (0x015BA6, [BUILDS], 'modify', ins(1, 0), 'setplayer: move.b (a0),rostnum(a3) after subq.w #pldsize,a0'),
    (0x018BC8, [BUILDS], 'replace', ROUTINE, 'GetPlayerNamePointer (replaced)'),
]

# Alternative groups: contracts with the same group number stand in for each other. A feature
# loses a contract of a group only when no contract of that group holds.
ALT = {0x01A370: 1, 0x01A50E: 1, 0x0F7ABA: 2, 0x0F7AC0: 2}

# Splice contracts: besides its own span, the contract at the key needs the instructions
# [site, key) of the original to have moved into a subroutine: `jsr abs.l T` at site, and T's
# first 64 bytes holding those instructions in order with the last one followed by rts.
SPLICE = {0x0F7AC0: 0x0F7ABA}


def load_map():
    starts = sorted(int(l, 16) for l in open(os.path.join(GAME, 'nhl94.code_addrs.txt')) if l.strip())
    funcs = []
    for l in open(os.path.join(GAME, 'annotations_from_disasm.csv')):
        if l.startswith('#') or not l.strip():
            continue
        a, name = l.split(',')[:2]
        if '.' not in name and '~' not in name:
            funcs.append(int(a, 16))
    return starts, sorted(funcs)


def span_of(pc, span, starts, funcs):
    import bisect
    i = bisect.bisect_left(starts, pc)
    if i >= len(starts) or starts[i] != pc:
        sys.exit(f'${pc:06X} is not an instruction start in nhl94.code_addrs.txt')
    if span[0] == 'ins':
        _, before, after = span
        lo, hi = starts[i - before], starts[i + after + 1]
        if hi - starts[i + after] > 10:
            sys.exit(f'${pc:06X}: cannot size the last instruction (gap {hi - starts[i + after]})')
        return lo, hi - lo
    if span[0] == 'range':
        return pc, span[1] - pc
    j = bisect.bisect_right(funcs, pc)
    if pc not in funcs or j >= len(funcs):
        sys.exit(f'${pc:06X} is not a top-level routine in annotations_from_disasm.csv')
    return pc, funcs[j] - pc


def splice_of(pc, rom, starts):
    """(splice site, the moved instructions as hex joined by "|"), or (0, "")."""
    import bisect
    site = SPLICE.get(pc)
    if site is None:
        return 0, ''
    i, j = bisect.bisect_left(starts, site), bisect.bisect_left(starts, pc)
    return site, '|'.join(rom[starts[k]:starts[k + 1]].hex().upper() for k in range(i, j))


def rows(rom):
    starts, funcs = load_map()
    out = []
    for pc, feats, kind, span, what in HOOKS:
        lo, n = span_of(pc, span, starts, funcs)
        if not (0 < n <= 0x400):
            sys.exit(f'${pc:06X}: odd contract length {n}')
        site, moved = splice_of(pc, rom, starts)
        out.append(dict(pc=pc, lo=lo, n=n, crc=zlib.crc32(rom[lo:lo + n]), feats=feats, kind=kind, what=what,
                        alt=ALT.get(pc, 0), site=site, moved=moved))
    return out


def toml_sites():
    text = open(os.path.join(GAME, 'game.toml')).read()
    return {int(m.group(1), 16) for m in
            re.finditer(r'\[\[widescreen_site\]\]\s*\naddr\s*=\s*0x([0-9A-Fa-f]+)\s*\nkind\s*=\s*"game_hook"', text)}


def render(rom):
    lines = ['/* nhl94_hook_contracts.inc - GENERATED by tools/hooks/gen_hook_contracts.py from the',
             ' * retail ROM (CRC32 9438F5DD). Do not edit. One row per game.toml game_hook site:',
             ' * { hook pc, contract start, contract length, CRC32 of those retail bytes, features, kind, what,',
             ' *   alternative group (0 none: contracts of one group stand in for each other),',
             ' *   splice site (0 none) and the instructions moved from it ("|" between instructions) } */']
    for r in rows(rom):
        mask = ' | '.join(f'NHL94_F_{f}' for f in r['feats'])
        site = f"0x{r['site']:06X}u" if r['site'] else '0u'
        lines.append(f"{{ 0x{r['pc']:06X}u, 0x{r['lo']:06X}u, {r['n']:4d}u, 0x{r['crc']:08X}u, {mask}, "
                     f"NHL94_HOOK_{r['kind'].upper()}, \"{r['what']}\", {r['alt']}, {site}, \"{r['moved']}\" }},")
    return '\n'.join(lines) + '\n'


# The same table for the web page's import card (web/rom_profile.js): feature names as strings.
def render_js(rom):
    lines = ['// rom_contracts.js - GENERATED by tools/hooks/gen_hook_contracts.py from the retail ROM',
             '// (CRC32 9438F5DD), the same table as game/nhl94_hook_contracts.inc. Do not edit.',
             '// [hook pc, contract start, length, CRC32, features, what, alternative group, splice site, moved]',
             'export const CONTRACTS = [']
    for r in rows(rom):
        feats = ', '.join(f"'{f}'" for f in r['feats'])
        what = r['what'].replace("'", "\\'")
        lines.append(f"  [0x{r['pc']:06X}, 0x{r['lo']:06X}, {r['n']}, 0x{r['crc']:08X}, [{feats}], '{what}', "
                     f"{r['alt']}, 0x{r['site']:06X}, '{r['moved']}'],")
    lines.append('];')
    return '\n'.join(lines) + '\n'


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--rom', required=True)
    ap.add_argument('--check', action='store_true')
    a = ap.parse_args()
    rom = open(a.rom, 'rb').read()
    if len(rom) != RETAIL_SIZE or zlib.crc32(rom) != RETAIL_CRC:
        sys.exit('--rom must be the retail NHL 94 cartridge (1 MB, CRC32 9438F5DD)')
    pcs = [h[0] for h in HOOKS]
    if len(set(pcs)) != len(pcs):
        sys.exit('duplicate hook pc in HOOKS')
    sites = toml_sites()
    if sites != set(pcs):
        sys.exit('game.toml game_hook sites and HOOKS differ: only in game.toml ' +
                 ' '.join(f'${x:06X}' for x in sorted(sites - set(pcs))) + '; only in HOOKS ' +
                 ' '.join(f'${x:06X}' for x in sorted(set(pcs) - sites)))
    outs = [(OUT, render(rom)), (OUT_JS, render_js(rom))]
    if a.check:
        for path, text in outs:
            cur = open(path).read() if os.path.exists(path) else ''
            if cur != text:
                sys.exit(f'{os.path.relpath(path, ROOT)} is stale: rerun tools/hooks/gen_hook_contracts.py')
        print(f'hook contracts OK: {len(HOOKS)} sites, tables current, game.toml matches')
        return
    for path, text in outs:
        open(path, 'w').write(text)
        print(f'wrote {os.path.relpath(path, ROOT)}: {len(HOOKS)} contracts')


main()
