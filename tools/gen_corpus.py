#!/usr/bin/env python3
"""Boards made the way programs make them, for the router to be measured on:
a plausible small circuit from KiCad's own footprint library, placed by one
of three styles generators use, unrouted.

    gen_corpus.py OUT_DIR [--count N] [--seed S]

Each board is OUT_DIR/<name>/<name>.kicad_pcb with its .kicad_pro (net
classes) and a line in OUT_DIR/corpus.txt saying what it is. The circuit:
an MCU (LQFP-48, LQFP-64, QFN-32 or TSSOP-20) with a decoupling cap on each
supply pin, an LDO from +5V with its caps, and a random choice of an SPI
flash, an I2C sensor with pull-ups, a crystal with load caps, LEDs with
resistors, and connectors; the MCU pins each line uses are picked at random,
as a generator that does not think about routing picks them. Placement:
  grid     every part in a cell of one size, in a raster (the naive way)
  packed   shelves of parts as tight as the margin allows, in random order
  cluster  the MCU in the middle, each decap beside its supply pin, every
           other part as near the MCU pins it uses as there is room
Density (board area over the parts' area) and the layer count (2 with a
GND pour on the back, or 4 with GND and +3V3 planes) vary with the seed. A
board is kept only if KiCad's DRC finds no error in it before routing
(unconnected items aside); a board that fails is generated again with the
next seed. Same seed, same boards.
"""
import json
import math
import os
import random
import subprocess
import sys

import pcbnew

FP = os.environ.get("KICAD_FOOTPRINTS", "/usr/share/kicad/footprints")
MARGIN = 0.25      # mm between courtyards
EDGE = 0.6         # mm from the board edge to any courtyard
MM = 1e6

MCUS = [
    # footprint, pin count, supply pins, ground pins (an exposed pad by number)
    ("Package_QFP:LQFP-48_7x7mm_P0.5mm", 48, [1, 24, 36, 48], [23, 35, 47]),
    ("Package_QFP:LQFP-64_10x10mm_P0.5mm", 64, [1, 19, 32, 48, 64], [18, 31, 47, 63]),
    ("Package_DFN_QFN:QFN-32-1EP_5x5mm_P0.5mm_EP3.45x3.45mm", 32, [4, 17, 25], [33]),
    ("Package_SO:TSSOP-20_4.4x6.5mm_P0.65mm", 20, [5, 16], [4, 15]),
]
CAP = ["Capacitor_SMD:C_0402_1005Metric", "Capacitor_SMD:C_0603_1608Metric"]
RES = ["Resistor_SMD:R_0402_1005Metric", "Resistor_SMD:R_0603_1608Metric"]


def load(lib_name):
    lib, name = lib_name.split(":", 1)
    fp = pcbnew.FootprintLoad(os.path.join(FP, lib + ".pretty"), name)
    if fp is None:
        raise RuntimeError("no footprint " + lib_name)
    fp.SetFPID(pcbnew.LIB_ID(lib, name))
    return fp


class Circuit:
    def __init__(self, rng):
        self.rng = rng
        self.parts = []        # (ref, footprint, {pad number: net}, anchor: (mcu pin) or None)
        self.counts = {}
        self.free = []

    def ref(self, prefix):
        self.counts[prefix] = self.counts.get(prefix, 0) + 1
        return "%s%d" % (prefix, self.counts[prefix])

    def add(self, prefix, fp, pads, anchor=None):
        self.parts.append((self.ref(prefix), fp, pads, anchor))

    def pin(self):
        """A free MCU pin, picked at random."""
        k = self.rng.randrange(len(self.free))
        return self.free.pop(k)


