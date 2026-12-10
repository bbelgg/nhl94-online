#!/usr/bin/env python3
"""local4_check.py -- reads the logs of one tools/net/local4_test.sh match (seat0.log seat1.log [seat2.log]).

  local4_check.py <dir> timeline [peers]
  local4_check.py <dir> people <n>               n = people at the owner's computer (wire slot 1)
  local4_check.py <dir> stray <slot> <bytes>      bytes: comma list of 2,3,1 (the row bytes a stray was sent in)
  local4_check.py <dir> kill <full mask hex> <mask after hex> [owner slot]
  local4_check.py <dir> differs <control dir> <person>

timeline  every TIMELINE tick the peers have in common carries the same digest (and there are enough of them).
people    every person at the owner's computer reached the game on every peer: person 0 is `rows`, persons 1..3 are
          rows2..rows4 of the [publish] lines of slot 1. Each one's d-pad, A, B, C and START alone (0x80 while all
          the others at that computer were idle) were published.
stray     the stray bytes sent by <slot> (which has no extra people) were seen and dropped by every peer, and that slot
          never published an extra pad.
kill      the owner's process was killed: every surviving peer's human_mask went from <full> to <after> in ONE step
          (all of the owner's seats at once), at the same sim tick on every survivor.
differs   the control run (person <person> idle) is identical to this run until that person's first press, and its
          digests differ afterwards: the person's pad is what changed the game.
Exit status 0 = all checks of that kind passed.
"""
import re, sys, os

PUB = re.compile(r'\[publish\] sim=(\d+) slot=(\d+) rows=([0-9a-f]+)((?: rows\d=[0-9a-f]+)*)')


def timeline(path):
    d = {}
    for line in open(path, errors='replace'):
        m = re.match(r'TIMELINE t=(\d+) d=([0-9a-f]+)', line)
        if m:
            d[int(m.group(1))] = m.group(2)
    return d


def seats_of(out):
    return [s for s in (0, 1, 2) if os.path.exists(os.path.join(out, 'seat%d.log' % s))]


def publishes(path, slot):
    """[(sim tick, [person 0 value, person 1, person 2, person 3])] for one wire slot."""
    rows = []
    for line in open(path, errors='replace'):
        m = PUB.match(line)
        if m and int(m.group(2)) == slot:
            v = [int(m.group(3), 16), 0, 0, 0]
            for k, val in re.findall(r'rows(\d)=([0-9a-f]+)', m.group(4)):
                v[int(k) - 1] = int(val, 16)
            rows.append((int(m.group(1)), v))
    return rows


def main():
    out, kind = sys.argv[1], sys.argv[2]
    seats = seats_of(out)
    ok = True
    if kind == 'timeline':
        peers = [int(x) for x in (sys.argv[3].split(',') if len(sys.argv) > 3 else seats)]
        tl = {s: timeline(os.path.join(out, 'seat%d.log' % s)) for s in peers}
        common = set.intersection(*[set(t) for t in tl.values()])
        bad = [t for t in sorted(common) if len({tl[s][t] for s in peers}) != 1]
        print('timeline: peers %s, %s ticks each (%s common), %d disagree%s' % (
            peers, '/'.join(str(len(t)) for t in tl.values()), len(common), len(bad),
            (' first at t=%d' % bad[0]) if bad else ''))
        ok = len(common) >= 20 and not bad
        late = [t for t in common if t > 2000]   # enough of the game to mean something
        print('timeline: %d common ticks after t=2000' % len(late))
        ok = ok and len(late) >= 10
    elif kind == 'people':
        n = int(sys.argv[3])
        for s in seats:
            rows = publishes(os.path.join(out, 'seat%d.log' % s), 1)
            for p in range(n):
                vals = [r[1][p] for r in rows]
                dirs = any(v & 0x0F for v in vals)
                btn = {nm: any(v & bit for v in vals) for nm, bit in (('B', 0x10), ('C', 0x20), ('A', 0x40))}
                # START alone: this person at 0x80, everybody else at the computer idle
                alone = any(r[1][p] == 0x80 and all(r[1][q] == 0 for q in range(4) if q != p) for r in rows)
                good = dirs and all(btn.values()) and alone
                print('people seat%d person %d: dpad=%s buttons=%s start_alone(0x80)=%s -> %s' % (
                    s, p, dirs, btn, alone, 'ok' if good else 'FAIL'))
                ok = ok and good
            for p in range(n, 4):
                if any(r[1][p] for r in rows):
                    print('people seat%d: person %d does not exist but published a pad: FAIL' % (s, p))
                    ok = False
    elif kind == 'stray':
        slot = int(sys.argv[3])
        for s in seats:
            text = open(os.path.join(out, 'seat%d.log' % s), errors='replace').read()
            for b in sys.argv[4].split(','):
                seen = re.search(r'\[stray\] slot=%d byte%s=[0-9a-f]+ dropped' % (slot, b), text) is not None
                print('stray seat%d: byte %s of slot %d seen and dropped=%s' % (s, b, slot, seen))
                ok = ok and seen
            extra = re.search(r'\[publish\] sim=\d+ slot=%d rows=[0-9a-f]+ rows\d=' % slot, text) is not None
            print('stray seat%d: slot %d published an extra pad=%s' % (s, slot, extra))
            ok = ok and not extra
    elif kind == 'kill':
        full, after = int(sys.argv[3], 16), int(sys.argv[4], 16)
        owner = int(sys.argv[5]) if len(sys.argv) > 5 else 1
        survivors = [s for s in seats if s != owner]
        first = {}
        for s in survivors:
            masks = []
            for line in open(os.path.join(out, 'seat%d.log' % s), errors='replace'):
                m = re.match(r'\[humans\] sim=(\d+) human_mask=([0-9a-f]+)', line)
                if m:
                    masks.append((int(m.group(1)), int(m.group(2), 16)))
            seq = [m for _, m in masks]
            print('kill seat%d: human_mask sequence %s' % (s, ' '.join('%x' % m for m in seq)))
            step = [t for (_, a), (t, b) in zip(masks, masks[1:]) if a == full and b == after]
            if not step:
                print('kill seat%d: FAIL (no single %x -> %x transition)' % (s, full, after))
                ok = False
            else:
                first[s] = step[0]
        if len(first) == len(survivors) and len(set(first.values())) == 1:
            print('kill: all of the owner\'s seats released at sim tick %d on every survivor' % list(first.values())[0])
        else:
            print('kill: FAIL (release ticks differ or missing: %s)' % first)
            ok = False
    elif kind == 'differs':
        other, person = sys.argv[3], int(sys.argv[4])
        a = timeline(os.path.join(out, 'seat0.log'))
        b = timeline(os.path.join(other, 'seat0.log'))
        # the person's first press, on the real run's own log
        pubs = publishes(os.path.join(out, 'seat0.log'), 1)
        press = [t for t, v in pubs if v[person]]
        common = sorted(set(a) & set(b))
        diff = [t for t in common if a[t] != b[t]]
        first_press = press[0] if press else None
        same_before = first_press is not None and all(a[t] == b[t] for t in common if t < first_press)
        print('differs person %d: first press at sim %s; %d common ticks, %d differ (first at t=%s), '
              'identical before the press: %s' % (person, first_press, len(common), len(diff),
                                                  diff[0] if diff else '-', same_before))
        ok = bool(diff) and same_before and diff[0] >= first_press
    sys.exit(0 if ok else 1)


main()
