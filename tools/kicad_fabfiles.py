#!/usr/bin/env python3
"""The files a board maker takes, for a board KiCad's DRC passes:
   kicad_fabfiles.py board.kicad_pcb out_dir maker kicad-cli
Refuses (and writes nothing) while the DRC finds an error or anything
unconnected: a board that is not finished is not sent. Then, in out_dir:
the Gerbers of every copper, mask, paste and silkscreen layer and the
outline, the drill files (plated and not, apart), and those zipped as
<name>-gerbers.zip. The placement file and the parts list are written by
plumb itself (src/fabfiles.rs, in the maker's columns) from the `rows`
this prints: each part's place, turn and side as KiCad has them, and its
part numbers from its footprint's fields (an LCSC number, the
manufacturer's part number, the manufacturer; field names read without
regard to case).
Prints one JSON line: ready or not, why not, the files and the rows."""
import json
import math
import os
import subprocess
import sys
import tempfile
import zipfile

import pcbnew

MM = 1e6
# the footprint fields a part's numbers are read from, the first that is filled (lower case)
LCSC = ("lcsc", "lcsc part", "lcsc part #", "lcsc#", "jlcpcb part #")
# (MPN: the names AISLER reads, Mpn/MPN/mpn/AISLER_MPN, and those PCBWay's KiCad plugin reads)
MPN = ("mpn", "aisler_mpn", "pcbway_mpn", "part number", "part no.", "mfr. part no.", "mfg part", "mfg part #", "manufacturer part number", "manufacturer_part_number")
MANUFACTURER = ("manufacturer", "mfr", "mfg", "manufacturer_name")


def run(cmd):
    r = subprocess.run(cmd, capture_output=True, text=True)
    return r.returncode, (r.stdout + r.stderr).strip()


