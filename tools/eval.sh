#!/bin/bash
# The batch run: every board we have, one result line each, then the regression gate against an earlier run.
#   tools/eval.sh tag [base-tag] [router options]
# Writes target/eval/<tag>.txt: the author's own boards (tools/boards.sh, where that script and its boards
# are present) and both generated sets (tools/corpus.sh: target/corpus and target/corpus-b). With a
# base-tag, tools/eval_compare.py then gives PASS, WARN or FAIL by its written rules (exit 1 on FAIL).
# About half an hour at 21 tries on 16 cores: for a batch of changes, not for one (per change: cargo
# test, tools/test_cli.py, tools/test_kicad_silk.py and a small board).
here="$(cd "$(dirname "$0")" && pwd)"
tag="$1"; base="$2"
[ -n "$tag" ] || { echo "usage: tools/eval.sh tag [base-tag] [router options]"; exit 2; }
shift; [ $# -gt 0 ] && shift
out="$here/../target/eval"
mkdir -p "$out"
: > "$out/$tag.txt"
if [ -x "$here/boards.sh" ] || [ -f "$here/boards.sh" ]; then
    ROUTER_ARGS="$*" bash "$here/boards.sh" 2>&1 | grep -E '^(ok|FAIL) ' >> "$out/$tag.txt"
fi
ROUTER_ARGS="$*" bash "$here/corpus.sh" 2>&1 | grep -E '^gen' >> "$out/$tag.txt"
ROUTER_ARGS="$*" CORPUS="$here/../target/corpus-b" bash "$here/corpus.sh" 2>&1 | grep -E '^gen' >> "$out/$tag.txt"
echo "results: $out/$tag.txt ($(grep -c . "$out/$tag.txt") boards)"
if [ -n "$base" ]; then
    python3 "$here/eval_compare.py" "$out/$base.txt" "$out/$tag.txt"
fi
