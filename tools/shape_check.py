#!/usr/bin/env python3
"""Compare the router's own shape checks with KiCad's DRC, place by place:
   shape_check.py board.kicad_pcb routed.json
Runs KiCad's DRC on the board (which must carry the rules) and sets the
places KiCad flags for track_angle against the router's `sharp` list.
The first line is the verdict; exit status 1 if they differ."""
import json
import os
import subprocess
import sys
import tempfile


def main():
    board, routed = sys.argv[1], json.load(open(sys.argv[2]))
    with tempfile.TemporaryDirectory() as tmp:
        report = os.path.join(tmp, "drc.json")
        subprocess.run(["kicad-cli", "pcb", "drc", "--format", "json", "--severity-all", "--units", "mm", "--output", report, board],
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        if not os.path.exists(report):
            sys.exit("KiCad's DRC gave no report (it aborts on some rule files)")
        found = json.load(open(report))
    spot = lambda x, y: (round(x, 3), round(y, 3))
    # KiCad names the two tracks, not the place: find where they meet
    import pcbnew
    tracks = {t.m_Uuid.AsString(): t for t in pcbnew.LoadBoard(board).GetTracks()}
    kicad, odd = set(), []
    for v in found.get("violations", []):
        if v.get("type") != "track_angle":
            continue
        a, b = (tracks[item["uuid"]] for item in v["items"][:2])
        ends = [((p.x / 1e6, p.y / 1e6), (q.x / 1e6, q.y / 1e6)) for p in (a.GetStart(), a.GetEnd()) for q in (b.GetStart(), b.GetEnd())]
        p, q = min(ends, key=lambda e: abs(e[0][0] - e[1][0]) + abs(e[0][1] - e[1][1]))
        if abs(p[0] - q[0]) + abs(p[1] - q[1]) > 2e-6:
            # a T: the end of one that lies on the other
            def on(pt, t):
                (x0, y0), (x1, y1) = (t.GetStart().x / 1e6, t.GetStart().y / 1e6), (t.GetEnd().x / 1e6, t.GetEnd().y / 1e6)
                dx, dy = x1 - x0, y1 - y0
                f = max(0.0, min(1.0, ((pt[0] - x0) * dx + (pt[1] - y0) * dy) / (dx * dx + dy * dy or 1.0)))
                return abs(pt[0] - x0 - f * dx) + abs(pt[1] - y0 - f * dy) < 2e-6
            tees = [pt for pt, other in ((e[0], b) for e in ends) if on(pt, other)] + [pt for pt, other in ((e[1], a) for e in ends) if on(pt, other)]
            if not tees:
                odd.append((v["description"], p, q, a.GetLayerName(), b.GetLayerName()))
                continue
            p = tees[0]
        kicad.add(spot(*p))
    for line in odd[:6]:
        print("  KiCad measured two tracks whose centre lines do not meet at an end:", line)
    ours = {spot(a["at"][0], a["at"][1]) for a in routed.get("sharp", [])}
    only_kicad, only_ours = sorted(kicad - ours), sorted(ours - kicad)
    print("track angles: KiCad flags %d places, the router %d; %d only KiCad, %d only the router"
          % (len(kicad), len(ours), len(only_kicad), len(only_ours)))
    for name, places in (("only KiCad", only_kicad), ("only the router", only_ours)):
        for p in places[:10]:
            print("  %s: (%.3f, %.3f)" % (name, p[0], p[1]))
    bad = bool(only_kicad or only_ours)
    # single-track lengths: KiCad names the track
    ends = lambda a, b: tuple(sorted([spot(*a), spot(*b)]))
    kicad = set()
    for v in found.get("violations", []):
        if v.get("type") == "track_segment_length" and v["items"][0]["uuid"] in tracks:
            t = tracks[v["items"][0]["uuid"]]
            if t.GetClass() == "PCB_TRACK":
                kicad.add(ends((t.GetStart().x / 1e6, t.GetStart().y / 1e6), (t.GetEnd().x / 1e6, t.GetEnd().y / 1e6)))
    ours = {ends(a, b) for a, b in routed.get("off_length", [])}
    only_kicad, only_ours = sorted(kicad - ours), sorted(ours - kicad)
    print("track lengths: KiCad flags %d tracks, the router %d; %d only KiCad, %d only the router"
          % (len(kicad), len(ours), len(only_kicad), len(only_ours)))
    for name, places in (("only KiCad", only_kicad), ("only the router", only_ours)):
        for p in places[:10]:
            print("  %s: %s" % (name, p))
    sys.exit(1 if bad or only_kicad or only_ours else 0)


if __name__ == "__main__":
    main()
