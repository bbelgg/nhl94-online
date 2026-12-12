#!/bin/bash
# spike_run.sh <name> <rom> <frames> <input-script|-> [env...]  -> prints ms/frame, fps, hash; profile in $OUT/<name>.prof
set -u
export NHL94_CPU_HEADROOM=${NHL94_CPU_HEADROOM:-1}
S=/private/tmp/claude-501/s/660765066903/scratchpad
B=$HOME/nhl94-online-build/localplayers/native
OUT=$S/spike; mkdir -p $OUT
name=$1 rom=$2 frames=$3 script=$4; shift 4
wd=$OUT/run-$name; rm -rf $wd; mkdir -p $wd; cp $B/NHL94Recomp $wd/
args=(--no-launcher --benchmark "$frames")
[ "$script" != - ] && args+=(--input-script "$script")
(cd $wd && env SDL_VIDEODRIVER=dummy SDL_AUDIODRIVER=dummy GENESIS_NO_LAUNCHER=1 GENESIS_SPIKE_ANY_ROM=1 \
    GENESIS_SPIKE_PROF=$OUT/$name.prof "$@" ./NHL94Recomp "$rom" "${args[@]}" > out 2> err)
j=$(grep -o 'GENESISRECOMP_BENCHMARK.*' $wd/out)
ms=$(echo "$j" | grep -o '"ms_per_frame":[0-9.]*' | cut -d: -f2)
cpu=$(echo "$j" | grep -o '"cpu_seconds":[0-9.]*' | cut -d: -f2)
h=$(echo "$j" | grep -o '"state_fnv1a64":"[0-9A-F]*"' | cut -d'"' -f4)
c=$(echo "$j" | grep -o '"complete":[a-z]*' | cut -d: -f2)
printf '%-22s ms/frame=%-9s cpu_s=%-8s hash=%s complete=%s\n' "$name" "$ms" "$cpu" "$h" "$c"
rm -f $wd/NHL94Recomp