def circuit(rng):
    c = Circuit(rng)
    fp, pins, vdd, gnd = rng.choice(MCUS)
    mcu = {str(p): "+3V3" for p in vdd}
    mcu.update({str(p): "GND" for p in gnd})
    c.free = [p for p in range(1, pins + 1) if p not in vdd and p not in gnd]
    c.add("U", fp, mcu)
    cap = rng.choice(CAP)
    for p in vdd:
        c.add("C", cap, {"1": "+3V3", "2": "GND"}, anchor=p)
    # LDO, 5 V in
    c.add("U", "Package_TO_SOT_SMD:SOT-23-5", {"1": "+5V", "2": "GND", "3": "+5V", "5": "+3V3"})
    c.add("C", "Capacitor_SMD:C_0805_2012Metric", {"1": "+5V", "2": "GND"})
    c.add("C", "Capacitor_SMD:C_0805_2012Metric", {"1": "+3V3", "2": "GND"})

    def mcu_net(name):
        p = c.pin()
        mcu[str(p)] = name
        return p

    def signal(name):
        return name, mcu_net(name)

    # power and a UART on a header
    tx, rx = signal("UART_TX")[0], signal("UART_RX")[0]
    c.add("J", "Connector_PinHeader_2.54mm:PinHeader_1x06_P2.54mm_Vertical", {"1": "GND", "2": "+5V", "3": tx, "4": rx, "5": "+3V3", "6": "GND"})
    extras = ["flash", "sensor", "crystal", "leds", "jst"]
    rng.shuffle(extras)
    for e in extras[: rng.randint(2, len(extras))]:
        if e == "flash" and len(c.free) >= 4:
            cs, so, sck, si = (signal(n) for n in ("SPI_CS", "SPI_MISO", "SPI_SCK", "SPI_MOSI"))
            c.add("U", "Package_SO:SOIC-8_3.9x4.9mm_P1.27mm", {"1": cs[0], "2": so[0], "3": "+3V3", "4": "GND", "5": si[0], "6": sck[0], "7": "+3V3", "8": "+3V3"}, anchor=sck[1])
            c.add("C", cap, {"1": "+3V3", "2": "GND"})
        elif e == "sensor" and len(c.free) >= 3:
            scl, sda, irq = signal("I2C_SCL"), signal("I2C_SDA"), signal("SENSOR_INT")
            c.add("U", "Package_TO_SOT_SMD:SOT-23-6", {"1": scl[0], "2": "GND", "3": "+3V3", "4": sda[0], "5": irq[0], "6": "GND"}, anchor=sda[1])
            r = rng.choice(RES)
            c.add("R", r, {"1": "+3V3", "2": scl[0]}, anchor=scl[1])
            c.add("R", r, {"1": "+3V3", "2": sda[0]}, anchor=sda[1])
            c.add("C", cap, {"1": "+3V3", "2": "GND"})
        elif e == "crystal" and len(c.free) >= 2:
            xi, xo = signal("XIN"), signal("XOUT")
            c.add("Y", "Crystal:Crystal_SMD_3225-4Pin_3.2x2.5mm", {"1": xi[0], "2": "GND", "3": xo[0], "4": "GND"}, anchor=xi[1])
            c.add("C", cap, {"1": xi[0], "2": "GND"}, anchor=xi[1])
            c.add("C", cap, {"1": xo[0], "2": "GND"}, anchor=xo[1])
        elif e == "leds":
            for k in range(min(rng.randint(1, 4), len(c.free))):
                name, p = signal("LED%d" % (k + 1))
                c.add("R", rng.choice(RES), {"1": name, "2": "LED%d_K" % (k + 1)}, anchor=p)
                c.add("D", "LED_SMD:LED_0603_1608Metric", {"1": "GND", "2": "LED%d_K" % (k + 1)}, anchor=p)
        elif e == "jst" and len(c.free) >= 2:
            a, b = signal("IO_A"), signal("IO_B")
            c.add("J", "Connector_JST:JST_PH_B4B-PH-K_1x04_P2.00mm_Vertical", {"1": "GND", "2": a[0], "3": b[0], "4": "+3V3"}, anchor=a[1])
    c.parts[0] = (c.parts[0][0], c.parts[0][1], mcu, None)
    return c


