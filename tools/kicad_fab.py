#!/usr/bin/env python3
"""A board maker's published limits, or the board's own, as a floor on a
KiCad board's rules:

    kicad_fab.py board.kicad_pcb maker|- fab_presets.json [unplaced] [--limits own.json]

`--limits`: the board's own minimums (the intent file's [limits], KiCad's
names for them), with a maker (the larger of the two) or with none ("-").
The project file beside the board (board.kicad_pro) has its board-setup
minimums and its net classes raised to the maker's limits for the board's
copper layer count, never lowered, so the router and KiCad's DRC both work
to them. Then what the maker's limits ask of the copper and ink routing does
not draw, fixed where that is safe: a through-hole pad whose ring is under
the maker's is widened just enough (each way: a slot's ends count too),
kept only if it stays clear of every other net's copper by the clearance
KiCad's rules give the pair; silkscreen text under the maker's height grows
in proportion, and thin text is thickened. This board's copy of the
footprint changes, not the library. What cannot be fixed safely (a hole's
size or place decides whether a part fits; a pad with no room) is listed
for the review. Prints one JSON object: the maker, its source, every change made,
and the footprint findings. Exit 1, nothing changed, when the maker
publishes no limits for this many layers.
"""
import json
import math
import os
import sys

import pcbnew

MM = 1e6


def ring_for(limits, drill):
    """The ring a maker asks round this hole: a round hole's pth_annular; a
    slot's slot_annular, or none where the maker publishes none."""
    if drill.x != drill.y:
        return limits.get("slot_annular")
    return limits.get("pth_annular")


def texts(board):
    """Visible text on the silkscreen: the board's and every footprint's."""
    silk = (pcbnew.F_SilkS, pcbnew.B_SilkS)
    out = [d for d in board.GetDrawings() if d.GetClass() == "PCB_TEXT" and d.GetLayer() in silk]
    for fp in board.GetFootprints():
        out += [g for g in fp.GraphicalItems() if g.GetClass() == "PCB_TEXT" and g.GetLayer() in silk]
        out += [f for f in fp.GetFields() if f.IsVisible() and f.GetLayer() in silk]
    return out


def poly(item, layer, grow, err):
    s = pcbnew.SHAPE_POLY_SET()
    item.TransformShapeToPolygon(s, layer, int(grow), err, pcbnew.ERROR_OUTSIDE)
    return s


def touches(a, b):
    a = pcbnew.SHAPE_POLY_SET(a)
    a.BooleanIntersection(b)
    return a.OutlineCount() > 0


def clashes(board, pad, pads, err, unplaced=False):
    """What this pad, widened, would now come too near: another net's copper
    by the clearance KiCad's rules give the two; any other hole by the hole
    clearance; another net's solder-mask opening (a mask bridge). Its name,
    or None. On a board whose parts are not yet placed, only its own
    footprint's pads are looked at: where the others stand means nothing yet."""
    ds = board.GetDesignSettings()
    if unplaced:
        pads = [(fp, other) for fp, other in pads if fp is pad.GetParentFootprint() or fp.GetReference() == pad.GetParentFootprint().GetReference()]
    same = lambda item: pad.GetNetCode() and item.GetNetCode() == pad.GetNetCode()
    for layer in (l for l in board.GetEnabledLayers().CuStack() if pad.IsOnLayer(l)):
        for fp, other in pads:
            if other is pad:
                continue
            name = "%s.%s" % (fp.GetReference(), other.GetNumber())
            if other.IsOnLayer(layer) and not same(other):
                gap = max(pad.GetOwnClearance(layer), other.GetOwnClearance(layer))
                if touches(poly(pad, layer, gap, err), poly(other, layer, 0, err)):
                    return name
            if other.GetDrillSize().x > 0:
                hole = pcbnew.SHAPE_POLY_SET()
                other.TransformHoleToPolygon(hole, 0, err, pcbnew.ERROR_OUTSIDE)
                if touches(poly(pad, layer, ds.m_HoleClearance, err), hole):
                    return name + " (its hole)"
        # mask openings of two nets must not run together
        for mask, cu in ((pcbnew.F_Mask, pcbnew.F_Cu), (pcbnew.B_Mask, pcbnew.B_Cu)):
            if not pad.IsOnLayer(mask):
                continue
            mine = poly(pad, cu, pad.GetSolderMaskExpansion(mask) + ds.m_SolderMaskMinWidth, err)
            for fp, other in pads:
                if other is pad or same(other) or not other.IsOnLayer(mask):
                    continue
                if touches(mine, poly(other, cu, other.GetSolderMaskExpansion(mask), err)):
                    return "%s.%s (solder mask)" % (fp.GetReference(), other.GetNumber())
        for t in board.GetTracks():
            if not t.IsOnLayer(layer) or (pad.GetNetCode() and t.GetNetCode() == pad.GetNetCode()):
                continue
            gap = max(pad.GetOwnClearance(layer), t.GetOwnClearance(layer))
            a = poly(pad, layer, gap, err)
            a.BooleanIntersection(poly(t, layer, 0, err))
            if a.OutlineCount():
                return "a %s track" % t.GetNetname()
    return None


