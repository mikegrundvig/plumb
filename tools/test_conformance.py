#!/usr/bin/env python3
"""Clearance conformance: does the router's idea of "fits" agree with KiCad's?

Each board made here has one connection (A1 to A2, 0.2 mm track, 0.2 mm
clearance) whose only way is a slot between two things, on both layers. The
slot is as wide as the rules need plus `delta`: with delta below 0 no legal
track exists, at 0 one fits exactly. The things are, by kind: the flat ends
of two pads; two round pads; the ends of two tracks; two vias; a pad and the
board's edge; a pad and an unplated hole. KiCad's DRC judges every result.

Two things are asked:
  never illegal: whatever the slot, no track the router draws breaks a rule;
  not needlessly refused: with BAND mm to spare (or more) it gets through.
The table also shows the least delta each kind was routed at: how much the
grid and the router's own margin cost against KiCad's exact geometry.

    python3 tools/test_conformance.py [path/to/plumb]
"""
import json
import os
import subprocess
import sys
import tempfile

import pcbnew

HERE = os.path.dirname(os.path.abspath(__file__))
PLUMB = sys.argv[1] if len(sys.argv) > 1 else os.path.join(HERE, "..", "target", "release", "plumb")
MM = 1e6
W, CLR, EDGE, HOLE = 0.2, 0.2, 0.3, 0.25      # track, clearance, copper to edge, copper to hole
DELTAS = (-0.05, 0.0, 0.02, 0.05, 0.1, 0.2)
BAND = 0.1                                      # with this much to spare, the router must get through
KINDS = ("pads", "round pads", "track ends", "vias", "pad and edge", "pad and hole")
X0, Y0 = 100.0, 100.0


def v(x, y):
    return pcbnew.VECTOR2I(int(round((X0 + x) * MM)), int(round((Y0 + y) * MM)))