def box_of(fp):
    """The footprint's courtyard box (else its body) relative to its position, mm."""
    cy = fp.GetCourtyard(pcbnew.F_CrtYd)
    bb = cy.BBox() if cy.OutlineCount() else fp.GetBoundingBox(False)
    pos = fp.GetPosition()
    return [(bb.GetX() - pos.x) / MM, (bb.GetY() - pos.y) / MM, (bb.GetRight() - pos.x) / MM, (bb.GetBottom() - pos.y) / MM]


def overlaps(a, b):
    return not (a[2] + MARGIN <= b[0] or b[2] + MARGIN <= a[0] or a[3] + MARGIN <= b[1] or b[3] + MARGIN <= a[1])


def place(style, density, parts, rng):
    """Positions (x, y, rotation) for each part, and the board size."""
    boxes = [p["box"] for p in parts]
    area = sum((b[2] - b[0] + MARGIN) * (b[3] - b[1] + MARGIN) for b in boxes)
    side = math.sqrt(area * density)
    at = [None] * len(parts)
    if style == "grid":
        # one cell size for all, wider apart at a lower density, the raster near square
        spread = max(1.0, math.sqrt(density / 2.0))
        cw = (max(b[2] - b[0] for b in boxes) + MARGIN) * spread
        ch = (max(b[3] - b[1] for b in boxes) + MARGIN) * spread
        cols = max(1, int(round(math.sqrt(len(parts) * ch / cw))))
        for k, b in enumerate(boxes):
            col, row = k % cols, k // cols
            at[k] = (EDGE + col * cw + (cw - (b[2] - b[0])) / 2 - b[0], EDGE + row * ch + (ch - (b[3] - b[1])) / 2 - b[1], 0)
        w = EDGE * 2 + cols * cw
        h = EDGE * 2 + (len(parts) + cols - 1) // cols * ch
        return at, w, h
    if style == "packed":
        order = list(range(len(parts)))
        rng.shuffle(order)
        width = side
        x = y = EDGE
        row = 0.0
        for k in order:
            b = boxes[k]
            bw, bh = b[2] - b[0], b[3] - b[1]
            if x + bw > width - EDGE and x > EDGE:
                x, y, row = EDGE, y + row + MARGIN, 0.0
            at[k] = (x - b[0], y - b[1], 0)
            x += bw + MARGIN
            row = max(row, bh)
        h = y + row + EDGE
        w = max(width, max(at[k][0] + boxes[k][2] for k in range(len(parts))) + EDGE)
        # spread what is left of the area over the gaps: a looser board at a lower density
        return at, w, max(h, area * density / w)
    # cluster: the MCU in the middle, each part as near its anchor pin as fits
    w = h = max(side, (boxes[0][2] - boxes[0][0]) + 2 * EDGE + 8)
    cx, cy = w / 2, h / 2
    placed = []
    at[0] = (cx, cy, 0)
    placed.append([cx + boxes[0][0], cy + boxes[0][1], cx + boxes[0][2], cy + boxes[0][3]])
    for k in range(1, len(parts)):
        b = boxes[k]
        target = parts[k]["anchor_at"] or (cx + rng.uniform(-w / 3, w / 3), cy + rng.uniform(-h / 3, h / 3))
        best = None
        for r in [i * 0.25 for i in range(0, 400)]:
            for t in range(0, 360, 15 if r > 0 else 360):
                x = target[0] + r * math.cos(math.radians(t))
                y = target[1] + r * math.sin(math.radians(t))
                bb = [x + b[0], y + b[1], x + b[2], y + b[3]]
                if bb[0] < EDGE or bb[1] < EDGE or bb[2] > w - EDGE or bb[3] > h - EDGE:
                    continue
                if any(overlaps(bb, o) for o in placed):
                    continue
                best = (x, y, bb)
                break
            if best:
                break
        if best is None:
            return None, w, h
        at[k] = (best[0], best[1], 0)
        placed.append(best[2])
    return at, w, h