def main():
    path, maker, presets_path = sys.argv[1], sys.argv[2], sys.argv[3]
    # a board just built from a circuit, its parts in a pile beside it: what lies between
    # one footprint and another is not measured (`place` measures again once they are placed)
    unplaced = "unplaced" in sys.argv[4:]
    own = {}
    if "--limits" in sys.argv[4:]:
        with open(sys.argv[sys.argv.index("--limits") + 1]) as f:
            own = json.load(f)
    with open(presets_path) as f:
        presets = json.load(f)
    board = pcbnew.LoadBoard(path)
    layers = board.GetCopperLayerCount()
    if maker == "-":
        # no maker: the board's own minimums alone
        p = {"name": "the intent file", "source": "the intent file's [limits]", "read": None}
        maker, limits = None, {}
    else:
        if maker not in presets or maker.startswith("_"):
            known = ", ".join(k for k in presets if not k.startswith("_"))
            print(json.dumps({"error": "no preset for %r (known: %s)" % (maker, known)}))
            sys.exit(1)
        p = dict(presets[maker])
        limits = p["layers"].get(str(layers))
        if limits is None:
            print(json.dumps({"error": "%s publishes no limits for %d copper layers (has: %s)" % (p["name"], layers, ", ".join(p["layers"]))}))
            sys.exit(1)
        limits = dict(limits)
        if own:
            p["name"] += " and the intent file"
            p["source"] += "; the intent file's [limits]"
    for key, least in own.items():
        limits[key] = max(limits.get(key, 0.0), least)
    pro_path = os.path.splitext(path)[0] + ".kicad_pro"
    try:
        with open(pro_path) as f:
            pro = json.load(f)
    except (OSError, ValueError) as e:
        print(json.dumps({"error": "cannot read the project file %s: %s" % (pro_path, e)}))
        sys.exit(1)

    changes = []
    rules = pro.setdefault("board", {}).setdefault("design_settings", {}).setdefault("rules", {})
    for key, floor in limits.items():
        if not key.startswith("min_"):
            continue
        was = rules.get(key, 0.0) or 0.0
        if was < floor - 1e-9:
            rules[key] = floor
            changes.append({"where": "board setup", "what": key, "was": was, "now": floor})

    def raise_to(c, key, floor):
        if floor is None:
            return
        was = c.get(key)
        if isinstance(was, (int, float)) and was < floor - 1e-9:
            c[key] = round(floor, 4)
            changes.append({"where": "net class %s" % c.get("name", "?"), "what": key, "was": was, "now": c[key]})

    for c in pro.get("net_settings", {}).get("classes", []):
        raise_to(c, "track_width", limits.get("min_track_width"))
        raise_to(c, "clearance", limits.get("min_clearance"))
        raise_to(c, "via_drill", limits.get("min_through_hole_diameter"))
        drill = c.get("via_drill") or 0.0
        need = max(limits.get("min_via_diameter", 0.0), drill + 2 * limits.get("min_via_annular_width", 0.0))
        raise_to(c, "via_diameter", need)
        raise_to(c, "diff_pair_width", limits.get("min_track_width"))
        raise_to(c, "diff_pair_gap", limits.get("min_clearance"))

    # the fixes: pad rings widened where there is room, text grown
    fixed = []
    err = board.GetDesignSettings().m_MaxError
    if limits.get("pth_annular") or limits.get("slot_annular"):
        pads = [(fp, pad) for fp in board.GetFootprints() for pad in fp.Pads()]
        for fp, pad in pads:
            d = pad.GetDrillSize()
            if d.x <= 0 or pad.GetAttribute() != pcbnew.PAD_ATTRIB_PTH:
                continue
            ring_min = ring_for(limits, d)
            if not ring_min:
                continue
            got = pad.GetSize(pcbnew.F_Cu)
            size = pcbnew.VECTOR2I(got.x, got.y)   # a copy: GetSize gives the pad's own
            need = pcbnew.VECTOR2I(max(size.x, d.x + int(round(2 * ring_min * MM)) + 1000), max(size.y, d.y + int(round(2 * ring_min * MM)) + 1000))
            if need.x == size.x and need.y == size.y:
                continue
            name = "%s.%s" % (fp.GetReference(), pad.GetNumber())
            pad.SetSize(pcbnew.F_Cu, need)
            clash = clashes(board, pad, pads, err, unplaced)
            if clash:
                pad.SetSize(pcbnew.F_Cu, size)
                fixed.append({"pad": name, "what": "ring not widened", "why": "no room: it would come within %s's clearance" % clash})
            else:
                fixed.append({"pad": name, "what": "pad widened for the ring", "was": [round(size.x / MM, 3), round(size.y / MM, 3)], "now": [round(need.x / MM, 3), round(need.y / MM, 3)]})
    th, tt = limits.get("min_text_height"), limits.get("min_text_thickness")
    grown = 0
    for t in texts(board):
        changed = False
        if th and t.GetTextHeight() < th * MM - 1:
            k = th * MM / t.GetTextHeight()
            t.SetTextSize(pcbnew.VECTOR2I(int(round(t.GetTextWidth() * k)), int(round(th * MM))))
            changed = True
        if tt and t.GetTextThickness() < tt * MM - 1:
            t.SetTextThickness(int(round(tt * MM)))
            changed = True
        grown += changed
    if grown:
        fixed.append({"what": "silkscreen text grown to the maker's size", "count": grown})
    if fixed:
        pcbnew.SaveBoard(path, board)

    # what is left: pad rings, hole sizes, pad holes too close
    findings = []
    holes = []
    for fp in board.GetFootprints():
        for pad in fp.Pads():
            d = pad.GetDrillSize()
            if d.x <= 0:
                continue
            drill = min(d.x, d.y) / MM
            name = "%s.%s" % (fp.GetReference(), pad.GetNumber())
            pos = pad.GetPosition()
            plated = pad.GetAttribute() == pcbnew.PAD_ATTRIB_PTH
            holes.append((name, pos.x / MM, pos.y / MM, drill / 2, plated, fp.GetReference()))
            if not plated:
                if "npth_min" in limits and drill < limits["npth_min"] - 1e-9:
                    findings.append({"pad": name, "what": "non-plated hole", "mm": round(drill, 3), "needs": limits["npth_min"]})
                continue
            slot = d.x != d.y
            if slot and "plated_slot_min" in limits and drill < limits["plated_slot_min"] - 1e-9:
                findings.append({"pad": name, "what": "plated slot width", "mm": round(drill, 3), "needs": limits["plated_slot_min"]})
            if not slot and "pth_min" in limits and drill < limits["pth_min"] - 1e-9:
                findings.append({"pad": name, "what": "plated hole", "mm": round(drill, 3), "needs": limits["pth_min"]})
            size = pad.GetSize(pcbnew.F_Cu)
            # each way: a slot's ends are ring too, where the maker asks a slot ring
            ring = min(size.x - d.x, size.y - d.y) / MM / 2
            need = ring_for(limits, d)
            if need and ring < need - 1e-9:
                findings.append({"pad": name, "what": "plated slot ring" if slot else "through-hole pad ring", "mm": round(ring, 3), "needs": need})
    gap = limits.get("pth_hole_to_hole")
    if gap:
        for i in range(len(holes)):
            a = holes[i]
            for b in holes[i + 1:]:
                if not (a[4] and b[4]) or (unplaced and a[5] != b[5]):
                    continue
                d = math.hypot(a[1] - b[1], a[2] - b[2]) - a[3] - b[3]
                if d < gap - 1e-9:
                    findings.append({"pad": "%s / %s" % (a[0], b[0]), "what": "pad holes apart", "mm": round(d, 3), "needs": gap})

    with open(pro_path, "w") as f:
        json.dump(pro, f, indent=2)
    print(json.dumps({"maker": maker, "name": p["name"], "source": p["source"], "read": p["read"], "notes": p.get("notes", ""),
                      "layers": layers, "limits": limits, "changes": changes, "fixed": fixed, "findings": findings}))


main()