def board(path, kind, delta):
    """A 20 mm wide board, A1 at (3, 5) and A2 at (17, 5), a wall across it at x = 10 on both layers
    but for a slot round y = 5."""
    b = pcbnew.BOARD()
    b.SetCopperLayerCount(2)
    nets = {}
    for name in ("A", "B"):
        n = pcbnew.NETINFO_ITEM(b, name)
        b.Add(n)
        nets[name] = n
    # the slot: from `top` (the upper thing's lower side) to `bottom` (the lower thing's upper side)
    need_top = W / 2 + CLR
    need_bottom = {"pad and edge": W / 2 + EDGE, "pad and hole": W / 2 + HOLE}.get(kind, W / 2 + CLR)
    # (the slot beside the board's edge is lower down, clear of the end pads)
    cy = 8.0 if kind == "pad and edge" else 5.0
    top, bottom = cy - need_top, cy + need_bottom + delta
    height = bottom if kind == "pad and edge" else 10.0

    def outline(h):
        for a, c in (((0, 0), (20, 0)), ((20, 0), (20, h)), ((20, h), (0, h)), ((0, h), (0, 0))):
            s = pcbnew.PCB_SHAPE(b)
            s.SetShape(pcbnew.SHAPE_T_SEGMENT)
            s.SetStart(v(*a))
            s.SetEnd(v(*c))
            s.SetLayer(pcbnew.Edge_Cuts)
            s.SetWidth(int(0.05 * MM))
            b.Add(s)
    outline(height)

    def part(ref):
        fp = pcbnew.FOOTPRINT(b)
        fp.SetReference(ref)
        fp.Reference().SetVisible(False)
        fp.SetPosition(v(0, 0))
        b.Add(fp)
        return fp

    def smd(fp, num, x, y, w, h, net=None, layer=pcbnew.F_Cu, round_=False):
        p = pcbnew.PAD(fp)
        p.SetNumber(num)
        p.SetAttribute(pcbnew.PAD_ATTRIB_SMD)
        ls = pcbnew.LSET()
        ls.AddLayer(layer)
        p.SetLayerSet(ls)
        p.SetShape(layer, pcbnew.PAD_SHAPE_CIRCLE if round_ else pcbnew.PAD_SHAPE_RECT)
        p.SetSize(layer, pcbnew.VECTOR2I(int(round(w * MM)), int(round(h * MM))))
        p.SetPosition(v(x, y))
        fp.Add(p)
        if net:
            p.SetNet(nets[net])

    ends = part("J1")
    smd(ends, "1", 3.0, 5.0, 0.6, 0.6, "A")
    smd(ends, "2", 17.0, 5.0, 0.6, 0.6, "A")
    wall = part("X1")
    layers = (pcbnew.F_Cu, pcbnew.B_Cu)

    def slab(y_from, y_to, num):
        """Copper of no net across x = 10 from y_from to y_to, both layers (0.6 wide)."""
        if y_to - y_from < 0.05:
            return
        for k, layer in enumerate(layers):
            smd(wall, "%s%d" % (num, k), 10.0, (y_from + y_to) / 2, 0.6, y_to - y_from, "B", layer)

    lo = 0.0 + EDGE + 0.05                       # walls stop this far from the board's own edges
    hi = height - EDGE - 0.05
    if kind == "pads":
        slab(lo, top, "T")
        slab(bottom, hi, "B")
    elif kind == "round pads":
        r = 0.5
        slab(lo, top - r, "T")
        slab(bottom + r, hi, "B")
        for k, layer in enumerate(layers):
            smd(wall, "R%d" % k, 10.0, top - r, 2 * r, 2 * r, "B", layer, round_=True)
            smd(wall, "S%d" % k, 10.0, bottom + r, 2 * r, 2 * r, "B", layer, round_=True)
    elif kind == "track ends":
        tw = 0.3
        for layer in layers:
            for a, c in (((10.0, lo + tw / 2), (10.0, top - tw / 2)), ((10.0, bottom + tw / 2), (10.0, hi - tw / 2))):
                t = pcbnew.PCB_TRACK(b)
                t.SetStart(v(*a))
                t.SetEnd(v(*c))
                t.SetWidth(int(tw * MM))
                t.SetLayer(layer)
                t.SetNet(nets["B"])
                b.Add(t)
        # the tracks' ends are the slot; wide slabs behind them close the rest of the wall on both layers
        slab(lo, top - 1.0, "T")
        slab(bottom + 1.0, hi, "B")
    elif kind == "vias":
        d = 0.8
        # (the slabs stop short of the vias' holes; the 0.35 mm left between is no way through)
        slab(lo, top - d - 0.35, "T")
        slab(bottom + d + 0.35, hi, "B")
        for y in (top - d / 2, bottom + d / 2):
            via = pcbnew.PCB_VIA(b)
            via.SetPosition(v(10.0, y))
            via.SetWidth(pcbnew.F_Cu, int(d * MM))
            via.SetDrill(int(0.4 * MM))
            via.SetNet(nets["B"])
            b.Add(via)
    elif kind == "pad and edge":
        slab(lo, top, "T")
    elif kind == "pad and hole":
        dr = 1.0
        slab(lo, top, "T")
        slab(bottom + dr + 0.4, hi, "B")
        hole = pcbnew.PAD(wall)
        hole.SetNumber("")
        hole.SetAttribute(pcbnew.PAD_ATTRIB_NPTH)
        hole.SetLayerSet(hole.UnplatedHoleMask())
        hole.SetShape(pcbnew.F_Cu, pcbnew.PAD_SHAPE_CIRCLE)
        hole.SetSize(pcbnew.F_Cu, pcbnew.VECTOR2I(int(dr * MM), int(dr * MM)))
        hole.SetDrillSize(pcbnew.VECTOR2I(int(dr * MM), int(dr * MM)))
        hole.SetPosition(v(10.0, bottom + dr / 2))
        wall.Add(hole)
    pcbnew.SaveBoard(path, b)
    base = {"bus_width": 12, "diff_pair_gap": 0.25, "diff_pair_via_gap": 0.25, "diff_pair_width": 0.2, "line_style": 0,
            "microvia_diameter": 0.3, "microvia_drill": 0.1, "pcb_color": "rgba(0, 0, 0, 0.000)", "priority": 2147483647,
            "schematic_color": "rgba(0, 0, 0, 0.000)", "tuning_profile": "", "wire_width": 6,
            "name": "Default", "track_width": W, "clearance": CLR, "via_diameter": 0.6, "via_drill": 0.3}
    json.dump({"board": {"design_settings": {"rules": {"min_clearance": 0.1, "min_track_width": W, "min_copper_edge_clearance": EDGE,
                                                       "min_hole_clearance": HOLE, "min_hole_to_hole": 0.25, "min_via_diameter": 0.5,
                                                       "min_through_hole_diameter": 0.3, "min_via_annular_width": 0.1}}},
               "net_settings": {"classes": [base], "meta": {"version": 5}, "net_colors": None, "netclass_assignments": None, "netclass_patterns": []}},
              open(path.replace(".kicad_pcb", ".kicad_pro"), "w"), indent=1)


