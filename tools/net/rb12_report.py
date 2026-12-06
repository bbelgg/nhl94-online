#!/usr/bin/env python3
"""rb12_report.py <run dir> -- one row per seat from a tools/net/rb12_measure.sh run."""
import os, re, sys

d = sys.argv[1]
run = open(os.path.join(d, 'run.txt')).read().splitlines()
head, seats = run[0], run[1:]
frames = int(re.search(r'frames=(\d+)', head).group(1))
print(head)
cols = ('seat', 'role', 'lat', 'rtt', 'D', 'sim', 'live%', 'episodes', 'invents', 'resim/s', 'chg/min',
        'desync', 'stall>2s', 'live_us99', 'rep_us99', 'refusal')
print(' '.join('%-9s' % c for c in cols))
for line in seats:
    m = re.match(r'seat(\d+) role=(\S+) recv_delay_ms=(\d+)', line)
    k, role, lat = int(m.group(1)), m.group(2), m.group(3)
    log = open(os.path.join(d, 'seat%d.log' % k), errors='replace').read()
    drv = re.findall(r'NETPLAY_DRIVER (.*)', log)
    fld = re.findall(r'NETPLAY_FIELDS (.*)', log)
    dl = re.findall(r'input delay D=(\d+)', log)
    dl_auto = re.findall(r'(?:auto[- ]delay|link delay)[^\n]*?D=?\s*(\d+)', log)
    stalls = re.findall(r'stalled (\d+) ms', log)
    kv = dict(re.findall(r'(\w+)=(\S+)', drv[-1])) if drv else {}
    fv = fld[-1] if fld else ''
    live = re.search(r'live=(\d+) live_us p50=(\d+) p99=(\d+)', fv)
    rep = re.search(r'replay=(\d+) replay_us p50=(\d+) p99=(\d+)', fv)
    sim = int(kv.get('sim', 0) or 0)
    secs = max(1e-9, sim / 59.92)
    row = (k, role, lat, kv.get('rtt_ms', '?'), (dl_auto or dl or ['?'])[-1], sim,
           '%.0f' % (100.0 * int(live.group(1)) / frames) if live else '?',
           kv.get('episodes', '?'), kv.get('invents', '?'),
           '%.1f' % (int(kv.get('resim_ticks', 0)) / secs) if kv else '?',
           '%.1f' % (int(kv.get('replays_changed', 0)) / secs * 60) if kv else '?',
           kv.get('desyncs', '?'), len(stalls),
           live.group(3) if live else '?', rep.group(3) if rep else '?', kv.get('refusal', '?'))
    print(' '.join('%-9s' % str(c) for c in row))
