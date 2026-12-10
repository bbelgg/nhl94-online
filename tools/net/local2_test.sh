#!/bin/bash
# local2_test.sh -- a second local player on one computer, over the localhost hub (docs/LOCAL_PLAYERS_PLAN.md 3.2, 5).
# Classic 2v2 (NHL94_SEATS=classic4), 4 wire slots, THREE processes: slot 0 (the hub), slot 1 (TWO people: its own
# pad idle, the second pad driving logical player 3 through GENESIS_NET_SLOT_PORTS2="255,3,255,255") and slot 2.
# Wire slot 3 is the second person's seat: it exists but nobody connects (GENESIS_NET_OCCUPIED=7). GENESIS_NET_MODE=auth.
#
#   tools/net/local2_test.sh <exe> [steps]      steps (default all): lan ctrl lossy stray kill mismatch invalid
#     lan      no lag: TIMELINE digests agree on every common tick; the second pad's input reached the game (rows2 with
#              direction, A/B/C and START alone = 0x80 while the first pad was idle)
#     ctrl     the same run with the second pad idle: its state digests must differ from lan's (the input mattered)
#     lossy    RNET_SIM_LATENCY_MS / JITTER_MS / LOSS_PCT on every process: the same checks
#     stray    slot 2 (no second player) sends a stray byte 2 (GENESIS_NET_TEST_BYTE2=ff): every peer drops it, digests agree
#     kill     the owner's process is SIGKILLed mid-game: both of its seats (players 1 and 3) go to the CPU at the same
#              tick on both survivors, whose digests keep agreeing
#     mismatch a peer with a different GENESIS_NET_SLOT_PORTS2 is refused (the match never starts)
#     invalid  a duplicate / out-of-range list, or a list outside auth mode, refuses to start (stderr message, exit != 0)
# Env: L2_FRAMES (4800) L2_OUT (dir) L2_BASE_PORT (47900) L2_ROM. Prints PASS/FAIL per check; exit 1 if any failed.
# macOS /bin/bash 3.2 compatible. Kills only the processes it started.
set -u
EXE="${1:?usage: local2_test.sh <exe> [steps]}"; shift
STEPS="${*:-lan ctrl lossy stray kill mismatch invalid}"
HERE=$(cd "$(dirname "$0")" && pwd); ROM="${L2_ROM:-$HERE/../../game/NHL94.bin}"
FRAMES="${L2_FRAMES:-4800}"; PORT="${L2_BASE_PORT:-47900}"
OUT="${L2_OUT:-$HOME/nhl94-online-build/localplayers/l2_$(date +%H%M%S)}"
mkdir -p "$OUT"; FAILS=0
PIDS=""
cleanup() { for p in $PIDS; do kill "$p" 2>/dev/null; done; sleep 1; for p in $PIDS; do kill -9 "$p" 2>/dev/null; done; PIDS=""; }
trap 'cleanup; exit 130' INT TERM
result() { if [ "$2" = 0 ]; then echo "PASS  $1"; else echo "FAIL  $1"; FAILS=$((FAILS + 1)); fi; }

python3 "$HERE/local2_inputs.py" "$OUT/in" "$((FRAMES + 600))" || exit 1
python3 "$HERE/local2_inputs.py" "$OUT/in_idle" "$((FRAMES + 600))" --idle2 || exit 1

# launch <dir> <slot> <ports2> <port> <session> <inputs dir> [extra env...]   (one process, background; PID appended to PIDS)
launch() {
    local dir=$1 k=$2 p2=$3 port=$4 sid=$5 inp=$6; shift 6
    local peer="127.0.0.1:$port"; [ "$k" = 0 ] && peer=""
    mkdir -p "$dir"; rm -f "$dir/seat$k.srm"
    env SDL_VIDEODRIVER=dummy SDL_AUDIODRIVER=dummy GENESIS_NO_LAUNCHER=1 GENESIS_NETPLAY=1 GENESIS_NET_MODE=auth \
        GENESIS_NET_TRANSPORT=hub GENESIS_NET_SLOTS=4 GENESIS_NET_SLOT=$k GENESIS_NET_SESSION_ID=$sid \
        GENESIS_NET_OCCUPIED=7 GENESIS_NET_SLOT_PORTS2="$p2" GENESIS_NET_TIMELINE_EVERY=60 GENESIS_NET_DELAY=3 \
        GENESIS_NET_DEBUG_STAGE=1 GENESIS_NET_BIND=127.0.0.1:$((port + k)) GENESIS_NET_PEER="$peer" \
        NHL94_SEATS=classic4 NHL94_BUILDS=off "$@" \
        "$EXE" "$ROM" --no-launcher --max-frames "$FRAMES" --input-script "$inp/seat$k.input" \
        > "$dir/seat$k.log" 2>&1 &
    PIDS="$PIDS $!"; LAST_PID=$!
}

