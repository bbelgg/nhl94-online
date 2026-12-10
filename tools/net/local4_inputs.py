#!/usr/bin/env python3
"""local4_inputs.py -- input scripts for tools/net/local4_test.sh (up to four people on one computer).

  local4_inputs.py <out dir> <frames> <people> <procs> [--idle K] [--together]

Writes seat0.input (the hub: walks the menus to the puck drop, boot_h2h.inc, then skates), seat1.input (the OWNER:
<people> people, PLAYER 1 = its own pad, PLAYER 2..4 = the extra people) and, with <procs> 3, seat2.input (a plain
remote computer). Wall frame 2400 is on ice.
  default     one person at a time, 500 frames each, in person order: that person changes direction, taps A / B / C and,
              alone, START (byte 0x80 of its pad) while every other person at the computer is idle. So each person's
              pad reaches the game ALONE, and a control run can leave exactly one of them idle (--idle K).
  --idle K    person K does nothing during its slot (the control run)
  --together  every person acts at once from frame 2400 (the kill run: all pads are live when the owner dies)
No RAM writes (a netplay peer refuses a script that mutates the machine).
"""
import os, sys

BOOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', 'seats', 'boot_h2h.inc')
PHASE = 500
# (direction or None, button alone or None, wait): START alone twice (pause, resume), as local2_inputs.py
STEPS = [('RIGHT', None, 50), ('UP', 'A', 40), (None, 'C', 30), ('LEFT', None, 60), ('DOWN', 'B', 40),
         (None, 'START', 45), ('UP', None, 30), (None, 'START', 45), ('RIGHT', 'C', 50), ('DOWN', None, 40)]


def act(step):
    d, b, w = step
    out = ['RELEASE']
    if d:
        out.append('HOLD ' + d)
    if b:
        out.append('PRESS %s 4' % b)
    return out, w + 4


def person_phase(person, idle):
    """One person's PHASE frames: lines for the script (PLAYER already selected)."""
    if idle:
        return ['RELEASE', 'WAIT %d' % PHASE]
    out, t, i = [], 0, 0
    while t < PHASE:
        lines, w = act(STEPS[i % len(STEPS)])
        i += 1
        out += lines + ['WAIT %d' % (w - 4)]
        t += w
    out.append('RELEASE')
    if t < PHASE:
        out.append('WAIT %d' % (PHASE - t))
    return out


def owner(frames, people, idle_person, together):
    out = ['WAIT 2400']
    if together:
        t, i = 2400, 0
        while t < frames:
            for p in range(people):
                lines, w = act(STEPS[(i + 3 * p) % len(STEPS)])
                out += ['PLAYER %d' % (p + 1)] + lines
            out.append('WAIT 55')
            t += 59
            i += 1
        for p in range(people):
            out += ['PLAYER %d' % (p + 1), 'RELEASE']
        return out
    for p in range(people):
        out += ['PLAYER %d' % (p + 1)] + person_phase(p, p == idle_person)
    out.append('WAIT %d' % max(1, frames - 2400 - PHASE * people))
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
    a = [x for x in sys.argv[1:] if not x.startswith('--')]
    out_dir, frames, people, procs = a[0], int(a[1]), int(a[2]), int(a[3])
    idle = -1
    if '--idle' in sys.argv:
        idle = int(sys.argv[sys.argv.index('--idle') + 1])
    together = '--together' in sys.argv
    os.makedirs(out_dir, exist_ok=True)
    boot = open(BOOT).read().rstrip('\n')
    hub = [boot, 'WAIT 420'] + skater(frames - (1600 + 420) + 2400, 0)[1:]
    scripts = {0: hub, 1: owner(frames, people, idle, together)}
    if procs >= 3:
        scripts[2] = skater(frames, 2)
    for k, lines in scripts.items():
        with open(os.path.join(out_dir, 'seat%d.input' % k), 'w') as f:
            f.write('\n'.join(lines) + '\n')


main()
