#!/bin/bash
# The router against boards it was not written for: every board in KiCad's
# demo folder, stripped of its tracks and vias, routed, and judged by KiCad.
#   tools/demos.sh                     every demo board
#   tools/demos.sh stick               only boards whose path contains "stick"
#   tools/demos.sh video --grid 0.1    router options after the filter
# Environment:
#   DEMOS   where the boards are (default /usr/share/kicad/demos, as KiCad installs them)
#   LIMIT   seconds a board may take, export to DRC (default 1200)
#   MEM_GB  the most memory the router may take (default 10); a board whose
#           grid would need more is not started
#   ROUTERS which to run: "ours", "freerouting", "krt" (KiCadRoutingTools'
#           autoroute.py), any of them space-separated (default "ours freerouting")
#   FREEROUTING, JAVA  the Freerouting jar (default ~/tools/freerouting-2.3.0.jar)
#           and the Java to run it (default the system's Java 25)
#   KRT, KRT_PY  a KiCadRoutingTools checkout with its Rust core built (default
#           ~/.cache/krt/KiCadRoutingTools) and a Python with its requirements
#           and KiCad's pcbnew (default ~/.cache/krt/venv/bin/python)
# Each board's project folder is copied to target/demos/<board>/ (3D models
# left out, Freerouting's results kept so one router can be run again alone;
# nothing is copied into the repository, the boards have their own licences)
# and worked on there. For each board, a line saying what it is
# and what KiCad says of it as shipped, then one line per router (ours, then
# Freerouting from the same stripped board, under the same time limit, with
# nothing tidied afterwards): clean (no violation, nothing unconnected),
# routed with what is left, or why it did not route (a rule our router does
# not follow, too big, out of time, a crash). KiCad's DRC judges both.
# The same lines go to target/demos/results.txt; each board's full output is
# in target/demos/<board>/route.log. Exit status 0 always: this is a survey,
# not a pass/fail check.
here="$(cd "$(dirname "$0")" && pwd)"
demos="${DEMOS:-/usr/share/kicad/demos}"
work="$here/../target/demos"
limit="${LIMIT:-1200}"
mem_gb="${MEM_GB:-10}"
filter="$1"; [ $# -gt 0 ] && shift
grid=0.05
prev=""
for a in "$@"; do [ "$prev" = "--grid" ] && grid="$a"; prev="$a"; done
mkdir -p "$work"
results="$work/results.txt"
[ -z "$filter" ] && : > "$results"

found() { grep -E '^\*\* Found' "$1" 2>/dev/null | sed 's/\*\* Found //; s/ \*\*//; s/ DRC violations/ violations/; s/ unconnected pads/ unconnected/; s/ Footprint errors/ footprint errors/' | paste -sd, | sed 's/,/, /g'; }

find "$demos" -name '*.kicad_pcb' | sort | while read -r src; do
    case "$src" in *"$filter"*) ;; *) continue ;; esac
    name="$(basename "$src" .kicad_pcb)"
    dir="$work/$name"
    mkdir -p "$dir"
    rsync -a --delete --exclude '*.step' --exclude '*.STEP' --exclude '*.stp' --exclude '*.wrl' --exclude '*-backups' \
        --exclude 'fr.*' --exclude '*.fr.*' --exclude 'krt.*' --exclude '*.krt.*' --exclude '*.krt.out.*' "$(dirname "$src")/" "$dir/"
    pcb="$dir/$(basename "$src")"
    cd "$dir" || continue

    # as shipped
    timeout "$limit" kicad-cli pcb drc --schematic-parity --severity-error --output shipped.drc.txt "$pcb" > /dev/null 2>&1
    shipped="$(found shipped.drc.txt)"

    read -r _ layers w h pads nets tracks vias <<< "$(python3 "$here/strip_board.py" "$pcb" 2>/dev/null | grep '^STRIPPED')"
    what="$name: $layers layers, $w x $h mm, $pads pads, $nets nets (shipped with $tracks tracks, $vias vias: ${shipped:-no DRC result})"
    if [ -z "$nets" ] || [ "$nets" = 0 ]; then
        echo "skip  $what: nothing to route" | tee -a "$results"; continue
    fi
    # the stripped board, for Freerouting to start from the same place
    for ext in kicad_pcb kicad_pro kicad_dru kicad_sch; do
        [ -f "$name.$ext" ] && cp "$name.$ext" "$name.fr.$ext" && cp "$name.$ext" "$name.krt.$ext"
    done
    echo "board $what" | tee -a "$results"

    # --- ours
    # the router's grid: cells x layers x about 70 bytes
    need_gb="$(python3 -c "print(round($w / $grid * $h / $grid * $layers * 70 / 1e9, 1))")"
    if [ "${ROUTERS:-ours freerouting}" = "${ROUTERS#*ours}" ]; then
        :
    elif python3 -c "import sys; sys.exit(0 if $need_gb > $mem_gb else 1)"; then
        echo "  ours         big:   its grid at $grid mm needs about $need_gb GB, over the $mem_gb GB allowed (a coarser --grid, or MEM_GB)" | tee -a "$results"
    else
        PLUMB_MEM_KB=$((mem_gb * 1024 * 1024)) /usr/bin/time -f "%e %M" -o time.txt timeout "$limit" "$here/route.sh" "$pcb" "$@" > route.log 2>&1
        status=$?
        read -r secs kb <<< "$(tail -1 time.txt 2>/dev/null)"
        took="${secs:-?} s in all, $(python3 -c "print(round(${kb:-0} / 1e6, 1))") GB at most"
        routed="$(grep -E '^done:' route.log | sed -E 's/^done: ([0-9]+) tracks \(([0-9]+) mm\), ([0-9]+) vias.* ([0-9]+) unconnected, ([0-9]+) pours split.*, ([0-9.]+) s$/\1 tracks, \3 vias; routing \6 s/')"
        drc="$(grep -E '^DRC:' route.log | sed 's/^DRC: //; s/ DRC violations/ violations/; s/ unconnected pads/ unconnected/; s/ Footprint errors/ footprint errors/; s/,/, /g')"
        kinds="$(grep -E '^ +[0-9]+ \[' route.log | sed -E 's/^ +([0-9]+) \[([a-z_]+)\].*/\1 \2/' | paste -sd, | sed 's/,/, /g')"
        if [ "$status" = 124 ]; then
            line="time:  not done in $limit s ($(grep -E '^round [0-9]+' route.log | tail -1 | cut -c1-80))"
        elif grep -q 'RULE NOT FOLLOWED' route.log; then
            line="rule:  stopped by $(grep -c 'RULE NOT FOLLOWED' route.log) rules it does not follow, the first: $(grep 'RULE NOT FOLLOWED' route.log | head -1 | sed 's/RULE NOT FOLLOWED: //' | cut -c1-140)"
        elif [ -z "$drc" ]; then
            line="crash: $(grep -vE '^\s*$|Debug:' route.log | tail -1 | cut -c1-160) ($took)"
        elif echo "$drc" | grep -q '^0 violations, 0 unconnected'; then
            line="clean: $drc; $routed; $took"
        else
            line="left:  $drc ($kinds); $routed; $took"
        fi
        echo "  ours         $line" | tee -a "$results"
    fi

    # --- Freerouting, from the same stripped board, nothing tidied after
    jar="${FREEROUTING:-$HOME/tools/freerouting-2.3.0.jar}"
    if [ "${ROUTERS:-ours freerouting}" = "${ROUTERS#*freerouting}" ]; then
        :
    elif [ ! -f "$jar" ]; then
        echo "  freerouting  skipped: no jar at $jar (FREEROUTING names one)" | tee -a "$results"
    else
        fr="$name.fr.kicad_pcb"
        JAVA="${JAVA:-/usr/lib/jvm/java-25-openjdk-amd64/bin/java}" /usr/bin/time -f "%e %M" -o fr.time.txt \
            python3 "$here/freeroute.py" "$fr" "$jar" "$limit" > fr.log 2>&1
        status=$?
        read -r secs kb <<< "$(tail -1 fr.time.txt 2>/dev/null)"
        took="${secs:-?} s in all, $(python3 -c "print(round(${kb:-0} / 1e6, 1))") GB at most (Freerouting runs on every core)"
        if [ "$status" = 3 ]; then
            line="time:  not done in $limit s"
        elif [ "$status" != 0 ]; then
            line="crash: $(grep -vE '^\s*$|Debug:|swig' fr.log | tail -1 | cut -c1-160) ($took)"
        else
            kicad-cli pcb drc --schematic-parity --severity-error --output fr.drc.txt "$fr" > /dev/null 2>&1
            drc="$(found fr.drc.txt)"
            kinds="$(grep -E '^\[' fr.drc.txt | sed -E 's/^\[([a-z_]+)\].*/\1/' | sort | uniq -c | sed -E 's/^ *([0-9]+) /\1 /' | paste -sd, | sed 's/,/, /g')"
            counted="$(grep -E '^freeroute:' fr.log | sed 's/^freeroute: //')"
            if echo "$drc" | grep -q '^0 violations, 0 unconnected'; then
                line="clean: $drc; $counted; $took"
            else
                line="left:  $drc ($kinds); $counted; $took"
            fi
        fi
        echo "  freerouting  $line" | tee -a "$results"
    fi

    # --- KiCadRoutingTools, from the same stripped board, its own rules kept
    # (--board-rules) and no part moved (--keep-placement); KiCad judges it
    # against the rules the board came with
    krt="${KRT:-$HOME/.cache/krt/KiCadRoutingTools}"
    if [ "${ROUTERS:-ours freerouting}" = "${ROUTERS#*krt}" ]; then
        :
    elif [ ! -f "$krt/rust_router/grid_router.so" ]; then
        echo "  krt          skipped: no built KiCadRoutingTools at $krt (KRT names one)" | tee -a "$results"
    else
        kr="$name.krt.kicad_pcb"
        rm -rf "$name.krt.out.kicad_pcb.autoroute"
        KRT_MEM_KB=$((mem_gb * 1024 * 1024)) /usr/bin/time -f "%e %M" -o krt.time.txt \
            python3 "$here/krt_route.py" "$dir/$kr" "$krt" "${KRT_PY:-$HOME/.cache/krt/venv/bin/python}" "$limit" > krt.log 2>&1
        status=$?
        read -r secs kb <<< "$(tail -1 krt.time.txt 2>/dev/null)"
        took="${secs:-?} s in all"
        if [ "$status" = 3 ]; then
            line="time:  not done in $limit s"
        elif [ "$status" != 0 ]; then
            line="crash: $(grep -E '^krt:' krt.log | tail -1 | cut -c1-160) ($took)"
        else
            kicad-cli pcb drc --schematic-parity --severity-error --output krt.drc.txt "$kr" > /dev/null 2>&1
            drc="$(found krt.drc.txt)"
            kinds="$(grep -E '^\[' krt.drc.txt | sed -E 's/^\[([a-z_]+)\].*/\1/' | sort | uniq -c | sed -E 's/^ *([0-9]+) /\1 /' | paste -sd, | sed 's/,/, /g')"
            counted="$(grep -E '^krt:' krt.log | sed 's/^krt: //')"
            if echo "$drc" | grep -q '^0 violations, 0 unconnected'; then
                line="clean: $drc; $counted; $took"
            else
                line="left:  $drc ($kinds); $counted; $took"
            fi
        fi
        echo "  krt          $line" | tee -a "$results"
    fi
done
