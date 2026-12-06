#!/bin/bash
# rb12_measure.sh -- 12 human seats (6v6, Position lock) in ONE rollback session on 127.0.0.1, real-time paced,
# every seat driven by its own bot input (tools/net/rb12_inputs.py) and its own simulated link
# (RNET_SIM_LATENCY_MS: receive delay on that process, so seat k's RTT to the hub ~ lat[k] + lat[0]).
# The worst-linked seat (RB12_WORST, default 1 = away C) gets a real window, the rest run headless.
# Prints one row per seat from each process's NETPLAY_DRIVER / NETPLAY_FIELDS summary and stall lines.
#
#   tools/net/rb12_measure.sh <exe> <profile> [frames]
#     profile: lan | region | mixed | far   (link spread, below)
# Env: RB12_INPUT=calm|busy (default calm)  RB12_WORST=<seat>  RB12_WINDOW=0 (all headless)
#      RB12_LAT="<ms> <ms> ..." per-seat one-way delays instead of the profile's (RB12_JITTER, RB12_LOSS too)
#      RB12_DELAY=<D> pins the input delay (default: auto, as a lobby launch)  RB12_OUT=<dir>
#      RB12_RELAY=ws://host:port/ws (over the lobby server's WebSocket relay)
#      RB12_BASE_PORT=47400  RB12_SEED=1  RB12_MODE=rollback|auth  RB12_NICE=<n> (seats 1.. at lower CPU priority:
#      one machine stands in for 12, and the authority must not be the one starved)
# macOS /bin/bash 3.2 compatible.
set -u
EXE="${1:?usage: rb12_measure.sh <exe> <profile> [frames]}"; PROFILE="${2:?profile}"; FRAMES="${3:-6000}"
HERE=$(cd "$(dirname "$0")" && pwd); ROM="$HERE/../../game/NHL94.bin"
SEATS=${RB12_SEATS:-12}
S12=$(echo "home:C,away:C,home:LW,away:LW,home:RW,away:RW,home:LD,away:LD,home:RD,away:RD,home:G,away:G" | cut -d, -f1-${RB12_SEATS:-12})
INPUT="${RB12_INPUT:-calm}"; WORST="${RB12_WORST:-1}"; WINDOW="${RB12_WINDOW:-1}"
PORT="${RB12_BASE_PORT:-47400}"; SEED="${RB12_SEED:-1}"
OUT="${RB12_OUT:-$HOME/nhl94-online-build/harness/rb12_${PROFILE}_${INPUT}_$(date +%H%M%S)}"
mkdir -p "$OUT"

# One-way receive delay (ms) per seat, hub first; the worst seat gets the last (largest) value.
case "$PROFILE" in
    lan)    LAT="0 0 0 0 0 0 0 0 0 0 0 0";        JIT=0;  LOSS=0 ;;
    region) LAT="8 6 8 10 12 12 14 16 18 20 24 30"; JIT=4;  LOSS=0 ;;   # one country / region
    mixed)  LAT="10 8 12 15 18 22 26 30 36 45 55 70"; JIT=10; LOSS=1 ;; # one continent, some bad Wi-Fi
    far)    LAT="10 15 20 25 30 40 50 60 70 85 100 120"; JIT=15; LOSS=2 ;; # across continents
    *) echo "unknown profile $PROFILE"; exit 2 ;;
esac
JIT=${RB12_JITTER:-$JIT}; LOSS=${RB12_LOSS:-$LOSS}
LAT=${RB12_LAT:-$LAT}   # RB12_LAT="<ms hub> <ms seat1> ...": own one-way delays per seat
set -- $LAT; i=0; for v in "$@"; do L[$i]=$v; i=$((i + 1)); done
# Move the largest value to the worst seat (swap with the last slot).
LAST=$((SEATS - 1)); if [ "$WORST" != "$LAST" ]; then t=${L[$WORST]}; L[$WORST]=${L[$LAST]}; L[$LAST]=$t; fi

