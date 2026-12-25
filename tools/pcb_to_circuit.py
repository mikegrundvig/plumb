#!/usr/bin/env python3
"""A board taken back to what `place` starts from: its circuit as a KiCad
netlist and an intent file with its size, layers, pours, net classes and
its own minimums for copper and holes (its board setup's, under [limits]:
the board built from these is then held to what the design was held to).

    pcb_to_circuit.py board.kicad_pcb out_dir [--footprints]

Writes out_dir/<name>.net and out_dir/<name>.intent.toml, for measuring the
placement search against the board's own placement (tools/place_bench.sh).
The parts' footprints are named by their library ids, so they must be in a
library `build` can find (the generated boards use KiCad's stock ones).

--footprints: for a board whose footprints are in no library (someone
else's design): each is written out of the board into out_dir/<name>.pretty
(as it is in a library: on the front, unturned, at the origin, on no net),
out_dir/fp-lib-table names that folder as the library <name>, and the
netlist names every footprint from it. A footprint with no pads (a logo) is
a drawing, not a part, and is left out. Parts on the back are listed under
[[back]] in the intent file: which side a part is on is the design's, as
its layers are, not its placement. With that, out_dir holds all `build` and
`place` need and nothing of where the parts stood.
"""
import json
import os
import sys

import pcbnew

MM = 1e6


def q(s):
    return '"' + s.replace("\\", "\\\\").replace('"', '\\"') + '"'


def as_in_a_library(fp):
    """A copy of a board's footprint as a library holds one: on the front,
    unturned, at the origin, its pads on no net."""
    c = pcbnew.FOOTPRINT(fp)
    if c.IsFlipped():
        c.Flip(c.GetPosition(), pcbnew.FLIP_DIRECTION_TOP_BOTTOM)
    c.SetOrientationDegrees(0)
    c.SetPosition(pcbnew.VECTOR2I(0, 0))
    for pad in c.Pads():
        pad.SetNetCode(0)
    return c


def shape_of(fp):
    """What tells two footprints of one name apart: their pads."""
    return tuple(sorted((pad.GetNumber(), pad.GetPosition().x, pad.GetPosition().y, pad.GetSize(pad.GetLayerSet().Seq()[0] if pad.GetLayerSet().Seq() else pcbnew.F_Cu).x,
                         pad.GetSize(pad.GetLayerSet().Seq()[0] if pad.GetLayerSet().Seq() else pcbnew.F_Cu).y, pad.GetDrillSize().x, pad.GetDrillSize().y,
                         int(pad.GetOrientationDegrees() * 100), tuple(pad.GetLayerSet().Seq())) for pad in fp.Pads()))


def main():
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    path, out = args[0], args[1]
    own_library = "--footprints" in sys.argv
    name = os.path.basename(path).replace(".kicad_pcb", "").replace(".generated", "")
    b = pcbnew.LoadBoard(path)
    os.makedirs(out, exist_ok=True)

    # with --footprints: the board's footprints, each kind once, in a library of its own
    library = os.path.join(out, name + ".pretty")
    kinds = {}          # a footprint's name in the library -> its pads
    if own_library:
        os.makedirs(library, exist_ok=True)
        saver = pcbnew.PCB_IO_KICAD_SEXPR()
        with open(os.path.join(out, "fp-lib-table"), "w") as f:
            f.write('(fp_lib_table\n  (version 7)\n  (lib (name %s)(type "KiCad")(uri "${KIPRJMOD}/%s.pretty")(options "")(descr ""))\n)\n' % (q(name), name))

    def in_library(fp):
        """The name this footprint has in the board's own library, written there if it is new."""
        c = as_in_a_library(fp)
        base = "".join(ch if ch.isascii() and (ch.isalnum() or ch in "-_.") else "_" for ch in str(fp.GetFPID().GetLibItemName())) or "footprint"
        shape, k = shape_of(c), 1
        while True:
            item = base if k == 1 else "%s_%d" % (base, k)      # one name, other pads: another kind
            if item not in kinds:
                kinds[item] = shape
                c.SetFPID(pcbnew.LIB_ID(name, item))
                saver.FootprintSave(library, c)
                return item
            if kinds[item] == shape:
                return item
            k += 1

    comps, nets, back, drawings = [], {}, [], []
    for fp in sorted(b.GetFootprints(), key=lambda f: f.GetReference()):
        lib = fp.GetFPID()
        # a footprint with no pads is a drawing (a logo, a barcode), not a part of the circuit
        if own_library and not list(fp.Pads()):
            drawings.append(fp.GetReference())
            continue
        named = "%s:%s" % (name, in_library(fp)) if own_library else "%s:%s" % (lib.GetLibNickname(), lib.GetLibItemName())
        if fp.IsFlipped():
            back.append(fp.GetReference())
        comps.append('    (comp (ref %s) (value %s) (footprint %s))' % (q(fp.GetReference()), q(fp.GetValue()), q(named)))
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
    # the board's own minimums for copper and holes, as its project's board setup has them (what
    # it asks of text is left out: that is the ink's, and a design's own text is often under it)
    try:
        rules = json.load(open(pro))["board"]["design_settings"]["rules"]
    except (OSError, ValueError, KeyError):
        rules = {}
    least = [(k, rules[k]) for k in ("min_track_width", "min_clearance", "min_via_diameter", "min_through_hole_diameter", "min_via_annular_width",
                                     "min_hole_clearance", "min_hole_to_hole", "min_copper_edge_clearance") if isinstance(rules.get(k), (int, float)) and rules[k] > 0]
    if least:
        t += ['[limits]'] + ['%s = %s' % (k, round(v, 4)) for k, v in least] + ['']
    if own_library and back:
        t += ['[[back]]', 'parts = [%s]' % ", ".join(q(r) for r in back), '']
    with open(os.path.join(out, name + ".intent.toml"), "w") as f:
        f.write("\n".join(t))
    print(json.dumps({"net": os.path.join(out, name + ".net"), "parts": len(comps), "nets": len(nets), "footprints": len(kinds), "back": len(back), "drawings_left_out": drawings}))


main()
