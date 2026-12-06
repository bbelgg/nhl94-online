#!/usr/bin/env python3
"""asyncify_list.py -- derive the Asyncify instrumentation list from the
linked program instead of writing it by hand (W1; docs/WASM_FIBER_SPIKE.md).

Input: a wasm linked from the same objects WITHOUT Asyncify and with function
names kept (em++ ... -sASYNCIFY=0 -O0 --profiling-funcs; gen_ninja.py's
`analysis` target). wasm-ld does no inlining, so its function names are the
ones Binaryen's Asyncify pass sees in the real link.

Call graph: direct `call`s, plus every `call_indirect` resolved to the table
functions of the SAME signature (wasm traps on a signature mismatch, so this
over-approximation is sound). A function must be instrumented iff it can reach
one of the async imports (gfib_yield, host_frame_yield, and whatever else is
an Asyncify import); the list is that set, minus the imports themselves.

  asyncify_list.py analysis.wasm -o asyncify_only.json [--imports a,b] [--compare add.json]

The result goes to -sASYNCIFY_ONLY=@asyncify_only.json. Unlike the hand-made
IGNORE_INDIRECT + ADD list it cannot miss an indirect hop.
"""
import argparse, collections, json, re, shutil, subprocess, sys



def wasm_text(path):
    dis = shutil.which('wasm-dis')
    if not dis:
        sys.exit('wasm-dis not found (source emsdk_env.sh; it lives in upstream/bin)')
    return subprocess.run([dis, path], check=True, capture_output=True, text=True).stdout


def unescape(name):
    # Binaryen prints names like $foo\28int\29 or $"..." ; normalize to the raw symbol.
    if name.startswith('"') and name.endswith('"'):
        name = name[1:-1]
    return re.sub(r'\\([0-9a-fA-F]{2}|.)', lambda m: chr(int(m.group(1), 16)) if len(m.group(1)) == 2 else m.group(1), name)


NAME = r'\$("(?:[^"\\]|\\.)*"|[^\s()]+)'


def sig_of(text):
    """Canonical signature from a header fragment: '(param $0 i32) (param i64) (result i32)'."""
    params = re.findall(r'\(param((?: \$[^\s()]+)?(?: [if](?:32|64)| v128| externref| funcref)+)\)', text)
    ps = []
    for p in params:
        ps += [t for t in p.split() if not t.startswith('$')]
    res = []
    for r in re.findall(r'\(result((?: [a-z0-9]+)+)\)', text):
        res += r.split()
    return ','.join(ps) + '->' + ','.join(res)


def parse(text):
    ftype, calls, ind, imports, table, types = {}, collections.defaultdict(set), collections.defaultdict(set), set(), [], {}
    cur = None
    re_type = re.compile(r'^\s*\(type ' + NAME + r' \(func(.*)\)\)\s*$')
    re_import = re.compile(r'\(import "[^"]*" "([^"]*)" \(func ' + NAME + r'(.*)\)\)\s*$')
    re_func = re.compile(r'^ \(func ' + NAME + r'(.*)$')
    re_call = re.compile(r'\((?:return_)?call ' + NAME)
    re_ci = re.compile(r'\((?:return_)?call_indirect(?: ' + NAME + r')? \(type ' + NAME + r'\)')
    re_elem = re.compile(r'^\s*\(elem\b')
    re_ref = re.compile(r'\(ref\.func ' + NAME + r'\)')
    for line in text.splitlines():
        m = re_type.match(line)
        if m:
            types[m.group(1)] = sig_of(m.group(2)); continue
        m = re_import.search(line)
        if m:
            nm = unescape(m.group(2)); imports.add(nm); ftype[nm] = sig_of(m.group(3)); continue
        if re_elem.match(line):
            # (elem $seg [(table $t)] (i32.const N) [func] $f1 $f2 ...): every $name after the offset
            body = line[line.index('(i32.const'):] if '(i32.const' in line else line
            body = re.sub(r'^\(i32\.const [^)]*\)', ' ', body)
            table += [unescape(n) for n in re.findall(NAME, body)]
            continue
        m = re_func.match(line)
        if m:
            cur = unescape(m.group(1)); ftype[cur] = sig_of(m.group(2)); continue
        if cur is None:
            continue
        for n in re_call.findall(line):
            calls[cur].add(unescape(n))
        for _tab, t in re_ci.findall(line):
            ind[cur].add(types.get(t, t))
        for n in re_ref.findall(line):
            table.append(unescape(n))
    return ftype, calls, ind, imports, table


def flood(start, edges):
    seen, todo = set(start), list(start)
    while todo:
        n = todo.pop()
        for p in edges.get(n, ()):
            if p not in seen:
                seen.add(p); todo.append(p)
    return seen


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('wasm')
    ap.add_argument('-o', '--out', required=True)
    ap.add_argument('--stack', action='append', metavar='BOTTOM:YIELD[,YIELD]',
                    help='a suspendable stack: its bottom (the export/entry it runs from) and the async '
                         'imports it suspends in. Default: gfib_entry:gfib_yield (the game fiber) and '
                         'main:host_frame_yield (the browser host loop)')
    ap.add_argument('--forbid', default='emscripten_sleep',
                    help='async imports that must be unreachable at run time (the build aborts on them); '
                         'listed only so the report can say so')
    ap.add_argument('--compare', help='a hand-made ASYNCIFY_ADD json, for the report')
    ap.add_argument('--verbose', action='store_true')
    a = ap.parse_args()
    stacks = a.stack or ['gfib_entry:gfib_yield', '__main_argc_argv,main:host_frame_yield']
    ftype, calls, ind, imports, table = parse(wasm_text(a.wasm))
    by_type = collections.defaultdict(set)
    for f in set(table):
        if f in ftype:
            by_type[ftype[f]].add(f)
    fwd = collections.defaultdict(set)
    for f, cs in calls.items():
        fwd[f] |= cs
    for f, ts in ind.items():
        for t in ts:
            fwd[f] |= by_type.get(t, set())
    rev = collections.defaultdict(set)
    for f, cs in fwd.items():
        for c in cs:
            rev[c].add(f)
    # A function needs instrumenting iff it can be on a suspendable stack at a
    # suspension: reachable from that stack's bottom AND able to reach one of
    # its yields. Indirect calls: every table function of the same signature.
    only = set()
    for st in stacks:
        bottoms, yields = (x.split(',') for x in st.split(':'))
        bottoms = [b for b in bottoms if b in ftype]
        yields = [y for y in yields if y in imports]
        if not bottoms or not yields:
            sys.exit(f'stack {st}: bottom or yield not found in {a.wasm}')
        part = flood(bottoms, fwd) & flood(yields, rev)
        print(f'  stack {st}: {len(part)} functions')
        only |= part
    only = sorted(only - imports)
    json.dump(only, open(a.out, 'w'))
    nfun = sum(1 for f in ftype if f not in imports)
    print(f'asyncify_list: {len(only)} of {nfun} functions instrumented '
          f'({len(set(table))} table entries, {len(by_type)} indirect signatures) -> {a.out}')
    if a.verbose:
        for f in only:
            print('   ', f)
    if a.compare:
        add = json.load(open(a.compare))
        hand = {f for f in ftype if any(re.fullmatch(p.replace('*', '.*'), f) for p in add)}
        print(f'  hand ADD patterns match {len(hand)} functions; derived-only {len(set(only) - hand)}, '
              f'hand-only {len(hand - set(only))}')
        for f in sorted(set(only) - hand)[:60]:
            print('   derived-only:', f)


if __name__ == '__main__':
    main()
