#!/usr/bin/env python3
"""kicad_fab.py on a small board made here: floors raise, never lower; a
through-hole pad ring under the maker's limit is widened where there is
room and reported, unchanged, where there is not; small silkscreen text
grows; a layer count the maker publishes nothing for is refused and nothing
changes.

    python3 tools/test_kicad_fab.py
"""
import json
import os
import subprocess
import sys
import tempfile

import pcbnew

HERE = os.path.dirname(os.path.abspath(__file__))
MM = 1e6


def board(path, layers, ring, crowded=False, slot=None):
    """J1.1: a 1 mm hole with this ring; crowded: J1.2, another net, 0.3 mm
    beyond its edge, so the ring has no room to grow. A 0.8 mm text."""
    b = pcbnew.BOARD()
    b.SetCopperLayerCount(layers)
    fp = pcbnew.FOOTPRINT(b)
    fp.SetReference("J1")
    fp.Reference().SetTextSize(pcbnew.VECTOR2I(int(0.8 * MM), int(0.8 * MM)))
    fp.Reference().SetTextThickness(int(0.1 * MM))
    fp.Reference().SetLayer(pcbnew.F_SilkS)
    a = pcbnew.NETINFO_ITEM(b, "A")
    c = pcbnew.NETINFO_ITEM(b, "C")
    b.Add(a)
    b.Add(c)
    size = 1.0 + 2 * ring
    for num, x, net in (("1", 0.0, a), ("2", size + 0.3, c)) if crowded else (("1", 0.0, a),):
        pad = pcbnew.PAD(fp)
        pad.SetNumber(num)
        pad.SetAttribute(pcbnew.PAD_ATTRIB_PTH)
        pad.SetLayerSet(pad.PTHMask())
        if slot:
            # a plated slot: (drill width, drill length, pad width, pad length)
            pad.SetShape(pcbnew.F_Cu, pcbnew.PAD_SHAPE_OVAL)
            pad.SetDrillShape(pcbnew.PAD_DRILL_SHAPE_OBLONG)
            pad.SetDrillSize(pcbnew.VECTOR2I(int(slot[0] * MM), int(slot[1] * MM)))
            pad.SetSize(pcbnew.F_Cu, pcbnew.VECTOR2I(int(slot[2] * MM), int(slot[3] * MM)))
        else:
            pad.SetShape(pcbnew.F_Cu, pcbnew.PAD_SHAPE_CIRCLE)
            pad.SetDrillSize(pcbnew.VECTOR2I(int(1.0 * MM), int(1.0 * MM)))
            pad.SetSize(pcbnew.F_Cu, pcbnew.VECTOR2I(int(size * MM), int(size * MM)))
        pad.SetPosition(pcbnew.VECTOR2I(int(x * MM), 0))
        fp.Add(pad)
        pad.SetNet(net)
    b.Add(fp)
    pcbnew.SaveBoard(path, b)
    pro = path.replace(".kicad_pcb", ".kicad_pro")
    with open(pro, "w") as f:
        json.dump({"board": {"design_settings": {"rules": {"min_track_width": 0.08, "min_clearance": 0.3}}},
                   "net_settings": {"classes": [{"name": "Default", "track_width": 0.08, "clearance": 0.3, "via_diameter": 0.3, "via_drill": 0.1}]}}, f)
    return pro


def run(path, maker):
    out = subprocess.run([sys.executable, os.path.join(HERE, "kicad_fab.py"), path, maker, os.path.join(HERE, "fab_presets.json")], capture_output=True, text=True)
    return out.returncode, json.loads(out.stdout.strip().splitlines()[-1])


