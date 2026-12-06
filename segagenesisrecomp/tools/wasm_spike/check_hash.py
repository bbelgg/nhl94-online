#!/usr/bin/env python3
"""check_hash.py -- the web build's determinism gate: "wasm final hash ==
native final hash" on a long scripted workload (W1; docs/WASM_FIBER_SPIKE.md).

Runs the same `--benchmark N --input-script F` workload on the native runner
and on the Node build of the wasm runner (gen_ninja.py variant `node`, same
sources and Asyncify list as the browser build) and compares the
state_fnv1a64 each prints in its GENESISRECOMP_BENCHMARK line. Each run gets a
fresh, empty GENESIS_USER_DIR, so no settings or saves leak in.

  check_hash.py --native <NHL94Recomp exe> --wasm <dir with nhl94.js> \\
                --rom <NHL94.bin> --input <script> [--frames 12000] [--probe 30:8]

--probe also runs the rollback probe (GENESIS_RB_PROBE) on the wasm side; its
summary must report 0 divergences. Exit status 0 = equal (and probe clean).
The ROM is read where it is; nothing is copied.
"""
import argparse, json, os, re, subprocess, sys, tempfile, time

BENCH = re.compile(r'GENESISRECOMP_BENCHMARK (\{.*\})')


def run(cmd, env_extra, label):
    env = {k: v for k, v in os.environ.items() if not re.match(r'(GENESIS_|NHL94_)', k)}
    env.update(env_extra)
    with tempfile.TemporaryDirectory(prefix='nhl94-hash-') as user:
        env['GENESIS_USER_DIR'] = user
        t0 = time.time()
        p = subprocess.run(cmd, env=env, capture_output=True, text=True, cwd=user)
        dt = time.time() - t0
    out = p.stdout + p.stderr
    m = BENCH.search(out)
    if p.returncode != 0 or not m:
        sys.stderr.write(out[-3000:])
        sys.exit(f'{label}: run failed (exit {p.returncode})')
    b = json.loads(m.group(1))
    print(f'{label:6s} frames={b.get("frames")} hash={b.get("state_fnv1a64")} '
          f'ms/frame={b.get("ms_per_frame", 0):.3f} wall={dt:.1f}s')
    return b, out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--native', required=True)
    ap.add_argument('--wasm', required=True, help='directory holding nhl94.js + nhl94.wasm (variant node)')
    ap.add_argument('--rom', required=True)
    ap.add_argument('--input', required=True)
    ap.add_argument('--frames', type=int, default=12000)
    ap.add_argument('--probe', help='GENESIS_RB_PROBE for the wasm run, e.g. 30:8')
    a = ap.parse_args()
    rom, script = os.path.abspath(a.rom), os.path.abspath(a.input)
    args = [rom, '--benchmark', str(a.frames), '--input-script', script]
    common = {'GENESIS_NO_LAUNCHER': '1'}
    nb, _ = run([os.path.abspath(a.native)] + args, dict(common, SDL_RENDER_DRIVER='software'), 'native')
    wenv = dict(common, GENESIS_WASM_HEADLESS='1')
    if a.probe:
        wenv['GENESIS_RB_PROBE'] = a.probe
    wb, wout = run(['node', os.path.join(os.path.abspath(a.wasm), 'nhl94.js')] + args, wenv, 'wasm')
    ok = nb.get('state_fnv1a64') == wb.get('state_fnv1a64') and nb.get('frames') == wb.get('frames')
    if a.probe:
        s = re.search(r'rb_probe: summary.*', wout)
        print(s.group(0) if s else 'rb_probe: no summary line')
        d = re.search(r'divergen\w*[=: ]+(\d+)', s.group(0)) if s else None
        if not s or (d and int(d.group(1)) != 0):
            ok = False
    print('PASS: wasm final hash == native final hash' if ok else 'FAIL')
    sys.exit(0 if ok else 1)


if __name__ == '__main__':
    main()