# match <dir> <port> <inputs dir> [extra env for all...]  -- three processes; waits for them (or a timeout)
match() {
    local dir=$1 port=$2 inp=$3; shift 3
    local sid=$(( (RANDOM << 15 | RANDOM) + 1 )) k
    launch "$dir" 0 "255,3,255,255" "$port" "$sid" "$inp" "$@"; P0=$LAST_PID
    for ((w = 0; w < 300; w++)); do grep -q 'started transport' "$dir/seat0.log" 2>/dev/null && break; sleep 0.1; done
    launch "$dir" 1 "255,3,255,255" "$port" "$sid" "$inp" "$@"; P1=$LAST_PID; sleep 0.2
    launch "$dir" 2 "255,3,255,255" "$port" "$sid" "$inp" "$@"; P2=$LAST_PID
}
wait_all() { # <limit seconds>
    local t=0 alive p
    while [ $t -lt "$1" ]; do
        alive=0; for p in $PIDS; do kill -0 "$p" 2>/dev/null && alive=$((alive + 1)); done
        [ $alive = 0 ] && return 0
        sleep 1; t=$((t + 1))
    done
    echo "  (timeout after ${1}s, stopping the rest)"; return 1
}
LIMIT=$((FRAMES / 60 + 120))
check() { python3 "$HERE/local2_check.py" "$@"; }
has() { case " $STEPS " in *" $1 "*) return 0;; esac; return 1; }

if has lan || has ctrl; then
    if has lan; then
        echo "== lan: no lag, second pad scripted"
        match "$OUT/lan" "$PORT" "$OUT/in"; wait_all $LIMIT; cleanup
        check "$OUT/lan" timeline; result "lan: TIMELINE digests agree on every common tick" $?
        check "$OUT/lan" second; result "lan: the second pad's input reached the game on every peer" $?
    fi
    if has ctrl; then
        echo "== ctrl: no lag, second pad idle (control)"
        match "$OUT/ctrl" "$((PORT + 20))" "$OUT/in_idle"; wait_all $LIMIT; cleanup
        check "$OUT/ctrl" timeline; result "ctrl: TIMELINE digests agree on every common tick" $?
        if [ -d "$OUT/lan" ]; then check "$OUT/lan" differs "$OUT/ctrl"; result "ctrl: state differs from the run with the second pad scripted" $?; fi
    fi
fi

if has lossy; then
    echo "== lossy: latency 30/45/60 ms, jitter 15 ms, loss 2 %"
    sid=$(( (RANDOM << 15 | RANDOM) + 1 ))
    d="$OUT/lossy"; port=$((PORT + 40)); lat=(30 45 60)
    launch "$d" 0 "255,3,255,255" $port $sid "$OUT/in" RNET_SIM_LATENCY_MS=${lat[0]} RNET_SIM_JITTER_MS=15 RNET_SIM_LOSS_PCT=2 RNET_SIM_SEED=101
    for ((w = 0; w < 300; w++)); do grep -q 'started transport' "$d/seat0.log" 2>/dev/null && break; sleep 0.1; done
    for k in 1 2; do
        launch "$d" $k "255,3,255,255" $port $sid "$OUT/in" RNET_SIM_LATENCY_MS=${lat[$k]} RNET_SIM_JITTER_MS=15 RNET_SIM_LOSS_PCT=2 RNET_SIM_SEED=$((101 + k))
        sleep 0.2
    done
    wait_all $((LIMIT + 60)); cleanup
    check "$d" timeline; result "lossy: TIMELINE digests agree on every common tick" $?
    check "$d" second; result "lossy: the second pad's input reached the game on every peer" $?
fi

if has stray; then
    echo "== stray: slot 2 (no second player) sends byte 2 = 0xff on every row"
    d="$OUT/stray"; sid=$(( (RANDOM << 15 | RANDOM) + 1 )); port=$((PORT + 120))
    launch "$d" 0 "255,3,255,255" $port $sid "$OUT/in"
    for ((w = 0; w < 300; w++)); do grep -q 'started transport' "$d/seat0.log" 2>/dev/null && break; sleep 0.1; done
    launch "$d" 1 "255,3,255,255" $port $sid "$OUT/in"; sleep 0.2
    launch "$d" 2 "255,3,255,255" $port $sid "$OUT/in" GENESIS_NET_TEST_BYTE2=ff
    wait_all $LIMIT; cleanup
    check "$d" timeline; result "stray: TIMELINE digests agree on every common tick" $?
    check "$d" stray 2; result "stray: byte 2 of a seat without a second player is ignored on every peer" $?
    check "$d" second; result "stray: the real second pad still reached the game on every peer" $?
