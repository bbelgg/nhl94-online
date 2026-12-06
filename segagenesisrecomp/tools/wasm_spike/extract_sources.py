#!/usr/bin/env python3
"""Write <native build dir>/wasm_sources.json: every source NHL94Recomp links
natively -- its own objects and the objects of the static libraries built in
the tree (rbengine, the shared cores) -- each with the include paths and
defines the native build compiled it with. recomp-ui (the launcher) and SDL
are left out: the web page is the front end and Emscripten brings SDL.

gen_ninja.py compiles each entry with those flags plus the web build's own
(which win: workers off, no trace, no launcher)."""
import json, shlex, subprocess, sys
nat = sys.argv[1]
def ninja(*a):
    return subprocess.run(['ninja', '-C', nat] + list(a), capture_output=True, text=True, check=True).stdout
cmds = ninja('-t', 'commands', 'NHL94Recomp').splitlines()
link = shlex.split([c for c in cmds if ' -o NHL94Recomp' in c][0])
# object -> (source, flags) from every compile command
DROP_D = ('GEN_ENABLE_TRACE', 'GEN_DEV_TRACE', 'RECOMP_LAUNCHER', 'RECOMP_UI_', 'GENESIS_ENGINE_WORKERS',
          'GENESIS_HD_JOBS', 'GENESIS_HAS_RECOMP_NET', 'GENESIS_BUILD_IPO_MODE', 'GENESIS_BUILD_PGO_MODE')
comp = {}
for c in cmds:
    t = shlex.split(c.split('&&')[-1])
    if '-c' not in t or '-o' not in t: continue
    fl, i = [], 0
    while i < len(t):
        a = t[i]
        if a in ('-I', '-isystem', '-D', '-include') and i + 1 < len(t):
            a, i = a + t[i + 1], i + 1
        if a.startswith('-isystem'): a = '-I' + a[len('-isystem'):]
        if a.startswith('-I') or a.startswith('-include') or a.startswith('-std='):
            fl.append(a)
        elif a.startswith('-D') and not a[2:].startswith(DROP_D):
            fl.append(a)
        i += 1
    comp[t[t.index('-o') + 1]] = (t[t.index('-c') + 1], fl)
objs = [o for o in link if o.endswith('.o')]
for a in link:
    if a.endswith('.a') and not a.startswith('/') and 'SDL' not in a:
        objs += [l.strip() for l in ninja('-t', 'query', a).split('outputs:')[0].splitlines() if l.strip().endswith('.o')]
out, seen = [], set()
for o in objs:
    if o not in comp: continue
    s, fl = comp[o]
    if 'recomp-ui' in s or s in seen: continue
    seen.add(s); out.append({'src': s, 'flags': fl})
json.dump(out, open(nat + '/wasm_sources.json', 'w'), indent=0)
print(len(out), 'sources')
