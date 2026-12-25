#!/usr/bin/env python3
"""kicad_silk.py on small boards made here, each built to force one thing,
KiCad's DRC judging the silkscreen: a reference lying on a neighbour's pad
moves off it; one hemmed in on three sides takes the fourth; one with no
room is made smaller, and with no room even then is hidden; at the board's
edge it stays on the board; a part on the back is judged on the back.

    python3 tools/test_kicad_silk.py
"""
import json
import os
import subprocess
import sys
import tempfile

import pcbnew

HERE = os.path.dirname(os.path.abspath(__file__))
MM = 1e6
LIB = "/usr/share/kicad/footprints/Resistor_SMD.pretty"
PART = "R_0603_1608Metric"


def board(path, parts, size=(20.0, 20.0), framed=()):
    """A board `size` mm from (100, 100) with these 0603 parts:
    (reference, x, y, rotation, on the back?), mm from that corner. A part
    named in `framed` gets a silk frame 6 x 3 mm round it, beyond its
    courtyard, its top and bottom lines where a reference would go above
    or below the part (a key switch's outline)."""
    b = pcbnew.BOARD()
    x0, y0 = 100.0, 100.0
    w, h = size
    for a, c in (((0, 0), (w, 0)), ((w, 0), (w, h)), ((w, h), (0, h)), ((0, h), (0, 0))):
        s = pcbnew.PCB_SHAPE(b)
        s.SetShape(pcbnew.SHAPE_T_SEGMENT)
        s.SetStart(pcbnew.VECTOR2I(int((x0 + a[0]) * MM), int((y0 + a[1]) * MM)))
        s.SetEnd(pcbnew.VECTOR2I(int((x0 + c[0]) * MM), int((y0 + c[1]) * MM)))
        s.SetLayer(pcbnew.Edge_Cuts)
        s.SetWidth(int(0.1 * MM))
        b.Add(s)
    for k, (ref, x, y, rot, back) in enumerate(parts):
        fp = pcbnew.FootprintLoad(LIB, PART)
        fp.SetReference(ref)
        b.Add(fp)
        fp.SetPosition(pcbnew.VECTOR2I(int((x0 + x) * MM), int((y0 + y) * MM)))
        if back:
            fp.Flip(fp.GetPosition(), pcbnew.FLIP_DIRECTION_LEFT_RIGHT)
        fp.SetOrientationDegrees(rot)
        if ref in framed:
            (fx, fy), (hw, hh) = (x0 + x, y0 + y), (3.0, 1.5)
            for a, c in (((-hw, -hh), (hw, -hh)), ((hw, -hh), (hw, hh)), ((hw, hh), (-hw, hh)), ((-hw, hh), (-hw, -hh))):
                g = pcbnew.PCB_SHAPE(fp)
                g.SetShape(pcbnew.SHAPE_T_SEGMENT)
                g.SetStart(pcbnew.VECTOR2I(int((fx + a[0]) * MM), int((fy + a[1]) * MM)))
                g.SetEnd(pcbnew.VECTOR2I(int((fx + c[0]) * MM), int((fy + c[1]) * MM)))
                g.SetLayer(pcbnew.F_SilkS)
                g.SetWidth(int(0.12 * MM))
                fp.Add(g)
        for i, pad in enumerate(fp.Pads()):
            n = pcbnew.NETINFO_ITEM(b, "N%d_%d" % (k, i))
            b.Add(n)
            pad.SetNet(n)
    pcbnew.SaveBoard(path, b)


def silk_findings(path):
    """KiCad's silkscreen findings that name a reference: (type, the two items)."""
    out = path + ".drc.json"
    subprocess.run(["kicad-cli", "pcb", "drc", "--format", "json", "--units", "mm", "--severity-warning", "-o", out, path],
                   capture_output=True, check=False)
    found = []
    for v in json.load(open(out)).get("violations", []):
        if v["type"].startswith("silk") and any("Reference field" in i["description"] for i in v["items"]):
            found.append((v["type"], [i["description"] for i in v["items"]]))
    return found


def references(path):
    """reference -> (visible, text height mm, x, y, on the back silk)"""
    b = pcbnew.LoadBoard(path)
    return {fp.GetReference(): (fp.Reference().IsVisible(), fp.Reference().GetTextHeight() / MM,
                                fp.Reference().GetPosition().x / MM - 100.0, fp.Reference().GetPosition().y / MM - 100.0,
                                fp.Reference().GetLayer() == pcbnew.B_SilkS)
            for fp in b.GetFootprints()}


