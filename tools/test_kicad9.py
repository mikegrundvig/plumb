#!/usr/bin/env python3
"""`plumb route` on KiCad 9 as on KiCad 10: the same small board made and routed under each.

The board: a net from a pad on the front to a pad on the back (so a via), and a rule area with
no tracks across its straight way on the front (so the area is read and gone round).

  made by that KiCad's own Python, so the file is in that KiCad's format;
  routed COMPLETE, judged by that KiCad's own DRC;
  the routed file is still in the format it came in (a KiCad 9 board stays one);
  it has its via, and no track enters the rule area.

KiCad 10 is the one `plumb` finds by itself. KiCad 9 is named by PLUMB_KICAD9_PYTHON (a Python
that imports pcbnew 9) and PLUMB_KICAD9_CLI (its kicad-cli); where a build needs an environment
of its own (library paths, PYTHONPATH), these are small scripts that set it and run the real
thing, so that this test's own environment stays KiCad 10's. With neither set, KiCad 9's rows
are skipped and said so.

    python3 tools/test_kicad9.py [path/to/plumb]
"""
import json
import os
import re
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
PLUMB = sys.argv[1] if len(sys.argv) > 1 else os.path.join(HERE, "..", "target", "release", "plumb")

BOARD = """
import sys, pcbnew
MM = 1e6
b = pcbnew.BOARD()
b.SetCopperLayerCount(2)
v = lambda x, y: pcbnew.VECTOR2I(int(round((100 + x) * MM)), int(round((100 + y) * MM)))
net = pcbnew.NETINFO_ITEM(b, "SIG")
b.Add(net)
for a, c in (((0, 0), (20, 0)), ((20, 0), (20, 10)), ((20, 10), (0, 10)), ((0, 10), (0, 0))):
    s = pcbnew.PCB_SHAPE(b)
    s.SetShape(pcbnew.SHAPE_T_SEGMENT)
    s.SetStart(v(*a)); s.SetEnd(v(*c)); s.SetLayer(pcbnew.Edge_Cuts); s.SetWidth(int(0.05 * MM))
    b.Add(s)
for ref, layer, x in (("TP1", pcbnew.F_Cu, 4.0), ("TP2", pcbnew.B_Cu, 16.0)):
    fp = pcbnew.FOOTPRINT(b)
    fp.SetReference(ref)
    fp.Reference().SetVisible(False)
    fp.SetPosition(v(x, 5.0))
    b.Add(fp)
    p = pcbnew.PAD(fp)
    p.SetNumber("1")
    p.SetAttribute(pcbnew.PAD_ATTRIB_SMD)
    ls = pcbnew.LSET()
    ls.AddLayer(layer)
    p.SetLayerSet(ls)
    p.SetShape(layer, pcbnew.PAD_SHAPE_RECT)
    p.SetSize(layer, pcbnew.VECTOR2I(int(1.5 * MM), int(1.5 * MM)))
    p.SetPosition(v(x, 5.0))
    fp.Add(p)
    p.SetNet(net)
# a rule area on both layers from x 9 to 11, y 2 to 8: no tracks, no vias
z = pcbnew.ZONE(b)
z.SetIsRuleArea(True)
ls = pcbnew.LSET()
ls.AddLayer(pcbnew.F_Cu); ls.AddLayer(pcbnew.B_Cu)
z.SetLayerSet(ls)
z.SetDoNotAllowTracks(True)
z.SetDoNotAllowVias(True)
ol = z.Outline()
ol.NewOutline()
for px, py in ((9, 2), (11, 2), (11, 8), (9, 8)):
    ol.Append(int((100 + px) * MM), int((100 + py) * MM))
b.Add(z)
pcbnew.SaveBoard(sys.argv[1], b)
print(pcbnew.GetBuildVersion())
"""


def main():
    root = os.path.join(tempfile.gettempdir(), "plumb-kicad9-test")
    bad = 0

    def check(ok, what):
        nonlocal bad
        print(("ok    " if ok else "FAIL  ") + what)
        bad += 0 if ok else 1

    py9, cli9 = os.environ.get("PLUMB_KICAD9_PYTHON"), os.environ.get("PLUMB_KICAD9_CLI")
    rows = [("KiCad 10", "/usr/bin/python3" if os.path.exists("/usr/bin/python3") else sys.executable, None, "10.")]
    if py9 and cli9:
        rows.append(("KiCad 9", py9, cli9, "9."))
    else:
        print("skip  KiCad 9: PLUMB_KICAD9_PYTHON and PLUMB_KICAD9_CLI name none")
    for name, python, cli, major in rows:
        d = os.path.join(root, name.replace(" ", "").lower())
        os.makedirs(d, exist_ok=True)
        board = os.path.join(d, "board.kicad_pcb")
        made = subprocess.run([python, "-c", BOARD, board], capture_output=True, text=True)
        version = (made.stdout.strip().splitlines() or [""])[-1]
        check(made.returncode == 0 and version.startswith(major), "%s: the board is made by its own Python (pcbnew %s) %s" % (name, version, made.stderr[-200:]))
        before = re.search(r"\(version (\d+)\)", open(board).read()).group(1) if os.path.exists(board) else None
        args = [PLUMB, "route", "board.kicad_pcb", "--tries", "1", "--no-picture", "--python", python] + (["--kicad-cli", cli] if cli else [])
        r = subprocess.run(args, cwd=d, capture_output=True, text=True)
        last = (r.stdout.strip().splitlines() or [""])[-1]
        check(r.returncode == 0 and last.startswith("COMPLETE"), "%s: routed, and its own DRC finds nothing (%s) %s" % (name, last[:60], r.stderr.strip().splitlines()[-1][:160] if r.returncode else ""))
        text = open(board).read() if os.path.exists(board) else ""
        after = re.search(r"\(version (\d+)\)", text)
        check(before is not None and after is not None and after.group(1) == before, "%s: the routed file is in the format it came in (%s, %s)" % (name, before, after.group(1) if after else None))
        try:
            out = json.load(open(os.path.join(d, ".plumb", "board", "routed.json")))
        except (OSError, ValueError):
            out = {"tracks": [], "vias": []}
        inside = [t for t in out["tracks"] if any(109 < p[0] < 111 and 102 < p[1] < 108 for p in (t["a"], t["b"]))]
        check(len(out["vias"]) == 1 and len(re.findall(r"\(via\s+\(at", text)) == 1 and not inside, "%s: one via, and no track ends in the rule area (%d vias, %d tracks in it)" % (name, len(out["vias"]), len(inside)))

    print("%d failed" % bad if bad else "all passed")
    sys.exit(1 if bad else 0)


main()
