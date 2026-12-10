#!/bin/bash
# local4_test.sh -- three and four local people on one computer, over the localhost hub (docs/LOCAL_PLAYERS_4_PLAN.md 3.1, 5).
# Same idea as local2_test.sh. One computer (the OWNER, wire slot 1) has several people: its own pad = person 0, and
# GENESIS_NET_SLOT_PORTS2 / PORTS3 / PORTS4 name the logical player of persons 1 / 2 / 3 (auth mode). Those players' own
# wire slots exist but nobody connects (GENESIS_NET_OCCUPIED=7 or 3). Scenarios (each a separate match set):
#   lock3  Position lock (NHL94_SEATS = 6 seats), 3 processes: hub (slot 0), owner with THREE people (players 1, 3, 4),
#          a plain remote (slot 2, player 2)
#   lock4  the same with FOUR people at the owner (players 1, 3, 4, 5): person 3 travels in rx (byte 1 of the row)
#   c4     classic4 (four pads, 6v6), 2 processes: the hub (player 0) and an owner with THREE people (players 1, 2, 3)
#
#   tools/net/local4_test.sh <exe> [steps]      steps (default all): lan lossy stray kill mismatch invalid
#     lan      no lag, each person's pad scripted ONE AT A TIME (500 frames each): TIMELINE digests agree on every
#              common tick; every person's pad reached the game on every peer (d-pad, A/B/C, and START alone = 0x80 while
#              every other pad at that computer was idle -- for person 3 too); and one CONTROL run per person with exactly
#              that pad idle: its digests are identical to lan's until that person's first press and differ afterwards
#     lossy    RNET_SIM_LATENCY_MS / JITTER_MS / LOSS_PCT on every process: agreement and the same people checks
#     stray    a computer that has no extra people sends stray bytes 2, 3 and (high nibble of) 1 on every row: every peer
#              drops them, digests agree, the computer never publishes an extra pad
#     kill     all of the owner's people act at once, then its process is SIGKILLed: every survivor's human_mask goes
#              from all humans to the survivors' players in ONE step, at the same tick on every survivor
#     mismatch a peer with a different list set (PORTS4 / PORTS3 missing) is refused (the match never starts)
#     invalid  duplicate / out-of-range / gapped / unparseable lists, and lists outside auth mode, refuse to start
# Env: L4_FRAMES (4800) L4_OUT (dir) L4_BASE_PORT (48000) L4_ROM L4_SCENARIOS ("lock3 lock4 c4")
#      L4_PARALLEL=1 runs the scenarios at once (default: one after the other: under that load the matches' wall-clock
#      pacing jitters and the control-run comparisons fail spuriously).
# Prints PASS/FAIL per check; exit 1 if any failed. macOS /bin/bash 3.2 compatible. Kills only the processes it started.
set -u
EXE="${1:?usage: local4_test.sh <exe> [steps]}"; shift
STEPS="${*:-lan lossy stray kill mismatch invalid}"
HERE=$(cd "$(dirname "$0")" && pwd); ROM="${L4_ROM:-$HERE/../../game/NHL94.bin}"
FRAMES="${L4_FRAMES:-4800}"; BASE="${L4_BASE_PORT:-48000}"
OUT="${L4_OUT:-$HOME/nhl94-online-build/localplayers/l4_$(date +%H%M%S)}"
SCENARIOS="${L4_SCENARIOS:-lock3 lock4 c4}"
mkdir -p "$OUT"

