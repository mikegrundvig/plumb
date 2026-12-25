#!/bin/bash
# The generated boards (tools/gen_corpus.py) routed with `plumb route`,
# KiCad's DRC judging, one line each in target/corpus/results.txt.
#   tools/corpus.sh               generate 24 boards if there are none, route them all
#   tools/corpus.sh gen0012       only boards whose name contains that
#   ROUTER_ARGS="--tries 21" tools/corpus.sh
#   COUNT=48 SEED=1               how many boards, from which seed (on first generation)
#   CORPUS=target/corpus-b        another set of boards (default target/corpus)
# Each board is routed from a fresh copy of its unrouted file, so a rerun
# starts from the same place. Run after `cargo build --release`.
here="$(cd "$(dirname "$0")" && pwd)"
corpus="${CORPUS:-$here/../target/corpus}"
if [ ! -f "$corpus/corpus.txt" ]; then
    python3 "$here/gen_corpus.py" "$corpus" --count "${COUNT:-24}" --seed "${SEED:-1}" 2>&1 | grep -v 'Debug: Adding'
fi
results="$corpus/results.txt"
: > "$results"
complete=0; total=0
while read -r name rest; do
    case "$name" in *"$1"*) ;; *) continue ;; esac
    dir="$corpus/$name"
    [ -f "$dir/$name.generated.kicad_pcb" ] || cp "$dir/$name.kicad_pcb" "$dir/$name.generated.kicad_pcb"
    cp "$dir/$name.generated.kicad_pcb" "$dir/$name.kicad_pcb"
    t0=$(date +%s.%N)
    line="$("$here/../target/release/plumb" route "$dir/$name.kicad_pcb" --no-picture $ROUTER_ARGS 2> "$dir/route.log")"
    secs=$(echo "$(date +%s.%N) - $t0" | bc)
    total=$((total + 1))
    case "$line" in COMPLETE*) complete=$((complete + 1)) ;; esac
    printf '%-8s %5.1f s  %s\n      (%s)\n' "$name" "$secs" "${line% (report:*}" "$rest" | tee -a "$results"
done < "$corpus/corpus.txt"
echo "$complete of $total complete" | tee -a "$results"
