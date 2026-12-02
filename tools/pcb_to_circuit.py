#!/usr/bin/env python3
"""A board taken back to what `place` starts from: its circuit as a KiCad
netlist and an intent file with its size, layers, pours and net classes.

    pcb_to_circuit.py board.kicad_pcb out_dir

Writes out_dir/<name>.net and out_dir/<name>.intent.toml, for measuring the
placement search against the board's own placement (tools/place_bench.sh).
The parts' footprints are named by their library ids, so they must be in a
library `build` can find (the generated boards use KiCad's stock ones).
"""
import json
import os
import sys

import pcbnew

MM = 1e6


def q(s):
    return '"' + s.replace("\\", "\\\\").replace('"', '\\"') + '"'


def main():
    path, out = sys.argv[1], sys.argv[2]
    name = os.path.basename(path).replace(".kicad_pcb", "").replace(".generated", "")
    b = pcbnew.LoadBoard(path)
    os.makedirs(out, exist_ok=True)

    comps, nets = [], {}
    for fp in sorted(b.GetFootprints(), key=lambda f: f.GetReference()):
        lib = fp.GetFPID()
        comps.append('    (comp (ref %s) (value %s) (footprint %s))' % (q(fp.GetReference()), q(fp.GetValue()), q("%s:%s" % (lib.GetLibNickname(), lib.GetLibItemName()))))
        for pad in fp.Pads():
            n = pad.GetNetname()
            if n and pad.GetNumber():
                nets.setdefault(n, set()).add((fp.GetReference(), pad.GetNumber()))
    lines = ['(export (version "E")', '  (components']
    lines += comps
    lines += ['  )', '  (nets']
    for k, (n, nodes) in enumerate(sorted(nets.items()), 1):
        lines.append('    (net (code "%d") (name %s)' % (k, q(n)))
        lines += ['      (node (ref %s) (pin %s))' % (q(r), q(p)) for r, p in sorted(nodes)]
        lines.append('    )')
    lines += ['  )', ')']
    with open(os.path.join(out, name + ".net"), "w") as f:
        f.write("\n".join(lines) + "\n")

    bb = b.GetBoardEdgesBoundingBox()
    t = ['[board]', 'width = %.2f' % (bb.GetWidth() / MM), 'height = %.2f' % (bb.GetHeight() / MM), 'layers = %d' % b.GetCopperLayerCount(), '']
    connect = {pcbnew.ZONE_CONNECTION_FULL: "solid", pcbnew.ZONE_CONNECTION_THERMAL: "thermal", pcbnew.ZONE_CONNECTION_THT_THERMAL: "tht_thermal"}
    for z in b.Zones():
        if z.GetIsRuleArea():
            continue
        t += ['[[pour]]', 'net = %s' % q(z.GetNetname()), 'layers = [%s]' % ", ".join(q(b.GetLayerName(l)) for l in z.GetLayerSet().Seq()),
              'connect = "%s"' % connect.get(z.GetPadConnection(), "thermal"), 'clearance = %.3f' % (z.GetLocalClearance().value_or(0) / MM if hasattr(z.GetLocalClearance(), "value_or") else z.GetLocalClearance() / MM), '']
    pro = os.path.join(os.path.dirname(path), name + ".kicad_pro")
    try:
        ns = json.load(open(pro))["net_settings"]
    except (OSError, ValueError, KeyError):
        ns = {"classes": [], "netclass_patterns": []}
    for c in ns.get("classes", []):
        pats = [p["pattern"] for p in ns.get("netclass_patterns") or [] if p["netclass"] == c["name"]]
        t += ['[[netclass]]', 'name = %s' % q(c["name"])]
        if pats:
            t.append('nets = [%s]' % ", ".join(q(p) for p in pats))
        t += ['%s = %s' % (k, c[k]) for k in ("track_width", "clearance", "via_diameter", "via_drill") if k in c]
        t.append('')
    with open(os.path.join(out, name + ".intent.toml"), "w") as f:
        f.write("\n".join(t))
    print(json.dumps({"net": os.path.join(out, name + ".net"), "parts": len(comps), "nets": len(nets)}))


main()
