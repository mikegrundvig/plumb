#!/usr/bin/env python3
"""Write a placement into a KiCad board, in place:

    kicad_place.py board.kicad_pcb placement.json

placement.json: {"parts": {"U1": [x, y, rotation], ...}, "outline": [x0, y0, x1, y1] or null
(an outline that is not a plain rectangle, kept as drawn), "old_outline": [x0, y0, x1, y1],
"cut": [x, y], "shift": [dx, dy]} (mm, KiCad's coordinates and sense of rotation).
Footprints are moved and turned (what they own moves with them); tracks and
vias are taken off (they were drawn for the old places); the outline on
Edge.Cuts becomes the rectangle. An outline kept as drawn is resized as
plumb's placement resizes it: what lies at or beyond the body's right
(bottom) edge `cut`, or within 1 mm of it, moves by `shift` (a breakaway
tab moves whole), and so do board drawings there. Zones and rule areas: one
drawn beside an edge, narrower than half the board, moves whole with it (an
antenna keep-out); one spanning the board stretches, its points at the edge
moving (a pour). A rule area listed in `keepouts_with_parts` ({"box": [x0, y0,
x1, y1], "part": "U1"}, its box on the input) moves and turns with that part
instead. A breakaway tab may also have slid along its edge (`slide`: [dx, dy]
for a tab below the body, beyond its right): its points beyond the edge, and
where it meets the body, move by that too. The zones are filled again by the
router's import.
"""
import math
import json
import sys

import pcbnew

MM = 1e6
ANCHOR = 1.0


def v(x, y):
    return pcbnew.VECTOR2I(int(round(x * MM)), int(round(y * MM)))


def follow(x, y, cut, shift):
    return (x + (shift[0] if x >= cut[0] - ANCHOR else 0.0), y + (shift[1] if y >= cut[1] - ANCHOR else 0.0))


def beyond(x, y, cut):
    return (y > cut[1] + 1e-6, x > cut[0] + 1e-6)


def ring_flags(pts, cut):
    """Per point, per axis: on a tab (beyond the edge, or on it beside a point beyond)."""
    n = len(pts)
    b = [beyond(x, y, cut) for x, y in pts]
    out = []
    for i, (x, y) in enumerate(pts):
        on = (abs(y - cut[1]) <= 1e-6, abs(x - cut[0]) <= 1e-6)
        a, c = b[(i - 1) % n], b[(i + 1) % n]
        out.append(tuple(b[i][k] or (on[k] and (a[k] or c[k])) for k in range(2)))
    return out


def slid(x, y, fl, slide):
    return (x + (slide[0] if fl[0] else 0.0), y + (slide[1] if fl[1] else 0.0))


def follow_area(pts, cut, shift, old, slide=(0.0, 0.0)):
    flags = ring_flags(pts, cut)
    xs, ys = [p[0] for p in pts], [p[1] for p in pts]
    whole_x = max(xs) >= cut[0] - ANCHOR and max(xs) - min(xs) < (old[2] - old[0]) * 0.5
    whole_y = max(ys) >= cut[1] - ANCHOR and max(ys) - min(ys) < (old[3] - old[1]) * 0.5
    out = []
    for (x, y), fl in zip(pts, flags):
        fx, fy = follow(x, y, cut, shift)
        out.append(slid(x + shift[0] if whole_x else fx, y + shift[1] if whole_y else fy, fl, slide))
    return out


def edge_flags(shapes, cut):
    """Edge.Cuts end points on a tab: beyond the edge, or on it and joined by a
    line to a point beyond (where the tab meets the body). Keyed by the point in nm."""
    key = lambda p: (p.x, p.y)
    links = {}
    for d in shapes:
        a, b = d.GetStart(), d.GetEnd()
        links.setdefault(key(a), set()).add(key(b))
        links.setdefault(key(b), set()).add(key(a))
    flags = {}
    for k, others in links.items():
        x, y = k[0] / MM, k[1] / MM
        bx = beyond(x, y, cut)
        on = (abs(y - cut[1]) <= 1e-6, abs(x - cut[0]) <= 1e-6)
        near = [beyond(o[0] / MM, o[1] / MM, cut) for o in others]
        flags[k] = tuple(bx[i] or (on[i] and any(n[i] for n in near)) for i in range(2))
    return flags


def move_shape(s, cut, shift, slide=(0.0, 0.0), flags=None):
    """An Edge.Cuts or other board drawing moved point by point."""
    def m(p):
        fl = (flags or {}).get((p.x, p.y), beyond(p.x / MM, p.y / MM, cut))
        return v(*slid(*follow(p.x / MM, p.y / MM, cut, shift), fl, slide))
    t = s.GetShape()
    if t == pcbnew.SHAPE_T_ARC:
        a, mid, b = s.GetStart(), s.GetArcMid(), s.GetEnd()
        s.SetArcGeometry(m(a), m(mid), m(b))
    elif t == pcbnew.SHAPE_T_CIRCLE:
        c, e = s.GetCenter(), s.GetEnd()
        nc = m(c)
        s.SetCenter(nc)
        s.SetEnd(pcbnew.VECTOR2I(e.x + nc.x - c.x, e.y + nc.y - c.y))
    else:
        s.SetStart(m(s.GetStart()))
        s.SetEnd(m(s.GetEnd()))


