#!/usr/bin/env python3
"""Survey NHL94 hack ROMs against the retail ROM using the recomp's code map.

usage: romscan.py RETAIL GAMEDIR ROM_OR_BPS... [--json OUT]
"""
import json, struct, sys, zlib, hashlib, os, bisect, re

def be16(d, a): return struct.unpack_from('>H', d, a)[0]
def be32(d, a): return struct.unpack_from('>I', d, a)[0]

# ---------------------------------------------------------------- patches
def bps_apply(src, patch):
    assert patch[:4] == b'BPS1'
    p = 4
    def num():
        nonlocal p
        data, shift = 0, 1
        while True:
            x = patch[p]; p += 1
            data += (x & 0x7f) * shift
            if x & 0x80: return data
            shift <<= 7
            data += shift
    ssize, tsize, msize = num(), num(), num()
    p += msize
    out = bytearray(tsize)
    op = sr = tr = 0
    end = len(patch) - 12
    while p < end:
        d = num(); cmd, ln = d & 3, (d >> 2) + 1
        if cmd == 0:
            out[op:op + ln] = src[op:op + ln]; op += ln
        elif cmd == 1:
            out[op:op + ln] = patch[p:p + ln]; p += ln; op += ln
        else:
            v = num(); off = (-1 if v & 1 else 1) * (v >> 1)
            if cmd == 2:
                sr += off
                out[op:op + ln] = src[sr:sr + ln]; sr += ln; op += ln
            else:
                tr += off
                for _ in range(ln):
                    out[op] = out[tr]; op += 1; tr += 1
    return bytes(out)

# ---------------------------------------------------------------- code map
def load_map(gamedir):
    starts = [int(l, 16) for l in open(os.path.join(gamedir, 'nhl94.code_addrs.txt')) if l.strip()]
    starts.sort()
    code = bytearray(0x100000)          # 1 = byte belongs to an instruction (estimated)
    for i, a in enumerate(starts):
        nxt = starts[i + 1] if i + 1 < len(starts) else a + 2
        ln = min(nxt - a, 10)
        code[a:a + ln] = b'\1' * ln
    funcs = []
    for l in open(os.path.join(gamedir, 'annotations_from_disasm.csv')):
        if l.startswith('#') or not l.strip(): continue
        a, name = l.split(',')[:2]
        if '.' in name or '~' in name: continue      # interior labels
        funcs.append((int(a, 16), name))
    funcs.sort()
    return code, funcs

def func_of(funcs, keys, a):
    i = bisect.bisect_right(keys, a) - 1
    return funcs[i] if i >= 0 else (0, '?')

HOOKS = [0x0076C0,0x00787E,0x017306,0x007998,0x015F28,0x015DB2,0x016920,0x016480,0x01A370,0x00A9D6,
         0x00B0E8,0x00C0BC,0x00C0DA,0x00D462,0x0F7ABA,0x0F6D5E,0x0F739E,0x0172C8,0x00AD42,0x00AE7C,
         0x00E456,0x00E464,0x00BD5E,0x00E4F8,0x00E502,0x007806,0x015842,0x012A06,0x012ECA,0x00FA7A,
         0x0123DE,0x01284E,0x012A50,0x00F9D8,0x01211A,0x0157E4,0x015788,0x015BA6,0x018BC8]
DATA_READS = {'TeamList':(0x30E, 28*4), 'FeaturedPictures':(0x0F92F4, 28*4), 'RevFrameTbl':(0x0F600E, 64),
              'RinkTiles1':(0x05605A, 16), 'RinkTiles2':(0x0B5180, 16), 'FaceoffSpr':(0x0A78AE, 32)}
HOT = {0x00794E:'DoGameFrame', 0x007938:'GameLoop', 0x00A9D6:'updateplayers', 0x015D9A:'VBlank'}

def teams(d):
    out = []
    a = 0x30E
    while a + 4 <= len(d):
        p = be32(d, a)
        if p == 0 or p & 1 or p < 0x200 or p >= len(d) - 16: break
        try:
            hdr = [be16(d, p + 2 * i) for i in range(6)]
            s = p + hdr[2]; names = []
            for _ in range(4):
                ln = be16(d, s)
                if not (2 <= ln < 64): raise ValueError
                names.append(d[s + 2:s + ln].split(b'\0')[0].decode('latin1')); s += ln
            np, q = 0, p + hdr[0]
            while be16(d, q) != 2 and np < 60:
                ln = be16(d, q)
                if not (4 <= ln <= 40 and ln % 2 == 0): raise ValueError
                q += ln + 8; np += 1
        except (ValueError, struct.error):
            break
        out.append({'ptr': p, 'abbr': names[1], 'city': names[0], 'nick': names[2], 'players': np})
        a += 4
    return out

