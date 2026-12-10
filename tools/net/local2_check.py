#!/usr/bin/env python3
"""local2_check.py -- reads the logs of one tools/net/local2_test.sh run (seat0.log seat1.log seat2.log).

  local2_check.py <dir> timeline|second|kill [<other dir for 'differs'>]

timeline  every TIMELINE tick the peers have in common carries the same digest (and there are enough of them).
second    the second pad's input really reached the game: every peer published rows2 for the second person's
          slot, with direction bits, A/B/C and START alone (0x80) while the first pad was idle (rows=000).
stray     the stray byte 2 of <slot> (no second player there) was seen and dropped by every peer, and that slot
          never published a second pad.
kill      the owner's process was killed: every surviving peer's human_mask lost the owner's seat AND its second
          person's seat at once (one transition), at the same sim tick on both peers.
differs   (needs a second dir) the run's digests differ from the control run's after the first second-pad press.
Exit status 0 = all checks of that kind passed.
"""
import re, sys, os


def timeline(path):
    d = {}
    for line in open(path, errors='replace'):
        m = re.match(r'TIMELINE t=(\d+) d=([0-9a-f]+)', line)
        if m:
            d[int(m.group(1))] = m.group(2)
    return d


def main():
    out, kind = sys.argv[1], sys.argv[2]
    seats = [s for s in (0, 1, 2) if os.path.exists(os.path.join(out, 'seat%d.log' % s))]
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
        # Enough of the game to mean something: digests after the puck drop (t > 2000) too.
        late = [t for t in common if t > 2000]
        print('timeline: %d common ticks after t=2000' % len(late))
        ok = ok and len(late) >= 10
    elif kind == 'second':
        for s in seats:
            rows = []
            for line in open(os.path.join(out, 'seat%d.log' % s), errors='replace'):
                m = re.match(r'\[publish\] sim=(\d+) slot=1 rows=([0-9a-f]+) rows2=([0-9a-f]+)', line)
                if m:
                    rows.append((int(m.group(1)), int(m.group(2), 16), int(m.group(3), 16)))
            r2 = [r[2] for r in rows]
            dirs = any(v & 0x0F for v in r2)
            btn = {n: any(v & bit for v in r2) for n, bit in (('B', 0x10), ('C', 0x20), ('A', 0x40))}
            start_alone = any(r[2] == 0x80 and r[1] == 0 for r in rows)
            first_idle = all(r[1] == 0 for r in rows)
            good = dirs and all(btn.values()) and start_alone and first_idle
            print('second seat%d: %d published changes, dpad=%s buttons=%s start_alone(0x80)=%s first_pad_idle=%s -> %s' % (
                s, len(rows), dirs, btn, start_alone, first_idle, 'ok' if good else 'FAIL'))
            ok = ok and good
    elif kind == 'stray':
        slot = int(sys.argv[3])
        for s in seats:
            text = open(os.path.join(out, 'seat%d.log' % s), errors='replace').read()
            dropped = re.search(r'\[stray\] slot=%d byte2=ff dropped' % slot, text) is not None
            published = re.search(r'\[publish\] sim=\d+ slot=%d rows=[0-9a-f]+ rows2=' % slot, text) is not None
            print('stray seat%d: stray byte seen and dropped=%s, second pad published for slot %d=%s' % (
                s, dropped, slot, published))
            ok = ok and dropped and not published
    elif kind == 'kill':
        owner = int(sys.argv[3]) if len(sys.argv) > 3 else 1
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
            # players 1 (the owner) and 3 (its second person) leave together: f -> 5, one step
            drop = [(t, m) for (t, m) in masks if m == 0x5]
            direct = any(a == 0xF and b == 0x5 for a, b in zip(seq, seq[1:]))
            if not drop or not direct:
                print('kill seat%d: FAIL (no single F -> 5 transition)' % s)
                ok = False
            else:
                first[s] = drop[0][0]
        if len(set(first.values())) == 1 and len(first) == len(survivors):
            print('kill: both seats released at sim tick %d on every survivor' % list(first.values())[0])
        else:
            print('kill: FAIL (release ticks differ or missing: %s)' % first)
            ok = False
    elif kind == 'differs':
        other = sys.argv[3]
        a = {s: timeline(os.path.join(out, 'seat%d.log' % s)) for s in seats[:1]}[seats[0]]
        b = timeline(os.path.join(other, 'seat0.log'))
        common = sorted(set(a) & set(b))
        diff = [t for t in common if a[t] != b[t]]
        same_before = all(a[t] == b[t] for t in common if t < 2400)
        print('differs: %d common ticks with the control run, %d differ (first at t=%s), identical before the second pad moves: %s' % (
            len(common), len(diff), diff[0] if diff else '-', same_before))
        ok = bool(diff)
    sys.exit(0 if ok else 1)


main()