python3 "$HERE/rb12_inputs.py" "$OUT/inputs" $SEATS $((FRAMES + 600)) "$SEED" --profile "$INPUT" || exit 1
SID=$(( (RANDOM << 15 | RANDOM) + 1 ))
PIDS=""
cleanup() { for p in $PIDS; do kill "$p" 2>/dev/null; done; sleep 1; for p in $PIDS; do kill -9 "$p" 2>/dev/null; done; }
trap 'cleanup; exit 130' INT TERM

{
    echo "profile=$PROFILE input=$INPUT frames=$FRAMES jitter=$JIT loss=$LOSS worst=seat$WORST delay=${RB12_DELAY:-auto}"
    for ((k = 0; k < SEATS; k++)); do echo "seat$k role=$(echo $S12 | cut -d, -f$((k + 1))) recv_delay_ms=${L[$k]}"; done
} > "$OUT/run.txt"
cat "$OUT/run.txt"

# RB12_RELAY=ws://host:port/ws: carry the match over the lobby server's WebSocket relay
# (recomp-net-server ws_relay.rs) instead of the LAN hub; tools/net/relay_room.mjs opens the room.
ROOM_PID=""
if [ -n "${RB12_RELAY:-}" ]; then
    rm -f "$OUT/relay.env"
    node "$HERE/relay_room.mjs" "$RB12_RELAY" "$SEATS" "$OUT/relay.env" > "$OUT/room.log" 2>&1 &
    ROOM_PID=$!
    for ((w = 0; w < 100; w++)); do [ -s "$OUT/relay.env" ] && break; sleep 0.1; done
    [ -s "$OUT/relay.env" ] || { echo "rb12: relay room failed:"; cat "$OUT/room.log"; kill $ROOM_PID; exit 1; }
    # shellcheck disable=SC1090
    . "$OUT/relay.env"; SID=$SESSION_ID
fi

launch() { # seat
    local k=$1 peer="127.0.0.1:$PORT" vid="SDL_VIDEODRIVER=dummy" aud="SDL_AUDIODRIVER=dummy"
    [ "$k" = 0 ] && peer=""
    if [ "$WINDOW" = 1 ] && [ "$k" = "$WORST" ]; then vid="RB12_VISIBLE=1"; aud="RB12_AUDIO=1"; fi
    local dl=""; [ -n "${RB12_DELAY:-}" ] && dl="GENESIS_NET_DELAY=$RB12_DELAY"
    local tr="GENESIS_NET_TRANSPORT=hub" ru=""
    if [ -n "${RB12_RELAY:-}" ]; then eval ru=\$URL_$k; tr="GENESIS_NET_TRANSPORT=wsrelay GENESIS_NET_RELAY_URL=$ru"; fi
    rm -f "$OUT/seat$k.srm"
    # shellcheck disable=SC2086
    local nice_cmd=""; [ "$k" != 0 ] && [ -n "${RB12_NICE:-}" ] && nice_cmd="nice -n $RB12_NICE"
    # RB12_TICK_COST=<seat>[+<seat>...]:<us>: those seats burn <us> of CPU per tick (a slow machine).
    local tc=""
    if [ -n "${RB12_TICK_COST:-}" ]; then
        for s in $(echo "${RB12_TICK_COST%%:*}" | tr '+' ' '); do [ "$s" = "$k" ] && tc="RNET_SIM_TICK_COST_US=${RB12_TICK_COST##*:}"; done
    fi
    $nice_cmd env $vid $aud GENESIS_NO_LAUNCHER=1 GENESIS_NETPLAY=1 GENESIS_NET_MODE=${RB12_MODE:-rollback} $tr \
        GENESIS_NET_SLOTS=$SEATS GENESIS_NET_SLOT=$k GENESIS_NET_SESSION_ID=$SID GENESIS_NET_TIMELINE_EVERY=60 \
        GENESIS_NET_BIND=127.0.0.1:$((PORT + k)) GENESIS_NET_PEER="$peer" $dl $tc \
        NHL94_SEATS="$S12" NHL94_BUILDS=off \
        RNET_SIM_LATENCY_MS=${L[$k]} RNET_SIM_JITTER_MS=$JIT RNET_SIM_LOSS_PCT=$LOSS RNET_SIM_SEED=$((SEED * 100 + k)) \
        "$EXE" "$ROM" --no-launcher --max-frames "$FRAMES" --input-script "$OUT/inputs/seat$k.input" \
        > "$OUT/seat$k.log" 2>&1 &
    PIDS="$PIDS $!"
}

