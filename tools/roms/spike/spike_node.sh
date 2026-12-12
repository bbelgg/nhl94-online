#!/bin/bash
# spike_node.sh <name> <rom> <frames> <input> [env...]  -> wasm (Node) benchmark line
set -u
S=/private/tmp/claude-501/s/660765066903/scratchpad; W=$HOME/nhl94-online-build/web/node
name=$1 rom=$2 frames=$3 script=$4; shift 4
wd=$S/spike/node-$name; rm -rf $wd; mkdir -p $wd
(cd $wd && env -i PATH="$PATH" HOME="$HOME" GENESIS_USER_DIR=$wd GENESIS_WASM_HEADLESS=1 GENESIS_SPIKE_ANY_ROM=1 NHL94_CPU_HEADROOM=1 "$@" \
   node $W/nhl94.js "$rom" --benchmark $frames --input-script "$script" > out 2> err)
j=$(grep -o 'GENESISRECOMP_BENCHMARK.*' $wd/out $wd/err | head -1)
ms=$(echo "$j" | grep -o '"ms_per_frame":[0-9.]*' | cut -d: -f2)
h=$(echo "$j" | grep -o '"state_fnv1a64":"[0-9A-F]*"' | cut -d'"' -f4)
c=$(echo "$j" | grep -o '"complete":[a-z]*' | cut -d: -f2)
printf '%-22s ms/frame=%-9s hash=%s complete=%s\n' "node_$name" "$ms" "$h" "$c"
