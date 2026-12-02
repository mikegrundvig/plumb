#!/usr/bin/env python3
"""Does the router measure a net's length the way KiCad does?

The router computes every net's length with its own copy of KiCad's method
(src/length.rs). This asks KiCad for its figures and compares. KiCad's
Python API does not give a net's length, but its DRC prints it for any net
that breaks a length rule: so a copy of the board gets a rule no net can
meet, and the report is read back. A test, not part of routing.

Usage: length_check.py board.kicad_pcb routed.json [tolerance mm, default 0.005]
Exit status 1 if any net differs by more than the tolerance.
"""
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile

PROBE = '\n(rule "plumb_length_probe"\n  (constraint length (min 100000mm)))\n'


def kicad_lengths(board):
    """{net: mm} as KiCad's DRC measures them, for every net with copper."""
    base = os.path.splitext(board)[0]
    with tempfile.TemporaryDirectory(dir=os.path.dirname(os.path.abspath(board))) as tmp:
        for ext in (".kicad_pcb", ".kicad_pro", ".kicad_prl"):
            if os.path.exists(base + ext):
                shutil.copy(base + ext, os.path.join(tmp, "probe" + ext))
        rules = open(base + ".kicad_dru", encoding="utf-8").read() if os.path.exists(base + ".kicad_dru") else "(version 1)\n"
        with open(os.path.join(tmp, "probe.kicad_dru"), "w", encoding="utf-8") as f:
            f.write(rules + PROBE)
        report = os.path.join(tmp, "report.txt")
        subprocess.run(["kicad-cli", "pcb", "drc", "--severity-error", "--output", report,
                        os.path.join(tmp, "probe.kicad_pcb")], capture_output=True)
        text = open(report, encoding="utf-8").read()
    out = {}
    for block in re.split(r"\n(?=\[)", text):
        m = re.match(r"\[length_out_of_range\].*rule 'plumb_length_probe' min length [0-9.]+ mm; actual ([0-9.]+) mm", block)
        # the item line names its net in the first [...]: "Track [X] on F.Cu", "PTH pad 3 [X] of J9"
        nets = re.findall(r"^\s+@\([^)]*\): [^\[\n]*\[([^\]]+)\]", block, flags=re.M)
        if m and nets:
            out[nets[0]] = float(m.group(1))
    return out


def main():
    board, routed = sys.argv[1], sys.argv[2]
    tol = float(sys.argv[3]) if len(sys.argv) > 3 else 0.005
    # KiCad's report writes "/" where the board's net names say {slash}
    ours = {n.replace("{slash}", "/"): v for n, v in json.load(open(routed))["net_lengths"]}
    theirs = kicad_lengths(board)
    worst, bad = 0.0, []
    for net in sorted(set(ours) | set(theirs)):
        a, b = ours.get(net), theirs.get(net)
        if a is None or b is None:
            # a net one side does not list: only matters if it has length
            if (a or b or 0) > tol:
                bad.append("%-16s ours %s, KiCad %s" % (net, a, b))
            continue
        worst = max(worst, abs(a - b))
        if abs(a - b) > tol:
            bad.append("%-16s ours %9.4f, KiCad %9.4f, off by %+.4f" % (net, a, b, a - b))
    print("lengths: %d nets compared with KiCad, largest difference %.4f mm, %d over %.3f mm" % (
        len(set(ours) & set(theirs)), worst, len(bad), tol))
    for line in bad:
        print("  " + line)
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