launch 0
for ((w = 0; w < 300; w++)); do grep -q 'started transport' "$OUT/seat0.log" 2>/dev/null && break; sleep 0.1; done
for ((k = 1; k < SEATS; k++)); do launch "$k"; sleep 0.2; done

# RB12_FREEZE=<seat>:<at_s>:<for_s>[,...]: SIGSTOP that seat's process <at_s> seconds after all
# seats launched, SIGCONT it <for_s> seconds later (a hidden tab, a GC pause, a stalled laptop).
if [ -n "${RB12_FREEZE:-}" ]; then
    set -- $PIDS; i=0; for p in "$@"; do SP[$i]=$p; i=$((i + 1)); done
    for f in $(echo "$RB12_FREEZE" | tr ',' ' '); do
        fs=$(echo "$f" | cut -d: -f1); fa=$(echo "$f" | cut -d: -f2); fd=$(echo "$f" | cut -d: -f3)
        ( sleep "$fa"; kill -STOP "${SP[$fs]}" 2>/dev/null && echo "rb12: froze seat$fs for ${fd}s";
          sleep "$fd"; kill -CONT "${SP[$fs]}" 2>/dev/null && echo "rb12: resumed seat$fs" ) &
    done
fi

# RB12_THROTTLE=<seat>[+<seat>...]:<pct>[,...]: run those seats at about <pct>% speed from
# launch on (SIGSTOP for the rest of every 100 ms): a machine too slow for 60 Hz.
if [ -n "${RB12_THROTTLE:-}" ]; then
    set -- $PIDS; i=0; for p in "$@"; do TP[$i]=$p; i=$((i + 1)); done
    for f in $(echo "$RB12_THROTTLE" | tr ',' ' '); do
        ts=$(echo "$f" | cut -d: -f1 | tr '+' ' '); tp=$(echo "$f" | cut -d: -f2)
        run=$(awk "BEGIN{printf \"%.3f\", $tp/1000}"); off=$(awk "BEGIN{printf \"%.3f\", (100-$tp)/1000}")
        echo "rb12: throttling seat(s) $ts to ${tp}%"
        tpids=""; for s in $ts; do tpids="$tpids ${TP[$s]}"; done
        ( while :; do alive=0; for p in $tpids; do kill -0 "$p" 2>/dev/null && alive=1; done; [ $alive = 0 ] && break
              sleep "$run"; kill -STOP $tpids 2>/dev/null; sleep "$off"; kill -CONT $tpids 2>/dev/null; done ) &
    done
fi

# Frames at 60 Hz plus slack for the handshake and stalls.
LIMIT=$((FRAMES / 60 + 90)); t=0
while [ $t -lt $LIMIT ]; do
    alive=0; for p in $PIDS; do kill -0 "$p" 2>/dev/null && alive=$((alive + 1)); done
    [ $alive = 0 ] && break
    sleep 1; t=$((t + 1))
done
[ $t -ge $LIMIT ] && echo "rb12: timeout after ${LIMIT}s, stopping the rest"
cleanup
[ -n "$ROOM_PID" ] && kill "$ROOM_PID" 2>/dev/null

python3 "$HERE/rb12_report.py" "$OUT"
