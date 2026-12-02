#!/bin/bash
# The placement search measured: generated boards taken back to a netlist and
# an intent file (tools/pcb_to_circuit.py), placed from scratch at their own
# size by `plumb place`, one line each in $BENCH/results.txt.
#   tools/place_bench.sh             every board below
#   tools/place_bench.sh gen0007     only boards whose name contains that
#   PLACE_ARGS="--tries 1"           options for place (default: one try, for before/after)
#   BENCH=~/.cache/place-bench       where the work goes
#   ALL=1                            every generated board (target/corpus and target/corpus-b), not the six
# Six compact boards (packed and cluster, 2 and 4 layers), where placement
# is hard; the generator's own placement of each is routed by tools/corpus.sh
# for comparison. Run after `cargo build --release`.
here="$(cd "$(dirname "$0")" && pwd)"
bench="${BENCH:-$HOME/.cache/place-bench}"
boards="gen0006 gen0007 gen0009 gen0012 gen0016 gen0023"
if [ -n "$ALL" ]; then
    boards=$(cd "$here/../target" && ls -d corpus/gen* corpus-b/gen* 2>/dev/null | xargs -n1 basename | sort -u)
fi
mkdir -p "$bench"
results="$bench/results.txt"
: > "$results"
complete=0; total=0
for name in $boards; do
    case "$name" in *"$1"*) ;; *) continue ;; esac
    dir="$bench/$name"
    corpus="$here/../target/corpus"
    [ -d "$corpus/$name" ] || corpus="$here/../target/corpus-b"
    src="$corpus/$name/$name.generated.kicad_pcb"
    [ -f "$src" ] || src="$corpus/$name/$name.kicad_pcb"
    mkdir -p "$dir"
    python3 "$here/pcb_to_circuit.py" "$src" "$dir" > "$dir/convert.log" 2>&1 || { echo "FAIL  $name: conversion, see $dir/convert.log" | tee -a "$results"; continue; }
    # a fresh board each run: build writes it beside the netlist
    for f in "$dir/$name".kicad_pcb "$dir/$name".kicad_pro "$dir/$name".place.json; do
        [ -f "$f" ] && mv "$f" "$f.last"
    done
    t0=$(date +%s.%N)
    line="$("$here/../target/release/plumb" place "$dir/$name.net" ${PLACE_ARGS:---tries 1} 2> "$dir/place.log" | tail -1)"
    secs=$(echo "$(date +%s.%N) - $t0" | bc)
    total=$((total + 1))
    case "$line" in COMPLETE*) complete=$((complete + 1)) ;; esac
    printf '%-8s %6.1f s  %s\n' "$name" "$secs" "${line% (report:*}" | tee -a "$results"
done
echo "$complete of $total complete" | tee -a "$results"
