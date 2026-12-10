#!/usr/bin/env python3
"""Emit build.ninja that compiles the NHL94 runner + generated C with emcc
(W0a spike docs/WASM_FIBER_SPIKE.md; W1 playable page, top-level
docs/WEB_BUILD.md). Netplay OFF, GEN_ENABLE_TRACE OFF, no recomp-ui launcher,
no worker threads (GENESIS_ENGINE_WORKERS=0, GENESIS_HD_JOBS=0).

Two-stage build: configure + build the game natively first (that runs the
recompiler), then

  NATIVE=<native build dir> python3 gen_ninja.py <NHL94Recomp checkout> <variant>
  ninja -j3

Variant: play (the page: site/{index.html,nhl94play.js,nhl94play.wasm}; the
player picks their own ROM, the origin never serves one), server (NETPLAY=1:
nhl94srv.js, a server-hosted room's headless match authority under Node,
started by web/server/nhl94host.mjs) or node (NODERAWFS,
the Node harness: benchmarks, rb_probe and check_hash.py).

All variants build the roster table at run time from the player's ROM
(game/nhl94_roster_runtime.c): configure the native build with
-DNHL94_ROSTER_RUNTIME=ON, so its nhl94_roster table carries only the layout
and the CRC and no build artefact carries the ROM's names and ratings. The
native build must list its sources in $NATIVE/wasm_sources.json
(extract_sources.py: every linked source with its own flags).
"""
import os, sys
SRC = os.path.abspath(sys.argv[1]); variant = sys.argv[2] if len(sys.argv) > 2 else 'node'
NAT = os.path.abspath(os.environ['NATIVE']); ENG = SRC + '/segagenesisrecomp'; HERE = os.path.dirname(os.path.abspath(__file__))
import json, shlex
# Every source the native build links, with its own -I/-D/-std (extract_sources.py).
# NHL94_ROSTER_RUNTIME=ON in the native build: its roster table carries only the
# layout and CRC; game/nhl94_roster_runtime.c reads names and ratings from the ROM.
entries = json.load(open(NAT + '/wasm_sources.json'))
srcflags = {e['src']: ' '.join(shlex.quote(f) for f in e['flags']) for e in entries}
srcs = [e['src'] for e in entries]
assert any(s.endswith('/nhl94_roster_runtime.c') for s in srcs), 'configure the native build with -DNHL94_ROSTER_RUNTIME=ON'
base_flags = srcflags[[s for s in srcs if s.endswith('/runner/main.c')][0]]
# Emscripten's fsync is an async import on IDBFS (it would tear the host coroutine):
# the persistence core's atomic writes use the runner's genesis_host_fsync instead.
for s in srcs:
    if s.endswith('/recomp-persistence-core/src/atomic_file.c'):
        srcflags[s] += ' -Dfsync=genesis_host_fsync -include ' + ENG + '/runner/host_atomic_file.h'
    # No threads on the web: std::async throws std::system_error and the worker
    # runs the job inline (libc++ needs the header spelled out).
    if s.endswith('/recomp-persistence-core/src/worker.cpp'):
        srcflags[s] += ' -include system_error'
# NETPLAY=1 (W2): recomp-net (no ICE: browsers reach the match through the
# server's WebSocket relay, src/relay/rnet_relay.c) and the runner's netplay
# bridge. The lobby itself is the page's (web/app.js), not recomp-ui's.
netplay = os.environ.get('NETPLAY') == '1'
if netplay:
    import re
    RN = ENG + '/external/recomp-net'
    body = re.search(r'set\(RNET_CORE_SOURCES(.*?)^\)', open(RN + '/CMakeLists.txt').read(), re.S | re.M).group(1)
    srcs += [RN + '/' + l.strip() for l in body.splitlines() if l.split('#')[0].strip().endswith('.c')]
    srcs += [ENG + '/runner/netplay/' + f for f in ('genesis_netplay.c', 'genesis_netplay_rb.c', 'genesis_netplay_identity.c', 'genesis_host_lobby_web.c')]
