#!/usr/bin/env python3
"""profsum.py PROF FRAMES [ROM] [--dirty romscan.json-file-key]

Summarise a GENESIS_SPIKE_PROF histogram: instructions per frame in total, per top-level
routine (retail map), in new code (>= $0FFAC0 or above 1 MB), and - given a hack ROM - in the
routines that ROM changes (what a hybrid build would interpret).
"""
import array, bisect, json, os, sys
GAME = os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', '..', '..', 'game')   # NHL94Recomp/game
RETAIL = GAME + '/NHL94.bin'

def funcs():
    fs = []
    for l in open(GAME + '/annotations_from_disasm.csv'):
        if l.startswith('#') or not l.strip():
            continue
        a, n = l.split(',')[:2]
        if '.' not in n and '~' not in n:
            fs.append((int(a, 16), n))
    fs.sort()
    return fs

def load(prof):
    h = array.array('I'); h.frombytes(open(prof, 'rb').read())
    if sys.byteorder == 'little':
        pass
    return h

def dirty_funcs(rom_path, fs, code):
    r = open(RETAIL, 'rb').read(); d = open(rom_path, 'rb').read()
    keys = [f[0] for f in fs]
    dirty = set()
    for a in range(0x200, min(len(d), 0x100000)):
        if d[a] != r[a] and code[a]:
            i = bisect.bisect_right(keys, a) - 1
            if i >= 0: dirty.add(fs[i][0])
    return dirty

def code_map():
    starts = sorted(int(l, 16) for l in open(GAME + '/nhl94.code_addrs.txt') if l.strip())
    code = bytearray(0x100000)
    for i, a in enumerate(starts):
        nxt = starts[i + 1] if i + 1 < len(starts) else a + 2
        ln = min(nxt - a, 10); code[a:a + ln] = b'\1' * ln
    return code

def main():
    prof, frames = sys.argv[1], int(sys.argv[2])
    rom = sys.argv[3] if len(sys.argv) > 3 else None
    h = load(prof)
    fs = funcs(); keys = [f[0] for f in fs]
    total = sum(h)
    per = {}
    newcode = 0
    for i in range(0x200000):
        c = h[i]
        if not c: continue
        a = i * 2
        if a >= 0x0FFAC0:
            newcode += c; continue
        j = bisect.bisect_right(keys, a) - 1
        per[fs[j]] = per.get(fs[j], 0) + c
    ram = h[0x200000]
    out = {'insn_per_frame': total / frames, 'new_code_per_frame': newcode / frames, 'ram_per_frame': ram / frames}
    print(f'{os.path.basename(prof)}: {total/frames:,.0f} insn/frame (new code {newcode/frames:,.0f}, RAM {ram/frames:,.0f})')
    top = sorted(per.items(), key=lambda x: -x[1])[:12]
    print('  top routines: ' + ', '.join(f'{n} {c/frames:,.0f}' for (a, n), c in top))
    for want in ('updateplayers', 'DoGameFrame', 'find3d', 'doinput', 'CheckingCalc', 'puckfaceoff2'):
        c = sum(v for (a, n), v in per.items() if n == want)
        print(f'  {want}: {c/frames:,.1f}/frame', end=';')
    print()
    if rom:
        dirty = dirty_funcs(rom, fs, code_map())
        d_insn = sum(v for (a, n), v in per.items() if a in dirty)
        hyb = d_insn + newcode
        out.update(dirty_routines=len(dirty), dirty_per_frame=d_insn / frames, hybrid_per_frame=hyb / frames)
        hot = sorted(((n, v) for (a, n), v in per.items() if a in dirty), key=lambda x: -x[1])[:8]
        print(f'  hybrid estimate: {len(dirty)} changed routines run {d_insn/frames:,.0f} insn/frame + new code '
              f'{newcode/frames:,.0f} = {hyb/frames:,.0f} insn/frame ({100*hyb/total:.1f} % of all)')
        print('  hottest changed: ' + ', '.join(f'{n} {v/frames:,.0f}' for n, v in hot))
    if len(sys.argv) > 4:
        json.dump(out, open(sys.argv[4], 'w'))

main()
