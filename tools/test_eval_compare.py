#!/usr/bin/env python3
"""eval_compare.py on small result files made here: each rule of the
regression gate forced once.

    python3 tools/test_eval_compare.py
"""
import os
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))

BASE = """ok    carrier: 9.4 s, 7 necked, 256 tracks (640 mm), 41 vias
ok    clock: 1.4 s, 0 necked, 94 tracks (142 mm), 6 vias
gen0001   10.0 s  COMPLETE: KiCad's DRC finds nothing wrong; 125 tracks, 19 vias; review: 0 fail, 1 warn
gen0002   20.0 s  COMPLETE: KiCad's DRC finds nothing wrong; 186 tracks, 37 vias; review: 0 fail, 1 warn
gen0003   30.0 s  NOT COMPLETE: KiCad's DRC: 2 unconnected; router.gaps says why for 2; review: 0 fail, 1 warn
gen0004   40.0 s  COMPLETE: KiCad's DRC finds nothing wrong; 90 tracks, 9 vias; review: 0 fail, 1 warn
"""


def edit(text, **changes):
    """BASE with lines replaced: name -> the new line's tail (after the time), or a whole MG line."""
    out = []
    for line in text.splitlines():
        name = line.split()[1].rstrip(":") if line.startswith(("ok", "FAIL")) else line.split()[0]
        if name in changes:
            c = changes[name]
            out.append(c if c.startswith(("ok", "FAIL")) else "%s   %s" % (name, c))
        else:
            out.append(line)
    return "\n".join(out) + "\n"


def main():
    work = os.path.join(tempfile.gettempdir(), "plumb-eval-compare-test")
    os.makedirs(work, exist_ok=True)
    bad = 0
    complete = "COMPLETE: KiCad's DRC finds nothing wrong; 100 tracks, 10 vias; review: 0 fail, 1 warn"
    # rows: what changed from the base run, the verdict the gate must give, a word its reason must hold
    rows = [
        ("nothing changed", {}, "PASS", ""),
        ("a board that was missing 2 now complete", {"gen0003": "30.0 s  " + complete}, "PASS", "gen0003"),
        ("one of our own boards fails", {"clock": "FAIL  clock: DRC: 0 DRC violations,1 unconnected pads; see x"}, "FAIL", "clock"),
        ("a rule violation where there was none", {"gen0002": "20.0 s  NOT COMPLETE: KiCad's DRC: 1 violation (1 clearance); review: 0 fail, 1 warn"}, "FAIL", "violation"),
        ("two boards lost", {"gen0001": "10.0 s  NOT COMPLETE: KiCad's DRC: 1 unconnected; review: 0 fail", "gen0002": "20.0 s  NOT COMPLETE: KiCad's DRC: 1 unconnected; review: 0 fail"}, "FAIL", "complete"),
        ("one board lost and more left unconnected in all", {"gen0001": "10.0 s  NOT COMPLETE: KiCad's DRC: 3 unconnected; review: 0 fail"}, "FAIL", "unconnected"),
        # one lost, one gained, no more unconnected in all: the tie band (routing ties fall differently)
        ("one board lost, one gained", {"gen0001": "10.0 s  NOT COMPLETE: KiCad's DRC: 2 unconnected; review: 0 fail", "gen0003": "30.0 s  " + complete}, "WARN", "gen0001"),
        ("every board half as fast again", {"gen0001": "15.0 s  " + complete, "gen0002": "30.0 s  " + complete, "gen0004": "60.0 s  " + complete}, "WARN", "time"),
        ("a pour in pieces where it was whole", {"gen0004": "40.0 s  COMPLETE: KiCad's DRC finds nothing wrong; 90 tracks, 9 vias; warning: 1 pour in pieces joined only through tracks (pours_split); review: 0 fail"}, "WARN", "pour"),
    ]
    base = os.path.join(work, "base.txt")
    open(base, "w").write(BASE)
    for name, changes, want, word in rows:
        head = os.path.join(work, "head.txt")
        open(head, "w").write(edit(BASE, **changes))
        r = subprocess.run([sys.executable, os.path.join(HERE, "eval_compare.py"), base, head], capture_output=True, text=True)
        first = r.stdout.strip().splitlines()[0] if r.stdout.strip() else ""
        ok = first.startswith(want) and word in r.stdout and r.returncode == (1 if want == "FAIL" else 0)
        print(("ok    " if ok else "FAIL  ") + "%s: %s (%s)" % (name, want, first[:110]))
        bad += 0 if ok else 1
    print("%d failed" % bad if bad else "all passed")
    sys.exit(1 if bad else 0)


main()
