#!/bin/bash
# Route a KiCad board in place with plumb and judge it:
#   tools/route.sh board.kicad_pcb [router options]
# Export, route, import (pours refilled), KiCad DRC with schematic parity
# (errors only) into <board>.drc.txt, then the pour check.
# The board file is overwritten; the unrouted input is kept beside it as
# <board>.unrouted.kicad_pcb.
#   --allow-unread-rules   route even if the board's rule file has rules the
#                          export cannot read (they are then not followed).
#                          Without it, that stops here.
set -o pipefail
here="$(cd "$(dirname "$0")" && pwd)"
board="$1"; shift
base="${board%.kicad_pcb}"
unread=""
case " $* " in *" --allow-unread-rules "*) unread="--allow-unread-rules";; esac
cp "$board" "$base.unrouted.kicad_pcb"
python3 "$here/kicad_export.py" "$board" "$base.board.json" $unread 2>&1 | grep -v 'Debug: Adding'
[ "${PIPESTATUS[0]}" = 0 ] || exit 1
# PLUMB_MEM_KB, if set, is the most memory the router may take (it stops rather than swap the machine)
( [ -n "$PLUMB_MEM_KB" ] && ulimit -v "$PLUMB_MEM_KB"; exec "$here/../target/release/plumb" "$base.board.json" "$base.routed.json" "$@" ) 2>&1 | grep -vE '^grid'
[ "${PIPESTATUS[0]}" = 0 ] || exit 1
python3 "$here/kicad_import.py" "$board" "$base.routed.json" 2>&1 | grep -v 'Debug: Adding'
[ "${PIPESTATUS[0]}" = 0 ] || exit 1
kicad-cli pcb drc --schematic-parity --severity-error --exit-code-violations --output "$base.drc.txt" "$board" > /dev/null 2>&1
echo "DRC: $(grep -E '^\*\* Found' "$base.drc.txt" | sed 's/\*\* Found //; s/ \*\*//' | paste -sd, )"
grep -E '^\[' "$base.drc.txt" | sed 's/(.*//' | sort | uniq -c
python3 "$here/pour_check.py" "$board" 2>&1 | grep -v 'Debug: Adding'