def errors(path):
    """KiCad's error-level findings on a board, unconnected items aside."""
    out = path + ".before.json"
    subprocess.run(["kicad-cli", "pcb", "drc", "--severity-error", "--format", "json", "--units", "mm", "-o", out, path], capture_output=True)
    try:
        return sorted({x["type"] for x in json.load(open(out)).get("violations", [])})
    except (OSError, ValueError):
        return ["no DRC result"]


def main():
    work = os.path.join(tempfile.gettempdir(), "plumb-conformance")
    os.makedirs(work, exist_ok=True)
    bad = 0
    table = {}
    for kind in KINDS:
        for delta in DELTAS:
            name = "%s_%+.2f" % (kind.replace(" ", "-"), delta)
            path = os.path.join(work, name + ".kicad_pcb")
            board(path, kind, delta)
            before = errors(path)
            if before:
                bad += 1
                print("FAIL  %s at %+.2f: the test board itself breaks rules before routing: %s" % (kind, delta, before))
            r = subprocess.run([PLUMB, "route", os.path.basename(path), "--tries", "1"], cwd=work, capture_output=True, text=True)
            try:
                rep = json.load(open(path.replace(".kicad_pcb", ".route.json")))
            except (OSError, ValueError):
                rep = {}
            drc = rep.get("drc") or {}
            violations = [x["type"] for x in drc.get("violations", [])]
            routed = (drc.get("counts") or {}).get("unconnected", 1) == 0 and rep.get("verdict") in ("complete", "not complete")
            table[(kind, delta)] = (routed, violations, rep.get("verdict"), (r.stdout.strip().splitlines() or [""])[-1])
    print("%-14s" % "least delta routed, and each slot: + routed clean, - left open, ! a rule broken, ? no verdict")
    for kind in KINDS:
        row, least = "", None
        for delta in DELTAS:
            routed, violations, verdict, last = table[(kind, delta)]
            mark = "?" if verdict in (None, "error", "refused") else "!" if violations else "+" if routed else "-"
            row += " %+.2f %s " % (delta, mark)
            if routed and not violations and least is None:
                least = delta
            if violations:
                bad += 1
                print("FAIL  %s at %+.2f: the router's copper breaks a rule: %s" % (kind, delta, sorted(set(violations))))
            if verdict in (None, "error", "refused"):
                bad += 1
                print("FAIL  %s at %+.2f: no verdict: %s" % (kind, delta, last[:140]))
            if delta < 0 and routed and not violations:
                bad += 1
                print("FAIL  %s at %+.2f: connected through a slot with no legal way (the board is not what it claims)" % (kind, delta))
            if delta >= BAND - 1e-9 and not routed:
                bad += 1
                print("FAIL  %s at %+.2f: %.2f mm to spare and not routed" % (kind, delta, delta))
        print("%-14s %s  least: %s" % (kind, row, "none" if least is None else "%+.2f" % least))
    print("%d failed" % bad if bad else "all passed")
    sys.exit(1 if bad else 0)


main()