fi

if has kill; then
    echo "== kill: the owner (slot 1, two people) is SIGKILLed mid-game"
    d="$OUT/kill"
    match "$d" "$((PORT + 60))" "$OUT/in"
    # on ice by about wall frame 2400 (~40 s at 60 Hz): kill the owner at ~50 s, once the second pad has played
    for ((w = 0; w < 600; w++)); do grep -q "slot=1 rows=.* rows2=[1-9a-f]" "$d/seat0.log" 2>/dev/null && break; sleep 0.5; done
    sleep 5; kill -9 "$P1" 2>/dev/null; echo "  killed slot 1 (pid $P1)"
    wait_all $LIMIT; cleanup
    check "$d" kill 1; result "kill: the owner's two seats (players 1 and 3) go to the CPU together, on the same tick everywhere" $?
    check "$d" timeline 0,2; result "kill: the survivors' TIMELINE digests keep agreeing" $?
fi

if has mismatch; then
    echo "== mismatch: slot 2 has no second player in its GENESIS_NET_SLOT_PORTS2"
    d="$OUT/mismatch"; sid=$(( (RANDOM << 15 | RANDOM) + 1 )); port=$((PORT + 80))
    launch "$d" 0 "255,3,255,255" $port $sid "$OUT/in"
    for ((w = 0; w < 300; w++)); do grep -q 'started transport' "$d/seat0.log" 2>/dev/null && break; sleep 0.1; done
    launch "$d" 1 "255,3,255,255" $port $sid "$OUT/in"; sleep 0.2
    launch "$d" 2 "255,255,255,255" $port $sid "$OUT/in"; PM=$LAST_PID
    # the refused peer leaves by itself; the others never get a match
    t=0; while [ $t -lt 90 ] && kill -0 "$PM" 2>/dev/null; do sleep 1; t=$((t + 1)); done
    refused=1; grep -q "differs from the host's\|refus" "$d/seat2.log" && refused=0
    ticks=$(grep -c "^TIMELINE" "$d/seat2.log"); [ "$ticks" = 0 ] || refused=1
    kill -0 "$PM" 2>/dev/null && refused=1
    echo "  seat2: $(grep -m1 "differs from the host's\|identity\|refus" "$d/seat2.log" | cut -c1-150)"
    cleanup
    result "mismatch: a peer with a different SLOT_PORTS2 is refused (no match, no timeline)" $refused
fi

if has invalid; then
    echo "== invalid: bad GENESIS_NET_SLOT_PORTS2 refuses to start"
    run_bad() { # <label> <ports2> <mode> <occupied>
        local rc=0 log="$OUT/invalid_$1.log"
        env SDL_VIDEODRIVER=dummy SDL_AUDIODRIVER=dummy GENESIS_NO_LAUNCHER=1 GENESIS_NETPLAY=1 GENESIS_NET_MODE=$3 \
            GENESIS_NET_TRANSPORT=hub GENESIS_NET_SLOTS=4 GENESIS_NET_SLOT=0 GENESIS_NET_OCCUPIED=$4 \
            GENESIS_NET_SLOT_PORTS2="$2" GENESIS_NET_BIND=127.0.0.1:$((PORT + 100)) NHL94_SEATS=classic4 NHL94_BUILDS=off \
            "$EXE" "$ROM" --no-launcher --max-frames 120 > /dev/null 2> "$log" &
        local pid=$! t=0; PIDS="$PIDS $pid"
        while [ $t -lt 30 ] && kill -0 $pid 2>/dev/null; do sleep 1; t=$((t + 1)); done
        kill -0 $pid 2>/dev/null && { kill $pid; rc=1; }
        wait $pid 2>/dev/null; local st=$?
        grep -q "SLOT_PORTS2" "$log" && [ $rc = 0 ] && [ $st != 0 ] && ! grep -q "started transport" "$log"
        result "invalid: $1" $?
    }
    run_bad "own player twice (slot 1 second = 1)" "255,1,255,255" auth 7
    run_bad "same player listed twice" "255,3,3,255" auth 7
    run_bad "a seated player (slot 1 second = 2, slot 2 is human)" "255,2,255,255" auth 7
    run_bad "out of range (12)" "255,12,255,255" auth 7
    run_bad "not a number" "255,x,255,255" auth 7
    run_bad "more slots than the match has" "255,255,255,255,3" auth 7
    run_bad "owner slot is not occupied" "255,255,255,1" auth 7
    run_bad "outside auth mode" "255,3,255,255" rollback 7
fi

echo
if [ $FAILS = 0 ]; then echo "local2_test: all checks passed (logs in $OUT)"; else echo "local2_test: $FAILS check(s) FAILED (logs in $OUT)"; fi
exit $((FAILS > 0))