def build(seed, out_dir):
    rng = random.Random(seed)
    style = rng.choice(["grid", "packed", "cluster"])
    density = rng.choice([1.6, 2.0, 2.5, 3.0])
    layers = rng.choice([2, 2, 4])
    c = circuit(rng)
    name = "gen%04d" % seed
    path = os.path.join(out_dir, name, name + ".kicad_pcb")
    os.makedirs(os.path.dirname(path), exist_ok=True)

    board = pcbnew.BOARD()
    board.SetCopperLayerCount(layers)
    nets = {}
    for _, _, pads, _ in c.parts:
        for n in pads.values():
            if n not in nets:
                ni = pcbnew.NETINFO_ITEM(board, n)
                board.Add(ni)
                nets[n] = ni
    parts = []
    for ref, fpname, pads, anchor in c.parts:
        fp = load(fpname)
        fp.SetReference(ref)
        fp.SetPosition(pcbnew.VECTOR2I(0, 0))
        board.Add(fp)
        for pad in fp.Pads():
            n = pads.get(pad.GetNumber())
            if n:
                pad.SetNet(nets[n])
        parts.append({"fp": fp, "box": box_of(fp), "anchor": anchor, "anchor_at": None})
    if style == "cluster":
        # where each anchor pin is, once the MCU sits in the middle: decided after placing it
        pass
    at, w, h = place(style, density, parts, rng) if style != "cluster" else (None, 0, 0)
    grow = 1.0
    while style == "cluster":
        mcu = parts[0]["fp"]
        b0 = parts[0]["box"]
        side = math.sqrt(sum((p["box"][2] - p["box"][0] + MARGIN) * (p["box"][3] - p["box"][1] + MARGIN) for p in parts) * density) * grow
        w = h = max(side, (b0[2] - b0[0]) + 2 * EDGE + 8)
        pin_at = {}
        for pad in mcu.Pads():
            try:
                pin_at[int(pad.GetNumber())] = (pad.GetPosition().x / MM + w / 2, pad.GetPosition().y / MM + h / 2)
            except ValueError:
                pass
        for p in parts[1:]:
            if p["anchor"] is not None and p["anchor"] in pin_at:
                px, py = pin_at[p["anchor"]]
                # just outside the package, on the pin's side
                dx, dy = px - w / 2, py - h / 2
                d = math.hypot(dx, dy) or 1.0
                p["anchor_at"] = (px + dx / d * 2.0, py + dy / d * 2.0)
        at, w, h = place("cluster", density * grow * grow, parts, rng)
        if at is not None:
            break
        # no room for every part near its pin: a bigger board, as a generator would make it
        grow *= 1.15
        if grow > 2.5:
            return None
    for p, (x, y, rot) in zip(parts, at):
        p["fp"].SetPosition(pcbnew.VECTOR2I(int(x * MM), int(y * MM)))
        if rot:
            p["fp"].SetOrientationDegrees(rot)

    # outline, pours
    rect = pcbnew.PCB_SHAPE(board)
    rect.SetShape(pcbnew.SHAPE_T_RECT)
    rect.SetStart(pcbnew.VECTOR2I(0, 0))
    rect.SetEnd(pcbnew.VECTOR2I(int(w * MM), int(h * MM)))
    rect.SetLayer(pcbnew.Edge_Cuts)
    rect.SetWidth(int(0.1 * MM))
    board.Add(rect)

    def pour(net, layer):
        z = pcbnew.ZONE(board)
        z.SetLayer(layer)
        z.SetNet(nets[net])
        ol = z.Outline()
        ol.NewOutline()
        for x, y in ((0, 0), (w, 0), (w, h), (0, h)):
            ol.Append(int(x * MM), int(y * MM))
        z.SetLocalClearance(int(0.25 * MM))
        z.SetMinThickness(int(0.2 * MM))
        z.SetPadConnection(pcbnew.ZONE_CONNECTION_THERMAL)
        board.Add(z)

    if layers == 2:
        pour("GND", pcbnew.B_Cu)
    else:
        pour("GND", pcbnew.In1_Cu)
        pour("+3V3", pcbnew.In2_Cu)
    ds = board.GetDesignSettings()
    ds.m_TrackMinWidth = int(0.15 * MM)
    ds.m_MinClearance = int(0.15 * MM)
    ds.m_ViasMinSize = int(0.5 * MM)
    ds.m_MinThroughDrill = int(0.3 * MM)
    ds.m_HoleClearance = int(0.25 * MM)
    ds.m_CopperEdgeClearance = int(0.3 * MM)
    pcbnew.ZONE_FILLER(board).Fill(board.Zones())
    pcbnew.SaveBoard(path, board)
    write_classes(path.replace(".kicad_pcb", ".kicad_pro"))
    return {"name": name, "path": path, "style": style, "density": density, "layers": layers, "parts": len(parts), "nets": len(nets), "size": [round(w, 1), round(h, 1)], "mcu": c.parts[0][1].split(":")[1]}


