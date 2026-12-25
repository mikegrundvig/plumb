#!/usr/bin/env python3
"""Dump a KiCad board to the router's JSON: outline, pads, existing copper,
keep-outs, net classes. mm floats. Usage: kicad_export.py board.kicad_pcb out.json"""
import json
import os
import sys

import pcbnew

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from kicad_rule_tables import Tables  # noqa: E402
from kicad_versions import board_outline, no_zone_fills  # noqa: E402
from kicad_rules import Rules  # noqa: E402

MM = 1e6
CONNECTION = {pcbnew.ZONE_CONNECTION_NONE: "none", pcbnew.ZONE_CONNECTION_THERMAL: "thermal",
              pcbnew.ZONE_CONNECTION_FULL: "full", pcbnew.ZONE_CONNECTION_THT_THERMAL: "tht_thermal"}


def arc_points(start, mid, end, off=0.005):
    """Points (mm) along the arc through three KiCad points, close enough
    together that the chords stay within `off` mm of it."""
    import math
    (x1, y1), (x2, y2), (x3, y3) = [(p.x / MM, p.y / MM) for p in (start, mid, end)]
    d = 2 * (x1 * (y2 - y3) + x2 * (y3 - y1) + x3 * (y1 - y2))
    if abs(d) < 1e-12:                       # three points in a line
        return [[x1, y1], [x3, y3]]
    cx = ((x1 ** 2 + y1 ** 2) * (y2 - y3) + (x2 ** 2 + y2 ** 2) * (y3 - y1) + (x3 ** 2 + y3 ** 2) * (y1 - y2)) / d
    cy = ((x1 ** 2 + y1 ** 2) * (x3 - x2) + (x2 ** 2 + y2 ** 2) * (x1 - x3) + (x3 ** 2 + y3 ** 2) * (x2 - x1)) / d
    r = math.hypot(x1 - cx, y1 - cy)
    a1, a2, a3 = (math.atan2(y - cy, x - cx) for x, y in ((x1, y1), (x2, y2), (x3, y3)))
    sweep = (a3 - a1) % (2 * math.pi)
    if not (a2 - a1) % (2 * math.pi) <= sweep:      # the middle point is the other way round
        sweep -= 2 * math.pi
    n = max(2, math.ceil(abs(sweep) / (2 * math.acos(max(-1.0, 1 - off / r)))))
    return [[cx + r * math.cos(a1 + sweep * k / n), cy + r * math.sin(a1 + sweep * k / n)] for k in range(n + 1)]


