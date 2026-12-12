#!/bin/bash
# qualify.sh BUILD_DIR OUT_DIR ROM [ROM...]   (env NODE_DIR=<wasm node build dir> adds the wasm check,
#                                              LOCK=1 the phase 3 Position lock checks)
#
# Phase 2 qualification of a non-original ROM in interpreted mode (docs/CUSTOM_ROMS_PLAN.md):
#   1. it boots interpreted ("running it interpreted"), not refused;
#   2. demo.input, 4000 frames, rollback probe 30:8: completes, 0 divergences;
#   3. qualify_game.input, a whole head-to-head game (menus, three periods, intermissions, end
#      screens), 60000 frames: completes with no interpreter halt, crash report or declined floor run;
#   4. with NODE_DIR: the same game under Node (wasm) ends in the same state hash.
# With LOCK=1 (phase 3, docs/CUSTOM_ROMS_PLAN.md), unless the ROM's log says Position lock is off:
#   5. Position lock 6v6, 12 seats, the whole game: completes, the lock ran (seat summaries,
#      virtual-pad input reached seats 5-8);
#   6. Position lock 4v4, 8 seats, the whole game: completes, the format ran (4v4 frames counted);
#   7. Position lock 6v6 under the rollback probe (30:8), 12000 frames: 0 divergences;
#   8. two processes, rollback netplay over localhost, seats home:C,away:C, 12000 frames: the
#      TIMELINE digests of both peers are identical and non-empty.
# A ROM whose menus need other input has its own game script, games/<CRC32>.input (Underground:
# a Name Entry screen); it replaces qualify_game.input everywhere above.
# Prints one PASS/FAIL line per ROM; exit status 1 if any failed.
set -u
B=$(cd "${1:?build dir}" && pwd); OUT=${2:?out dir}; shift 2
Q=$(cd "$(dirname "$0")" && pwd); T=$(cd "$Q/../seats" && pwd)
mkdir -p "$OUT"; OUT=$(cd "$OUT" && pwd)
export NHL94_CPU_HEADROOM=1
fail_all=0
S12="home:C,away:C,home:LW,away:LW,home:RW,away:RW,home:LD,away:LD,home:RD,away:RD,home:G,away:G"
S8="home:C,away:C,home:LW,away:LW,home:LD,away:LD,home:G,away:G"

hash_of() { grep -o '"state_fnv1a64":"[0-9A-F]*"' "$1" 2>/dev/null | head -1 | cut -d'"' -f4; }
complete_of() { grep -o '"complete":[a-z]*' "$1" 2>/dev/null | head -1 | cut -d: -f2; }
bad_lines() { grep -h -E "HALT|CRASH REPORT|\[FLOOR\] declined|IRQ-DEBT|Refusing" "$@" 2>/dev/null | head -3; }

native() {  # dir frames script [env...]
    local wd=$1 frames=$2 script=$3; shift 3
    mkdir -p "$wd"
    (cd "$wd" && env SDL_VIDEODRIVER=dummy SDL_AUDIODRIVER=dummy GENESIS_NO_LAUNCHER=1 GENESIS_USER_DIR="$wd" "$@" \
        "$B/NHL94Recomp" "$ROM" --no-launcher --benchmark "$frames" --input-script "$script" > out 2> err)
}