def turn(x, y, deg):
    """As plumb turns a point: KiCad's sense (y down)."""
    s, c = math.sin(math.radians(deg)), math.cos(math.radians(deg))
    return (x * c + y * s, -x * s + y * c)


def zone_box(z):
    o = z.Outline()
    xs = [o.CVertex(i).x / MM for i in range(o.TotalVertices())]
    ys = [o.CVertex(i).y / MM for i in range(o.TotalVertices())]
    return [min(xs), min(ys), max(xs), max(ys)]


def with_part(z, plan, before):
    """The part a rule area moves with, if it is listed: (old pose, new pose)."""
    if not z.GetIsRuleArea():
        return None
    b = zone_box(z)
    for k in plan.get("keepouts_with_parts", []):
        if all(abs(a - c) < 0.01 for a, c in zip(b, k["box"])) and k["part"] in before and k["part"] in plan["parts"]:
            return before[k["part"]], plan["parts"][k["part"]]
    return None


def move_with_part(z, old, new):
    o = z.Outline()
    for i in range(o.TotalVertices()):
        q = o.CVertex(i)
        rx, ry = turn(q.x / MM - old[0], q.y / MM - old[1], -old[2])
        tx, ty = turn(rx, ry, new[2])
        o.SetVertex(i, v(new[0] + tx, new[1] + ty))
    z.UnFill()


def move_zones(board, cut, shift, old, plan=None, before=None, slide=(0.0, 0.0)):
    for z in board.Zones():
        pair = with_part(z, plan or {}, before or {})
        if pair is not None:
            move_with_part(z, *pair)
            continue
        o = z.Outline()
        pts = [(o.CVertex(i).x / MM, o.CVertex(i).y / MM) for i in range(o.TotalVertices())]
        for i, (x, y) in enumerate(follow_area(pts, cut, shift, old, slide)):
            o.SetVertex(i, v(x, y))
        z.UnFill()


def main():
    path = sys.argv[1]
    with open(sys.argv[2]) as f:
        plan = json.load(f)
    board = pcbnew.LoadBoard(path)
    # where every part was, for the keep-outs that move with one
    before = {fp.GetReference(): (fp.GetPosition().x / MM, fp.GetPosition().y / MM, fp.GetOrientationDegrees()) for fp in board.GetFootprints()}
    moved = 0
    for fp in board.GetFootprints():
        p = plan["parts"].get(fp.GetReference())
        if p is None:
            continue
        fp.SetPosition(v(p[0], p[1]))
        fp.SetOrientationDegrees(p[2])
        moved += 1
    # everything to take off is gathered before any is deleted: listing the
    # drawings after deleting tracks fails in pcbnew 10.0.8
    tracks = list(board.GetTracks())
    edges = [d for d in board.GetDrawings() if d.GetLayer() == pcbnew.Edge_Cuts] if plan["outline"] is not None else []
    for item in tracks + edges:
        board.Delete(item)
    removed = len(tracks)
    cut, shift, old = plan.get("cut"), plan.get("shift", [0.0, 0.0]), plan["old_outline"]
    slide = plan.get("slide", [0.0, 0.0])
    if cut is None:
        cut = [old[2], old[3]]
    if plan["outline"] is None:
        # an outline that is not a plain rectangle: kept as drawn, resized by moving what lies beyond the body
        resized = any(abs(a) > 1e-9 for a in list(shift) + list(slide))
        if resized:
            drawings = list(board.GetDrawings())
            flags = edge_flags([d for d in drawings if d.GetClass() == "PCB_SHAPE" and d.GetLayer() == pcbnew.Edge_Cuts], cut)
            for d in drawings:
                if d.GetClass() == "PCB_SHAPE":
                    move_shape(d, cut, shift, slide, flags if d.GetLayer() == pcbnew.Edge_Cuts else None)
                elif hasattr(d, "GetPosition") and hasattr(d, "SetPosition"):
                    p = d.GetPosition()
                    x, y = p.x / MM, p.y / MM
                    d.SetPosition(v(*slid(*follow(x, y, cut, shift), beyond(x, y, cut), slide)))
        move_zones(board, cut, shift, old, plan, before, slide)
        pcbnew.SaveBoard(path, board)
        print("placed %d footprints, took off %d tracks and vias, outline %s" % (moved, removed, "kept as drawn, resized by %.2f x %.2f mm, tab slid %.2f, %.2f mm" % tuple(list(shift) + list(slide)) if resized else "kept as drawn"))
        return
    x0, y0, x1, y1 = plan["outline"]
    for a, b in (((x0, y0), (x1, y0)), ((x1, y0), (x1, y1)), ((x1, y1), (x0, y1)), ((x0, y1), (x0, y0))):
        s = pcbnew.PCB_SHAPE(board)
        s.SetShape(pcbnew.SHAPE_T_SEGMENT)
        s.SetStart(v(*a))
        s.SetEnd(v(*b))
        s.SetLayer(pcbnew.Edge_Cuts)
        s.SetWidth(int(0.1 * MM))
        board.Add(s)
    move_zones(board, cut, [x1 - old[2], y1 - old[3]], old, plan, before)
    pcbnew.SaveBoard(path, board)
    print("placed %d footprints, took off %d tracks and vias, outline %.2f x %.2f mm" % (moved, removed, x1 - x0, y1 - y0))


main()
