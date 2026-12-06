#!/usr/bin/env python3
"""rb12_inputs.py -- per-seat bot input scripts for the 12-seat rollback measurement (tools/net/rb12_measure.sh).

  rb12_inputs.py <out dir> <seats> <frames> <seed> [--profile calm|busy]

Writes seat<k>.input for k = 0..seats-1. Seat 0 (the hub) first walks the menus to a Head to Head game
(tools/seats/boot_h2h.inc), the other seats wait for the puck drop. After that every seat drives ONLY its own
pad (no PLAYER directive: in netplay the local pad is the process's seat): it holds a stick direction (an eighth
of the time a diagonal) for a random time and taps B (pass), A (shoot) or C (check) now and then, like a human
skating. No RAM writes (one process writing RAM would desync the session).

  calm: direction change every 25-90 frames, a button tap per ~3 s   (a relaxed human)
  busy: direction change every 8-35 frames,  a button tap per ~1.2 s (a twitchy human)
"""
import os, random, sys

BOOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', 'seats', 'boot_h2h.inc')
DIRS = ['UP', 'DOWN', 'LEFT', 'RIGHT']
DIAG = [('UP', 'LEFT'), ('UP', 'RIGHT'), ('DOWN', 'LEFT'), ('DOWN', 'RIGHT')]


def main():
    a = sys.argv[1:]
    out, seats, frames, seed = a[0], int(a[1]), int(a[2]), int(a[3])
    profile = a[a.index('--profile') + 1] if '--profile' in a else 'calm'
    lo, hi, tap = (25, 90, 1 / 180) if profile == 'calm' else (8, 35, 1 / 72)
    os.makedirs(out, exist_ok=True)
    boot = open(BOOT).read().rstrip('\n')
    for k in range(seats):
        r = random.Random(seed * 100 + k)
        if k == 0:
            lines = [boot, 'WAIT 420']           # boot ends on the last START; ~7 s to the puck drop
            t = 1600 + 420
        else:
            lines = ['WAIT 2400']                 # wall frames; the hub is on ice by then
            t = 2400
        while t < frames:
            lines.append('RELEASE')
            if r.random() < 0.125:
                for d in r.choice(DIAG):
                    lines.append('HOLD ' + d)
            else:
                lines.append('HOLD ' + r.choice(DIRS))
            w = r.randint(lo, hi)
            t += w
            # a tap inside this hold with probability ~ tap per frame
            if r.random() < min(1.0, tap * w):
                at = r.randint(0, max(0, w - 6))
                if at:
                    lines.append('WAIT %d' % at)
                lines.append('PRESS %s 4' % r.choice(['B', 'B', 'A', 'C']))
                w -= at
            lines.append('WAIT %d' % max(1, w))
        lines.append('RELEASE')
        with open(os.path.join(out, 'seat%d.input' % k), 'w') as f:
            f.write('\n'.join(lines) + '\n')


main()