opt = os.environ.get('OPT', '-O3')
defs = ['-DDEFAULT_DEBUG_PORT=4380', '-DGENESIS_BATCHED_PLANES=1', '-DGENESIS_ENGINE_WORKERS=0',
        '-DGENESIS_FAST_RB_DIGEST=1', '-DGENESIS_FM_BLOCK_SAMPLES=1', '-DGENESIS_GAME_VERSION=\\"dev\\"',
        '-DGENESIS_HD_JOBS=0', '-DSDL_MAIN_HANDLED', '-DNDEBUG']
# Netplay flags go only on hand-written sources, so the generated C compiles with
# the same command as in the netplay-off build (its objects are reused).
netflags = ''
if netplay:
    netflags = ' '.join(['-DGENESIS_HAS_RECOMP_NET=1'] + ['-I' + i for i in (
        ENG + '/external/recomp-net/include', ENG + '/external/recomp-net/src', ENG + '/runner/netplay', SRC + '/recomp-ui/src')])
cflags = ' '.join([opt, '-msimd128', '-sUSE_SDL=2', '-sUSE_ZLIB=1', '-Wno-everything'] +
                  os.environ.get('EXTRA_CFLAGS', '').split())
# Asyncify: which functions to instrument (ASYNCIFY_LIST):
#   derived (default)  tools/wasm_spike/asyncify_list.py derives -sASYNCIFY_ONLY from
#                      an analysis link of the same objects (no Asyncify, names kept):
#                      every function that can be on a suspendable stack (game fiber:
#                      gfib_entry..gfib_yield; host loop: main..host_frame_yield),
#                      indirect calls resolved to all table functions of the same
#                      signature. Sound by construction; ninja re-derives on relink.
#   hand               W0a's IGNORE_INDIRECT + hand-written ADD patterns (comparison only:
#                      unsound if a hop is missing).
#   default            Emscripten's default instrumentation (everything with an indirect call).
add = ['gfib_entry', 'game_fiber_func', 'recomp_*', 'call_by_address', 'func_*', 'glue_*', 'own_*',
       'm68k_*', 'interp_*', 'exec_one', 'check_cycle_budget', 'nhl94_*', 'genesis_game_*']
mode = os.environ.get('ASYNCIFY_LIST', 'default' if os.environ.get('ASYNCIFY_DEFAULT') == '1' else 'derived')
base_link = (f'{opt} -sUSE_SDL=2 -sUSE_ZLIB=1 -sALLOW_MEMORY_GROWTH -sINITIAL_MEMORY=256MB -sSTACK_SIZE=2MB'
             f' --js-library {ENG}/runner/fiber_wasm_asym.js --js-library {ENG}/runner/web_host.js')
if mode == 'derived':
    asy = '-sASYNCIFY -sASYNCIFY_ONLY=@' + os.path.abspath('asyncify_only.json')
elif mode == 'hand':
    import json
    json.dump(add, open('asyncify_add.json', 'w'))
    asy = '-sASYNCIFY -sASYNCIFY_IGNORE_INDIRECT=1 -sASYNCIFY_ADD=@' + os.path.abspath('asyncify_add.json')
else:
    asy = '-sASYNCIFY'
common_link = f'{base_link} {asy}'
if variant == 'node':
    link = common_link + f' -sNODERAWFS -sEXIT_RUNTIME --pre-js {HERE}/node_pre.js'; out = 'nhl94.js'
elif variant == 'server':
    # The server-hosted room's match authority: the netplay game under Node,
    # paced (GENESIS_WASM_PACED, web_host.js 'node' pacer), so it suspends in
    # host_frame_yield like the page does (same Asyncify stack size).
    link = (common_link + ' -sENVIRONMENT=node -sNODERAWFS -sEXIT_RUNTIME -sASYNCIFY_STACK_SIZE=262144'
            f' --pre-js {HERE}/server_pre.js'); out = 'nhl94srv.js'