def main():
    board_path, out_dir, maker, cli = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4]
    name = os.path.splitext(os.path.basename(board_path))[0]

    # KiCad's verdict first, on the board as it is (pours refilled by the check)
    with tempfile.TemporaryDirectory() as tmp:
        drc = os.path.join(tmp, "drc.json")
        run([cli, "pcb", "drc", "--severity-error", "--format", "json", "--units", "mm", "--refill-zones", "--output", drc, board_path])
        try:
            found = json.load(open(drc))
        except (OSError, ValueError):
            print(json.dumps({"ready": False, "why": "KiCad's DRC could not be run on the board"}))
            return
    violations, unconnected = len(found.get("violations", [])), len(found.get("unconnected_items", []))
    if violations or unconnected:
        print(json.dumps({"ready": False, "violations": violations, "unconnected": unconnected,
                          "why": "KiCad's DRC finds %d violation%s and %d unconnected" % (violations, "" if violations == 1 else "s", unconnected)}))
        return

    board = pcbnew.LoadBoard(board_path)
    os.makedirs(out_dir, exist_ok=True)
    layers = [board.GetLayerName(l) for l in board.GetEnabledLayers().CuStack()]
    layers += ["F.Mask", "B.Mask", "F.Paste", "B.Paste", "F.Silkscreen", "B.Silkscreen", "Edge.Cuts"]
    code, said = run([cli, "pcb", "export", "gerbers", "--output", out_dir + os.sep, "--layers", ",".join(layers),
                      "--subtract-soldermask", "--no-netlist", "--check-zones", board_path])
    if code != 0:
        print(json.dumps({"ready": False, "why": "the Gerbers could not be written: " + said.splitlines()[-1] if said else "the Gerbers could not be written"}))
        return
    code, said = run([cli, "pcb", "export", "drill", "--output", out_dir + os.sep, "--format", "excellon", "--excellon-separate-th",
                      "--excellon-units", "mm", board_path])
    if code != 0:
        print(json.dumps({"ready": False, "why": "the drill files could not be written: " + (said.splitlines()[-1] if said else "")}))
        return
    plots = sorted(f for f in os.listdir(out_dir) if os.path.splitext(f)[1].lower() in
                   (".gtl", ".gbl", ".gts", ".gbs", ".gtp", ".gbp", ".gto", ".gbo", ".gm1", ".drl", ".gbr") or (f.lower().endswith(tuple(".g%d" % i for i in range(1, 31)))))
    zip_path = os.path.join(out_dir, name + "-gerbers.zip")
    with zipfile.ZipFile(zip_path, "w", zipfile.ZIP_DEFLATED) as z:
        for f in plots:
            z.write(os.path.join(out_dir, f), f)

    # the parts: where each stands, and what to buy. The placement file and the parts list are
    # written from these rows by plumb itself, in the maker's columns.
    def field(fields, names):
        return next((fields[n] for n in names if fields.get(n)), "")

    parts = []
    for fp in sorted(board.GetFootprints(), key=lambda f: f.GetReference()):
        if fp.IsDNP() or fp.IsExcludedFromPosFiles():
            continue
        fields = {f.GetName().strip().lower(): f.GetText().strip() for f in fp.GetFields()}
        attrs = fp.GetAttributes()
        pos = fp.GetPosition()
        parts.append({"ref": fp.GetReference(), "value": fp.GetValue(), "package": str(fp.GetFPID().GetLibItemName()),
                      "x": pos.x / MM, "y": -pos.y / MM, "rot": fp.GetOrientationDegrees() % 360.0,
                      "side": "top" if fp.GetLayer() == pcbnew.F_Cu else "bottom",
                      "lcsc": field(fields, LCSC), "mpn": field(fields, MPN), "manufacturer": field(fields, MANUFACTURER),
                      "mount": "smd" if attrs & pcbnew.FP_SMD else "through_hole" if attrs & pcbnew.FP_THROUGH_HOLE else "other",
                      "bom": not fp.IsExcludedFromBOM()})
    groups = {}
    for p in parts:
        if p["bom"]:
            groups.setdefault((p["value"], p["package"], p["lcsc"], p["mpn"], p["manufacturer"]), []).append(p["ref"])
    # each line with its footprint's pads as the library draws them (of its first part: number, x, y
    # and what the pin is called), for the assembly match: how a maker's footprint for the part lies
    # against this one. And for each part, how the footprint's own axes lie on the board
    # (`frames`: where a step of 1 mm along the footprint's x, and along its y, goes in the placement
    # file's x and y), so that a maker's origin that is not KiCad's can be said as a move there.
    # A part on the back is flipped to the front to read it: its pads as KiCad gives them there are
    # the library's mirrored. (The board is not saved after this.)
    def drawn(fp):
        return [[pad.GetNumber(), pad.GetFPRelativePosition().x / MM, pad.GetFPRelativePosition().y / MM, pad.GetPinFunction()] for pad in fp.Pads()
                if pad.GetNumber() and pad.GetAttribute() != pcbnew.PAD_ATTRIB_NPTH]

    def middles(fp, pads):
        """The same list with a pad drawn as a polygon (a custom pad: an SOT-89's tab and middle
        pin in one) given by the middle of all it draws, not by its anchor, which may be anywhere in
        it: the part is turned level for the measure (the board is not saved)."""
        custom = [pad for pad in fp.Pads() if pad.GetNumber() and pad.GetAttribute() != pcbnew.PAD_ATTRIB_NPTH and pad.GetShape() == pcbnew.PAD_SHAPE_CUSTOM]
        if not custom:
            return pads
        fp.SetOrientationDegrees(0)
        at, out, k = fp.GetPosition(), [list(p) for p in pads], 0
        for pad in fp.Pads():
            if not (pad.GetNumber() and pad.GetAttribute() != pcbnew.PAD_ATTRIB_NPTH):
                continue
            if pad.GetShape() == pcbnew.PAD_SHAPE_CUSTOM:
                c = pad.GetBoundingBox().GetCenter()
                out[k][1], out[k][2] = (c.x - at.x) / MM, (c.y - at.y) / MM
            k += 1
        return out

    def as_drawn(ref):
        """The part's pads in its library's frame, and its frame on the board."""
        fp = board.FindFootprintByReference(ref)
        if fp is None:
            return [], None, [], []
        stand = [(pad.GetPosition().x / MM, -pad.GetPosition().y / MM) for pad in fp.Pads() if pad.GetNumber() and pad.GetAttribute() != pcbnew.PAD_ATTRIB_NPTH]
        back = fp.GetLayer() != pcbnew.F_Cu
        if back:
            try:
                fp.Flip(fp.GetPosition(), pcbnew.FLIP_DIRECTION_TOP_BOTTOM)
            except (AttributeError, TypeError):
                fp.Flip(fp.GetPosition(), False)
        pads = drawn(fp)
        # (its holes with no pad: a switch's centre post, a socket's pegs. They tell two ways round
        # apart where the numbered pads alone look the same)
        pegs = [[pad.GetFPRelativePosition().x / MM, pad.GetFPRelativePosition().y / MM] for pad in fp.Pads() if pad.GetAttribute() == pcbnew.PAD_ATTRIB_NPTH]
        # (and its pads with no number: a switch's mounting lugs, a socket's shell tabs. A maker
        # may number the same lugs, and its pad then has a fellow here)
        lugs = [[pad.GetFPRelativePosition().x / MM, pad.GetFPRelativePosition().y / MM] for pad in fp.Pads() if not pad.GetNumber() and pad.GetAttribute() != pcbnew.PAD_ATTRIB_NPTH]
        # from two pads that stand apart: the footprint's frame is turned, and on the back mirrored
        frame = None
        for i in range(1, len(pads)):
            lx, ly = pads[i][1] - pads[0][1], pads[i][2] - pads[0][2]
            bx, by = stand[i][0] - stand[0][0], stand[i][1] - stand[0][1]
            if math.hypot(lx, ly) > 0.1 and len(stand) == len(pads):
                a, c = math.atan2(ly, lx), math.atan2(by, bx)
                if back:
                    t = c - a          # a turn: x' = x cos - y sin, y' = x sin + y cos
                    frame = [math.cos(t), -math.sin(t), math.sin(t), math.cos(t)]
                else:
                    t = a + c          # a turn seen with y up one side and down the other
                    frame = [math.cos(t), math.sin(t), math.sin(t), -math.cos(t)]
                frame = [round(v, 6) for v in frame]
                break
        return middles(fp, pads), frame, pegs, lugs

    side = {p["ref"]: p["side"] for p in parts}
    lines = []
    for (value, package, lcsc, mpn, manufacturer), refs in sorted(groups.items(), key=lambda g: g[1][0]):
        seen = {ref: as_drawn(ref) for ref in refs}
        # (a number the part does not have is left out, not given empty: `"lcsc": ""` in a report
        # for a maker that goes by another number read as a number expected and missing)
        numbers = {k: v for k, v in (("lcsc", lcsc), ("mpn", mpn), ("manufacturer", manufacturer)) if v}
        lines.append({"refs": refs, "value": value, "footprint": package, **numbers, "pads": seen[refs[0]][0], "pegs": seen[refs[0]][2], "lugs": seen[refs[0]][3], "side": side.get(refs[0], "top"),
                      "sides": {ref: side.get(ref, "top") for ref in refs}, "frames": {ref: seen[ref][1] for ref in refs if seen[ref][1]}})
    print(json.dumps({"ready": True, "folder": out_dir, "gerbers": plots, "zip": zip_path, "name": name, "rows": parts, "parts": len(parts), "lines": lines}))


main()
