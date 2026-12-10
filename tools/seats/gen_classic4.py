#!/usr/bin/env python3
"""gen_classic4.py -- seeded input scripts for the Classic 2v2 (classic4) tests, docs/CLASSIC_2V2_PLAN.md.

  gen_classic4.py <pads> <frames> <seed> [--menu-pad N]      e.g.  gen_classic4.py 1,2,3,4 6000 1

<pads> = the game pads (= lobby seats + 1) that have a human: only those get a PLAYER directive, and the
runner's human_mask is the set of PLAYER numbers a script uses, so the pad list IS the lineup (1,3 = 2 vs CPU,
1,3,2 = 2 vs 1, 1,2 = 1 vs 1, 1 = 1 vs CPU, 2,4 = away only ...). The boot menu (Players is forced to Four by
the classic4 hook whatever is pressed) is driven by --menu-pad (default: the first pad). Then every 60-140
frames three random pads change direction and sometimes tap B (switch / check), A (pass) or C (shoot).
Run:  NHL94_SEATS=classic4 NHL94_SEATS_TRACE=200 (tools/seats/classic4_checks.sh does it all).
The output is committed (classic4_*.input) so the tests are reproducible."""
import random, sys

BOOT = """# Title -> setup (Players is forced to Four) -> 30 s periods -> on ice (~t1480).
WAIT 600
PRESS START 5
WAIT 120
PRESS START 5
WAIT 120
PRESS DOWN 5
WAIT 20
PRESS RIGHT 5
WAIT 20
PRESS RIGHT 5
WAIT 20
PRESS RIGHT 5
WAIT 20
PRESS START 5
WAIT 240
PRESS START 5
WAIT 240
WRITE_RAM16 0xFFD050 0x0003
PRESS START 5
WAIT 420"""

def main():
    a = sys.argv[1:]
    pads = [int(x) for x in a[0].split(',')]
    frames, seed = int(a[1]), int(a[2])
    menu = int(a[a.index('--menu-pad') + 1]) if '--menu-pad' in a else pads[0]
    r = random.Random(seed)
    out = ['# gen_classic4.py %s' % ' '.join(a), 'PLAYER %d' % menu, BOOT]
    for p in pads:                      # every pad of the lineup is "used" (human_mask) from the start
        out += ['PLAYER %d' % p, 'RELEASE']
    dirs = ['UP', 'DOWN', 'LEFT', 'RIGHT']
    t = 0
    while t < frames:
        for _ in range(min(3, len(pads))):
            p = r.choice(pads)
            out += ['PLAYER %d' % p, 'RELEASE', 'HOLD ' + r.choice(dirs)]
            x = r.random()
            if x < 0.20: out.append('PRESS B 4')
            elif x < 0.40: out.append('PRESS A 4')
            elif x < 0.50: out.append('PRESS C 4')
        w = r.randint(60, 140)
        out.append('WAIT %d' % w)
        t += w
    out.append('WAIT 300')
    print('\n'.join(out))
main()