for ROM in "$@"; do
    name=$(basename "$ROM" | tr -c 'A-Za-z0-9._-' '_' | cut -c1-40)
    d="$OUT/$name"; rm -rf "$d"; mkdir -p "$d"
    why=""
    crc=$(python3 -I -c 'import sys, zlib; print("%08X" % zlib.crc32(open(sys.argv[1], "rb").read()))' "$ROM")
    G="$Q/qualify_game.input"; [ -f "$Q/games/$crc.input" ] && G="$Q/games/$crc.input"
    native "$d/demo" 4000 "$T/demo.input" GENESIS_RB_PROBE=30:8 &
    native "$d/game" 60000 "$G" &
    wait
    grep -q "running it interpreted" "$d/demo/err" || why="$why not-interpreted"
    [ "$(complete_of "$d/demo/out")" = true ] || why="$why demo-incomplete"
    grep -q "rb_probe: summary passes=[1-9][0-9]* divergences=0 " "$d/demo/err" || why="$why rollback"
    [ "$(complete_of "$d/game/out")" = true ] || why="$why game-incomplete"
    b=$(bad_lines "$d/demo/err" "$d/game/err"); [ -n "$b" ] && why="$why halted"
    h=$(hash_of "$d/game/out"); wh="-"
    if [ -n "${NODE_DIR:-}" ]; then
        mkdir -p "$d/wasm"
        (cd "$d/wasm" && env -i PATH="$PATH" HOME="$HOME" GENESIS_USER_DIR="$d/wasm" GENESIS_WASM_HEADLESS=1 \
            NHL94_CPU_HEADROOM=1 node "$NODE_DIR/nhl94.js" "$ROM" --benchmark 60000 \
            --input-script "$G" > out 2> err)
        wh=$(hash_of "$d/wasm/out"); [ -z "$wh" ] && wh=$(grep -o '"state_fnv1a64":"[0-9A-F]*"' "$d/wasm/err" | head -1 | cut -d'"' -f4)
        [ -n "$h" ] && [ "$h" = "$wh" ] || why="$why wasm-hash"
    fi
    lk="-"
    if [ -n "${LOCK:-}" ]; then
        if grep -q "Position lock unavailable" "$d/demo/err"; then
            lk="off"
        else
            native "$d/lock6" 60000 "$G" NHL94_SEATS="$S12" &
            native "$d/lock4" 60000 "$G" NHL94_SEATS="$S8" NHL94_FORMAT=4v4 NHL94_FORMAT_TRACE=600 &
            native "$d/lockrb" 12000 "$G" NHL94_SEATS="$S12" GENESIS_RB_PROBE=30:8 &
            grep -v '^WRITE_RAM' "$G" > "$d/net_game.input"   # netplay takes input-only scripts
            for s in 0 1; do
                scr="$d/net_game.input"; [ $s = 1 ] && scr="$Q/idle.input"
                native "$d/net$s" 12000 "$scr" GENESIS_NETPLAY=1 GENESIS_NET_MODE=rollback GENESIS_NET_TRANSPORT=lan \
                    GENESIS_NET_SLOTS=2 GENESIS_NET_TIMELINE_EVERY=60 GENESIS_NET_SLOT=$s \
                    GENESIS_NET_BIND=127.0.0.1:$((47611+s)) GENESIS_NET_PEER=127.0.0.1:$((47612-s)) \
                    NHL94_SEATS="home:C,away:C" &
            done
            wait
            for r in lock6 lock4; do
                [ "$(complete_of "$d/$r/out")" = true ] || why="$why $r-incomplete"
                grep -q "control mode Position lock" "$d/$r/err" || why="$why $r-not-locked"
            done
            grep -q "summary seat 4 .*virtual_pad_inputs=[1-9]" "$d/lock6/err" || why="$why lock6-no-virtual-pads"
            grep -q "nhl94_format: summary .* 4v4=[1-9]" "$d/lock4/err" || why="$why lock4-not-4v4"
            grep -q "rb_probe: summary passes=[1-9][0-9]* divergences=0 " "$d/lockrb/err" || why="$why lock-rollback"
            for s in 0 1; do grep '^TIMELINE' "$d/net$s/err" | sort -u > "$d/net$s.tl"; done
            { [ -s "$d/net0.tl" ] && cmp -s "$d/net0.tl" "$d/net1.tl"; } || why="$why netplay-timeline"
            b2=$(bad_lines "$d"/lock6/err "$d"/lock4/err "$d"/lockrb/err "$d"/net0/err "$d"/net1/err)
            [ -n "$b2" ] && { why="$why lock-halted"; b="$b $b2"; }
            lk="6v6=$(hash_of "$d/lock6/out") 4v4=$(hash_of "$d/lock4/out") net=$(wc -l < "$d/net0.tl")tl"
        fi
    fi
    feats=$(grep -o "running it interpreted.*" "$d/demo/err" | sed 's/running it interpreted:* *//')
    if [ -z "$why" ]; then r=PASS; else r=FAIL; fail_all=1; fi
    printf '%-4s %-40s game=%s wasm=%s %s%s\n' "$r" "$name" "${h:--}" "$wh" "${feats:+[$feats]}" "${why:+ ($why )}"
    [ -n "${LOCK:-}" ] && echo "     lock: $lk"
    [ -n "$b" ] && echo "     $b"
done
exit $fail_all