else:  # play: main() is started by the page (callMain) once the ROM is in MEMFS
    link = (common_link + ' -sENVIRONMENT=web -sFORCE_FILESYSTEM -lidbfs.js'
            ' -sINVOKE_RUN=0 -sEXIT_RUNTIME=0 -sASYNCIFY_STACK_SIZE=262144'
            ' -sEXPORTED_RUNTIME_METHODS=callMain,FS,ccall,addRunDependency,removeRunDependency'
            f' --pre-js {SRC}/web/play_pre.js'); out = 'nhl94play.js'
if netplay:
    # rnet_dc.js: the JS half of the browser DataChannel links (rnet_dc.c, W2 direct)
    link += ' -lwebsocket.js --js-library ' + ENG + '/external/recomp-net/src/relay/rnet_dc.js'
link += ' ' + os.environ.get('LINKFLAGS', '')
# The analysis link: same objects, same optimisation (Emscripten's wasm-opt inlines
# BEFORE the Asyncify pass, so the list must name post-inlining functions), no Asyncify.
analysis_link = base_link + ' -sASYNCIFY=0 --profiling-funcs -sENVIRONMENT=node' + (
    ' -lwebsocket.js --js-library ' + ENG + '/external/recomp-net/src/relay/rnet_dc.js' if netplay else '')
import shutil
emcc = shutil.which('emcc')
binaryen_bin = os.path.join(os.path.dirname(os.path.dirname(os.path.realpath(emcc))), 'bin') if emcc else ''
L = ['ninja_required_version = 1.5', f'cflags = {cflags}', '',
     f'webdefs = {" ".join(defs)}',
     'rule cc\n  command = emcc -std=gnu11 $srcflags $webdefs $cflags -MD -MF $out.d -c $in -o $out\n  depfile = $out.d\n  deps = gcc',
     'rule cxx\n  command = em++ -std=gnu++17 $srcflags $webdefs $cflags -MD -MF $out.d -c $in -o $out\n  depfile = $out.d\n  deps = gcc',
     f'rule link\n  command = em++ $in -o $out {link}\n  pool = console',
     f'rule link_analysis\n  command = em++ $in -o $out {analysis_link}\n  pool = console',
     f'rule derive\n  command = PATH={binaryen_bin}:$$PATH python3 {HERE}/asyncify_list.py $in -o $out\n  pool = console',
     '']
objs = []
for s in srcs:
    o = 'obj/' + os.path.relpath(s, os.path.dirname(SRC)).replace('/', '_').replace('..', 'up') + '.o'
    objs.append(o)
    L.append(f'build {o}: {"cxx" if s.endswith(".cpp") else "cc"} {s}')
    L.append(f'  srcflags = {srcflags.get(s, base_flags)}')
    if netflags and '/generated/' not in s:
        L.append(f'  cflags = $cflags {netflags}')
deps = ''
if mode == 'derived':
    os.makedirs('analysis', exist_ok=True)
    L += ['build analysis/analysis.js | analysis/analysis.wasm: link_analysis ' + ' '.join(objs),
          'build asyncify_only.json: derive analysis/analysis.wasm']
    deps = ' | asyncify_only.json'
pre = {'node': f'{HERE}/node_pre.js', 'server': f'{HERE}/server_pre.js', 'play': f'{SRC}/web/play_pre.js'}.get(variant)
libs = f' {ENG}/runner/fiber_wasm_asym.js {ENG}/runner/web_host.js' + (f' {pre}' if pre else '')
L += [f'build {out} | {out[:-3]}.wasm: link ' + ' '.join(objs) + (deps or ' |') + libs]
if variant == 'play':
    # site/: exactly the files to serve (docs/WEB_BUILD.md). No ROM, ever.
    L += ['rule cp\n  command = cp $in $out',
          f'build site/index.html: cp {SRC}/web/index.html',
          f'build site/nhl94play.js: cp nhl94play.js || {out}',
          f'build site/nhl94play.wasm: cp nhl94play.wasm || {out}',
          'build site: phony site/index.html site/nhl94play.js site/nhl94play.wasm',
          'default site']
else:
    L += [f'default {out}']
open('build.ninja', 'w').write('\n'.join(L) + '\n')
print(len(objs), 'objects ->', out)