def abs_targets(d, lo, hi):
    """JSR/JMP abs.l (4EB9/4EF9) in [lo,hi) with targets >= $0FFAC0 (free space / expansion)."""
    res = []
    for m in re.finditer(rb'\x4e[\xb9\xf9]', d[lo:hi]):
        a = lo + m.start()
        if a & 1 or a + 6 > len(d): continue
        t = be32(d, a + 2)
        if 0x0FFAC0 <= t < len(d) and not t & 1:
            res.append((a, 'jsr' if d[a + 1] == 0xB9 else 'jmp', t))
    return res

def scan(retail, code, funcs, path):
    raw = open(path, 'rb').read()
    if path.endswith('.bps'):
        raw = bps_apply(retail, raw)
    d = raw
    r = {'file': os.path.relpath(path), 'size': len(d), 'crc32': '%08X' % zlib.crc32(d),
         'sha1': hashlib.sha1(d).hexdigest()[:12],
         'name': d[0x150:0x180].decode('latin1').strip(), 'product': d[0x180:0x18E].decode('latin1'),
         'rom_end': '%06X' % be32(d, 0x1A4), 'sram_hdr': d[0x1B0:0x1BC].hex(),
         'csum_call_300': d[0x300:0x306].hex(), 'a130f1_refs': len(re.findall(rb'\x00\xa1\x30\xf1', d))}
    keys = [f[0] for f in funcs]
    n = min(len(d), 0x100000)
    diff_code = diff_data = 0
    dirty = {}
    for a in range(n):
        if d[a] != retail[a]:
            if code[a]:
                diff_code += 1
                f = func_of(funcs, keys, a)
                dirty.setdefault(f, []).append(a)
            else:
                diff_data += 1
    r['diff_code_bytes'] = diff_code
    r['diff_data_bytes'] = diff_data
    r['dirty_funcs'] = len(dirty)
    r['dirty_list'] = ['%06X %s (%d)' % (f[0], f[1], len(v)) for f, v in sorted(dirty.items())]
    r['hot_dirty'] = [HOT[f[0]] for f in dirty if f[0] in HOT]
    r['hooks_touched'] = ['%06X' % h for h in HOOKS if d[h:h + 16] != retail[h:h + 16]]
    r['hook_funcs_dirty'] = sorted({'%06X %s' % func_of(funcs, keys, h) for h in HOOKS
                                    if func_of(funcs, keys, h) in dirty})
    r['data_reads_changed'] = [k for k, (a, ln) in DATA_READS.items() if d[a:a + ln] != retail[a:a + ln]]
    tl = teams(d)
    r['teams'] = len(tl)
    r['team_abbrs'] = ' '.join(t['abbr'] for t in tl)
    r['team_ptr_range'] = ('%06X-%06X' % (min(t['ptr'] for t in tl), max(t['ptr'] for t in tl))) if tl else ''
    r['max_players'] = max((t['players'] for t in tl), default=0)
    # hooks from patched retail code into free space / expansion
    hooks_out = [x for x in abs_targets(d, 0x200, 0x0FFAC0) if retail[x[0]:x[0] + 6] != d[x[0]:x[0] + 6]]
    r['patch_calls_out'] = len(hooks_out)
    r['patch_call_targets'] = sorted({'%06X' % t for _, _, t in hooks_out})[:40]
    r['code_above_1mb'] = bool(any(t >= 0x100000 for _, _, t in hooks_out))
    # how much of the expansion area is used (non-FF)
    if len(d) > 0x100000:
        used = sum(1 for i in range(0x100000, len(d), 256) if d[i:i + 256].count(0xFF) < 256)
        r['ext_used_kb'] = used // 4
    return r

def main():
    args = sys.argv[1:]
    out = None
    if '--json' in args:
        i = args.index('--json'); out = args[i + 1]; del args[i:i + 2]
    retail = open(args[0], 'rb').read()
    assert zlib.crc32(retail) == 0x9438F5DD
    code, funcs = load_map(args[1])
    res = [scan(retail, code, funcs, p) for p in args[2:]]
    for r in res:
        print('=' * 78)
        for k, v in r.items():
            if k == 'dirty_list':
                print('  dirty_list:'); [print('     ', x) for x in v[:60]]
                if len(v) > 60: print('      ... %d more' % (len(v) - 60))
            else:
                print('  %-20s %s' % (k, v))
    if out:
        json.dump(res, open(out, 'w'), indent=1)

main()