def main():
    # the boards stay there to look at; each run writes over the last
    work = os.path.join(tempfile.gettempdir(), "plumb-silk-test")
    os.makedirs(work, exist_ok=True)
    bad = 0

    def check(ok, what):
        nonlocal bad
        print(("ok    " if ok else "FAIL  ") + what)
        bad += 0 if ok else 1

    def case(name, parts, size=(20.0, 20.0), framed=(), min_text=None, ignored=()):
        path = os.path.join(work, name + ".kicad_pcb")
        board(path, parts, size, framed)
        pro = path.replace(".kicad_pcb", ".kicad_pro")
        if min_text or ignored:
            # the board's own minimum silkscreen text height (what a maker's preset sets), and the
            # checks its project turns off
            settings = {"board": {"design_settings": {"rules": {}, "rule_severities": {check: "ignore" for check in ignored}}}}
            if min_text:
                settings["board"]["design_settings"]["rules"] = {"min_text_height": min_text, "min_text_thickness": 0.15}
            json.dump(settings, open(pro, "w"))
        elif os.path.exists(pro):
            os.replace(pro, pro + ".old")
        before = silk_findings(path)
        r = subprocess.run([sys.executable, os.path.join(HERE, "kicad_silk.py"), path], capture_output=True, text=True)
        lines = [l for l in r.stdout.splitlines() if l.startswith("{")]
        said = json.loads(lines[-1]) if lines else {}
        return before, silk_findings(path), references(path), said

    # 1. R2 stands where R1's reference is drawn (above R1): the reference is on R2's pads
    before, after, refs, said = case("on-a-pad", [("R1", 10, 10, 0, False), ("R2", 10, 8.57, 0, False)])
    check(len(before) > 0, "on a pad: the board starts with a reference on a neighbour's pad (%d findings)" % len(before))
    check(after == [], "on a pad: none left after (%s)" % after)
    check(all(v[0] for v in refs.values()), "on a pad: both references still shown")

    # 2. neighbours above, below and left of R1: its reference goes right
    before, after, refs, said = case("three-sides", [("R1", 10, 10, 0, False), ("R2", 10, 8.57, 0, False), ("R3", 10, 11.43, 0, False), ("R4", 7.4, 10, 0, False)])
    check(after == [], "three sides: no finding left (%s)" % after)
    check(refs["R1"][0] and refs["R1"][2] > 10.8, "three sides: R1's reference is shown, to the right of the part (x %.2f)" % refs["R1"][2])

    # 3. a 5 x 5 block at 1.43 mm rows and 2.6 mm columns: no room inside it for a 1 mm reference
    grid = [("R%d" % (r * 5 + c + 1), 6 + 2.6 * c, 6 + 1.43 * r, 0, False) for r in range(5) for c in range(5)]
    before, after, refs, said = case("packed", grid, size=(24.0, 18.0))
    check(after == [], "packed: no finding left (%s)" % after[:2])
    check(not refs["R13"][0], "packed: the middle part's reference is hidden (no room at any size)")
    check(said.get("hidden", 0) >= 1 and said.get("placed", 0) >= 1, "packed: it says how many were placed and hidden (%s)" % said)

    # 4. a part 1.4 mm from the top edge: its reference, drawn above it, lies across the edge
    before, after, refs, said = case("at-the-edge", [("R1", 10, 1.4, 0, False)])
    check(any(t == "silk_edge_clearance" for t, _ in before), "at the edge: the board starts with the reference across the edge (%s)" % [t for t, _ in before])
    check(after == [] and refs["R1"][0] and refs["R1"][3] > 1.4, "at the edge: shown, below the part, nothing found (y %.2f, %s)" % (refs["R1"][3], after))

    # 5. a part on the back directly under a front part: each reference is judged on its own side
    before, after, refs, said = case("both-sides", [("R1", 10, 10, 0, False), ("R2", 10, 8.57, 0, True)])
    check(after == [] and refs["R1"][0] and refs["R2"][0], "both sides: both shown, nothing found (%s)" % after)
    check(refs["R2"][4] and not refs["R1"][4], "both sides: R2's reference stays on the back, R1's on the front")
    check(abs(refs["R1"][3] - 8.57) < 0.5, "both sides: R1's reference keeps its place above R1, over the back part (y %.2f)" % refs["R1"][3])

    # 6. a 3 x 3 block at 3.0 mm columns and 2.7 mm rows: between the rows a 1 mm reference has no room, a 0.8 mm one has
    grid = [("R%d" % (r * 3 + c + 1), 8 + 3.0 * c, 6 + 2.7 * r, 0, False) for r in range(3) for c in range(3)]
    before, after, refs, said = case("smaller", grid)
    check(after == [], "smaller: no finding left (%s)" % after[:2])
    check(refs["R5"][0] and abs(refs["R5"][1] - 0.8) < 1e-6, "smaller: the middle part's reference is shown at 0.8 mm (shown %s, %.2f mm)" % (refs["R5"][0], refs["R5"][1]))
    check(said.get("smaller") == 1, "smaller: only the one that needed it was made smaller (%s)" % said)

    # 6b. the same block on a board whose minimum silkscreen text is 1 mm (JLCPCB's): nothing is made
    # smaller than the board allows, so the middle reference is hidden (a 0.8 mm reference failed the
    # maker's check on a board that was otherwise complete, 2026-12-02)
    before, after, refs, said = case("smaller-not-allowed", grid, min_text=1.0)
    check(said.get("smaller") == 0 and not refs["R5"][0], "minimum text 1 mm: none made smaller, the middle one hidden (%s, R5 shown %s)" % (said, refs["R5"][0]))
    check(all(v[1] >= 1.0 - 1e-6 for v in refs.values() if v[0]), "minimum text 1 mm: every reference shown is 1 mm or more")

    # 6c. the packed block on boards whose own project turns silkscreen checks off. A reference is
    # hidden so that KiCad's check finds nothing; where the project ignores that check, hiding loses
    # the name for nothing. Both off: nothing is hidden. One off: what that check kept clear is no
    # longer in the way (pads, with silk_over_copper off), and a reference with no spot even so is
    # still hidden for the check that is on
    packed = [("R%d" % (r * 5 + c + 1), 6 + 2.6 * c, 6 + 1.43 * r, 0, False) for r in range(5) for c in range(5)]
    before, after, refs, said = case("packed-both-off", packed, size=(24.0, 18.0), ignored=("silk_over_copper", "silk_overlap"))
    check(all(v[0] for v in refs.values()) and said.get("hidden") == 0, "both silk checks off: no reference is hidden (%s)" % said)
    check(after == [], "both silk checks off: and KiCad, told to ignore them, finds nothing (%s)" % after[:2])
    # one off at a time, on boards where the other check has nothing to say. A neighbour's pad lies
    # where R1's reference would go above it (its silk does not): the reference goes below. And a
    # part's own silk frame runs where its reference would
    # go: the reference goes beyond the frame; with silk_overlap off it takes the nearer spot, on it
    beside = [("R1", 10, 10, 0, False), ("R2", 11.4, 8.57, 0, False)]
    on = case("pad-beside", beside)[2]
    before, after, refs, said = case("pad-beside-copper-off", beside, ignored=("silk_over_copper",))
    # (a reference keeps off another part's courtyard where it can, whatever the project turns off: one
    # standing on a neighbour reads as the neighbour's. So it goes below here either way; the packed
    # block above is where a pad stops being in the way)
    check(on["R1"][3] > 10 and refs["R1"][3] > 10 and after == [], "silk over copper off: a reference still keeps off a neighbour where there is room elsewhere (y %.2f with the check, %.2f without; %s)" % (on["R1"][3], refs["R1"][3], after[:1]))
    on = case("frame", [("R1", 10, 10, 0, False)], framed=("R1",))[2]
    before, after, refs, said = case("frame-overlap-off", [("R1", 10, 10, 0, False)], framed=("R1",), ignored=("silk_overlap",))
    check(on["R1"][3] < 8.0 and refs["R1"][3] > 8.0 and after == [], "silk overlap off: a part's own frame is no longer in its reference's way (y %.2f with the check, %.2f without; %s)" % (on["R1"][3], refs["R1"][3], after[:1]))

    # 7. the packed block's hidden references keep the size they had
    before, after, refs, said = case("packed-size", [("R%d" % (r * 5 + c + 1), 6 + 2.6 * c, 6 + 1.43 * r, 0, False) for r in range(5) for c in range(5)], size=(24.0, 18.0))
    check(not refs["R13"][0] and abs(refs["R13"][1] - 1.0) < 1e-6, "hidden: a hidden reference keeps its 1 mm size (%.2f)" % refs["R13"][1])

    # 8. a part whose own silk frame runs where its reference would go above or below it: the reference
    # keeps off its own frame too (the macro pad's key switches, 2026-12-02: each lay on its own outline)
    before, after, refs, said = case("own-frame", [("R1", 10, 10, 0, False)], framed=("R1",))
    check(after == [] and refs["R1"][0], "own frame: shown, no finding left (%s)" % after)

    print("%d failed" % bad if bad else "all passed")
    sys.exit(1 if bad else 0)


main()