def write_classes(pro):
    try:
        with open(pro) as f:
            d = json.load(f)
    except (OSError, ValueError):
        d = {}
    base = {"bus_width": 12, "diff_pair_gap": 0.25, "diff_pair_via_gap": 0.25, "diff_pair_width": 0.2, "line_style": 0,
            "microvia_diameter": 0.3, "microvia_drill": 0.1, "pcb_color": "rgba(0, 0, 0, 0.000)", "priority": 2147483647,
            "schematic_color": "rgba(0, 0, 0, 0.000)", "tuning_profile": "", "wire_width": 6}
    classes = []
    for name, tw, cl, vd, vdr in (("Default", 0.2, 0.15, 0.6, 0.3), ("Power", 0.4, 0.2, 0.8, 0.4)):
        c = dict(base)
        c.update({"name": name, "track_width": tw, "clearance": cl, "via_diameter": vd, "via_drill": vdr})
        classes.append(c)
    d["net_settings"] = {"classes": classes, "meta": {"version": 5}, "net_colors": None, "netclass_assignments": None,
                         "netclass_patterns": [{"netclass": "Power", "pattern": p} for p in ("GND", "+3V3", "+5V")]}
    rules = d.setdefault("board", {}).setdefault("design_settings", {}).setdefault("rules", {})
    rules.update({"min_clearance": 0.15, "min_track_width": 0.15, "min_via_diameter": 0.5, "min_through_hole_diameter": 0.3,
                  "min_hole_clearance": 0.25, "min_copper_edge_clearance": 0.3, "min_via_annular_width": 0.1})
    with open(pro, "w") as f:
        json.dump(d, f, indent=2)


def drc_errors(path):
    out = path + ".pre-drc.json"
    subprocess.run(["kicad-cli", "pcb", "drc", "--severity-error", "--format", "json", "--output", out, path], capture_output=True)
    with open(out) as f:
        d = json.load(f)
    os.remove(out)
    return [v["type"] for v in d.get("violations", [])]


def main():
    out_dir = sys.argv[1]
    arg = lambda name, default: int(sys.argv[sys.argv.index(name) + 1]) if name in sys.argv else default
    count, seed = arg("--count", 24), arg("--seed", 1)
    os.makedirs(out_dir, exist_ok=True)
    lines = []
    s = seed
    while len(lines) < count:
        info = build(s, out_dir)
        s += 1
        if info is None:
            continue
        bad = drc_errors(info["path"])
        if bad:
            print("seed %d dropped: DRC before routing finds %s" % (s - 1, ", ".join(sorted(set(bad)))), file=sys.stderr)
            continue
        line = "%(name)s %(style)s density %(density)s, %(layers)d layers, %(parts)d parts, %(nets)d nets, %(size)s mm, %(mcu)s" % info
        print(line)
        lines.append(line)
    with open(os.path.join(out_dir, "corpus.txt"), "w") as f:
        f.write("\n".join(lines) + "\n")


main()
