#!/usr/bin/env python3
"""How whole is each pour on a routed, filled board?

Groups a net's fill polygons across layers, joined only by that net's vias
and plated pads (a pad joins a polygon it touches, so a thermal spoke that
stops at the drill counts). Tracks and surface pads do not join: a fill
island that hangs on a track is reported, although DRC is content with it.
A scrap (under 0.5 mm2, touched by no via or plated pad) is listed but not
counted: a sliver left between tracks carries nothing (2026-11-29).

Usage: pour_check.py board.kicad_pcb
"""
import sys

import pcbnew

MM = 1e6
SCRAP = 0.5   # mm2


def main():
    b = pcbnew.LoadBoard(sys.argv[1])
    by_net = {}
    for z in b.Zones():
        if z.GetIsRuleArea():
            continue
        fills = z.GetFilledPolysList(z.GetLayer())
        for i in range(fills.OutlineCount()):
            by_net.setdefault(z.GetNetname(), []).append((z.GetLayer(), fills.Outline(i)))
    worst = 0
    for net, polys in sorted(by_net.items()):
        parent = list(range(len(polys)))
        held = set()   # polygons a via or plated pad touches

        def find(k):
            while parent[k] != k:
                parent[k] = parent[parent[k]]
                k = parent[k]
            return k

        def join(pos, reach, layers):
            hit = [k for k, (layer, o) in enumerate(polys)
                   if layer in layers and o.PointInside(pos, reach)]
            held.update(hit)
            for k in hit[1:]:
                parent[find(k)] = find(hit[0])

        for t in b.GetTracks():
            if t.GetClass() == "PCB_VIA" and t.GetNetname() == net:
                join(t.GetPosition(), t.GetWidth(pcbnew.F_Cu) // 2, {layer for layer, _ in polys})
        for fp in b.GetFootprints():
            for p in fp.Pads():
                if p.GetNetname() == net and p.GetDrillSize().x > 0:
                    size = p.GetSize(pcbnew.F_Cu)
                    join(p.GetPosition(), min(size.x, size.y) // 2,
                         {layer for layer, _ in polys if p.IsOnLayer(layer)})
        groups = {}
        for k, (layer, o) in enumerate(polys):
            groups.setdefault(find(k), []).append((b.GetLayerName(layer), abs(o.Area()) / MM / MM, o.BBox(), k in held))
        area = lambda g: sum(x[1] for x in g)
        ordered = sorted(groups.values(), key=lambda g: -area(g))
        scraps = [g for g in ordered[1:] if area(g) < SCRAP and not any(x[3] for x in g)]
        ordered = [g for g in ordered if not any(g is s for s in scraps)]
        print("%s: %d fill polygons in %d group%s%s" % (net, len(polys), len(ordered), "" if len(ordered) == 1 else "s",
                                                        ", %d scrap%s ignored" % (len(scraps), "" if len(scraps) == 1 else "s") if scraps else ""))
        for tag, gs in (("apart", ordered[1:]), ("scrap", scraps)):
            for g in gs:
                bb = g[0][2]
                print("  %s: %.2f mm2 on %s around (%.1f, %.1f)" % (
                    tag, area(g), "+".join(sorted({x[0] for x in g})), bb.Centre().x / MM, bb.Centre().y / MM))
        worst = max(worst, len(ordered))
    sys.exit(0 if worst <= 1 else 1)


if __name__ == "__main__":
    main()