def layer_distance(board, path, cu):
    """The height of the stack between each two copper layers, in mm, as
    KiCad's BOARD_STACKUP::GetLayerDistance counts it: every copper and
    dielectric layer from the first to the second in full, except that an
    inner copper layer at either end counts half. From the board's stackup
    if it has one, else KiCad's default: 0.035 mm copper, and the board
    thickness less copper and 0.01 mm per solder mask shared out over the
    dielectrics (whole nanometres, rounded down)."""
    import re
    bds = board.GetDesignSettings()
    n = len(cu)
    copper, between = [35000] * n, []
    if bds.m_HasStackup:
        text = open(path, encoding="utf-8").read()
        block = text[text.index("(stackup"):]
        entries = re.findall(r'\(layer "([^"]+)"((?:(?!\(layer ").)*)', block[:block.index("(copper_finish") if "(copper_finish" in block else len(block)], flags=re.S)
        copper, between, seen = [], [], False
        for name, body in entries:
            thick = sum(int(round(float(t) * MM)) for t in re.findall(r"\(thickness ([0-9.]+)", body))
            if name.endswith(".Cu"):
                copper.append(thick)
                between.append(0)
                seen = True
            elif seen and "dielectric" in name:
                between[-1] += thick
        between = between[:n - 1]
    else:
        masks = sum(1 for m in (pcbnew.F_Mask, pcbnew.B_Mask) if board.IsLayerEnabled(m))
        between = [(bds.GetBoardThickness() - n * 35000 - masks * 10000) // max(1, n - 1)] * (n - 1)
    out = [[0.0] * n for _ in range(n)]
    for a in range(n):
        for b in range(a + 1, n):
            total = sum(copper[a:b + 1]) + sum(between[a:b])
            for end in (a, b):
                if 0 < end < n - 1:
                    total -= copper[end] - copper[end] // 2
            out[a][b] = out[b][a] = total / MM
    return out


def chain(c):
    return [[c.CPoint(i).x / MM, c.CPoint(i).y / MM] for i in range(c.PointCount())]


# Everything in a canonical order: the same design gives the same export
# whatever order its file holds things in (KiCad writes footprints in the
# order of their random ids, so a generator run twice gave two orders, and
# the router two different results: boards.sh's carrier, 2026-11-29).
def footprints(board):
    return sorted(board.GetFootprints(), key=lambda f: (f.GetReference(), f.GetPosition().x, f.GetPosition().y, f.GetLayer()))


def pads_of(fp):
    return sorted(fp.Pads(), key=lambda p: (p.GetNumber(), p.GetPosition().x, p.GetPosition().y))


def tracks_of(board):
    return sorted(board.GetTracks(), key=lambda t: (t.GetClass(), t.GetNetname(), t.GetLayer(), t.GetStart().x, t.GetStart().y, t.GetEnd().x, t.GetEnd().y))


def sorted_zones(board):
    def key(z):
        bb = z.GetBoundingBox()
        return (z.GetIsRuleArea(), z.GetNetname(), z.GetFirstLayer(), bb.GetX(), bb.GetY(), bb.GetWidth(), bb.GetHeight(), z.GetAssignedPriority())
    return sorted(board.Zones(), key=key)


def mask_bridges_ignored(board_path):
    """Whether the board's own project turns KiCad's solder-mask bridge check off
    (rule_severities.solder_mask_bridge: ignore). Tracks keep out of openings
    drawn in the mask because copper of two nets under one is that error; with
    the check off there is no rule to keep, and a designer who bares a track
    on purpose (an RF board) has it routed where it was."""
    try:
        with open(os.path.splitext(board_path)[0] + ".kicad_pro") as f:
            return json.load(f)["board"]["design_settings"]["rule_severities"].get("solder_mask_bridge") == "ignore"
    except (OSError, ValueError, KeyError, TypeError):
        return False

def main():
    board = pcbnew.LoadBoard(sys.argv[1])
    bds = board.GetDesignSettings()
    n_cu = board.GetCopperLayerCount()
    inner = [getattr(pcbnew, "In%d_Cu" % k) for k in range(1, n_cu - 1)]
    cu = [pcbnew.F_Cu] + inner + [pcbnew.B_Cu]

    outline = pcbnew.SHAPE_POLY_SET()
    if not board_outline(board, outline, True):
        raise SystemExit("no closed board outline")
    rings = []
    for i in range(outline.OutlineCount()):
        rings.append(chain(outline.Outline(i)))
        for j in range(outline.HoleCount(i)):
            rings.append(chain(outline.Hole(i, j)))

    ns = bds.m_NetSettings
    names = sorted({p.GetNetname() for fp in footprints(board) for p in pads_of(fp)
                    if p.GetNetname()})
    pour = {z.GetNetname() for z in sorted_zones(board) if not z.GetIsRuleArea()}
    classes, nets, index = {}, [], {}
    for n in names:
        nc = ns.GetEffectiveNetClass(n)
        classes[nc.GetName()] = {"track": nc.GetTrackWidth() / MM, "clearance": nc.GetClearance() / MM,
                                 "via_d": nc.GetViaDiameter() / MM, "via_drill": nc.GetViaDrill() / MM}
        index[n] = len(nets)
        nets.append({"name": n, "class": nc.GetName(), "pour": n in pour})
        if nc.HasDiffPairGap() and nc.HasDiffPairWidth():
            classes[nc.GetName()]["pair_gap"] = nc.GetDiffPairGap() / MM
            classes[nc.GetName()]["pair_width"] = nc.GetDiffPairWidth() / MM

    # The design rules, worked out here because only the export sees both the
    # board and its rule file (kicad_rule_tables.py says how).
    dru = os.path.splitext(sys.argv[1])[0] + ".kicad_dru"
    rules = Rules(open(dru, encoding="utf-8").read() if os.path.exists(dru) else "")
    tables = Tables(board, rules, nets, classes, cu)
    tables.sizes()
    skew_groups = tables.lengths()
    groups = tables.group_names
    class_rules = {label: {"track": tables.for_routed("Track", g), "via": tables.for_routed("Via", g)}
                   for g, label in enumerate(groups)}
    edge = {"track": tables.edge("Track"), "via": tables.edge("Via")}
    disallow = {"track": tables.disallowed("Track", {"track"}),
                "via": tables.disallowed("Via", {"via", "through_via"}),
                "zone": tables.disallowed("Zone", {"zone"})}
    regions = tables.region_list
    copper_graphics, other_graphics = tables.graphics()
    zones_of = {}
    for z in sorted_zones(board):
        if not z.GetIsRuleArea():
            zones_of.setdefault(z.GetNetname(), []).append(z)

    # copper of no net is in the Default class: a pad on no net keeps that
    # class's clearance from every track, as KiCad's DRC counts it (a 0.15 mm
    # Power track 0.17 mm from an unused RP2040 pin failed at Default 0.19,
    # 2026-12-01)
    no_net = ns.GetEffectiveNetClass("").GetClearance() / MM

    def own_clearance(name, local=None):
        own = classes[nets[index[name]]["class"]]["clearance"] if name in index else no_net
        return max(own, local / MM) if isinstance(local, int) and local > 0 else own

    # differential pairs, by KiCad's naming: X+ / X- or X_P / X_N
    pairs = []
    for n, i in index.items():
        for a, b in (("+", "-"), ("_P", "_N"), ("_p", "_n")):
            if n.endswith(a) and n[:-len(a)] + b in index:
                pairs.append([i, index[n[:-len(a)] + b]])

    pads = []
    for fp in footprints(board):
        for pad in pads_of(fp):
            polys = {}
            # an unplated hole with a pad shape no larger than its drill is only a
            # hole: no copper for a clearance rule. One with copper round the hole
            # has that copper kept clear of like any pad's (KiCad's own answer to
            # which: FlashLayer. A 1.25 mm pad on a 1.2 mm unplated drill was taken
            # for a bare hole and a track written 0.002 mm from it, 2026-12-03)
            plated = pad.GetAttribute() != pcbnew.PAD_ATTRIB_NPTH
            for li, layer in enumerate(cu):
                if not pad.IsOnLayer(layer) or (not plated and not pad.FlashLayer(layer)):
                    continue
                ps = pad.GetEffectivePolygon(layer, pcbnew.ERROR_OUTSIDE)
                if ps.OutlineCount():
                    polys[str(li)] = chain(ps.Outline(0))
            d = pad.GetDrillSize()
            pos = pad.GetPosition()
            # the hole as KiCad itself has it: a line with a width. Round: the line is a point.
            # A slot: its two ends, and the hole is its width all the way between them (taken
            # for a round hole as wide as it is long, an isolation slot swallowed its own chip's
            # pads, 2026-12-03)
            drill = slot = None
            if d.x > 0:
                hole = pad.GetEffectiveHoleShape()
                a, b = hole.GetSeg().A, hole.GetSeg().B
                drill = [pos.x / MM, pos.y / MM, hole.GetWidth() / MM]
                if (a.x, a.y) != (b.x, b.y):
                    slot = [[a.x / MM, a.y / MM], [b.x / MM, b.y / MM]]
            if not polys and drill is None:
                continue
            # how the pad meets a pour of its own net: None = the zone decides
            conn = CONNECTION.get(pad.GetLocalZoneConnection())
            name = pad.GetNetname()
            to_pour = tables.pad_to_pour(pad, zones_of.get(name, []))     # what a rule says, over the pad's own setting
            conn = to_pour.pop("zone_connection", conn)
            # (a pad's own clearance counts when it is above zero: one set below zero, as
            # old boards have, is no setting to KiCad, and the net classes' stands. A pad with
            # none of its own takes the one set on its footprint, which KiCad puts above every
            # rule just as it does the pad's: PAD::GetClearanceOverrides. PCBWorld's 0601 has a
            # part set to 0.127 on a board of 0.1, and a track came 0.123 from its pad, 2026-12-05)
            local = pad.GetLocalClearance()
            if local is None and pad.GetParentFootprint() is not None:
                local = pad.GetParentFootprint().GetLocalClearance()
            pad_rules = tables.for_item(pad, own_clearance(name), max(0, local or 0) / MM)
            if slot is not None and not plated:
                # an unplated slot is milled, and KiCad takes it for a board edge as well as a
                # hole (drc_test_provider_edge_clearance.cpp): copper keeps the edge clearance
                # from it too, wherever that is the larger
                for kind, of in (("track", "track"), ("via", "via"), ("zone", "track")):
                    pad_rules["hole"][kind] = [max(a, b) for a, b in zip(pad_rules["hole"][kind], edge[of])]
            pads.append({"ref": fp.GetReference(), "num": pad.GetNumber(), **to_pour,
                         "net": index.get(pad.GetNetname()), "polys": polys, "drill": drill, "slot": slot, "plated": plated,
                         "at": [pos.x / MM, pos.y / MM], "zone_connection": conn,
                         "spoke_angle": pad.GetOrientationDegrees() + pad.GetThermalSpokeAngleDegrees(),
                         "pad_to_die": pad.GetPadToDieLength() / MM,
                         "pin_type": pad.GetPinType() or None,
                         "side": cu.index(fp.GetLayer()) if fp.GetLayer() in cu else 0,
                         "rules": pad_rules})

    tracks, vias = [], []
    for t in tracks_of(board):
        net = index.get(t.GetNetname())
        if t.GetClass() == "PCB_VIA":
            p = t.GetPosition()
            vias.append({"net": net, "p": [p.x / MM, p.y / MM], "d": t.GetWidth(pcbnew.F_Cu) / MM,
                         "drill": t.GetDrillValue() / MM,
                         "layers": [cu.index(t.TopLayer()), cu.index(t.BottomLayer())],
                         "rules": tables.for_item(t, own_clearance(t.GetNetname()))})
        elif t.GetClass() == "PCB_ARC":
            # the router works in straight tracks: an arc already on the board
            # becomes a run of short ones, never more than 0.005 mm off it
            pts = arc_points(t.GetStart(), t.GetMid(), t.GetEnd())
            arc_rules = tables.for_item(t, own_clearance(t.GetNetname()))
            for a, b in zip(pts, pts[1:]):
                tracks.append({"net": net, "layer": cu.index(t.GetLayer()), "a": a, "b": b, "w": t.GetWidth() / MM,
                               "rules": arc_rules})
        elif t.GetClass() == "PCB_TRACK":
            a, b = t.GetStart(), t.GetEnd()
            tracks.append({"net": net, "layer": cu.index(t.GetLayer()), "a": [a.x / MM, a.y / MM],
                           "b": [b.x / MM, b.y / MM], "w": t.GetWidth() / MM,
                           "rules": tables.for_item(t, own_clearance(t.GetNetname()))})

    keepouts = []
    # the board's rule areas, and those a footprint carries (a module's
    # antenna keep-out), each with its owner so a placement moves it along
    owned = [(z, None) for z in sorted_zones(board)]
    for fp in footprints(board):
        owned += [(z, fp.GetReference()) for z in fp.Zones()]
    for z, owner in owned:
        if not z.GetIsRuleArea():
            continue
        layers = [li for li, layer in enumerate(cu) if z.IsOnLayer(layer)]
        o = z.Outline()
        for i in range(o.OutlineCount()):
            keepouts.append({"layers": layers, "poly": chain(o.Outline(i)),
                             "no_tracks": bool(z.GetDoNotAllowTracks()),
                             "no_vias": bool(z.GetDoNotAllowVias()),
                             "no_fills": no_zone_fills(z),
                             "owner": owner})

    # the footprints themselves, for a placement: where, which way, which
    # side, locked or not, and the courtyard other parts must stay out of
    parts = []
    for fp in footprints(board):
        side = 0 if fp.GetLayer() == pcbnew.F_Cu else len(cu) - 1
        cy = fp.GetCourtyard(pcbnew.F_CrtYd if side == 0 else pcbnew.B_CrtYd)
        court = [chain(cy.Outline(i)) for i in range(cy.OutlineCount())]
        # what it draws on the other side's courtyard layer (a hot-swap socket on the back, the
        # switch it holds on the front): parts on that side must stay out of it too
        oy = fp.GetCourtyard(pcbnew.B_CrtYd if side == 0 else pcbnew.F_CrtYd)
        court_other = [chain(oy.Outline(i)) for i in range(oy.OutlineCount())]
        pos = fp.GetPosition()
        # the part's body as its fabrication layer draws it (the box round the shapes there): where
        # a connector's mouth is, which a part facing out of the board stands flush with the edge by
        fab, body = (pcbnew.F_Fab if side == 0 else pcbnew.B_Fab), None
        for g in fp.GraphicalItems():
            if g.GetLayer() == fab and isinstance(g, pcbnew.PCB_SHAPE):
                # (the shape itself, not the pen it is drawn with: half the line's width comes off)
                b, pen = g.GetBoundingBox(), max(0, g.GetWidth()) / 2
                bb = [(b.GetLeft() + pen) / MM, (b.GetTop() + pen) / MM, (b.GetRight() - pen) / MM, (b.GetBottom() - pen) / MM]
                body = bb if body is None else [min(body[0], bb[0]), min(body[1], bb[1]), max(body[2], bb[2]), max(body[3], bb[3])]
        # (a body is a drawing the size of the part: a dot or a pin 1 mark alone on the fabrication
        # layer is none, and a part made flush by one would stand far off its edge)
        spots = [pad.GetPosition() for pad in fp.Pads()]
        if body is not None and spots:
            reach = max(max(p.x for p in spots) - min(p.x for p in spots), max(p.y for p in spots) - min(p.y for p in spots)) / MM
            if max(body[2] - body[0], body[3] - body[1]) < 0.5 * reach:
                body = None
        parts.append({"ref": fp.GetReference(), "at": [pos.x / MM, pos.y / MM], "rot": fp.GetOrientationDegrees(),
                      "side": side, "locked": bool(fp.IsLocked()), "courtyard": court, "courtyard_other": court_other, "body": body})
    # pours: the router keeps each pour net in one piece. A zone may be on
    # several copper layers (GetLayer() is then UNDEFINED_LAYER) and its
    # outline may be several polygons with cut-outs: one entry per copper
    # layer, with every ring of the outline (inside = an odd number of them)
    zones = []
    for z in sorted_zones(board):
        if z.GetIsRuleArea() or z.GetNetname() not in index:
            continue
        clr = z.GetLocalClearance()
        o = z.Outline()
        zone_rings = []          # not `rings`: that is the board outline
        for i in range(o.OutlineCount()):
            zone_rings.append(chain(o.Outline(i)))
            zone_rings.extend(chain(o.Hole(i, j)) for j in range(o.HoleCount(i)))
        for li, layer in enumerate(cu):
            if not z.IsOnLayer(layer):
                continue
            zones.append({"net": index[z.GetNetname()], "layer": li,
                          "clearance": (clr or 0) / MM, "min_thickness": z.GetMinThickness() / MM,
                          "pad_connection": CONNECTION.get(z.GetPadConnection()) or "full",
                          "thermal_gap": z.GetThermalReliefGap() / MM,
                          "spoke_width": z.GetThermalReliefSpokeWidth() / MM,
                          "outline": zone_rings[0] if zone_rings else [], "rings": zone_rings})

    problems = tables.problems
    if problems and "--allow-unread-rules" not in sys.argv:
        # a rule nobody can follow stops the job here, not at the DRC
        for r in problems:
            print("RULE NOT FOLLOWED: " + r, file=sys.stderr)
        sys.exit("kicad_export: %d thing%s in %s that the router cannot follow. Nothing was exported. "
                 "(--allow-unread-rules routes anyway, without them.)"
                 % (len(problems), "" if len(problems) == 1 else "s", os.path.basename(dru)))
    for r in problems:
        print("RULE NOT FOLLOWED (--allow-unread-rules): " + r)
    for r in tables.notes:
        print("note: " + r)

    # from here a net's "class" is the group the rules sort it into
    for i, net in enumerate(nets):
        net["net_class"] = net["class"]
        net["class"] = groups[tables.group_of[i]]
    out = {"layers": n_cu, "outline": rings,
           "edge_clearance": bds.m_CopperEdgeClearance / MM,
           "hole_clearance": bds.m_HoleClearance / MM, "hole_to_hole": bds.m_HoleToHoleMin / MM,
           "min_hole": bds.m_MinThroughDrill / MM,
           "min_track": bds.m_TrackMinWidth / MM, "min_spokes": bds.m_MinResolvedSpokes,
           "classes": tables.groups, "nets": nets, "pads": pads, "tracks": tracks, "vias": vias,
           "keepouts": keepouts, "zones": zones,
           "class_order": groups, "class_rules": class_rules, "edge": edge,
           "rule_layers": n_cu, "rule_places": tables.places, "regions": regions, "disallow": disallow,
           "places": [list(d) for d in tables.place_digits], "region_reach": tables.reach,
           "sizes": tables.sized,
           "skew_groups": skew_groups, "graphics": copper_graphics, "via_graphics": other_graphics,
           "mask_openings": [] if mask_bridges_ignored(sys.argv[1]) else sorted(tables.mask_openings, key=lambda m: json.dumps(m, sort_keys=True)), "footprints": parts,
           "ignored_rules": problems, "pairs": pairs,
           "layer_distance": layer_distance(board, sys.argv[1], cu) if bds.m_UseHeightForLengthCalcs else []}
    with open(sys.argv[2], "w") as f:
        json.dump(out, f)
    print("exported: %d nets in %d rule groups, %d pads, %d tracks, %d vias, %d keep-outs, %d layers, %d custom rules, %d area tests" % (
        len(nets), len(groups), len(pads), len(tracks), len(vias), len(keepouts), n_cu, len(rules.rules), len(tables.tests)))


if __name__ == "__main__":
    main()