def main():
    bad = 0

    def check(ok, what):
        nonlocal bad
        print(("ok    " if ok else "FAIL  ") + what)
        bad += not ok

    with tempfile.TemporaryDirectory(dir=os.path.expanduser("~/.cache")) as d:
        path = os.path.join(d, "t.kicad_pcb")
        pro = board(path, 2, 0.15)
        code, v = run(path, "jlcpcb")
        with open(pro) as f:
            p = json.load(f)
        rules, cls = p["board"]["design_settings"]["rules"], p["net_settings"]["classes"][0]
        check(code == 0, "jlcpcb applies to a 2-layer board")
        check(rules["min_track_width"] == 0.10, "a looser minimum is raised to the maker's (0.08 -> 0.10)")
        check(rules["min_clearance"] == 0.3, "a stricter minimum is left alone (0.3 stays)")
        check(cls["track_width"] == 0.10 and cls["via_drill"] == 0.15, "the net class is raised too")
        check(cls["via_diameter"] >= 0.25 and cls["via_diameter"] >= cls["via_drill"] + 2 * 0.05 - 1e-9, "the class via keeps the maker's diameter and ring")
        check(not v["findings"], "nothing left for the review: %s" % v["findings"])
        check(any(x["what"] == "pad widened for the ring" and x["pad"] == "J1.1" for x in v["fixed"]), "a 0.15 mm ring under JLCPCB's 0.18 is widened")
        pad = [q for q in pcbnew.LoadBoard(path).GetFootprints()[0].Pads()][0]
        check(pad.GetSize(pcbnew.F_Cu).x >= int((1.0 + 2 * 0.18) * MM), "to a 0.18 mm ring")
        ref = pcbnew.LoadBoard(path).GetFootprints()[0].Reference()
        check(ref.GetTextHeight() >= int(1.0 * MM) - 1 and ref.GetTextThickness() >= int(0.15 * MM) - 1, "0.8 mm text grows to JLCPCB's 1.0 mm, 0.15 mm thick")

        pathc = os.path.join(d, "c.kicad_pcb")
        board(pathc, 2, 0.15, crowded=True)
        code, v = run(pathc, "jlcpcb")
        check(any(x["what"] == "ring not widened" for x in v["fixed"]), "a ring with no room is not widened")
        check(any(x["what"] == "through-hole pad ring" for x in v["findings"]), "and is left for the review")
        sizes = sorted(q.GetSize(pcbnew.F_Cu).x for q in pcbnew.LoadBoard(pathc).GetFootprints()[0].Pads())
        check(sizes[0] == int(1.3 * MM), "its size is as it was (%s)" % sizes)

        # plated slots go by the maker's slot rules: the HRO USB-C shell slot
        # (0.5 x 1.2 in a 0.85 x 1.2 pad, no ring at its ends, as JLCPCB's own
        # footprint for the part) is fine at JLCPCB, which asks no slot ring
        paths = os.path.join(d, "s.kicad_pcb")
        board(paths, 2, 0, slot=(0.5, 1.2, 0.85, 1.2))
        code, v = run(paths, "jlcpcb")
        check(code == 0 and not v["findings"] and not v["fixed"][:0], "a USB-C shell slot passes JLCPCB as drawn: %s" % v["findings"])
        board(paths, 2, 0, slot=(0.4, 1.2, 0.85, 1.2))
        code, v = run(paths, "jlcpcb")
        check(any(x["what"] == "plated slot width" for x in v["findings"]), "a 0.4 mm slot is under JLCPCB's 0.5 mm plated slot")
        board(paths, 2, 0, slot=(0.5, 1.2, 0.85, 1.2))
        code, v = run(paths, "aisler-enig")
        check(any(x["what"] == "pad widened for the ring" for x in v["fixed"]), "AISLER asks a 0.3 mm slot ring: the slot's pad is widened")

        # Seeed Fusion: 4 mil tracks on 2 layers, 0.15 mm on 4 (its inner layers), 0.3 mm to the edge
        for layers, track in ((2, 0.1016), (4, 0.15)):
            paths2 = os.path.join(d, "seeed%d.kicad_pcb" % layers)
            pros = board(paths2, layers, 0.3)
            code, v = run(paths2, "seeed")
            with open(pros) as f:
                r = json.load(f)["board"]["design_settings"]["rules"]
            check(code == 0 and abs(r["min_track_width"] - track) < 1e-9 and abs(r["min_copper_edge_clearance"] - 0.3) < 1e-9 and abs(r["min_hole_clearance"] - 0.3048) < 1e-9,
                  "seeed applies to a %d-layer board: tracks %s, 0.3 to the edge (%s)" % (layers, track, {k: r.get(k) for k in ("min_track_width", "min_copper_edge_clearance", "min_hole_clearance")}))

        path4 = os.path.join(d, "f.kicad_pcb")
        pro4 = board(path4, 4, 0.3)
        before = open(pro4).read()
        code, v = run(path4, "aisler-hasl")
        check(code == 1 and "no limits for 4" in v.get("error", ""), "a layer count the maker does not publish is refused")
        check(open(pro4).read() == before, "and nothing is changed")
        code, v = run(path4, "nobody")
        check(code == 1 and "no preset" in v.get("error", ""), "an unknown maker is refused")
    sys.exit(1 if bad else 0)


main()
