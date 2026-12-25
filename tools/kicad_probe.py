#!/usr/bin/env python3
"""Is this copper legal on this board? KiCad's DRC says, before anything is
written:
   kicad_probe.py board.kicad_pcb items.json work_dir kicad-cli [--apply]
items.json: {"tracks": [{"net", "layer", "from": [x, y], "to": [x, y], "width"}],
             "vias":   [{"net", "at": [x, y], "diameter", "drill"}]}   (mm, board coordinates)
The items are drawn on a copy in work_dir, the pours refilled, and KiCad's
error-level findings compared with the board's as it stands: legal means
they add none. With --apply a legal set is then drawn on the board itself
(pours refilled); an illegal one never is. For the one connection a router
left: an agent draws it, and the same judge as every other track decides.
Prints one JSON line."""
import json
import os
import shutil
import subprocess
import sys

import pcbnew

MM = 1e6


def findings(cli, path, out):
    subprocess.run([cli, "pcb", "drc", "--severity-error", "--format", "json", "--units", "mm", "--refill-zones", "--output", out, path], capture_output=True)
    try:
        r = json.load(open(out))
    except (OSError, ValueError):
        return None, None
    v = [(x["type"], x.get("description", ""), tuple((round(i["pos"]["x"], 3), round(i["pos"]["y"], 3)) for i in x.get("items", []))) for x in r.get("violations", [])]
    return v, len(r.get("unconnected_items", []))


def draw(path, items):
    """The items on the board at `path`; returns what could not be drawn."""
    board = pcbnew.LoadBoard(path)
    wrong = []
    for t in items.get("tracks", []):
        net = board.FindNet(t["net"])
        layer = board.GetLayerID(t["layer"])
        if net is None or layer < 0 or not pcbnew.IsCopperLayer(layer):
            wrong.append("track: no net %r or no copper layer %r on this board" % (t.get("net"), t.get("layer")))
            continue
        s = pcbnew.PCB_TRACK(board)
        s.SetStart(pcbnew.VECTOR2I(int(round(t["from"][0] * MM)), int(round(t["from"][1] * MM))))
        s.SetEnd(pcbnew.VECTOR2I(int(round(t["to"][0] * MM)), int(round(t["to"][1] * MM))))
        s.SetWidth(int(round(t["width"] * MM)))
        s.SetLayer(layer)
        s.SetNet(net)
        board.Add(s)
    for vi in items.get("vias", []):
        net = board.FindNet(vi["net"])
        if net is None:
            wrong.append("via: no net %r on this board" % vi.get("net"))
            continue
        via = pcbnew.PCB_VIA(board)
        via.SetPosition(pcbnew.VECTOR2I(int(round(vi["at"][0] * MM)), int(round(vi["at"][1] * MM))))
        via.SetWidth(pcbnew.F_Cu, int(round(vi["diameter"] * MM)))
        via.SetDrill(int(round(vi["drill"] * MM)))
        via.SetNet(net)
        board.Add(via)
    if not wrong:
        filler = pcbnew.ZONE_FILLER(board)
        filler.Fill(board.Zones())
        pcbnew.SaveBoard(path, board)
    return wrong


def main():
    board_path, items_path, work, cli = sys.argv[1:5]
    apply = "--apply" in sys.argv[5:]
    try:
        items = json.load(open(items_path))
    except (OSError, ValueError) as e:
        print(json.dumps({"error": "cannot read the items: %s" % e}))
        return
    n = len(items.get("tracks", [])) + len(items.get("vias", []))
    if n == 0:
        print(json.dumps({"error": "no tracks or vias in the items file"}))
        return
    os.makedirs(work, exist_ok=True)
    name = os.path.basename(board_path)
    trial = os.path.join(work, name)
    for ext in (".kicad_pcb", ".kicad_pro", ".kicad_dru"):
        src = os.path.splitext(board_path)[0] + ext
        if os.path.exists(src):
            shutil.copy(src, os.path.splitext(trial)[0] + ext)
    before, open_before = findings(cli, board_path, os.path.join(work, "before.json"))
    if before is None:
        print(json.dumps({"error": "KiCad's DRC could not be run on the board"}))
        return
    wrong = draw(trial, items)
    if wrong:
        print(json.dumps({"error": "; ".join(wrong)}))
        return
    after, open_after = findings(cli, trial, os.path.join(work, "after.json"))
    if after is None:
        print(json.dumps({"error": "KiCad's DRC could not be run on the trial board"}))
        return
    left = list(before)
    new = []
    for f in after:
        if f in left:
            left.remove(f)
        else:
            new.append({"type": f[0], "description": f[1], "at": [list(p) for p in f[2]]})
    legal = not new
    written = False
    if legal and apply:
        shutil.copy(board_path, os.path.join(work, "before-probe.kicad_pcb"))
        written = not draw(board_path, items)
    print(json.dumps({"legal": legal, "items": n, "new_violations": new, "unconnected_before": open_before, "unconnected_after": open_after,
                      "written": written, "trial": trial}))


main()