# ---- parent: one child per scenario ------------------------------------------------------------------------------------
if [ -z "${L4_SCENARIO:-}" ]; then
    fails=0; pids=""; i=0
    for sc in $SCENARIOS; do
        L4_SCENARIO=$sc L4_SC_INDEX=$i L4_OUT="$OUT" L4_BASE_PORT="$BASE" L4_FRAMES="$FRAMES" L4_ROM="$ROM" \
            "$0" "$EXE" $STEPS > "$OUT/$sc.txt" 2>&1 &
        pids="$pids $!"; i=$((i + 1))
        [ -n "${L4_PARALLEL:-}" ] || { wait $!; cat "$OUT/$sc.txt"; }
    done
    trap 'for p in $pids; do kill $p 2>/dev/null; done; exit 130' INT TERM
    for p in $pids; do wait "$p"; done
    [ -z "${L4_PARALLEL:-}" ] || for sc in $SCENARIOS; do cat "$OUT/$sc.txt"; done
    fails=$(cat "$OUT"/*.txt | grep -c '^FAIL  \[[a-z0-9]*\] [a-z]')
    echo
    if [ "$fails" = 0 ]; then echo "local4_test: all checks passed (logs in $OUT)"; else echo "local4_test: $fails check(s) FAILED (logs in $OUT)"; fi
    exit $((fails > 0))
fi

# ---- one scenario ------------------------------------------------------------------------------------------------------------
SC="$L4_SCENARIO"; D="$OUT/$SC"; mkdir -p "$D"
PORT=$((BASE + ${L4_SC_INDEX:-0} * 400))
# "-" = that variable is not set
case $SC in
  lock3) SEATS="home:C,away:C,home:LW,away:LW,home:RW,away:RW"; SLOTS=6; OCC=7; PEOPLE=3; PROCS=3
         P2="255,3,255,255,255,255"; P3="255,4,255,255,255,255"; P4="-"
         FULL=1f; AFTER=5; STRAY_SLOT=2; STRAY_BYTES="2,3,1"; KILL_PEERS="0,2";;
  lock4) SEATS="home:C,away:C,home:LW,away:LW,home:RW,away:RW"; SLOTS=6; OCC=7; PEOPLE=4; PROCS=3
         P2="255,3,255,255,255,255"; P3="255,4,255,255,255,255"; P4="255,5,255,255,255,255"
         FULL=3f; AFTER=5; STRAY_SLOT=2; STRAY_BYTES="2,3,1"; KILL_PEERS="0,2";;
  c4)    SEATS=classic4; SLOTS=4; OCC=3; PEOPLE=3; PROCS=2
         P2="255,2,255,255"; P3="255,3,255,255"; P4="-"
         FULL=f; AFTER=1; STRAY_SLOT=0; STRAY_BYTES="2,3,1"; KILL_PEERS="0";;
  *) echo "unknown scenario $SC"; exit 2;;
esac
FAILS=0; PIDS=""
cleanup() { for p in $PIDS; do kill "$p" 2>/dev/null; done; sleep 1; for p in $PIDS; do kill -9 "$p" 2>/dev/null; done; PIDS=""; }
trap 'cleanup; exit 130' INT TERM
result() { if [ "$2" = 0 ]; then echo "PASS  [$SC] $1"; else echo "FAIL  [$SC] $1"; FAILS=$((FAILS + 1)); fi; }
check() { python3 "$HERE/local4_check.py" "$@"; }
has() { case " $STEPS " in *" $1 "*) return 0;; esac; return 1; }
sid() { echo $(( (RANDOM << 15 | RANDOM) + 1 )); }

mkin() { # <dir> [--idle K | --together]
    local d=$1; shift
    python3 "$HERE/local4_inputs.py" "$d" "$((FRAMES + 600))" "$PEOPLE" "$PROCS" "$@" || exit 1
}
mkin "$D/in"
mkin "$D/in_together" --together
for ((k = 0; k < PEOPLE; k++)); do mkin "$D/in_idle$k" --idle $k; done

# env words for the three lists ("-" = unset)
lists() { echo "GENESIS_NET_SLOT_PORTS2=$1 GENESIS_NET_SLOT_PORTS3=$2 GENESIS_NET_SLOT_PORTS4=$3" | sed -E 's/ ?GENESIS_NET_SLOT_PORTS[234]=-//g'; }

# launch <dir> <slot> "<p2> <p3> <p4>" <port> <session> <inputs dir> [extra env...]  (one process, background)
launch() {
    local dir=$1 k=$2 ls=$3 port=$4 sid=$5 inp=$6; shift 6
    local peer="127.0.0.1:$port"; [ "$k" = 0 ] && peer=""
    set -- $ls "$@"
    local l2=$1 l3=$2 l4=$3; shift 3
    mkdir -p "$dir"; rm -f "$dir/seat$k.srm"
    env -u GENESIS_NET_SLOT_PORTS2 -u GENESIS_NET_SLOT_PORTS3 -u GENESIS_NET_SLOT_PORTS4 \
        SDL_VIDEODRIVER=dummy SDL_AUDIODRIVER=dummy GENESIS_NO_LAUNCHER=1 GENESIS_NETPLAY=1 GENESIS_NET_MODE=auth \
        GENESIS_NET_TRANSPORT=hub GENESIS_NET_SLOTS=$SLOTS GENESIS_NET_SLOT=$k GENESIS_NET_SESSION_ID=$sid \
        GENESIS_NET_OCCUPIED=$OCC GENESIS_NET_TIMELINE_EVERY=60 GENESIS_NET_DELAY=3 \
        GENESIS_NET_DEBUG_STAGE=1 GENESIS_NET_BIND=127.0.0.1:$((port + k)) GENESIS_NET_PEER="$peer" \
        $([ "$l2" != "-" ] && echo "GENESIS_NET_SLOT_PORTS2=$l2") $([ "$l3" != "-" ] && echo "GENESIS_NET_SLOT_PORTS3=$l3") \
        $([ "$l4" != "-" ] && echo "GENESIS_NET_SLOT_PORTS4=$l4") \
        NHL94_SEATS=$SEATS NHL94_BUILDS=off NHL94_VIEW=off NHL94_CPU_HEADROOM=2 "$@" \
        "$EXE" "$ROM" --no-launcher --max-frames "$FRAMES" --input-script "$inp/seat$k.input" \
        > "$dir/seat$k.log" 2>&1 &
    PIDS="$PIDS $!"; LAST_PID=$!
}
hub_up() { for ((w = 0; w < 300; w++)); do grep -q 'started transport' "$1/seat0.log" 2>/dev/null && break; sleep 0.1; done; }

# match <dir> <port> <inputs dir> [extra env for all...]  -- every process; PID of slot k in PID_k
match() {
    local dir=$1 port=$2 inp=$3; shift 3
    local s=$(sid) k
    launch "$dir" 0 "$P2 $P3 $P4" "$port" "$s" "$inp" "$@"; PID_0=$LAST_PID
    hub_up "$dir"
    for ((k = 1; k < PROCS; k++)); do
        launch "$dir" $k "$P2 $P3 $P4" "$port" "$s" "$inp" "$@"; eval "PID_$k=$LAST_PID"; sleep 0.2
    done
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

echo "== [$SC] $PEOPLE people at the owner (seat plan: $SEATS, ports2=$P2 ports3=$P3 ports4=$P4), $PROCS processes"

if has lan; then
    echo "== [$SC] lan: no lag, one person at a time; a control run per person with that pad idle"
    match "$D/lan" "$PORT" "$D/in"
    for ((k = 0; k < PEOPLE; k++)); do match "$D/ctrl$k" "$((PORT + 10 + 10 * k))" "$D/in_idle$k"; done
    wait_all $LIMIT; cleanup
    check "$D/lan" timeline; result "lan: TIMELINE digests agree on every common tick" $?
    check "$D/lan" people $PEOPLE; result "lan: every person's pad reached the game on every peer (START alone too)" $?
    for ((k = 0; k < PEOPLE; k++)); do
        check "$D/ctrl$k" timeline; result "ctrl$k: TIMELINE digests agree (person $k idle)" $?
        check "$D/lan" differs "$D/ctrl$k" $k; result "ctrl$k: state differs from lan only after person $k's first press" $?
    done
fi

if has lossy; then
    echo "== [$SC] lossy: latency 30/45/60 ms, jitter 15 ms, loss 2 %"
    s=$(sid); d="$D/lossy"; port=$((PORT + 60)); lat=(30 45 60)
    launch "$d" 0 "$P2 $P3 $P4" $port $s "$D/in" RNET_SIM_LATENCY_MS=${lat[0]} RNET_SIM_JITTER_MS=15 RNET_SIM_LOSS_PCT=2 RNET_SIM_SEED=101
    hub_up "$d"
    for ((k = 1; k < PROCS; k++)); do
        launch "$d" $k "$P2 $P3 $P4" $port $s "$D/in" RNET_SIM_LATENCY_MS=${lat[$k]} RNET_SIM_JITTER_MS=15 RNET_SIM_LOSS_PCT=2 RNET_SIM_SEED=$((101 + k))
        sleep 0.2
    done
    wait_all $((LIMIT + 60)); cleanup
    check "$d" timeline; result "lossy: TIMELINE digests agree on every common tick" $?
    check "$d" people $PEOPLE; result "lossy: every person's pad reached the game on every peer" $?
fi

if has stray; then
    echo "== [$SC] stray: slot $STRAY_SLOT (no extra people) sends stray bytes $STRAY_BYTES on every row"
    d="$D/stray"; s=$(sid); port=$((PORT + 80))
    ev=""; [ "$STRAY_SLOT" = "-" ] || ev="GENESIS_NET_TEST_BYTE2=ff GENESIS_NET_TEST_BYTE3=ff GENESIS_NET_TEST_BYTE4=f0"
    for ((k = 0; k < PROCS; k++)); do
        x=""; [ "$k" = "$STRAY_SLOT" ] && x="$ev"
        launch "$d" $k "$P2 $P3 $P4" $port $s "$D/in" $x
        [ "$k" = 0 ] && hub_up "$d" || sleep 0.2
    done
    wait_all $LIMIT; cleanup
    check "$d" timeline; result "stray: TIMELINE digests agree on every common tick" $?
    check "$d" stray $STRAY_SLOT $STRAY_BYTES; result "stray: bytes of a seat without extra people are ignored on every peer" $?
    check "$d" people $PEOPLE; result "stray: the real extra pads still reached the game on every peer" $?
fi

if has kill; then
    echo "== [$SC] kill: every person at the owner acts at once, then the owner (slot 1) is SIGKILLed"
    d="$D/kill"
    match "$d" "$((PORT + 100))" "$D/in_together"
    # on ice by about wall frame 2400: wait until the last person has pressed something, then 5 s more
    for ((w = 0; w < 700; w++)); do
        grep -q "slot=1 rows=.* rows$PEOPLE=[0-9a-f]*[1-9a-f]" "$d/seat0.log" 2>/dev/null && break; sleep 0.5
    done
    sleep 5; kill -9 "$PID_1" 2>/dev/null; echo "  killed slot 1 (pid $PID_1)"
    wait_all $LIMIT; cleanup
    if [ $PROCS = 2 ]; then
        # the hub is the only peer left: a match with no remote player ends by design (drop-in policy), it must do so cleanly
        grep -q "Lost the connection to every player" "$d/seat0.log"; result "kill: the hub, now alone, ends the match (nobody left to play with)" $?
    else
        check "$d" kill $FULL $AFTER; result "kill: all of the owner's seats ($PEOPLE people) go to the CPU together, on the same tick everywhere" $?
    fi
    check "$d" timeline $KILL_PEERS; result "kill: the survivors' TIMELINE digests keep agreeing" $?
fi

if has mismatch; then
    # the last process gets a list set that differs by one list (PORTS4 gone, else PORTS3 gone)
    if [ "$P4" != "-" ]; then bad="$P2 $P3 -"; what="PORTS4"; else bad="$P2 - -"; what="PORTS3"; fi
    echo "== [$SC] mismatch: slot $((PROCS - 1)) has no $what"
    d="$D/mismatch"; s=$(sid); port=$((PORT + 120))
    for ((k = 0; k < PROCS; k++)); do
        l="$P2 $P3 $P4"; [ $k = $((PROCS - 1)) ] && l="$bad"
        launch "$d" $k "$l" $port $s "$D/in"
        [ "$k" = 0 ] && hub_up "$d" || sleep 0.2
    done
    PM=$LAST_PID
    # the refused peer leaves by itself; the others never get a match
    t=0; while [ $t -lt 90 ] && kill -0 "$PM" 2>/dev/null; do sleep 1; t=$((t + 1)); done
    refused=1; grep -q "differs from the host's\|refus" "$d/seat$((PROCS - 1)).log" && refused=0
    for ((k = 0; k < PROCS; k++)); do [ "$(grep -c '^TIMELINE' "$d/seat$k.log")" = 0 ] || refused=1; done
    kill -0 "$PM" 2>/dev/null && refused=1
    echo "  seat$((PROCS - 1)): $(grep -m1 "differs from the host's\|identity\|refus" "$d/seat$((PROCS - 1)).log" | cut -c1-150)"
    cleanup
    result "mismatch: a peer with a different list set ($what missing) is refused (no match, no timeline)" $refused
fi

if has invalid && [ "$SC" = lock4 ]; then
    echo "== [$SC] invalid: bad GENESIS_NET_SLOT_PORTS2..4 refuses to start"
    run_bad() { # <label> <expect> <mode> <p2> <p3> <p4>      6 slots, slots 0..2 occupied
        local rc=0 log="$D/invalid_$(echo "$1" | tr -c 'A-Za-z0-9\n' _).log" ev=""
        [ "$4" != "-" ] && ev="$ev GENESIS_NET_SLOT_PORTS2=$4"
        [ "$5" != "-" ] && ev="$ev GENESIS_NET_SLOT_PORTS3=$5"
        [ "$6" != "-" ] && ev="$ev GENESIS_NET_SLOT_PORTS4=$6"
        env -u GENESIS_NET_SLOT_PORTS2 -u GENESIS_NET_SLOT_PORTS3 -u GENESIS_NET_SLOT_PORTS4 \
            SDL_VIDEODRIVER=dummy SDL_AUDIODRIVER=dummy GENESIS_NO_LAUNCHER=1 GENESIS_NETPLAY=1 GENESIS_NET_MODE=$3 \
            GENESIS_NET_TRANSPORT=hub GENESIS_NET_SLOTS=6 GENESIS_NET_SLOT=0 GENESIS_NET_OCCUPIED=7 $ev \
            GENESIS_NET_BIND=127.0.0.1:$((PORT + 140)) NHL94_SEATS=$SEATS NHL94_BUILDS=off \
            "$EXE" "$ROM" --no-launcher --max-frames 120 > /dev/null 2> "$log" &
        local pid=$! t=0; PIDS="$PIDS $pid"
        while [ $t -lt 30 ] && kill -0 $pid 2>/dev/null; do sleep 1; t=$((t + 1)); done
        kill -0 $pid 2>/dev/null && { kill $pid; rc=1; }
        wait $pid 2>/dev/null; local st=$?
        grep -q "$2" "$log" && [ $rc = 0 ] && [ $st != 0 ] && ! grep -q "started transport" "$log"
        result "invalid: $1" $?
    }
    run_bad "PORTS3 without PORTS2 (a gap)" "SLOT_PORTS3" auth - "255,4,255,255,255,255" -
    run_bad "PORTS4 without PORTS3 (a gap)" "SLOT_PORTS4" auth "255,3,255,255,255,255" - "255,5,255,255,255,255"
    run_bad "the same player in PORTS2 and PORTS3" "SLOT_PORTS3" auth "255,3,255,255,255,255" "255,3,255,255,255,255" -
    run_bad "PORTS4 repeats the seat's own player (slot 1 = 1)" "SLOT_PORTS4" auth "255,3,255,255,255,255" "255,4,255,255,255,255" "255,1,255,255,255,255"
    run_bad "PORTS3 plays another seat's player (slot 1 -> 2)" "SLOT_PORTS3" auth "255,3,255,255,255,255" "255,2,255,255,255,255" -
    run_bad "PORTS4 out of range (12)" "SLOT_PORTS4" auth "255,3,255,255,255,255" "255,4,255,255,255,255" "255,12,255,255,255,255"
    run_bad "PORTS3 not a number" "SLOT_PORTS3" auth "255,3,255,255,255,255" "255,x" -
    run_bad "PORTS4 names a slot past the match (slot 6)" "SLOT_PORTS4" auth "255,3,255,255,255,255" "255,4,255,255,255,255" "255,255,255,255,255,255,5"
    run_bad "PORTS4 with more than 13 fields" "SLOT_PORTS4" auth "255,3,255,255,255,255" "255,4,255,255,255,255" "255,5,255,255,255,255,255,255,255,255,255,255,255,255"
    run_bad "PORTS2 on a slot nobody occupies (slot 3)" "SLOT_PORTS2" auth "255,255,255,5,255,255" - -
    run_bad "PORTS3 and PORTS4 outside auth mode" "SLOT_PORTS" rollback "255,3,255,255,255,255" "255,4,255,255,255,255" "255,5,255,255,255,255"
fi

echo
if [ $FAILS = 0 ]; then echo "[$SC] all checks passed"; else echo "[$SC] $FAILS check(s) FAILED"; fi
exit $((FAILS > 0))
