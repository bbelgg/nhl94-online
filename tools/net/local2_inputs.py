#!/usr/bin/env python3
"""local2_inputs.py -- input scripts for tools/net/local2_test.sh (a second local player on one computer).

  local2_inputs.py <out dir> <frames> [--idle2]

Writes seat0.input (the hub: walks the menus to the puck drop, boot_h2h.inc, then skates), seat1.input and
seat2.input. The computer in wire slot 1 has TWO people: PLAYER 1 (its own pad) stays idle for the whole game,
PLAYER 2 (the second pad) changes direction, taps A / B / C and, alone, START (byte 0x80 of the row). With
--idle2 the second pad does nothing at all (the control run: the game state must differ from the real one).
No RAM writes (a netplay peer refuses a script that mutates the machine).
"""
import os, sys

BOOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', 'seats', 'boot_h2h.inc')


def second_pad(frames, idle):
    """PLAYER 2 of the two-person computer, from wall frame 2400 (everyone is on ice by then)."""
    out = ['PLAYER 1', 'WAIT 2400', 'PLAYER 2']
    if idle:
        out += ['RELEASE', 'WAIT %d' % max(1, frames - 2400)]
        return out
    t = 2400
    # Each step: a direction held (or none), then maybe one button alone. START alone twice (pause, resume).
    steps = [('RIGHT', None, 50), ('UP', 'A', 40), (None, 'C', 30), ('LEFT', None, 60), ('DOWN', 'B', 40),
             (None, 'START', 45), ('UP', None, 30), (None, 'START', 45), ('RIGHT', 'C', 50), ('DOWN', None, 40)]
    i = 0
    while t < frames:
        d, b, w = steps[i % len(steps)]
        i += 1
        out.append('RELEASE')
        if d:
            out.append('HOLD ' + d)
        if b:
            out.append('PRESS %s 4' % b)
        out.append('WAIT %d' % w)
        t += w + 4
    out.append('RELEASE')
    return out


def skater(frames, k):
    """A plain computer: holds a direction now and then (its own pad = PLAYER 1)."""
    out, t, i = ['WAIT 2400'], 2400, k
    dirs = ['UP', 'RIGHT', 'DOWN', 'LEFT']
    while t < frames:
        out += ['RELEASE', 'HOLD ' + dirs[i % 4]]
        if i % 3 == 0:
            out.append('PRESS B 4')
        out.append('WAIT 55')
        t += 59
        i += 1
    out.append('RELEASE')
    return out


def main():
    a = sys.argv[1:]
    out, frames = a[0], int(a[1])
    idle = '--idle2' in a
    os.makedirs(out, exist_ok=True)
    boot = open(BOOT).read().rstrip('\n')
    t = 1600 + 420
    lines = [boot, 'WAIT 420'] + skater(frames - t + 2400, 0)[1:]
    # the hub waits for the puck drop first, then skates like the others (its WAIT 2400 is already spent)
    scripts = {0: lines, 1: second_pad(frames, idle), 2: skater(frames, 2)}
    for k, lines in scripts.items():
        with open(os.path.join(out, 'seat%d.input' % k), 'w') as f:
            f.write('\n'.join(lines) + '\n')


main()
