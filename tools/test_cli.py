#!/usr/bin/env python3
"""`plumb place` and `plumb route` on a four-part circuit made here (a
header, a resistor, an LED, a capacitor: seconds a run), each case built to
force one behaviour a trial run found missing (2026-12-02):

  a bad intent file stops `place circuit.net` before any board is built;
  `place circuit.net --check` leaves a placed and routed board alone;
  placing again keeps the board that was there;
  routing a routed board keeps the unrouted copy, and says what was there;
  no room is ILLEGAL from `place` as from `place --check`;
  a `place` killed partway leaves its best complete size, ready to route.
  a circuit whose pins and symbols disagree is not built; `lookup` reads the library;
  `review` warns of floating inputs and open-drain outputs, and the intent file accepts what is meant.

    python3 tools/test_cli.py [path/to/plumb]
"""
import json
import os
import re
import signal
import subprocess
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))
PLUMB = sys.argv[1] if len(sys.argv) > 1 else os.path.join(HERE, "..", "target", "release", "plumb")
FAST = ["--time", "30", "--anneal", "20000", "--rounds", "1", "--threads", "2"]

NET = """(export (version "E")
  (components
    (comp (ref "J1") (value "IN") (footprint "Connector_PinHeader_2.54mm:PinHeader_1x03_P2.54mm_Vertical"))
    (comp (ref "R1") (value "1k") (footprint "Resistor_SMD:R_0603_1608Metric") (fields (field (name "LCSC") "C21190") (field (name "MPN") "0603WAF1001T5E") (field (name "Manufacturer") "UNI-ROYAL")))
    (comp (ref "D1") (value "LED") (footprint "LED_SMD:LED_0603_1608Metric") (fields (field (name "LCSC") "C2286")))
    (comp (ref "C1") (value "100n") (footprint "Capacitor_SMD:C_0603_1608Metric") (fields (field (name "LCSC") "C14663")))
  )
  (nets
    (net (code "1") (name "VIN") (node (ref "J1") (pin "1")) (node (ref "C1") (pin "1")))
    (net (code "2") (name "GND") (node (ref "J1") (pin "2")) (node (ref "C1") (pin "2")) (node (ref "D1") (pin "1")))
    (net (code "3") (name "SIG") (node (ref "J1") (pin "3")) (node (ref "R1") (pin "1")))
    (net (code "4") (name "LED_A") (node (ref "R1") (pin "2")) (node (ref "D1") (pin "2")))
  )
)
"""


# A 16 x 12 mm board, a ground pour on the bottom, a round ground pin (2.2 mm pad) at (9, 6) and
# another far off; a SIG track on the bottom passes over the pin, down its right, under it and away
# to the left, leaving the pour one way in: a 1.5 mm channel to the pin's left.
TWO_SIDED = """
import sys, pcbnew
MM = 1e6
b = pcbnew.BOARD()
b.SetCopperLayerCount(2)
v = lambda x, y: pcbnew.VECTOR2I(int(round((100 + x) * MM)), int(round((100 + y) * MM)))
net = pcbnew.NETINFO_ITEM(b, "+5V")
b.Add(net)
for a, c in (((0, 0), (20, 0)), ((20, 0), (20, 10)), ((20, 10), (0, 10)), ((0, 10), (0, 0))):
    s = pcbnew.PCB_SHAPE(b)
    s.SetShape(pcbnew.SHAPE_T_SEGMENT)
    s.SetStart(v(*a)); s.SetEnd(v(*c)); s.SetLayer(pcbnew.Edge_Cuts); s.SetWidth(int(0.05 * MM))
    b.Add(s)
for ref, layer, x in (("TP1", pcbnew.F_Cu, 4.0), ("TP2", pcbnew.B_Cu, 16.0)):
    fp = pcbnew.FOOTPRINT(b)
    fp.SetReference(ref)
    fp.Reference().SetVisible(False)
    fp.SetPosition(v(x, 5.0))
    b.Add(fp)
    p = pcbnew.PAD(fp)
    p.SetNumber("1")
    p.SetAttribute(pcbnew.PAD_ATTRIB_SMD)
    ls = pcbnew.LSET()
    ls.AddLayer(layer)
    p.SetLayerSet(ls)
    p.SetShape(layer, pcbnew.PAD_SHAPE_RECT)
    p.SetSize(layer, pcbnew.VECTOR2I(int(1.5 * MM), int(1.5 * MM)))
    p.SetPosition(v(x, 5.0))
    fp.Add(p)
    p.SetNet(net)
pcbnew.SaveBoard(sys.argv[1], b)
"""

HOLED = """
import sys, pcbnew
MM = 1e6
b = pcbnew.BOARD()
b.SetCopperLayerCount(2)
v = lambda x, y: pcbnew.VECTOR2I(int(round((100 + x) * MM)), int(round((100 + y) * MM)))
nets = {}
for name in ("A", "B"):
    nets[name] = pcbnew.NETINFO_ITEM(b, name)
    b.Add(nets[name])
for a, c in (((0, 0), (20, 0)), ((20, 0), (20, 10)), ((20, 10), (0, 10)), ((0, 10), (0, 0))):
    s = pcbnew.PCB_SHAPE(b)
    s.SetShape(pcbnew.SHAPE_T_SEGMENT)
    s.SetStart(v(*a)); s.SetEnd(v(*c)); s.SetLayer(pcbnew.Edge_Cuts); s.SetWidth(int(0.05 * MM))
    b.Add(s)
fp = pcbnew.FOOTPRINT(b)
fp.SetReference("J1")
fp.Reference().SetVisible(False)
fp.SetPosition(v(0, 0))
b.Add(fp)
def smd(num, x, y, net):
    p = pcbnew.PAD(fp)
    p.SetNumber(num)
    p.SetAttribute(pcbnew.PAD_ATTRIB_SMD)
    ls = pcbnew.LSET()
    ls.AddLayer(pcbnew.F_Cu)
    p.SetLayerSet(ls)
    p.SetShape(pcbnew.F_Cu, pcbnew.PAD_SHAPE_RECT)
    p.SetSize(pcbnew.F_Cu, pcbnew.VECTOR2I(int(0.8 * MM), int(0.8 * MM)))
    p.SetPosition(v(x, y))
    fp.Add(p)
    p.SetNet(nets[net])
def hole(x, y, size, drill, plated, clearance):
    p = pcbnew.PAD(fp)
    p.SetNumber("")
    p.SetAttribute(pcbnew.PAD_ATTRIB_PTH if plated else pcbnew.PAD_ATTRIB_NPTH)
    p.SetLayerSet(p.PTHMask() if plated else p.UnplatedHoleMask())
    p.SetShape(pcbnew.F_Cu, pcbnew.PAD_SHAPE_CIRCLE)
    p.SetSize(pcbnew.F_Cu, pcbnew.VECTOR2I(int(size * MM), int(size * MM)))
    p.SetDrillSize(pcbnew.VECTOR2I(int(drill * MM), int(drill * MM)))
    p.SetPosition(v(x, y))
    if clearance is not None:
        p.SetLocalClearance(int(clearance * MM))
    fp.Add(p)
smd("1", 3.0, 3.0, "A"); smd("2", 17.0, 3.0, "A")
smd("3", 3.0, 7.0, "B"); smd("4", 17.0, 7.0, "B")
# either side of A's straight way, 0.175 mm from a track down the middle: unplated holes with a
# sliver of copper round them (1.25 on a 1.2 drill)
hole(10.0, 2.1, 1.25, 1.2, False, None)
hole(10.0, 3.9, 1.25, 1.2, False, None)
# either side of B's, 0.15 mm from it: plated holes on no net, no ring, their own clearance set
# below zero (an old board's)
hole(10.0, 6.1, 1.3, 1.3, True, -0.099)
hole(10.0, 7.9, 1.3, 1.3, True, -0.099)
pcbnew.SaveBoard(sys.argv[1], b)
"""

FOOTED = """
import sys, pcbnew
MM = 1e6
b = pcbnew.BOARD()
b.SetCopperLayerCount(2)
v = lambda x, y: pcbnew.VECTOR2I(int(round((100 + x) * MM)), int(round((100 + y) * MM)))
net = pcbnew.NETINFO_ITEM(b, "A")
b.Add(net)
for a, c in (((0, 0), (20, 0)), ((20, 0), (20, 10)), ((20, 10), (0, 10)), ((0, 10), (0, 0))):
    s = pcbnew.PCB_SHAPE(b)
    s.SetShape(pcbnew.SHAPE_T_SEGMENT)
    s.SetStart(v(*a)); s.SetEnd(v(*c)); s.SetLayer(pcbnew.Edge_Cuts); s.SetWidth(int(0.05 * MM))
    b.Add(s)
def part(ref):
    fp = pcbnew.FOOTPRINT(b)
    fp.SetReference(ref)
    fp.Reference().SetVisible(False)
    fp.SetPosition(v(0, 0))
    b.Add(fp)
    return fp
def smd(fp, num, x, y, on):
    p = pcbnew.PAD(fp)
    p.SetNumber(num)
    p.SetAttribute(pcbnew.PAD_ATTRIB_SMD)
    ls = pcbnew.LSET()
    ls.AddLayer(pcbnew.F_Cu)
    p.SetLayerSet(ls)
    p.SetShape(pcbnew.F_Cu, pcbnew.PAD_SHAPE_RECT)
    p.SetSize(pcbnew.F_Cu, pcbnew.VECTOR2I(int(0.8 * MM), int(0.8 * MM)))
    p.SetPosition(v(x, y))
    fp.Add(p)
    if on is not None:
        p.SetNet(on)
j = part("J1")
smd(j, "1", 3.0, 5.0, net); smd(j, "2", 17.0, 5.0, net)
# a part whose clearance is set on the footprint, none on its pads: a pad on no net either side of
# A's straight way, each with its edge 0.4 mm from a track down the middle (the net class asks 0.2)
k = part("K1")
k.SetLocalClearance(int(0.6 * MM))
smd(k, "1", 10.0, 4.1, None); smd(k, "2", 10.0, 5.9, None)
pcbnew.SaveBoard(sys.argv[1], b)
"""

CHANNEL = """
import sys, pcbnew
MM = 1e6
b = pcbnew.BOARD()
b.SetCopperLayerCount(2)
v = lambda x, y: pcbnew.VECTOR2I(int(round((100 + x) * MM)), int(round((100 + y) * MM)))
net = pcbnew.NETINFO_ITEM(b, "A")
b.Add(net)
for a, c in (((0, 0), (20, 0)), ((20, 0), (20, 10)), ((20, 10), (0, 10)), ((0, 10), (0, 0))):
    s = pcbnew.PCB_SHAPE(b)
    s.SetShape(pcbnew.SHAPE_T_SEGMENT)
    s.SetStart(v(*a)); s.SetEnd(v(*c)); s.SetLayer(pcbnew.Edge_Cuts); s.SetWidth(int(0.05 * MM))
    b.Add(s)
def part(ref):
    fp = pcbnew.FOOTPRINT(b)
    fp.SetReference(ref)
    fp.Reference().SetVisible(False)
    fp.SetPosition(v(0, 0))
    b.Add(fp)
    return fp
def smd(fp, num, sides, x0, x1, y0, y1, on):
    p = pcbnew.PAD(fp)
    p.SetNumber(num)
    p.SetAttribute(pcbnew.PAD_ATTRIB_SMD)
    ls = pcbnew.LSET()
    for side in sides:
        ls.AddLayer(side)
    p.SetLayerSet(ls)
    p.SetShape(pcbnew.F_Cu, pcbnew.PAD_SHAPE_RECT)
    p.SetSize(pcbnew.F_Cu, pcbnew.VECTOR2I(int(round((x1 - x0) * MM)), int(round((y1 - y0) * MM))))
    p.SetPosition(v((x0 + x1) / 2, (y0 + y1) / 2))
    fp.Add(p)
    if on is not None:
        p.SetNet(on)
F, B = pcbnew.F_Cu, pcbnew.B_Cu
j = part("J1")
smd(j, "1", (F,), 2.6, 3.4, 4.6, 5.4, net)
smd(j, "2", (B,), 16.6, 17.4, 4.6, 5.4, net)
# a wall of copper on no net across the board on both sides, with one channel through it, WIDTH mm
# wide; the channel is shut on the front at its right end and on the back at its left, so A changes
# sides inside it. The default class's via is 0.6 mm at 0.2 mm clearance: it needs a channel of 1 mm
w = part("W1")
half = float(sys.argv[2]) / 2
smd(w, "", (F, B), 8.0, 12.0, 0.6, 5.0 - half, None)
smd(w, "", (F, B), 8.0, 12.0, 5.0 + half, 9.4, None)
smd(w, "", (F,), 11.3, 12.0, 4.75, 5.25, None)
smd(w, "", (B,), 8.0, 8.7, 4.75, 5.25, None)
pcbnew.SaveBoard(sys.argv[1], b)
"""

SLOTTED = """
import sys, pcbnew
MM = 1e6
b = pcbnew.BOARD()
b.SetCopperLayerCount(2)
v = lambda x, y: pcbnew.VECTOR2I(int(round((100 + x) * MM)), int(round((100 + y) * MM)))
nets = {}
for name in ("A", "B", "C"):
    nets[name] = pcbnew.NETINFO_ITEM(b, name)
    b.Add(nets[name])
for a, c in (((0, 0), (20, 0)), ((20, 0), (20, 10)), ((20, 10), (0, 10)), ((0, 10), (0, 0))):
    s = pcbnew.PCB_SHAPE(b)
    s.SetShape(pcbnew.SHAPE_T_SEGMENT)
    s.SetStart(v(*a)); s.SetEnd(v(*c)); s.SetLayer(pcbnew.Edge_Cuts); s.SetWidth(int(0.05 * MM))
    b.Add(s)
fp = pcbnew.FOOTPRINT(b)
fp.SetReference("U1")
fp.Reference().SetVisible(False)
fp.SetPosition(v(0, 0))
b.Add(fp)
for num, (x, y, net) in enumerate(((8.6, 5.0, "A"), (3.0, 5.0, "A"), (11.4, 5.0, "B"), (17.0, 5.0, "B"), (8.6, 3.5, "C"), (11.4, 3.5, "C")), 1):
    p = pcbnew.PAD(fp)
    p.SetNumber(str(num))
    p.SetAttribute(pcbnew.PAD_ATTRIB_SMD)
    ls = pcbnew.LSET()
    ls.AddLayer(pcbnew.F_Cu)
    p.SetLayerSet(ls)
    p.SetShape(pcbnew.F_Cu, pcbnew.PAD_SHAPE_RECT)
    p.SetSize(pcbnew.F_Cu, pcbnew.VECTOR2I(int(0.6 * MM), int(0.6 * MM)))
    p.SetPosition(v(x, y))
    fp.Add(p)
    p.SetNet(nets[net])
# an unplated slot 1 mm wide and 7 mm long, upright, between the two rows of pads
p = pcbnew.PAD(fp)
p.SetNumber("")
p.SetAttribute(pcbnew.PAD_ATTRIB_NPTH)
p.SetLayerSet(p.UnplatedHoleMask())
p.SetShape(pcbnew.F_Cu, pcbnew.PAD_SHAPE_OVAL)
p.SetSize(pcbnew.F_Cu, pcbnew.VECTOR2I(int(1.0 * MM), int(7.0 * MM)))
p.SetDrillShape(pcbnew.PAD_DRILL_SHAPE_OBLONG)
p.SetDrillSize(pcbnew.VECTOR2I(int(1.0 * MM), int(7.0 * MM)))
p.SetPosition(v(10.0, 5.0))
fp.Add(p)
pcbnew.SaveBoard(sys.argv[1], b)
"""

TOUCHING = """
import sys, pcbnew
MM = 1e6
b = pcbnew.BOARD()
b.SetCopperLayerCount(2)
v = lambda x, y: pcbnew.VECTOR2I(int(round((100 + x) * MM)), int(round((100 + y) * MM)))
net = pcbnew.NETINFO_ITEM(b, "N")
b.Add(net)
for a, c in (((0, 0), (20, 0)), ((20, 0), (20, 14)), ((20, 14), (0, 14)), ((0, 14), (0, 0))):
    s = pcbnew.PCB_SHAPE(b)
    s.SetShape(pcbnew.SHAPE_T_SEGMENT)
    s.SetStart(v(*a)); s.SetEnd(v(*c)); s.SetLayer(pcbnew.Edge_Cuts); s.SetWidth(int(0.05 * MM))
    b.Add(s)
# three round pads 1.9 mm across in a column: the first two just touch, the third is 0.02 mm
# from the second; and a fourth across the board
for k, (x, y) in enumerate(((5.0, 3.0), (5.0, 4.9), (5.0, 6.82), (15.0, 3.0))):
    fp = pcbnew.FOOTPRINT(b)
    fp.SetReference("P%d" % (k + 1))
    fp.Reference().SetVisible(False)
    fp.SetPosition(v(x, y))
    b.Add(fp)
    p = pcbnew.PAD(fp)
    p.SetNumber("1")
    p.SetAttribute(pcbnew.PAD_ATTRIB_SMD)
    ls = pcbnew.LSET()
    ls.AddLayer(pcbnew.F_Cu)
    p.SetLayerSet(ls)
    p.SetShape(pcbnew.F_Cu, pcbnew.PAD_SHAPE_CIRCLE)
    p.SetSize(pcbnew.F_Cu, pcbnew.VECTOR2I(int(1.9 * MM), int(1.9 * MM)))
    p.SetPosition(v(x, y))
    fp.Add(p)
    p.SetNet(net)
pcbnew.SaveBoard(sys.argv[1], b)
"""

BOTH_SIDES = """
import sys, pcbnew
MM = 1e6
b = pcbnew.BOARD()
b.SetCopperLayerCount(2)
v = lambda x, y: pcbnew.VECTOR2I(int(round((100 + x) * MM)), int(round((100 + y) * MM)))
net = pcbnew.NETINFO_ITEM(b, "N")
b.Add(net)
for a, c in (((0, 0), (20, 0)), ((20, 0), (20, 10)), ((20, 10), (0, 10)), ((0, 10), (0, 0))):
    s = pcbnew.PCB_SHAPE(b)
    s.SetShape(pcbnew.SHAPE_T_SEGMENT)
    s.SetStart(v(*a)); s.SetEnd(v(*c)); s.SetLayer(pcbnew.Edge_Cuts); s.SetWidth(int(0.05 * MM))
    b.Add(s)
# a surface pad with copper on both sides and no hole (an edge connector's), and a pad of its net
# on the back either side of it
for ref, sides, x, w, h in (("J1", (pcbnew.F_Cu, pcbnew.B_Cu), 10.0, 4.0, 1.5), ("TP1", (pcbnew.B_Cu,), 3.0, 0.8, 0.8), ("TP2", (pcbnew.B_Cu,), 17.0, 0.8, 0.8)):
    fp = pcbnew.FOOTPRINT(b)
    fp.SetReference(ref)
    fp.Reference().SetVisible(False)
    fp.SetPosition(v(x, 5.0))
    b.Add(fp)
    p = pcbnew.PAD(fp)
    p.SetNumber("1")
    p.SetAttribute(pcbnew.PAD_ATTRIB_SMD)
    ls = pcbnew.LSET()
    for side in sides:
        ls.AddLayer(side)
    p.SetLayerSet(ls)
    p.SetShape(pcbnew.F_Cu, pcbnew.PAD_SHAPE_RECT)
    p.SetSize(pcbnew.F_Cu, pcbnew.VECTOR2I(int(w * MM), int(h * MM)))
    p.SetPosition(v(x, 5.0))
    fp.Add(p)
    p.SetNet(net)
pcbnew.SaveBoard(sys.argv[1], b)
"""

MASKED = """
import sys, pcbnew
MM = 1e6
b = pcbnew.BOARD()
b.SetCopperLayerCount(2)
v = lambda x, y: pcbnew.VECTOR2I(int(round((100 + x) * MM)), int(round((100 + y) * MM)))
net = pcbnew.NETINFO_ITEM(b, "N")
b.Add(net)
for a, c in (((0, 0), (20, 0)), ((20, 0), (20, 10)), ((20, 10), (0, 10)), ((0, 10), (0, 0))):
    s = pcbnew.PCB_SHAPE(b)
    s.SetShape(pcbnew.SHAPE_T_SEGMENT)
    s.SetStart(v(*a)); s.SetEnd(v(*c)); s.SetLayer(pcbnew.Edge_Cuts); s.SetWidth(int(0.05 * MM))
    b.Add(s)
for ref, x in (("TP1", 4.0), ("TP2", 16.0)):
    fp = pcbnew.FOOTPRINT(b)
    fp.SetReference(ref)
    fp.Reference().SetVisible(False)
    fp.SetPosition(v(x, 5.0))
    b.Add(fp)
    p = pcbnew.PAD(fp)
    p.SetNumber("1")
    p.SetAttribute(pcbnew.PAD_ATTRIB_SMD)
    ls = pcbnew.LSET()
    ls.AddLayer(pcbnew.F_Cu)
    p.SetLayerSet(ls)
    p.SetShape(pcbnew.F_Cu, pcbnew.PAD_SHAPE_RECT)
    p.SetSize(pcbnew.F_Cu, pcbnew.VECTOR2I(int(0.8 * MM), int(0.8 * MM)))
    p.SetPosition(v(x, 5.0))
    fp.Add(p)
    p.SetNet(net)
# an opening drawn in the front solder mask across the straight way between the two pads
s = pcbnew.PCB_SHAPE(b)
s.SetShape(pcbnew.SHAPE_T_RECT)
s.SetStart(v(9, 3)); s.SetEnd(v(11, 7)); s.SetLayer(pcbnew.F_Mask); s.SetFilled(True); s.SetWidth(0)
b.Add(s)
pcbnew.SaveBoard(sys.argv[1], b)
"""

BOXED = """
import sys, pcbnew
MM = 1e6
b = pcbnew.BOARD()
b.SetCopperLayerCount(2)
v = lambda x, y: pcbnew.VECTOR2I(int(round((100 + x) * MM)), int(round((100 + y) * MM)))
nets = {}
for name in ("GND", "SIG"):
    nets[name] = pcbnew.NETINFO_ITEM(b, name)
    b.Add(nets[name])
for a, c in (((0, 0), (16, 0)), ((16, 0), (16, 12)), ((16, 12), (0, 12)), ((0, 12), (0, 0))):
    s = pcbnew.PCB_SHAPE(b)
    s.SetShape(pcbnew.SHAPE_T_SEGMENT)
    s.SetStart(v(*a)); s.SetEnd(v(*c)); s.SetLayer(pcbnew.Edge_Cuts); s.SetWidth(int(0.05 * MM))
    b.Add(s)
def part(ref):
    fp = pcbnew.FOOTPRINT(b)
    fp.SetReference(ref)
    fp.Reference().SetVisible(False)
    fp.SetPosition(v(0, 0))
    b.Add(fp)
    return fp
def pin(fp, num, x, y, size, drill, net):
    p = pcbnew.PAD(fp)
    p.SetNumber(num)
    p.SetAttribute(pcbnew.PAD_ATTRIB_PTH)
    p.SetLayerSet(p.PTHMask())
    p.SetShape(pcbnew.F_Cu, pcbnew.PAD_SHAPE_CIRCLE)
    p.SetSize(pcbnew.F_Cu, pcbnew.VECTOR2I(int(size * MM), int(size * MM)))
    p.SetDrillSize(pcbnew.VECTOR2I(int(drill * MM), int(drill * MM)))
    p.SetPosition(v(x, y))
    fp.Add(p)
    p.SetNet(nets[net])
def smd(fp, num, x, y, net):
    p = pcbnew.PAD(fp)
    p.SetNumber(num)
    p.SetAttribute(pcbnew.PAD_ATTRIB_SMD)
    ls = pcbnew.LSET()
    ls.AddLayer(pcbnew.B_Cu)
    p.SetLayerSet(ls)
    p.SetShape(pcbnew.B_Cu, pcbnew.PAD_SHAPE_RECT)
    p.SetSize(pcbnew.B_Cu, pcbnew.VECTOR2I(int(0.6 * MM), int(0.6 * MM)))
    p.SetPosition(v(x, y))
    fp.Add(p)
    p.SetNet(nets[net])
j = part("J1")
pin(j, "1", 9.0, 6.0, 2.2, 1.5, "GND")
pin(j, "2", 2.5, 9.5, 1.7, 1.0, "GND")
x = part("X1")
way = [(2.0, 4.58), (10.42, 4.58), (10.42, 7.42), (8.37, 7.42), (7.05, 6.1), (2.0, 6.1)]
smd(x, "1", *way[0], "SIG")
smd(x, "2", *way[-1], "SIG")
for a, c in zip(way, way[1:]):
    t = pcbnew.PCB_TRACK(b)
    t.SetStart(v(*a)); t.SetEnd(v(*c)); t.SetWidth(int(0.2 * MM)); t.SetLayer(pcbnew.B_Cu); t.SetNet(nets["SIG"])
    b.Add(t)
z = pcbnew.ZONE(b)
z.SetLayer(pcbnew.B_Cu)
z.SetNet(nets["GND"])
ol = z.Outline()
ol.NewOutline()
for px, py in ((0, 0), (16, 0), (16, 12), (0, 12)):
    ol.Append(int((100 + px) * MM), int((100 + py) * MM))
z.SetPadConnection(pcbnew.ZONE_CONNECTION_THERMAL)
z.SetThermalReliefSpokeWidth(int(0.3 * MM))
z.SetThermalReliefGap(int(0.3 * MM))
z.SetMinThickness(int(0.2 * MM))
z.SetLocalClearance(int(0.2 * MM))
b.Add(z)
pcbnew.SaveBoard(sys.argv[1], b)
"""


# A 20 x 14 mm board and two two-pin through-hole parts drawn one on the other beside it (as parts lie
# before they are placed), pin 1 to pin 1 and pin 2 to pin 2.
STACKED = """
import sys, pcbnew
MM = 1e6
b = pcbnew.BOARD()
b.SetCopperLayerCount(2)
v = lambda x, y: pcbnew.VECTOR2I(int(round((100 + x) * MM)), int(round((100 + y) * MM)))
nets = {}
for name in ("A", "B"):
    nets[name] = pcbnew.NETINFO_ITEM(b, name)
    b.Add(nets[name])
for a, c in (((0, 0), (20, 0)), ((20, 0), (20, 14)), ((20, 14), (0, 14)), ((0, 14), (0, 0))):
    s = pcbnew.PCB_SHAPE(b)
    s.SetShape(pcbnew.SHAPE_T_SEGMENT)
    s.SetStart(v(*a)); s.SetEnd(v(*c)); s.SetLayer(pcbnew.Edge_Cuts); s.SetWidth(int(0.05 * MM))
    b.Add(s)
for ref in ("J1", "J2"):
    fp = pcbnew.FOOTPRINT(b)
    fp.SetReference(ref)
    fp.Reference().SetVisible(False)
    fp.SetPosition(v(30, 5))
    b.Add(fp)
    for num, dy, net in (("1", 0.0, "A"), ("2", 2.54, "B")):
        p = pcbnew.PAD(fp)
        p.SetNumber(num)
        p.SetAttribute(pcbnew.PAD_ATTRIB_PTH)
        p.SetLayerSet(p.PTHMask())
        p.SetShape(pcbnew.F_Cu, pcbnew.PAD_SHAPE_CIRCLE)
        p.SetSize(pcbnew.F_Cu, pcbnew.VECTOR2I(int(1.7 * MM), int(1.7 * MM)))
        p.SetDrillSize(pcbnew.VECTOR2I(int(1.0 * MM), int(1.0 * MM)))
        p.SetPosition(v(30, 5 + dy))
        fp.Add(p)
        p.SetNet(nets[net])
pcbnew.SaveBoard(sys.argv[1], b)
"""


# An LM393 comparator (KiCad's Comparator:LM393, open-collector outputs): one half compares SENSE with
# a divider's REF and drives OUT to the header with no pull-up; the other half is left open.
COMPARATOR = """(export (version "E")
  (components
    (comp (ref "J1") (value "IO") (footprint "Connector_PinHeader_2.54mm:PinHeader_1x04_P2.54mm_Vertical"))
    (comp (ref "U1") (value "LM393") (footprint "Package_SO:SOIC-8_3.9x4.9mm_P1.27mm") (libsource (lib "Comparator") (part "LM393")))
    (comp (ref "R1") (value "10k") (footprint "Resistor_SMD:R_0603_1608Metric"))
    (comp (ref "R2") (value "10k") (footprint "Resistor_SMD:R_0603_1608Metric"))
    (comp (ref "C1") (value "100n") (footprint "Capacitor_SMD:C_0603_1608Metric"))
  )
  (nets
    (net (code "1") (name "+5V") (node (ref "J1") (pin "1")) (node (ref "U1") (pin "8") (pinfunction "V+")) (node (ref "C1") (pin "1")) (node (ref "R1") (pin "1")))
    (net (code "2") (name "GND") (node (ref "J1") (pin "2")) (node (ref "U1") (pin "4") (pinfunction "V-")) (node (ref "C1") (pin "2")) (node (ref "R2") (pin "2")))
    (net (code "3") (name "REF") (node (ref "U1") (pin "2") (pinfunction "-")) (node (ref "R1") (pin "2")) (node (ref "R2") (pin "1")))
    (net (code "4") (name "OUT") (node (ref "U1") (pin "1")) (node (ref "J1") (pin "3")))
    (net (code "5") (name "SENSE") (node (ref "U1") (pin "3") (pinfunction "+")) (node (ref "J1") (pin "4")))
  )
)
"""


def intent(width=16, height=12, shrink=False, extra=""):
    return "[board]\nwidth = %s\nheight = %s\nlayers = 2\n%s\n%s" % (
        width, height, "shrink = true\nstep = 1.0\nmin_width = 10\nmin_height = 12\n" if shrink else "", extra)


def tracks(path):
    return open(path, encoding="utf-8").read().count("(segment") if os.path.exists(path) else None


def main():
    # the boards stay there to look at; each run writes over the last
    root = os.path.join(tempfile.gettempdir(), "plumb-cli-test")
    bad = 0

    def check(ok, what):
        nonlocal bad
        print(("ok    " if ok else "FAIL  ") + what)
        bad += 0 if ok else 1

    def folder(name, **kw):
        d = os.path.join(root, name)
        os.makedirs(d, exist_ok=True)
        for f in os.listdir(d):
            p = os.path.join(d, f)
            if os.path.isfile(p):
                os.replace(p, os.path.join(tempfile.gettempdir(), "plumb-cli-test-old-" + f))
        open(os.path.join(d, "blink.net"), "w").write(NET)
        open(os.path.join(d, "blink.intent.toml"), "w").write(intent(**kw))
        return d

    def plumb(d, *args):
        r = subprocess.run([PLUMB, *args], cwd=d, capture_output=True, text=True)
        last = r.stdout.strip().splitlines()[-1] if r.stdout.strip() else ""
        return r.returncode, last, r.stdout + r.stderr

    # 1. an intent file with a key plumb does not know: stopped before the board is built
    d = folder("bad-intent", extra="[bord]\nwidth = 3\n")
    code, last, err = plumb(d, "place", "blink.net", *FAST)
    check(code == 2 and not os.path.exists(os.path.join(d, "blink.kicad_pcb")), "bad intent: exit 2 and no board built (exit %d, board %s)" % (code, os.path.exists(os.path.join(d, "blink.kicad_pcb"))))
    said = [l for l in err.splitlines() if l.startswith("ERROR")]
    check("intent file" in err and "constraints file" not in err, "bad intent: the message says intent file (%s)" % (said[0][:90] if said else last))

    # 1b. [limits] with a key that is no limit, or a size that is none: stopped the same way
    for what, text in (("a key that is no limit", "[limits]\nmin_track = 0.2\n"), ("a negative size", "[limits]\nmin_clearance = -0.2\n")):
        d = folder("bad-limits", extra=text)
        code, last, err = plumb(d, "place", "blink.net", *FAST)
        check(code == 2 and not os.path.exists(os.path.join(d, "blink.kicad_pcb")) and ("min_track" in err or "min_clearance" in err), "bad limits, %s: exit 2, no board built, and the key is named (exit %d: %s)" % (what, code, [l for l in err.splitlines() if l.startswith("ERROR")][:1]))

    # 1c. a part whose own pads are closer than the default clearance (KiCad's VSSOP-8 at 0.5 mm pitch:
    # pads 0.15 mm apart, the default clearance 0.2): refused before any search, the pairs named as
    # KiCad's DRC would find them (two pads of one net are not a pair; pads on no net are); with the
    # default class's clearance set to 0.15 it is placed, and KiCad passes the board
    vssop = """(export (version "E")
  (components
    (comp (ref "J1") (value "IN") (footprint "Connector_PinHeader_2.54mm:PinHeader_1x05_P2.54mm_Vertical"))
    (comp (ref "U1") (value "GATE") (footprint "Package_SO:VSSOP-8_2.3x2mm_P0.5mm"))
  )
  (nets
    (net (code "1") (name "A") (node (ref "J1") (pin "1")) (node (ref "U1") (pin "1")) (node (ref "U1") (pin "2")))
    (net (code "2") (name "B") (node (ref "J1") (pin "2")) (node (ref "U1") (pin "3")))
    (net (code "3") (name "GND") (node (ref "J1") (pin "3")) (node (ref "U1") (pin "4")))
    (net (code "4") (name "C") (node (ref "J1") (pin "4")) (node (ref "U1") (pin "5")))
    (net (code "5") (name "VCC") (node (ref "J1") (pin "5")) (node (ref "U1") (pin "8")))
  )
)
"""
    d = folder("own-pads", width=20, height=16)
    open(os.path.join(d, "blink.net"), "w").write(vssop)
    code, last, err = plumb(d, "place", "blink.net", "--check")
    check(last.startswith("ILLEGAL") and "5 pairs: 2 and 3, 3 and 4, 5 and 6, 6 and 7, 7 and 8" in last and "0.15 mm or less" in last,
          "own pads: a part whose pads are closer than the clearance is refused before any search, the pairs named (%s)" % last[:170])
    d = folder("own-pads-met", width=20, height=16, extra='[[netclass]]\nname = "Default"\nclearance = 0.15\n')
    open(os.path.join(d, "blink.net"), "w").write(vssop)
    code, last, err = plumb(d, "place", "blink.net", *FAST)
    check(code == 0 and last.startswith("COMPLETE"), "own pads: with the default class's clearance at 0.15 mm the board is placed and KiCad passes it (exit %d: %s)" % (code, last[:110]))

    # 1c2. a footprint that fails the board's hole clearance on its own (KiCad's HCTL USB-C socket: four
    # pads 0.185 mm from its locating holes, the hole clearance 0.2): refused before any search, and said
    # to be the footprint's own, which no placement changes
    usbc = """(export (version "E")
  (components
    (comp (ref "J1") (value "USB") (footprint "Connector_USB:USB_C_Receptacle_HCTL_HC-TYPE-C-16P-01A"))
    (comp (ref "R1") (value "5k1") (footprint "Resistor_SMD:R_0603_1608Metric"))
  )
  (nets
    (net (code "1") (name "GND") (node (ref "J1") (pin "A1")) (node (ref "J1") (pin "B12")) (node (ref "J1") (pin "A12")) (node (ref "J1") (pin "B1")) (node (ref "J1") (pin "SH")) (node (ref "R1") (pin "2")))
    (net (code "2") (name "VBUS") (node (ref "J1") (pin "A4")) (node (ref "J1") (pin "B9")) (node (ref "J1") (pin "A9")) (node (ref "J1") (pin "B4")))
    (net (code "3") (name "CC1") (node (ref "J1") (pin "A5")) (node (ref "R1") (pin "1")))
  )
)
"""
    d = folder("own-holes", width=20, height=16)
    open(os.path.join(d, "blink.net"), "w").write(usbc)
    code, last, err = plumb(d, "place", "blink.net", "--check", "--fab", "jlcpcb")
    check(last.startswith("ILLEGAL") and "inside this one footprint 4 pads (A1, A12, B1, B12)" in last and "Change the footprint, not the placement" in last and "own pads stand closer" not in last,
          "own holes: a footprint whose pads are too near its own holes for the maker is refused before any search (%s)" % last[:200])

    # 1c2a. a footprint with holes under the board's least hole (a pin header's 1.0 mm holes on a
    # board that asks 1.2) is refused the same way: KiCad's DRC fails each wherever the part stands
    # (the via is given room for a hole that size, or the rules are refused before the check)
    d = folder("small-holes", width=20, height=16, extra="[limits]\nmin_through_hole_diameter = 1.2\nmin_via_diameter = 1.5\n")
    open(os.path.join(d, "blink.net"), "w").write(NET)
    code, last, err = plumb(d, "place", "blink.net", "--check")
    check(last.startswith("ILLEGAL") and "J1 has 3 holes of 1.00 mm (pads 1, 2, 3)" in last and "1.20 mm" in last and "drill out of range" in last,
          "small holes: a footprint whose holes are under the board's least hole is refused before any search (%s)" % last[:200])

    # 1c2a2. two nets that read as a pair and are not named as KiCad names one are said by the
    # check, before any routing; named as one, nothing is said
    for a, b, said in (("X_DP", "X_DM", True), ("X+", "X-", False)):
        d = folder("pair-names", width=20, height=14)
        open(os.path.join(d, "blink.net"), "w").write(NET.replace('"SIG"', '"%s"' % a).replace('"LED_A"', '"%s"' % b))
        code, last, err = plumb(d, "place", "blink.net", "--check")
        notes = json.load(open(os.path.join(d, "blink.place.json"))).get("notes", []) if os.path.exists(os.path.join(d, "blink.place.json")) else []
        check(last.startswith("LEGAL") and (("%s and %s will be routed each alone" % (a, b)) in last) == said and any("read as a pair and are not named as KiCad names one" in n for n in notes) == said,
              "pairs: %s and %s, %s as a pair: the check %s (%s)" % (a, b, "not named" if said else "named", "says so before any routing" if said else "says nothing of it", last[:150]))

    # 1c2b. a footprint file with a drawing item KiCad cannot read (a maker's arc with NaN for its
    # middle): built without that item, with a note naming the file and the line; a footprint that
    # is not in its library is said to be missing, with the names that are there
    nan = """(export (version "E")
  (components
    (comp (ref "R1") (value "1k") (footprint "mine:R_bad"))
    (comp (ref "R2") (value "1k") (footprint "Resistor_SMD:R_0603_1608Metric"))
  )
  (nets
    (net (code "1") (name "A") (node (ref "R1") (pin "1")) (node (ref "R2") (pin "1")))
    (net (code "2") (name "B") (node (ref "R1") (pin "2")) (node (ref "R2") (pin "2")))
  )
)
"""
    d = folder("unreadable-footprint", width=12, height=10)
    os.makedirs(os.path.join(d, "mine.pretty"), exist_ok=True)
    open(os.path.join(d, "fp-lib-table"), "w").write('(fp_lib_table\n  (version 7)\n  (lib (name "mine")(type "KiCad")(uri "${KIPRJMOD}/mine.pretty")(options "")(descr ""))\n)\n')
    open(os.path.join(d, "mine.pretty", "R_bad.kicad_mod"), "w").write("""(footprint "R_bad" (version 20240108) (generator "test") (layer "F.Cu") (attr smd)
  (fp_line (start -1.5 -0.8) (end 1.5 -0.8) (stroke (width 0.05) (type solid)) (layer "F.CrtYd"))
  (fp_line (start 1.5 -0.8) (end 1.5 0.8) (stroke (width 0.05) (type solid)) (layer "F.CrtYd"))
  (fp_line (start 1.5 0.8) (end -1.5 0.8) (stroke (width 0.05) (type solid)) (layer "F.CrtYd"))
  (fp_line (start -1.5 0.8) (end -1.5 -0.8) (stroke (width 0.05) (type solid)) (layer "F.CrtYd"))
  (fp_arc (start 0 0) (mid NaN NaN) (end 1 1) (stroke (width 0.12) (type solid)) (layer "F.SilkS"))
  (pad "1" smd rect (at -0.8 0) (size 0.8 0.9) (layers "F.Cu" "F.Paste" "F.Mask"))
  (pad "2" smd rect (at 0.8 0) (size 0.8 0.9) (layers "F.Cu" "F.Paste" "F.Mask"))
)
""")
    open(os.path.join(d, "blink.net"), "w").write(nan)
    code, last, err = plumb(d, "place", "blink.net", "--check")
    said = [l for l in err.splitlines() if "R_bad" in l]
    check(last.startswith("LEGAL") and any("cannot read" in l and "line 6" in l for l in said),
          "unreadable footprint: built without the item KiCad cannot read, and the file and line said (%s; %s)" % (last[:60], said[0][:200] if said else err[-200:]))
    open(os.path.join(d, "blink.net"), "w").write(nan.replace("mine:R_bad", "mine:R_bod"))
    code, last, err = plumb(d, "place", "blink.net", "--check")
    said = [l for l in err.splitlines() if "R_bod" in l]
    check(code != 0 and any("has no file R_bod.kicad_mod" in l and "R_bad" in l for l in said), "missing footprint: said to be missing, with what the library has (%s)" % (said[0][:220] if said else err[-200:]))

    # 1c3. a row of pins held to an edge lies along it (KiCad draws a header upright, and on the bottom
    # edge it came out standing across the edge), its pins labelled on the side that is on the board
    d = folder("edge-along", width=22, height=14, extra='[[edge]]\nside = "bottom"\nparts = ["J1"]\n')
    code, last, err = plumb(d, "place", "blink.net", *FAST)
    try:
        rep = json.load(open(os.path.join(d, "blink.place.json")))
    except (OSError, ValueError):
        rep = {}
    j1 = (rep.get("parts") or {}).get("J1") or [0, 0, 0]
    silk = (rep.get("route") or {}).get("silk") or {}
    check(code == 0 and last.startswith("COMPLETE") and j1[2] % 180 == 90 and any("length along its edge" in n for n in rep.get("notes") or []),
          "edge: a header on the bottom edge lies along it, and a note says it was turned (J1 %s: %s)" % (j1, last[:60]))
    check([x["part"] for x in silk.get("labelled", [])] == ["J1"], "edge: and its pins are labelled, the room kept on the side that is on the board (%s)" % {k: silk.get(k) for k in ("labelled", "not_labelled")})

    # 1c4. a near rule nearer than the two parts can ever stand is refused with how near they can,
    # and that much has room
    d = folder("near-least", extra='[[near]]\npart = "C1"\nto = "J1.1"\nwithin = 0.5\n')
    code, last, err = plumb(d, "place", "blink.net", "--check")
    m = re.search(r"C1 is held within 0\.5 mm of J1\.1, and the two can stand no nearer than ([0-9.]+) mm with nothing else on the board: a `within` of ([0-9.]+) or more can be met", last)
    check(last.startswith("ILLEGAL") and m is not None and "mm long" not in last, "near: a near rule nearer than the parts can stand says how near they can (%s)" % last[-230:])
    d = folder("near-least", extra='[[near]]\npart = "C1"\nto = "J1.1"\nwithin = %s\n' % (m.group(2) if m else "9"))
    code, last, err = plumb(d, "place", "blink.net", "--check")
    check(m is not None and last.startswith("LEGAL"), "near: and the `within` it names has room (%s)" % last[:80])

    # 1d. lookup: a search that finds nothing says what the words find for less, and a footprint's
    # answer gives its courtyard and its keep-out
    r = subprocess.run([PLUMB, "lookup", "footprint", "SW_SPST", "TS-1187"], capture_output=True, text=True)
    check(r.returncode == 1 and '"ts-1187" (this word alone)' in r.stdout and "SW_Push_1P1T_XKB_TS-1187A" in r.stdout, "lookup: nothing holds every word, and the part number alone is shown to find it (%s)" % r.stdout.splitlines()[:3])
    r = subprocess.run([PLUMB, "lookup", "footprint", "Battery:BatteryHolder_MYOUNG_BS-07-A1BJ001_CR2032"], capture_output=True, text=True)
    check(r.returncode == 0 and "(27.41 x 24.33 mm)" in r.stdout, "lookup: a courtyard drawn in arcs is measured to where the arcs reach (%s)" % r.stdout.splitlines()[2:3])
    r = subprocess.run([PLUMB, "lookup", "footprint", "RF_Module:ESP32-C3-WROOM-02"], capture_output=True, text=True)
    check(r.returncode == 0 and "courtyard -14.25, -18.35 to 14.25, 7.15" in r.stdout and "keep-out at its top on every copper layer: no tracks, vias, pads, copperpour, footprints" in r.stdout,
          "lookup: a module's footprint gives its courtyard and its antenna keep-out, and which side it lies on (%s)" % r.stdout.splitlines()[2:4])

    # 1e. a part given its place ([[at]]: the middle of its courtyard, mm from the board's top-left
    # corner) stands there, turned as asked; parts kept apart ([[apart]]) are that far apart; and a
    # place off the board stops the job
    d = folder("at-apart", extra='[[at]]\npart = "D1"\nx = 12.0\ny = 3.0\nrotation = 90\n[[at]]\npart = "R1"\nx = 12.0\ny = 9.0\n[[apart]]\nparts = ["C1"]\nfrom = ["D1", "R1"]\nat_least = 2.0\n')
    code, last, err = plumb(d, "place", "blink.net", *FAST)
    try:
        rep = json.load(open(os.path.join(d, "blink.place.json")))
    except (OSError, ValueError):
        rep = {}
    parts = rep.get("parts") or {}
    d1, r1 = parts.get("D1") or [0, 0, 0], parts.get("R1") or [0, 0, 0]
    check(code == 0 and last.startswith("COMPLETE") and abs(d1[0] - r1[0]) < 1e-6 and abs((r1[1] - d1[1]) - 6.0) < 1e-6 and d1[2] == 90.0 and r1[2] == 0.0,
          "at: two parts stand where they were put, 6 mm apart down the board, one turned 90 (D1 %s, R1 %s: %s)" % (d1, r1, last[:60]))
    # the check says where pad 1 of a part given a rotation lands, before anything is placed: an
    # LED drawn with pad 1 on its left, turned 90 as KiCad turns, has it below its middle
    code, last, err = plumb(d, "place", "blink.net", "--check", "--report", "blink.check.json")
    try:
        turned = json.load(open(os.path.join(d, "blink.check.json"))).get("turned_parts") or []
    except (OSError, ValueError):
        turned = []
    check(code == 0 and [(t["part"], t["side"], t["from_its_middle"]) for t in turned] == [("D1", "front", "bottom")], "at: the check says where pad 1 of a turned part lands (%s)" % turned)
    try:
        first = list(json.load(open(os.path.join(d, "blink.check.json"))))[:1]
    except (OSError, ValueError):
        first = []
    check(first == ["verdict"], "the check's saved report starts with its verdict (%s)" % first)
    apart = rep.get("apart") or []
    check(len(apart) == 2 and all(a["mm"] >= a["at_least"] - 1e-6 for a in apart), "apart: the capacitor stands at least 2 mm from each of them, and the report says how far (%s)" % apart)
    d = folder("at-off", extra='[[at]]\npart = "D1"\nx = 40.0\ny = 3.0\n')
    code, last, err = plumb(d, "place", "blink.net", *FAST)
    check(code == 2 and "off the board" in (last + err), "at: a place off the board stops the job and says so (exit %d: %s)" % (code, (last or err.strip().splitlines()[-1])[:120]))

    # 1e2. a grid: three parts in a row at 4 mm, centred on a 30 x 12 board, from a netlist
    d = folder("grid", width=30, height=12, extra='[[grid]]\nparts = ["R1", "D1", "C1"]\ncols = 3\npitch = 4.0\n')
    code, last, err = plumb(d, "place", "blink.net", *FAST)
    try:
        parts = json.load(open(os.path.join(d, "blink.place.json"))).get("parts") or {}
    except (OSError, ValueError):
        parts = {}
    row = [parts.get(r) or [0, 0, 0] for r in ("R1", "D1", "C1")]
    check(code == 0 and last.startswith("COMPLETE") and [round(p[0] - row[0][0], 4) for p in row] == [0.0, 4.0, 8.0] and len({round(p[1], 4) for p in row}) == 1 and abs((row[0][0] + row[2][0]) / 2 - 115.0) < 1e-6 and abs(row[0][1] - 106.0) < 1e-6,
          "grid: three parts stand in a row at 4 mm, centred on the board (%s: %s)" % (row, last[:60]))

    # 1e3. a connector's pins are labelled with their nets' names, the room for the words kept by the
    # placement, and KiCad still passes the board; not where the intent says no labels
    for case, extra, want in (("labels", "", [{"part": "J1", "pins": 3}]), ("no-labels", "", [])):
        d = folder(case, width=20, height=14)
        if case == "no-labels":
            open(os.path.join(d, "blink.intent.toml"), "w").write("[board]\nwidth = 20\nheight = 14\nlayers = 2\nlabels = false\n")
        code, last, err = plumb(d, "place", "blink.net", *FAST)
        try:
            silk = (json.load(open(os.path.join(d, "blink.place.json"))).get("route") or {}).get("silk") or {}
        except (OSError, ValueError):
            silk = {}
        texts = re.findall(r'\(gr_text "([^"]+)"', open(os.path.join(d, "blink.kicad_pcb")).read()) if os.path.exists(os.path.join(d, "blink.kicad_pcb")) else None
        check(code == 0 and last.startswith("COMPLETE") and silk.get("labelled") == want and sorted(texts or []) == (["GND", "SIG", "VIN"] if want else []),
              "%s: the header's three pins %s (%s; texts %s; %s)" % (case, "carry their nets' names on the silkscreen" if want else "are left bare", silk.get("labelled"), texts, last[:60]))

    # (and tidied again, a board that has its labels keeps them, once each: the second tidy of a
    # board failed outright, KiCad's Python left with a board it had freed parts of)
    code, last, err = plumb(os.path.join(root, "labels"), "route", "blink.kicad_pcb", "--silk", "--tries", "1")
    again = open(os.path.join(root, "labels", "blink.kicad_pcb")).read()
    check(code == 0 and last.startswith("COMPLETE") and sorted(re.findall(r'\(gr_text "([^"]+)"', again)) == ["GND", "SIG", "VIN"],
          "labels: a board tidied a second time has its three labels once each (exit %d; %s; %s)" % (code, re.findall(r'\(gr_text "([^"]+)"', again), (last or err.strip()[-160:])[:120]))

    # 1e3a. a part on the back whose maker's footprint has its origin off to one side: the move
    # is said in the bottom view's own left and right, and seen from the front, the two opposite;
    # which is which is set against the move in the file's own frame (x to the right from the front)
    d = folder("fab-back", width=20, height=14, extra='[[back]]\nparts = ["J1"]\n')
    open(os.path.join(d, "blink.net"), "w").write(NET.replace('PinHeader_1x03_P2.54mm_Vertical"))', 'PinHeader_1x03_P2.54mm_Vertical") (fields (field (name "LCSC") "C9999")))'))
    open(os.path.join(d, "makers-header.kicad_mod"), "w").write('(footprint "HDR3" (layer "F.Cu")\n' + "".join('  (pad "%d" thru_hole circle (at 1.5 %s) (size 1.7 1.7) (drill 1.0) (layers "*.Cu" "*.Mask"))\n' % (n + 1, n * 2.54) for n in range(3)) + ")\n")
    open(os.path.join(d, "blink.parts.json"), "w").write(json.dumps([{"lcsc": "C9999", "package": "HDR-TH_3P-P2.54", "stock": 1000, "library_type": "basic", "footprint_file": os.path.join(d, "makers-header.kicad_mod")}]))
    code, last, err = plumb(d, "place", "blink.net", *FAST)
    code, last, err = plumb(d, "fab", "blink.kicad_pcb", "--fab", "jlcpcb") if code == 0 else (code, last, err)
    off = ((json.load(open(os.path.join(d, "blink.fab.json"))).get("assembly") or {}).get("origin_offset") or [{}])[0] if code == 0 else {}
    move, text = (off.get("moves") or [{}])[0], off.get("text", "")
    dx = move.get("dx", 0)
    front, bottom = ("right", "left") if dx > 0 else ("left", "right")
    check(code == 0 and abs(abs(dx) - 1.5) < 0.02 and "IN A VIEW OF THE BOTTOM" in text and ("1.50 mm toward the %s; which is, seen from the front and through the board, 1.50 mm toward the %s" % (bottom, front)) in text and "NOT written into the file" in text,
          "fab: a back part's sideways move is said in the bottom view's own left and right, and seen from the front (%s; %s)" % (move, text[-420:-130]))

    # 1e3b. a header on the back has its pins labelled on the front (its pins come through the board,
    # and the front is the side that is read: under a board that plugs into a breadboard the back faces
    # the breadboard); and two connectors each given its place stand there, whatever room their labels have
    d = folder("labels-back", width=20, height=14, extra='[[back]]\nparts = ["J1"]\n')
    code, last, err = plumb(d, "place", "blink.net", *FAST)
    text = open(os.path.join(d, "blink.kicad_pcb")).read() if os.path.exists(os.path.join(d, "blink.kicad_pcb")) else ""
    layers = re.findall(r'\(gr_text "(?:GND|SIG|VIN)".*?\(layer "([^"]+)"', text, re.S)
    check(code == 0 and last.startswith("COMPLETE") and layers == ["F.SilkS"] * 3, "labels: a header on the back is labelled on the front (%s; %s)" % (layers, last[:60]))
    two = NET.replace('(comp (ref "R1")', '(comp (ref "J2") (value "OUT") (footprint "Connector_PinHeader_2.54mm:PinHeader_1x03_P2.54mm_Vertical"))\n    (comp (ref "R1")').replace('(node (ref "J1") (pin "1"))', '(node (ref "J1") (pin "1")) (node (ref "J2") (pin "1"))').replace('(node (ref "J1") (pin "2"))', '(node (ref "J1") (pin "2")) (node (ref "J2") (pin "2"))').replace('(node (ref "J1") (pin "3"))', '(node (ref "J1") (pin "3")) (node (ref "J2") (pin "3"))')
    d = folder("labels-held", width=24, height=14, extra='[[at]]\npart = "J1"\nx = 4.0\ny = 7.0\n[[at]]\npart = "J2"\nx = 7.6\ny = 7.0\n')
    open(os.path.join(d, "blink.net"), "w").write(two)
    code, last, err = plumb(d, "place", "blink.net", "--check")
    check(code == 0 and last.startswith("LEGAL"), "labels: two headers each given its place 3.6 mm apart stand there, whatever room their labels have (%s)" % last[:160])

    # 1e3c. a word asked for beside a part ([[label]]) is on the silkscreen, room kept for it; a word
    # that is a sentence, or one for a part the board lacks, stops the job
    d = folder("words", width=20, height=14, extra='[[label]]\npart = "D1"\ntext = "PWR"\n[[label]]\npart = "R1"\ntext = "LIMIT"\n')
    code, last, err = plumb(d, "place", "blink.net", *FAST)
    try:
        silk = (json.load(open(os.path.join(d, "blink.place.json"))).get("route") or {}).get("silk") or {}
    except (OSError, ValueError):
        silk = {}
    texts = re.findall(r'\(gr_text "([^"]+)"', open(os.path.join(d, "blink.kicad_pcb")).read()) if os.path.exists(os.path.join(d, "blink.kicad_pcb")) else []
    check(code == 0 and last.startswith("COMPLETE") and [w["text"] for w in silk.get("words", [])] == ["PWR", "LIMIT"] and silk.get("words_not_written") == [] and {"PWR", "LIMIT"} <= set(texts),
          "words: two words asked for beside parts are on the silkscreen (%s; %s)" % ({k: silk.get(k) for k in ("words", "words_not_written")}, last[:60]))
    # a word that is the part's own reference keeps room for the reference and prints it once
    d = folder("words-ref", width=20, height=14, extra='[[label]]\npart = "D1"\ntext = "D1"\n')
    code, last, err = plumb(d, "place", "blink.net", *FAST)
    try:
        silk = (json.load(open(os.path.join(d, "blink.place.json"))).get("route") or {}).get("silk") or {}
    except (OSError, ValueError):
        silk = {}
    texts = re.findall(r'\(gr_text "([^"]+)"', open(os.path.join(d, "blink.kicad_pcb")).read()) if os.path.exists(os.path.join(d, "blink.kicad_pcb")) else []
    check(code == 0 and last.startswith("COMPLETE") and silk.get("words") == [{"part": "D1", "text": "D1", "as": "its reference"}] and "D1" not in texts and "D1" not in silk.get("hidden_parts", ["D1"]),
          "words: a word that is the part's reference prints the reference once, not a second copy (%s; texts %s)" % (silk.get("words"), texts))
    for what, extra, said in (("a sentence", '[[label]]\npart = "D1"\ntext = "the power light of this board"\n', "at most 16 letters"), ("a part the board lacks", '[[label]]\npart = "Q9"\ntext = "X"\n', "Q9")):
        d = folder("words-bad", width=20, height=14, extra=extra)
        code, last, err = plumb(d, "place", "blink.net", "--check")
        check(code != 0 and said in (last + err), "words: %s stops the job and is named (exit %d: %s)" % (what, code, last[:110]))

    # 1e3e. a header of two rows on the board's edge has every pin named on the side that is on the
    # board, the row at the edge beyond the other; two pins across the rows on one net are named once;
    # and a word beside a part is written though a part is held near one of that part's pins
    rows = NET.replace("PinHeader_1x03_P2.54mm_Vertical", "PinHeader_2x03_P2.54mm_Vertical").replace(
        '(net (code "4")', '(net (code "5") (name "AUX") (node (ref "J1") (pin "4")))\n    (net (code "6") (name "EN") (node (ref "J1") (pin "5")))\n    (net (code "7") (name "TX") (node (ref "J1") (pin "6")))\n    (net (code "4")')
    pairs = NET.replace("PinHeader_1x03_P2.54mm_Vertical", "PinHeader_2x03_P2.54mm_Vertical").replace(
        '(node (ref "J1") (pin "1"))', '(node (ref "J1") (pin "1")) (node (ref "J1") (pin "2"))').replace(
        '(node (ref "J1") (pin "2")) (node (ref "C1")', '(node (ref "J1") (pin "3")) (node (ref "J1") (pin "4")) (node (ref "C1")').replace(
        '(node (ref "J1") (pin "3")) (node (ref "R1")', '(node (ref "J1") (pin "5")) (node (ref "J1") (pin "6")) (node (ref "R1")')
    for case, net, names in (("two rows, six names", rows, 6), ("two rows whose pairs share a net", pairs, 3)):
        d = folder("labels-rows", width=22, height=20, extra='[[edge]]\nparts = ["J1"]\nside = "bottom"\n')
        open(os.path.join(d, "blink.net"), "w").write(net)
        code, last, err = plumb(d, "place", "blink.net", *FAST)
        try:
            silk = (json.load(open(os.path.join(d, "blink.place.json"))).get("route") or {}).get("silk") or {}
        except (OSError, ValueError):
            silk = {}
        check(code == 0 and last.startswith("COMPLETE") and silk.get("labelled") == [{"part": "J1", "pins": names}],
              "labels: %s, on the bottom edge: %d written (%s; %s)" % (case, names, {k: silk.get(k) for k in ("labelled", "not_labelled")}, last[:60]))
    d = folder("words-near", width=20, height=14, extra='[[label]]\npart = "D1"\ntext = "POWER"\n[[near]]\npart = "R1"\nto = "D1.2"\nwithin = 2.5\n[[near]]\npart = "C1"\nto = "D1.1"\nwithin = 3.0\n')
    code, last, err = plumb(d, "place", "blink.net", *FAST)
    try:
        silk = (json.load(open(os.path.join(d, "blink.place.json"))).get("route") or {}).get("silk") or {}
    except (OSError, ValueError):
        silk = {}
    check(code == 0 and last.startswith("COMPLETE") and [w["text"] for w in silk.get("words", [])] == ["POWER"],
          "words: a word beside a part with two parts held near its pins is still written (%s; %s)" % ({k: silk.get(k) for k in ("words", "words_not_written")}, last[:60]))

    # 1c5. two near rules nearer than the parts can stand are both named in the one answer, each
    # with the reach that can be met
    d = folder("near-both", extra='[[near]]\npart = "C1"\nto = "J1.1"\nwithin = 0.5\n[[near]]\npart = "R1"\nto = "J1.3"\nwithin = 0.5\n')
    code, last, err = plumb(d, "place", "blink.net", "--check")
    check(last.startswith("ILLEGAL") and len(re.findall(r"(C1|R1) is held within 0\.5 mm of J1\.[13], and the two can stand no nearer than [0-9.]+ mm .*?a `within` of [0-9.]+ or more can be met", last)) == 2,
          "near: two parts each held too near are both named in one answer (%s)" % last[-260:])
    # (and two that could each stand that near on an open board, held to the pin of a header in
    # the board's corner: each is named as it finds no spot, the first put at its nearest free
    # spot so that the second is reached)
    d = folder("near-both-held", extra='[[at]]\npart = "J1"\nx = 1.6\ny = 1.6\n[[near]]\npart = "C1"\nto = "J1.1"\nwithin = 2.6\n[[near]]\npart = "R1"\nto = "J1.1"\nwithin = 2.6\n')
    code, last, err = plumb(d, "place", "blink.net", "--check")
    check(last.startswith("ILLEGAL") and "no free spot for C1" in last and "no free spot for R1" in last and "1 more found no room" in last and len(re.findall(r"a `within` of [0-9.]+ or more has room", last)) == 2,
          "near: and with the part they are held to given its place, both again, each with the reach it needs (%s)" % last[-200:])

    # 1c6. parts held to parts that are held: a flash chip held to a controller with its own
    # capacitor held to it, two capacitors at one controller pin, and a regulator nothing holds
    # whose nets meet at the controller. Each held part goes down after what it is held to and
    # before anything that would take its room: this was refused ("the parts fit one by one but
    # not all together") on a board with room to spare
    caps = ["C%d" % i for i in range(1, 9)]
    comps = ['(comp (ref "J1") (value "IN") (footprint "Connector_PinHeader_2.54mm:PinHeader_1x03_P2.54mm_Vertical"))',
             '(comp (ref "U1") (value "MCU") (footprint "Package_DFN_QFN:QFN-32-1EP_5x5mm_P0.5mm_EP3.45x3.45mm"))',
             '(comp (ref "U2") (value "FLASH") (footprint "Package_SO:SOIC-8_5.3x5.3mm_P1.27mm"))',
             '(comp (ref "U3") (value "REG") (footprint "Package_TO_SOT_SMD:SOT-23-5"))'] + ['(comp (ref "%s") (value "100n") (footprint "Capacitor_SMD:C_0402_1005Metric"))' % c for c in caps]
    chain_nets = {"+3V3": [("U1", p) for p in ("1", "9", "17", "25")] + [("U2", "8"), ("U3", "5")] + [(c, "1") for c in caps[:7]],
                  "GND": [("U1", "33"), ("U2", "4"), ("U3", "2"), ("J1", "2")] + [(c, "2") for c in caps],
                  "VIN": [("J1", "1"), ("U3", "1"), ("U3", "3"), ("C8", "1")], "CS": [("U1", "2"), ("U2", "1")], "CLK": [("U1", "3"), ("U2", "6")],
                  "DI": [("U1", "4"), ("U2", "5")], "DO": [("U1", "5"), ("U2", "2")], "SIG": [("U1", "10"), ("J1", "3")]}
    chained = '(export (version "E")\n  (components\n    %s\n  )\n  (nets\n%s  )\n)\n' % ("\n    ".join(comps), "".join(
        '    (net (code "%d") (name "%s") %s)\n' % (k + 1, name, " ".join('(node (ref "%s") (pin "%s"))' % n for n in nodes)) for k, (name, nodes) in enumerate(chain_nets.items())))
    holds = [("U2", "U1.2", 8.0), ("C1", "U1.1", 2.5), ("C2", "U1.9", 2.5), ("C3", "U1.17", 2.5), ("C4", "U1.25", 2.5), ("C5", "U2.8", 2.5), ("C6", "U3.5", 2.5), ("C7", "U1.1", 2.5), ("C8", "U3.1", 2.5)]
    d = folder("near-chain", width=26, height=22, extra='[[netclass]]\nname = "Default"\ntrack_width = 0.15\nclearance = 0.15\n' + "".join('[[near]]\npart = "%s"\nto = "%s"\nwithin = %s\n' % h for h in holds))
    open(os.path.join(d, "blink.net"), "w").write(chained)
    code, last, err = plumb(d, "place", "blink.net", "--check")
    check(code == 0 and last.startswith("LEGAL") and "not as they stand" not in last, "near: parts held to held parts, and two to one pin, are placed, each after what it is held to (%s)" % last[:200])

    # 1e3d. no pour under a part the intent names ([[no_pour]]): the board has a ground pour on both
    # layers and a keep-out for pours in the part's own footprint, and KiCad passes it
    d = folder("no-pour", width=20, height=14, extra='[[pour]]\nnet = "GND"\nlayers = ["F.Cu", "B.Cu"]\n[[no_pour]]\nparts = ["R1"]\nmargin = 0.5\n')
    code, last, err = plumb(d, "place", "blink.net", *FAST)
    text = open(os.path.join(d, "blink.kicad_pcb")).read() if os.path.exists(os.path.join(d, "blink.kicad_pcb")) else ""
    check(code == 0 and last.startswith("COMPLETE") and text.count("(copperpour not_allowed)") == 1 and "no pour under R1" in text,
          "no pour: a part the intent names carries a keep-out for pours, and the board is complete (%s)" % last[:70])

    # 1e4. a held part stops the board shrinking past it: three parts on a grid whose last stands at
    # x = 17 keep a board asked to shrink from 22 wide at 18 or more, and KiCad passes the result (the
    # width went on down through held LEDs, every size called complete, and KiCad found copper at
    # the edge at the end)
    d = folder("shrink-held")
    open(os.path.join(d, "blink.intent.toml"), "w").write("[board]\nwidth = 22\nheight = 16\nlayers = 2\nshrink = true\nstep = 2.0\nmin_width = 10\nmin_height = 16\n[[grid]]\nparts = [\"R1\", \"D1\", \"C1\"]\ncols = 3\npitch = 4.0\nfirst = [9.0, 13.0]\n")
    code, last, err = plumb(d, "place", "blink.net", *FAST)
    try:
        size = json.load(open(os.path.join(d, "blink.place.json"))).get("size") or {}
    except (OSError, ValueError):
        size = {}
    check(code == 0 and last.startswith("COMPLETE") and size.get("width", 0) >= 18.0, "shrink: a held part stops the board shrinking past it (%s: %s)" % (size, last[:80]))

    # 1f. shrinking takes a step off the width, then one off the height, turn about (it took the width
    # to its floor first, and a search cut short left the height untouched)
    d = folder("shrink-turns")
    open(os.path.join(d, "blink.intent.toml"), "w").write("[board]\nwidth = 22\nheight = 18\nlayers = 2\nshrink = true\nstep = 2.0\nmin_width = 14\nmin_height = 12\n")
    code, last, err = plumb(d, "place", "blink.net", *FAST)
    try:
        tried = [(t["width"], t["height"], t["complete"]) for t in json.load(open(os.path.join(d, "blink.place.json")))["tried"]]
    except (OSError, ValueError, KeyError, TypeError):
        tried = []
    sizes = [(w, h) for w, h, _ in tried]
    check(sizes[:4] == [(22.0, 18.0), (20.0, 18.0), (20.0, 16.0), (18.0, 16.0)] and all(ok for _, _, ok in tried[:3]), "shrink: the width and the height by turns (%s)" % tried[:6])

    # 1d2. lookup says which side a part opens on, from its own drawing: a USB-C socket's mouth is away
    # from its pads; a pin header has no such side
    r = subprocess.run([PLUMB, "lookup", "footprint", "Connector_USB:USB_C_Receptacle_HRO_TYPE-C-31-M-12"], capture_output=True, text=True)
    h = subprocess.run([PLUMB, "lookup", "footprint", "Connector_PinHeader_2.54mm:PinHeader_1x03_P2.54mm_Vertical"], capture_output=True, text=True)
    check("opens, most likely, at its bottom" in r.stdout and "no side it opens on" in h.stdout, "lookup: a USB-C socket opens at its bottom, a pin header on no side (%s)" % [l.strip()[:60] for l in r.stdout.splitlines() if "opens" in l])
    # a part that stands upright (a potentiometer drawn shaft end-on, its body to one side of its
    # pins) has no side either, though its body leans; its twin lying down opens where its shaft is.
    # And a lean too slight to go by is given as a lean, with no `side` to take for an answer
    v = subprocess.run([PLUMB, "lookup", "footprint", "Potentiometer_THT:Potentiometer_Alps_RK09K_Single_Vertical", "--json"], capture_output=True, text=True)
    z = subprocess.run([PLUMB, "lookup", "footprint", "Potentiometer_THT:Potentiometer_Alps_RK09K_Single_Horizontal"], capture_output=True, text=True)
    t = subprocess.run([PLUMB, "lookup", "footprint", "TerminalBlock_Phoenix:TerminalBlock_Phoenix_MKDS-1,5-2-5.08_1x02_P5.08mm_Horizontal", "--json"], capture_output=True, text=True)
    try:
        up, term = json.loads(v.stdout), json.loads(t.stdout)
    except ValueError:
        up, term = {}, {}
    slight = term.get("opening_too_slight") or {}
    check(up.get("opening") is None and up.get("upright") and "opens, most likely, at its left" in z.stdout, "lookup: an upright potentiometer opens on no side, one lying down at its shaft (%s)" % up.get("opening"))
    check(term.get("opening") is None and "side" not in slight and "leans_toward" not in slight and slight.get("by") is not None and "nothing about where it opens" in slight.get("says", ""), "lookup: a lean too slight to go by gives no side and no direction (%s)" % slight)

    # 1d3. a socket that faces out of the board stands with its body flush with the edge, its mouth
    # where a plug reaches it (its courtyard, 0.5 mm larger, hangs past): KiCad passes the board
    usb = """(export (version "E")
  (components
    (comp (ref "J1") (value "USB") (footprint "Connector_USB:USB_C_Receptacle_HRO_TYPE-C-31-M-12"))
    (comp (ref "C1") (value "100n") (footprint "Capacitor_SMD:C_0603_1608Metric"))
  )
  (nets
    (net (code "1") (name "VBUS") (node (ref "J1") (pin "A4")) (node (ref "J1") (pin "B4")) (node (ref "J1") (pin "A9")) (node (ref "J1") (pin "B9")) (node (ref "C1") (pin "1")))
    (net (code "2") (name "GND") (node (ref "J1") (pin "A1")) (node (ref "J1") (pin "B1")) (node (ref "J1") (pin "A12")) (node (ref "J1") (pin "B12")) (node (ref "C1") (pin "2")))
  )
)
"""
    d = folder("facing-flush", width=20, height=16, extra='[[netclass]]\nname = "Default"\nclearance = 0.15\n[[facing]]\nparts = ["J1"]\nside = "bottom"\nedge = "bottom"\n')
    open(os.path.join(d, "blink.net"), "w").write(usb)
    code, last, err = plumb(d, "place", "blink.net", *FAST)
    try:
        rep = json.load(open(os.path.join(d, "blink.place.json")))
    except (OSError, ValueError):
        rep = {}
    j1, origin = (rep.get("parts") or {}).get("J1") or [0, 0, 0], rep.get("board_origin") or [0, 0]
    # (the footprint's body reaches 3.65 mm below its origin: that is at the board's bottom edge, 16 mm down)
    check(code == 0 and last.startswith("COMPLETE") and abs(j1[1] + 3.65 - (origin[1] + 16.0)) < 0.02 and any("body stands flush" in n for n in rep.get("notes") or []),
          "facing: a socket's body stands flush with the edge it faces out of (J1 %s, the board from %s: %s)" % (j1, origin, last[:70]))

    # 2. a placed and routed board, then --check on its netlist: the board is not touched
    d = folder("check-keeps")
    code, last, err = plumb(d, "place", "blink.net", *FAST)
    board = os.path.join(d, "blink.kicad_pcb")
    n = tracks(board)
    check(code == 0 and n and n > 0, "place: the four-part circuit comes out complete with tracks (exit %d, %s tracks: %s)" % (code, n, last[:90]))
    was = open(board, "rb").read() if os.path.exists(board) else b""
    code, last, err = plumb(d, "place", "blink.net", "--check")
    check(last.startswith("LEGAL"), "check: says legal (%s)" % last[:80])
    check(os.path.exists(board) and open(board, "rb").read() == was, "check: the routed board is byte for byte as it was (%s tracks now)" % tracks(board))

    # 3. routing the routed board again: the unrouted copy stays unrouted, and the summary says what was there
    unrouted = os.path.join(d, ".plumb", "blink", "unrouted.kicad_pcb")
    check(tracks(unrouted) == 0, "route again: the unrouted copy has no tracks before (%s)" % tracks(unrouted))
    code, last, err = plumb(d, "route", "blink.kicad_pcb", "--tries", "1")
    check(tracks(unrouted) == 0, "route again: the unrouted copy still has no tracks (%s)" % tracks(unrouted))
    check(code == 0 and "already" in last and "0 tracks, 0 vias" not in last, "route again: the summary says the tracks were already there (%s)" % last[:140])

    # 3b. finish my board: one net's tracks taken off a routed board; routing it again draws that net and
    # leaves every other track exactly where it was
    def segments(path):
        import re
        text = open(path, encoding="utf-8").read()
        out = {}
        for m in re.finditer(r"\(segment\s*\(start ([-\d.]+) ([-\d.]+)\)\s*\(end ([-\d.]+) ([-\d.]+)\)\s*\(width ([\d.]+)\)\s*\(layer \"([^\"]+)\"\)\s*\(net \"?([^\")]+)\"?\)", text):
            out.setdefault(m.group(7), set()).add(m.groups()[:6])
        return out
    full = segments(board)
    victim = sorted(full, key=lambda k: -len(full[k]))[0] if full else None
    strip = "import pcbnew,sys\nb=pcbnew.LoadBoard(sys.argv[1])\n[b.Remove(t) for t in list(b.GetTracks()) if t.GetNetname()==sys.argv[2] or str(t.GetNetCode())==sys.argv[2]]\npcbnew.SaveBoard(sys.argv[1],b)\n"
    if victim is not None:
        subprocess.run([sys.executable, "-c", strip, board, victim], capture_output=True)
    part = segments(board)
    check(victim is not None and victim not in part and len(part) == len(full) - 1, "finish: one net's tracks are off the board (%s of %s nets left drawn)" % (len(part), len(full)))
    code, last, err = plumb(d, "route", "blink.kicad_pcb", "--tries", "1")
    done = segments(board)
    check(code == 0 and last.startswith("COMPLETE") and "already there" in last, "finish: routed again it is complete, and says what was there (%s)" % last[:120])
    check(all(done.get(k) == v for k, v in part.items()) and victim in done, "finish: every track that was drawn is exactly where it was, and the missing net is drawn")

    # 3c. fab files: for a board KiCad passes, one folder with the Gerbers and drill files (zipped too), a
    # placement file and a BOM in the maker's columns; for a board with a connection missing, nothing
    code, last, err = plumb(d, "fab", "blink.kicad_pcb", "--fab", "jlcpcb")
    fab = os.path.join(d, "blink-fab")
    names = sorted(os.listdir(fab)) if os.path.isdir(fab) else []
    check(code == 0 and last.startswith("READY"), "fab: a complete board is ready (exit %d: %s)" % (code, last[:110]))
    check(any(n.endswith(".gtl") for n in names) and any(n.endswith(".gbl") for n in names) and any("Edge_Cuts" in n for n in names) and any(n.endswith(".drl") for n in names),
          "fab: copper, outline and drill files are there (%s)" % " ".join(names)[:160])
    import zipfile
    z = os.path.join(fab, "blink-gerbers.zip")
    inside = zipfile.ZipFile(z).namelist() if os.path.exists(z) else []
    check(any(n.endswith(".gtl") for n in inside) and any(n.endswith(".drl") for n in inside) and not any(n.endswith(".csv") for n in inside), "fab: the zip holds the Gerbers and drill files only (%d files)" % len(inside))
    cpl = open(os.path.join(fab, "blink-cpl.csv")).read().splitlines() if os.path.exists(os.path.join(fab, "blink-cpl.csv")) else []
    check(cpl[:1] == ["Designator,Val,Package,Mid X,Mid Y,Rotation,Layer"] and {l.split(",")[0].strip('"') for l in cpl[1:]} >= {"R1", "D1", "C1"}, "fab: the placement file has JLCPCB's columns and the parts (%s)" % cpl[:2])
    bom = open(os.path.join(fab, "blink-bom.csv")).read().splitlines() if os.path.exists(os.path.join(fab, "blink-bom.csv")) else []
    check(bom[:1] == ["Comment,Designator,Footprint,LCSC Part #"] and any("R1" in l and "1k" in l and "C21190" in l for l in bom[1:]), "fab: the BOM has JLCPCB's columns, value, designators, and the part number the netlist gave (%s)" % bom[:2])
    # the assembly match: what a parts search said of each number, against the footprints. The resistor
    # is the 0603 its footprint is; the capacitor was ordered as an 0805; the LED's number is not in the file
    # (and the maker's own footprint for the resistor, drawn upright with pin 1 at the bottom: a quarter turn from KiCad's)
    open(os.path.join(d, "makers-0603.kicad_mod"), "w").write('(footprint "R0603" (layer "F.Cu")\n  (pad "1" smd rect (at 0 0.75) (size 0.8 0.8) (layers "F.Cu"))\n  (pad "2" smd rect (at 0 -0.75) (size 0.8 0.8) (layers "F.Cu")))\n')
    open(os.path.join(d, "blink.parts.json"), "w").write(json.dumps([
        {"lcsc": "C21190", "package": "0603", "stock": 500000, "library_type": "basic", "footprint_file": os.path.join(d, "makers-0603.kicad_mod")},
        {"lcsc_id": "C14663", "package": "0805", "stock": 0, "library_type": "extended"}]))
    code, last, err = plumb(d, "fab", "blink.kicad_pcb", "--fab", "jlcpcb")
    a = (json.load(open(os.path.join(d, "blink.fab.json"))).get("assembly") or {}) if code == 0 else {}
    check(code == 0 and "1 part is NOT the package of the footprint" in last and a.get("fit") == 1 and [x["text"] for x in a.get("do_not_fit", [])] == ["C1 (C14663): the part is 0805, the footprint C_0603_1608Metric"],
          "fab: a part ordered in another package than its footprint is said (%s; %s)" % (last[-150:-30], a.get("do_not_fit")))
    check([x["lcsc"] for x in a.get("not_enough_stock", [])] == ["C14663"] and [x["lcsc"] for x in a.get("no_facts", [])] == ["C2286"] and a.get("extended") == ["C14663"], "fab: and what is out of stock, extended, or not in the parts file (%s)" % {k: a.get(k) for k in ("not_enough_stock", "no_facts", "extended")})
    rot = a.get("rotation") or {}
    check([(x["refs"], x["turn"]) for x in rot.get("turned", [])] == [(["R1"], 270)] and "1 part likely to need another rotation" in last, "fab: a part whose maker's footprint lies a quarter turn from KiCad's is warned of (%s)" % rot.get("turned"))
    cpl = open(os.path.join(fab, "blink-cpl.csv")).read().splitlines()
    check(any(l.startswith("R1,") and float(l.split(",")[5]) % 90 == 0 for l in cpl), "fab: and the placement file keeps KiCad's rotation (a warning, not a change)")
    # a second placement file has the judged turn written in: R1's rotation there is KiCad's and 270 more, the rest as they were
    made = os.path.join(fab, "blink-cpl-maker.csv")
    turned = open(made).read().splitlines() if os.path.exists(made) else []
    rot_of = lambda rows, ref: next((float(l.split(",")[5]) for l in rows if l.startswith(ref + ",")), None)
    report = json.load(open(os.path.join(d, "blink.fab.json"))).get("placement_for_maker") or {}
    check(rot_of(turned, "R1") is not None and abs((rot_of(turned, "R1") - rot_of(cpl, "R1") - 270) % 360) < 1e-6 and [l for l in turned if not l.startswith("R1,")] == [l for l in cpl if not l.startswith("R1,")]
          and [c["ref"] for c in report.get("changed", [])] == ["R1"] and "blink-cpl-maker.csv" in last,
          "fab: a second placement file has the judged turn written in, and nothing else changed (R1 %s to %s; %s)" % (rot_of(cpl, "R1"), rot_of(turned, "R1"), report.get("changed")))
    whole = json.load(open(os.path.join(d, "blink.fab.json")))
    check(whole.get("placement_to_upload", "").endswith("blink-cpl-maker.csv") and whole.get("placement", "").endswith("blink-cpl.csv") and whole.get("summary", "").startswith("READY") and "upload blink-cpl-maker.csv" in whole.get("summary", ""),
          "fab: the report names the file to upload at its top and carries the verdict line (%s)" % whole.get("placement_to_upload"))
    # (first in the file as written, not only present: a report's keys were alphabetical, and the
    # verdict line came after 15,000 letters of assembly findings)
    first = list(whole)[:4]
    check(first == ["verdict", "ready", "summary", "placement_to_upload"], "fab: the saved report starts with its verdict, summary and the file to upload (%s)" % first)
    # and it is the one to upload; the parts nothing was judged for are named beside it
    check(report.get("upload") == "blink-cpl-maker.csv" and "upload blink-cpl-maker.csv" in last and "C1" in [x["ref"] for x in report.get("not_judged", [])] and "R1" not in [x["ref"] for x in report.get("not_judged", [])],
          "fab: the maker's file is the one to upload, and the parts not judged are named (%s)" % [x["ref"] for x in report.get("not_judged", [])])
    # an LED whose maker numbers the anode 1 and draws it the same way round as KiCad's (cathode on the
    # left), with its origin 1 mm off: by its numbers it would be called half a turn round, and turning
    # it would put a right LED in backwards. Without the maker's symbol its way round is not judged, and
    # that is said; with it (which pad is K), it lies as KiCad's, and the origin's 1 mm is reported
    open(os.path.join(d, "makers-led.kicad_mod"), "w").write('(footprint "LED0603" (layer "F.Cu")\n  (pad "2" smd rect (at -0.8 1.0) (size 0.8 0.8) (layers "F.Cu"))\n  (pad "1" smd rect (at 0.8 1.0) (size 0.8 0.8) (layers "F.Cu")))\n')
    open(os.path.join(d, "makers.kicad_sym"), "w").write('(kicad_symbol_lib (version 20231120)\n  (symbol "LEDX" (property "LCSC" "C2286")\n    (symbol "LEDX_1_1"\n      (pin passive line (at 0 0 0) (length 2.54) (name "K") (number "2"))\n      (pin passive line (at 0 0 0) (length 2.54) (name "A") (number "1")))))\n')
    led = {"lcsc": "C2286", "package": "0603", "stock": 9000, "library_type": "basic", "footprint_file": os.path.join(d, "makers-led.kicad_mod")}
    for what, entry in (("no symbol", led), ("the maker's symbol", dict(led, symbol_file=os.path.join(d, "makers.kicad_sym")))):
        open(os.path.join(d, "blink.parts.json"), "w").write(json.dumps([entry]))
        code, last, err = plumb(d, "fab", "blink.kicad_pcb", "--fab", "jlcpcb")
        a = (json.load(open(os.path.join(d, "blink.fab.json"))).get("assembly") or {}) if code == 0 else {}
        rot = a.get("rotation") or {}
        if what == "no symbol":
            check([x["refs"] for x in rot.get("polarity_not_judged", [])] == [["D1"]] and rot.get("turned") == [] and rot.get("polarity_not_judged", [{}])[0].get("by_numbers") == 180 and "polarity whose way round" in last,
                  "fab: an LED numbered the other way by its maker is not called turned on its numbers: not judged, and said (%s; %s)" % (rot.get("polarity_not_judged"), last[-200:-30]))
            # where its ends are on the board is said, and is where the board has them (the cathode, pad 1)
            ends = ((rot.get("polarity_not_judged") or [{}])[0].get("on_board") or [{}])[0].get("pads") or []
            where = subprocess.run([sys.executable, "-c", "import sys, pcbnew\nfp = pcbnew.LoadBoard(sys.argv[1]).FindFootprintByReference('D1')\nat = {p.GetNumber(): p.GetPosition() for p in fp.Pads()}\nprint(at['1'].x - at['2'].x, at['1'].y - at['2'].y)", board], capture_output=True, text=True).stdout.split()
            bx, by = (float(where[0]), float(where[1])) if len(where) == 2 else (0.0, 0.0)
            want = ("right" if bx > 0 else "left") if abs(bx) >= abs(by) else ("bottom" if by > 0 else "top")
            check(len(ends) == 2 and ends[0].get("pad") == "1" and ends[0].get("toward") == want, "fab: and where its cathode end is on the board is said (%s; the board has pad 1 toward the %s)" % (ends, want))
        else:
            off = a.get("origin_offset") or [{}]
            check(rot.get("polarity_not_judged") == [] and rot.get("turned") == [] and rot.get("as_kicad") == 1 and [x["refs"] for x in rot.get("as_kicad_parts", [])] == [["D1"]] and [x["refs"] for x in rot.get("polarity_judged", [])] == [["D1"]], "fab: with the maker's symbol it is judged by which pad is the cathode, and lies as KiCad's, and is named among those (%s)" % rot)
            moves = (off[0].get("moves") or [{}])[0]
            check(off[0].get("refs") == ["D1"] and abs(off[0].get("mm", 0) - 1.0) < 0.02 and abs((moves.get("dx", 0) ** 2 + moves.get("dy", 0) ** 2) ** 0.5 - 1.0) < 0.02,
                  "fab: a maker's origin 1 mm from KiCad's is reported, with how far the part's place moves (%s)" % off)
            # (it is not turned, so the plain file shows it shifted the other way and that is said;
            # parts are counted beside lines)
            check("unmoved, the preview shows it off its pads the other way" in json.dumps(off[0]) and isinstance(a.get("fit_parts"), int) and a.get("fit_parts") >= a.get("fit", 0) and "counts_are" in a,
                  "fab: an unturned part's offset says how the plain file shows it, and parts are counted beside lines (%s parts on %s lines)" % (a.get("fit_parts"), a.get("fit")))
    # with no maker's footprint in the parts file the LED is listed all the same: an empty list read
    # as every polarity judged
    open(os.path.join(d, "blink.parts.json"), "w").write(json.dumps([{"lcsc": "C2286", "package": "0603", "stock": 9000, "library_type": "basic"}]))
    code, last, err = plumb(d, "fab", "blink.kicad_pcb", "--fab", "jlcpcb")
    rot = ((json.load(open(os.path.join(d, "blink.fab.json"))).get("assembly") or {}) if code == 0 else {}).get("rotation") or {}
    check([x["refs"] for x in rot.get("polarity_not_judged", [])] == [["D1"]] and "NOT judged for any part" in rot.get("note", ""), "fab: an LED with no maker's footprint given is listed as not judged (%s)" % rot.get("polarity_not_judged"))
    os.replace(os.path.join(d, "blink.parts.json"), os.path.join(d, "blink.parts.used.json"))
    # the same board for another maker: PCBWay's columns, parts by the manufacturer's part number
    # (the netlist gave R1 one), nothing judged of rotation, and no second placement file: the one
    # an earlier run wrote for JLCPCB is gone with it
    rows = lambda name: open(os.path.join(fab, name)).read().splitlines() if os.path.exists(os.path.join(fab, name)) else []
    open(os.path.join(d, "blink.parts.json"), "w").write(json.dumps([{"lcsc": "C21190", "package": "0603", "footprint_file": os.path.join(d, "makers-0603.kicad_mod")}]))
    plumb(d, "fab", "blink.kicad_pcb", "--fab", "jlcpcb")
    was_there = os.path.exists(os.path.join(fab, "blink-cpl-maker.csv"))
    open(os.path.join(d, "blink.parts.json"), "w").write(json.dumps([{"mpn": "0603waf1001t5e", "package": "0805", "stock": 40, "footprint_file": os.path.join(d, "makers-0603.kicad_mod")}, {"lcsc": "C14663", "package": "0603"}]))
    code, last, err = plumb(d, "fab", "blink.kicad_pcb", "--fab", "pcbway")
    whole = json.load(open(os.path.join(d, "blink.fab.json"))) if code == 0 else {}
    cpl, bom, a = rows("blink-cpl.csv"), rows("blink-bom.csv"), whole.get("assembly") or {}
    check(code == 0 and last.startswith("READY") and cpl[:1] == ["Designator,Footprint,Mid X,Mid Y,TB,Rotation,Comment"] and any(l.startswith("R1,R_0603_1608Metric,") and l.split(",")[4] == "T" for l in cpl[1:]),
          "fab: for PCBWay the placement file has its columns (%s; %s)" % (cpl[:2], last[:120]))
    check(bom[:1] == ["Item #,*Designator,*Qty,Manufacturer,*Mfg Part #,Description / Value,*Package/Footprint,Type,Your Instructions / Notes"] and any(l.split(",")[1:6] == ["R1", "1", "UNI-ROYAL", "0603WAF1001T5E", "1k"] and l.split(",")[7] == "SMD" for l in bom[1:]),
          "fab: and the parts list its sample BOM's, with the maker and its part number from the netlist's fields (%s)" % bom[:3])
    check(whole.get("without_part_number") == ["C1", "D1", "J1"] and "MPN" in whole.get("part_number_is", "") and whole.get("columns") == "PCBWay's" and "PCBWay's columns" in last and "3 parts have no manufacturer's part number" in last and "PCBWay" in whole.get("maker_note", ""),
          "fab: the parts with no manufacturer's part number are named, and whose columns these are is said (%s; %s)" % (whole.get("without_part_number"), last[:200]))
    check("extended" not in a and "catalogue" in a.get("stock_is", "") and "Gerber zip" in whole.get("how_to_order", "") and whole.get("placement_to_upload", "").endswith("blink-cpl.csv") and all("lcsc" not in l or l["lcsc"] for l in whole.get("lines", [])),
          "fab: for another maker nothing of JLCPCB's fee tiers, whose stock the figures are is said, and how to order (%s)" % whole.get("how_to_order"))
    check([x.get("mpn") for x in a.get("do_not_fit", [])] == ["0603WAF1001T5E"] and a["do_not_fit"][0]["text"].startswith("R1 (0603WAF1001T5E): the part is 0805") and a.get("fit") == 1 and "1 part is NOT the package" in last,
          "fab: a parts entry keyed by the manufacturer's part number finds its part, one keyed by LCSC number its own (%s; fit %s)" % (a.get("do_not_fit"), a.get("fit")))
    rot = a.get("rotation") or {}
    check(rot.get("judged_for_this_maker") is False and "turned" not in rot and "origin_offset" not in a and "rotation" not in last.split("assembly:")[-1].replace("rotations as KiCad", "") and (whole.get("placement_for_maker") or {}).get("file") is None
          and whole.get("placement_to_upload", "").endswith("blink-cpl.csv") and was_there and not os.path.exists(os.path.join(fab, "blink-cpl-maker.csv")),
          "fab: rotation is not judged for a maker other than JLCPCB, said so, and no second placement file is written or left (%s; %s)" % (rot, sorted(n for n in os.listdir(fab) if n.endswith(".csv"))))
    # and with no maker at all, or one with no columns of its own: the neutral pair, the part
    # numbers of either kind in the parts list
    for maker, word in ((None, "No maker named"), ("eurocircuits", "Eurocircuits"), ("acme", "`acme`")):
        code, last, err = plumb(d, "fab", "blink.kicad_pcb", *(["--fab", maker] if maker else []))
        whole = json.load(open(os.path.join(d, "blink.fab.json"))) if code == 0 else {}
        cpl, bom = rows("blink-cpl.csv"), rows("blink-bom.csv")
        check(code == 0 and cpl[:1] == ["Ref,Val,Package,PosX,PosY,Rot,Side"] and bom[:1] == ["Value,References,Footprint,Quantity,Manufacturer,MPN,LCSC"] and "1k,R1,R_0603_1608Metric,1,UNI-ROYAL,0603WAF1001T5E,C21190" in bom
              and whole.get("without_part_number") == ["J1"] and word in whole.get("maker_note", "") and whole.get("columns", "").startswith("neutral") and "neutral" in last,
              "fab: %s gets the neutral files, with every part number the parts have (%s; %s; %s)" % (maker or "no maker", bom[:2], whole.get("without_part_number"), last[:140]))
    # a maker that takes no placement file is named none to upload, and how it is ordered from is said
    for maker, word in (("aisler-hasl", "Push for KiCad"), ("oshpark", "fits no parts")):
        code, last, err = plumb(d, "fab", "blink.kicad_pcb", "--fab", maker)
        whole = json.load(open(os.path.join(d, "blink.fab.json"))) if code == 0 else {}
        check(code == 0 and whole.get("placement_to_upload", 0) is None and "takes no placement file" in whole.get("placement_to_upload_why", "") and word in whole.get("how_to_order", "")
              and "NOT ordered from by uploading" in last and list(whole)[:5] == ["verdict", "ready", "summary", "placement_to_upload", "how_to_order"],
              "fab: %s takes no placement file: none is named to upload, and how to order is said (%s; %s)" % (maker, whole.get("placement_to_upload_why"), whole.get("how_to_order", "")[:90]))
    os.replace(os.path.join(d, "blink.parts.json"), os.path.join(d, "blink.parts.used.json"))
    # a connection taken off again: not ready, and no folder written
    subprocess.run([sys.executable, "-c", strip, board, victim], capture_output=True)
    os.replace(fab, os.path.join(tempfile.gettempdir(), "plumb-cli-test-old-fab-%d" % int(time.time()))) if os.path.isdir(fab) else None
    code, last, err = plumb(d, "fab", "blink.kicad_pcb", "--fab", "jlcpcb")
    check(code == 1 and last.startswith("NOT READY") and not os.path.isdir(fab), "fab: a board with a connection missing is not ready, nothing written (exit %d: %s)" % (code, last[:100]))
    code, last, err = plumb(d, "route", "blink.kicad_pcb", "--tries", "1")

    # 3d. probe: copper an agent proposes is judged by KiCad before anything is written. One net's tracks
    # are off again; proposing exactly the tracks the router had drawn is legal and closes the net; a track
    # across another net's pad is not; only a legal proposal is written, and only with --apply.
    full2 = segments(board)
    victim2 = sorted(full2, key=lambda k: -len(full2[k]))[0]
    subprocess.run([sys.executable, "-c", strip, board, victim2], capture_output=True)
    before = open(board, "rb").read()
    good = {"tracks": [{"net": victim2, "layer": g[5], "from": [float(g[0]), float(g[1])], "to": [float(g[2]), float(g[3])], "width": float(g[4])} for g in sorted(full2[victim2])]}
    json.dump(good, open(os.path.join(d, "good.json"), "w"))
    pins = subprocess.run([sys.executable, "-c", "import pcbnew,sys,json\nb=pcbnew.LoadBoard(sys.argv[1])\nf=b.FindFootprintByReference('J1')\nprint(json.dumps({p.GetNumber(): [p.GetPosition().x/1e6, p.GetPosition().y/1e6, p.GetNetname()] for p in f.Pads()}))", board], capture_output=True, text=True)
    j1 = json.loads([l for l in pins.stdout.splitlines() if l.startswith("{")][-1])
    bad_items = {"tracks": [{"net": j1["1"][2], "layer": "F.Cu", "from": j1["1"][:2], "to": j1["3"][:2], "width": 0.2}]}
    json.dump(bad_items, open(os.path.join(d, "bad.json"), "w"))
    code, last, err = plumb(d, "probe", "blink.kicad_pcb", "good.json")
    r = json.load(open(os.path.join(d, "blink.probe.json"))) if os.path.exists(os.path.join(d, "blink.probe.json")) else {}
    check(code == 0 and last.startswith("LEGAL") and r.get("unconnected_after") == 0 and r.get("unconnected_before", 0) > 0, "probe: the router's own tracks proposed again are legal and close the net (%s)" % last[:120])
    check(open(board, "rb").read() == before, "probe: nothing is written without --apply")
    code, last, err = plumb(d, "probe", "blink.kicad_pcb", "bad.json", "--apply")
    r = json.load(open(os.path.join(d, "blink.probe.json"))) if os.path.exists(os.path.join(d, "blink.probe.json")) else {}
    check(code == 1 and last.startswith("ILLEGAL") and r.get("new_violations") and open(board, "rb").read() == before, "probe: a track across another net's pin is illegal and never written, even with --apply (%s)" % last[:120])
    code, last, err = plumb(d, "probe", "blink.kicad_pcb", "good.json", "--apply")
    check(code == 0 and last.startswith("LEGAL") and segments(board).get(victim2) == full2[victim2], "probe: with --apply the legal tracks are on the board (%s)" % last[:100])

    # 3e. a maker named, and two through-hole parts that lie one on the other before they are placed:
    # what lies between two parts is measured where they are placed, not where they lay (boards built
    # from a circuit, their parts in a pile: pad holes of two parts 18 mm apart on the placed board
    # were reported inside each other and a board KiCad passes called not complete, the netlist set
    # through the MCP, 2026-12-05)
    d2 = os.path.join(root, "stacked")
    os.makedirs(d2, exist_ok=True)
    made = subprocess.run([sys.executable, "-c", STACKED, os.path.join(d2, "stacked.kicad_pcb")], capture_output=True, text=True)
    open(os.path.join(d2, "stacked.intent.toml"), "w").write(intent(width=20, height=14))
    json.dump({"board": {"design_settings": {"rules": {}}}}, open(os.path.join(d2, "stacked.kicad_pro"), "w"))
    code, last, err = plumb(d2, "place", "stacked.kicad_pcb", "--fab", "jlcpcb", *FAST)
    try:
        found = (json.load(open(os.path.join(d2, "stacked.place.json")))["route"].get("fab") or {}).get("findings")
    except (OSError, ValueError, KeyError):
        found = None
    check(made.returncode == 0 and code == 0 and last.startswith("COMPLETE") and found == [], "maker: nothing is found between two parts that stand apart once placed (exit %d: %s; findings %s) %s" % (code, last[:80], found, made.stderr[-200:]))

    # 4. placing the circuit again: the board that was there is kept in the work folder
    code, last, err = plumb(d, "place", "blink.net", *FAST)
    previous = os.path.join(d, ".plumb", "blink", "previous.kicad_pcb")
    check(tracks(previous) == n, "place again: the board that was there is kept as previous.kicad_pcb (%s tracks, was %s)" % (tracks(previous), n))

    # 5. a board too small for the header: ILLEGAL from place as from place --check
    d = folder("no-room", width=4, height=4)
    code_c, last_c, _ = plumb(d, "place", "blink.net", "--check")
    d = folder("no-room-place", width=4, height=4)
    code_p, last_p, _ = plumb(d, "place", "blink.net", *FAST)
    check(last_c.startswith("ILLEGAL") and last_p.startswith("ILLEGAL") and code_c == code_p == 1, "no room: ILLEGAL and exit 1 from both (check: %s %d; place: %s %d)" % (last_c[:20], code_c, last_p[:20], code_p))

    # 6. a shrinking place killed after its first complete size: that size is kept, placed, and routes complete
    d = folder("killed", width=20, height=12, shrink=True)
    log = open(os.path.join(d, "place.log"), "w")
    p = subprocess.Popen([PLUMB, "place", "blink.net", "--time", "120", "--anneal", "20000", "--rounds", "1", "--threads", "2"], cwd=d, stdout=subprocess.DEVNULL, stderr=log)
    seen = False
    for _ in range(600):
        if "mm: complete" in open(os.path.join(d, "place.log")).read():
            seen = True
            break
        if p.poll() is not None:
            break
        time.sleep(0.1)
    time.sleep(1.5)     # the size is being written down
    if p.poll() is None:
        p.send_signal(signal.SIGKILL)
    p.wait()
    kept = os.path.join(d, ".plumb", "blink", "best-so-far.kicad_pcb")
    check(seen and os.path.exists(kept), "killed: the first complete size was kept as best-so-far.kicad_pcb (complete seen: %s)" % seen)
    if os.path.exists(kept):
        code, last, err = plumb(os.path.dirname(kept), "route", "best-so-far.kicad_pcb", "--tries", "1")
        check(code == 0 and last.startswith("COMPLETE"), "killed: the kept board routes complete (%s)" % last[:100])
    else:
        check(False, "killed: the kept board routes complete (no board kept)")

    # 6b. the same answer on any machine: a budget counted in routed candidates, not seconds, and a search
    # as wide on one thread as on three. Two runs, the same placement to the last digit.
    runs = []
    for threads in ("1", "3"):
        d = folder("repeat-%s" % threads, width=20, height=12, shrink=True)
        code, last, err = plumb(d, "place", "blink.net", "--budget", "40", "--anneal", "20000", "--rounds", "1", "--threads", threads)
        r = json.load(open(os.path.join(d, "blink.place.json")))
        runs.append((code, r.get("size"), r.get("parts"), (r.get("search") or {}).get("candidates"), (r.get("search") or {}).get("stopped")))
    check(runs[0][0] == 0 and runs[0][1:4] == runs[1][1:4], "repeatable: one thread and three give the same size, places and candidate count (%s / %s; %s / %s candidates)" % (runs[0][1], runs[1][1], runs[0][3], runs[1][3]))
    check(isinstance(runs[0][3], int) and runs[0][3] > 0, "repeatable: the report counts the candidates routed (%s)" % runs[0][3])
    d = folder("budget-small", width=20, height=12, shrink=True)
    code, last, err = plumb(d, "place", "blink.net", "--budget", "3", "--anneal", "20000", "--rounds", "1", "--threads", "2")
    r = json.load(open(os.path.join(d, "blink.place.json")))
    check("budget" in ((r.get("search") or {}).get("stopped") or ""), "budget: a small one stops the search and says so (%s)" % (r.get("search") or {}).get("stopped"))

    # 6c. a keyboard: four Cherry MX switches and their diodes from a netlist, a [[keyboard]] grid in the
    # intent. Each switch's body is centred on its key (the stock footprint's origin is a pin), each diode
    # 9.5 mm below its key's centre, and the board comes out routed and complete.
    d = os.path.join(root, "keyboard")
    os.makedirs(d, exist_ok=True)
    comps = "".join('    (comp (ref "SW%d") (value "MX") (footprint "Button_Switch_Keyboard:SW_Cherry_MX_1.00u_PCB"))\n    (comp (ref "D%d") (value "1N4148") (footprint "Diode_SMD:D_SOD-123"))\n' % (n, n) for n in range(1, 5))
    comps += '    (comp (ref "J1") (value "OUT") (footprint "Connector_PinHeader_2.54mm:PinHeader_1x05_P2.54mm_Vertical"))\n'
    nets = "".join('    (net (code "%d") (name "K%d") (node (ref "SW%d") (pin "1")) (node (ref "D%d") (pin "2")))\n    (net (code "%d") (name "ROW%d") (node (ref "D%d") (pin "1")) (node (ref "J1") (pin "%d")))\n' % (n, n, n, n, n + 4, n, n, n) for n in range(1, 5))
    nets += '    (net (code "9") (name "COL") ' + " ".join('(node (ref "SW%d") (pin "2"))' % n for n in range(1, 5)) + ' (node (ref "J1") (pin "5")))\n'
    open(os.path.join(d, "pad.net"), "w").write('(export (version "E")\n  (components\n%s  )\n  (nets\n%s  )\n)\n' % (comps, nets))
    open(os.path.join(d, "pad.intent.toml"), "w").write('[board]\nwidth = 50\nheight = 44\nlayers = 2\n\n[[keyboard]]\nrows = 2\ncols = 2\norigin = [2.0, 2.0]\nswitches = "SW{}"\n[[keyboard.each]]\nparts = "D{}"\nat = [0.0, 9.5]\n\n[[edge]]\nside = "right"\nparts = ["J1"]\n')
    for f in ("pad.kicad_pcb",):
        if os.path.exists(os.path.join(d, f)):
            os.replace(os.path.join(d, f), os.path.join(tempfile.gettempdir(), "plumb-cli-test-old-" + f))
    code, last, err = plumb(d, "place", "pad.net", "--budget", "40", "--threads", "4")
    check(code == 0 and last.startswith("COMPLETE"), "keyboard: four keys from a netlist come out complete (%s)" % last[:140])
    where = subprocess.run([sys.executable, "-c", "import pcbnew,sys,json\nb=pcbnew.LoadBoard(sys.argv[1])\no={}\nfor f in b.GetFootprints():\n    c=f.GetCourtyard(pcbnew.F_CrtYd).BBox()\n    o[f.GetReference()]=[(c.GetLeft()+c.GetRight())/2e6-100,(c.GetTop()+c.GetBottom())/2e6-100]\nprint(json.dumps(o))", os.path.join(d, "pad.kicad_pcb")], capture_output=True, text=True)
    lines = [l for l in where.stdout.splitlines() if l.startswith("{")]
    at = json.loads(lines[-1]) if lines else {}
    want = {"SW%d" % (r * 2 + c + 1): (2 + 19.05 * (c + 0.5), 2 + 19.05 * (r + 0.5)) for r in range(2) for c in range(2)}
    off = {k: (round(at.get(k, [0, 0])[0] - x, 3), round(at.get(k, [0, 0])[1] - y, 3)) for k, (x, y) in want.items()}
    check(at and all(abs(dx) < 0.01 and abs(dy) < 0.01 for dx, dy in off.values()), "keyboard: each switch's body is centred on its key, 19.05 mm apart (off by %s)" % off)
    doff = {"D%d" % n: (round(at.get("D%d" % n, [0, 0])[0] - want["SW%d" % n][0], 3), round(at.get("D%d" % n, [0, 0])[1] - want["SW%d" % n][1] - 9.5, 3)) for n in range(1, 5)}
    check(at and all(abs(dx) < 0.01 and abs(dy) < 0.01 for dx, dy in doff.values()), "keyboard: each diode is 9.5 mm below its key's centre (off by %s)" % doff)

    # 7. a board where KiCad finds a header pin starved (its two spokes go into two pieces of fill, one of
    # them an island): every pad KiCad calls starved is one the router said it could not confirm
    d = os.path.join(root, "starved")
    os.makedirs(d, exist_ok=True)
    for ext in ("kicad_pcb", "kicad_pro"):
        with open(os.path.join(HERE, "fixtures", "starved-header." + ext), "rb") as f:
            open(os.path.join(d, "starved-header." + ext), "wb").write(f.read())
    code, last, err = plumb(d, "route", "starved-header.kicad_pcb", "--tries", "1")
    r = json.load(open(os.path.join(d, "starved-header.route.json")))
    starved = [(round(i["pos"]["x"], 2), round(i["pos"]["y"], 2)) for v in (r.get("drc") or {}).get("violations", [])
               if v["type"] == "starved_thermal" for i in v["items"] if "pad" in i["description"].lower()]
    doubted = " ".join((r.get("router") or {}).get("doubtful", []))
    missed = [p for p in starved if "(%.3f" % p[0] not in doubted and "(%.2f" % p[0] not in doubted]
    check(missed == [], "starved: KiCad's starved pads %s were all doubted by the router (missed %s)" % (starved, missed))
    check(not (starved and last.startswith("COMPLETE")), "starved: the verdict is not COMPLETE while KiCad finds one (%s)" % last[:60])
    # and the router gives that pin its spokes: a track from the pad into each piece of fill counts for KiCad
    check(starved == [], "starved: the pin is given tracks into its fill, and KiCad finds none starved (%s)" % starved)

    # 7b2. a net with a current that has to change sides: the router drills its via as large as the
    # current needs (2 A: 0.35 mm, where the class's 0.3 mm barrel carries too little), the ring as
    # wide as the class's; KiCad finds the board complete and the review's current check passes
    d = os.path.join(root, "amps")
    os.makedirs(d, exist_ok=True)
    made = subprocess.run([sys.executable, "-c", TWO_SIDED, os.path.join(d, "amps.kicad_pcb")], capture_output=True, text=True)
    open(os.path.join(d, "amps.intent.toml"), "w").write('[[current]]\nnets = ["+5V"]\namps = 2\n')
    code, last, err = plumb(d, "route", "amps.kicad_pcb", "--tries", "1")
    try:
        r = json.load(open(os.path.join(d, "amps.route.json")))
    except (OSError, ValueError):
        r = {}
    vias = re.findall(r'\(via\s+\(at [^)]*\)\s+\(size ([0-9.]+)\)\s+\(drill ([0-9.]+)\)', open(os.path.join(d, "amps.kicad_pcb")).read()) if made.returncode == 0 else []
    current = [c for c in (r.get("review") or []) if c.get("check") == "current"]
    check(made.returncode == 0 and last.startswith("COMPLETE") and vias == [("0.65", "0.35")], "amps: 2 A changes sides through a via drilled for it, and KiCad finds it complete (%s; vias %s) %s" % (last[:50], vias, made.stderr[-200:]))
    check([c.get("status") for c in current] == ["pass"], "amps: and the review's current check passes (%s)" % [(c.get("status"), c.get("summary")) for c in current])

    # 7b3. holed pads on no net either side of a track's straight way, on a board with no hole clearance:
    # an unplated pad with a sliver of copper round its hole, and a plated one whose own clearance is set
    # below zero. KiCad keeps the net class clearance from the copper of both (a clearance below zero
    # is no setting); the two PCBWorld boards that were not clean had these (2026-12-03)
    d = os.path.join(root, "holed")
    os.makedirs(d, exist_ok=True)
    made = subprocess.run([sys.executable, "-c", HOLED, os.path.join(d, "holed.kicad_pcb")], capture_output=True, text=True)
    # (the board's own minimums, as the old boards have them: no hole clearance, no least ring)
    # (written whether or not a project file is there yet: saving a board makes none in an empty
    # folder, and the first run from one tested the board with KiCad's defaults instead)
    pro = os.path.join(d, "holed.kicad_pro")
    settings = json.load(open(pro)) if os.path.exists(pro) else {}
    settings.setdefault("board", {}).setdefault("design_settings", {}).setdefault("rules", {}).update({"min_hole_clearance": 0.0, "min_via_annular_width": 0.0})
    json.dump(settings, open(pro, "w"))
    code, last, err = plumb(d, "route", "holed.kicad_pcb", "--tries", "1")
    try:
        r = json.load(open(os.path.join(d, "holed.route.json")))
    except (OSError, ValueError):
        r = {}
    found = [(v.get("type"), [i.get("description", "")[:30] for i in v.get("items", [])]) for v in (r.get("drc") or {}).get("violations", [])]
    try:
        read = json.load(open(os.path.join(d, ".plumb", "holed", "board.json"))).get("hole_clearance")
    except (OSError, ValueError):
        read = None
    check(read == 0, "holed: the board is routed with no hole clearance, as its project file says (%s)" % read)
    check(made.returncode == 0 and last.startswith("COMPLETE") and found == [], "holed: tracks keep their clearance from a holed pad's copper, unplated or with a clearance below zero (%s; %s) %s" % (last[:50], found, made.stderr[-200:]))

    # 7b3a. a clearance set on a footprint and not on its pads: KiCad holds every pad of the part to
    # it, above the net classes, exactly as a pad's own (PAD::GetClearanceOverrides). A PCBWorld board
    # (0601) came back with a track 0.123 mm from a pad of a part set to 0.127 (2026-12-05)
    d = os.path.join(root, "footed")
    os.makedirs(d, exist_ok=True)
    made = subprocess.run([sys.executable, "-c", FOOTED, os.path.join(d, "footed.kicad_pcb")], capture_output=True, text=True)
    code, last, err = plumb(d, "route", "footed.kicad_pcb", "--tries", "1")
    try:
        r = json.load(open(os.path.join(d, "footed.route.json")))
    except (OSError, ValueError):
        r = {}
    found = [(v.get("type"), v.get("description", "")[:70]) for v in (r.get("drc") or {}).get("violations", [])]
    check(made.returncode == 0 and last.startswith("COMPLETE") and found == [], "footed: a track keeps the clearance set on a part's footprint from its pads (%s; %s) %s" % (last[:50], found, made.stderr[-200:]))

    # 7b3b. a via shrunk to fit (--via-shrink): a channel 0.96 mm wide, the only place net A can change
    # sides. The class's 0.6 mm via does not fit it. Where the board names a least ring (0.1 mm: 0.5 mm
    # on the 0.3 mm hole) a 0.5 mm via is taken and KiCad finds the board complete; so too where the board
    # names none and a maker is named (JLCPCB: 0.05 mm, so 0.4 mm at the least; 0.5 fits and is taken).
    # Where nothing names one, no via is shrunk and the report says what would allow it. The intent
    # file's [limits] name one as the board's own setup does (0.1 mm), alone or beside a maker (the
    # larger of the two: 0.1, not JLCPCB's 0.05), and the report says what was raised and by whom.
    named = {"min_via_annular_width": 0.1, "min_via_diameter": 0.5, "min_through_hole_diameter": 0.3}
    bare = {"min_via_annular_width": 0.0, "min_via_diameter": 0.3, "min_through_hole_diameter": 0.3}
    own = "[limits]\nmin_via_annular_width = 0.1\n"
    for case, rules, extra, want, limits in (("not asked for", named, [], None, ""), ("the board names a ring", named, ["--via-shrink", "1"], ("0.5", "0.3"), ""),
                                             ("nothing named", bare, ["--via-shrink", "1"], None, ""), ("a maker named", bare, ["--via-shrink", "1", "--fab", "jlcpcb"], ("0.5", "0.3"), ""),
                                             ("the intent file names a ring", bare, ["--via-shrink", "1"], ("0.5", "0.3"), own),
                                             ("a maker and the intent file", bare, ["--via-shrink", "1", "--fab", "jlcpcb"], ("0.5", "0.3"), own)):
        d = os.path.join(root, "channel-" + case.replace(" ", "-"))
        os.makedirs(d, exist_ok=True)
        open(os.path.join(d, "channel.intent.toml"), "w").write(limits)
        made = subprocess.run([sys.executable, "-c", CHANNEL, os.path.join(d, "channel.kicad_pcb"), "0.96"], capture_output=True, text=True)
        pro = os.path.join(d, "channel.kicad_pro")
        settings = json.load(open(pro)) if os.path.exists(pro) else {}
        settings.setdefault("board", {}).setdefault("design_settings", {}).setdefault("rules", {}).update(rules)
        json.dump(settings, open(pro, "w"))
        code, last, err = plumb(d, "route", "channel.kicad_pcb", "--tries", "1", *extra)
        try:
            r = json.load(open(os.path.join(d, "channel.route.json")))
        except (OSError, ValueError):
            r = {}
        vias = re.findall(r'\(via\s+\(at [^)]*\)\s+\(size ([0-9.]+)\)\s+\(drill ([0-9.]+)\)', open(os.path.join(d, "channel.kicad_pcb")).read()) if made.returncode == 0 else []
        router = r.get("router") or {}
        listed = [(x.get("d"), x.get("class_d")) for x in router.get("shrunk_vias", [])]
        said = any("nothing names the least ring" in n for n in router.get("notes", []))
        if want:
            check(made.returncode == 0 and last.startswith("COMPLETE") and vias == [want] and listed == [(0.5, 0.6)] and not said,
                  "via shrunk, %s: a 0.5 mm via where the class's 0.6 does not fit, listed in the report, and KiCad finds the board complete (%s; vias %s; listed %s) %s" % (case, last[:60], vias, listed, made.stderr[-200:]))
        else:
            check(made.returncode == 0 and last.startswith("NOT COMPLETE") and vias == [] and said == (case == "nothing named"),
                  "via shrunk, %s: no via is shrunk%s (%s; vias %s; notes %s)" % (case, ", and the report says what would allow it" if case == "nothing named" else "", last[:60], vias, router.get("notes")))
        if limits:
            fab = r.get("fab") or {}
            raised = [(c.get("what"), c.get("now")) for c in fab.get("changes", []) if c.get("what") == "min_via_annular_width"]
            maker = "jlcpcb" if "--fab" in extra else None
            check(fab.get("maker") == maker and "the intent file" in fab.get("name", "") and raised == [("min_via_annular_width", 0.1)] and (fab.get("limits") or {}).get("min_via_annular_width") == 0.1,
                  "limits, %s: the board's least ring is raised to the intent file's 0.1 mm, and the report says so (maker %s, by %s, raised %s)" % (case, fab.get("maker"), fab.get("name"), raised))

    # 7b4. a slot: an unplated hole 1 mm wide and 7 mm long between a chip's two rows of pads (an
    # isolation slot). It is read as a slot, its two ends and its width, not as a round hole 7 mm
    # across (which swallowed the pads beside it: PCBWorld's ISO-port board, 2026-12-03): the pads are
    # reached, and the net with a pad on each side goes round the slot's end, not through it
    d = os.path.join(root, "slotted")
    os.makedirs(d, exist_ok=True)
    made = subprocess.run([sys.executable, "-c", SLOTTED, os.path.join(d, "slotted.kicad_pcb")], capture_output=True, text=True)
    code, last, err = plumb(d, "route", "slotted.kicad_pcb", "--tries", "1")
    try:
        seen = [p for p in json.load(open(os.path.join(d, ".plumb", "slotted", "board.json")))["pads"] if p.get("slot")]
        slot_tracks = json.load(open(os.path.join(d, ".plumb", "slotted", "routed.json")))["tracks"]
    except (OSError, ValueError, KeyError):
        seen, slot_tracks = [], []
    def crosses(t):                # where a track crosses the slot's line x = 110, if it does: its y there
        (x0, y0), (x1, y1) = t["a"], t["b"]
        if (x0 - 110) * (x1 - 110) >= 0:
            return None
        return y0 + (110 - x0) / (x1 - x0) * (y1 - y0)
    through = [round(y, 2) for y in map(crosses, slot_tracks) if y is not None and 101.5 < y < 108.5]
    check(made.returncode == 0 and last.startswith("COMPLETE") and len(seen) == 1 and abs(seen[0]["drill"][2] - 1.0) < 1e-6 and sorted(round(e[1], 3) for e in seen[0]["slot"]) == [102.0, 108.0],
          "slotted: the slot is read as 1 mm wide between its two ends, and the pads beside it are reached (%s; %s) %s" % (last[:50], [(p["drill"], p["slot"]) for p in seen], made.stderr[-200:]))
    check(slot_tracks != [] and through == [], "slotted: no track goes through the slot (%s)" % through)

    # 7b5. pads of one net that only seem joined: two round pads that just touch, and a third a
    # fiftieth of a millimetre off. KiCad joins shapes that overlap, so these are three pieces and
    # each needs copper; on the router's grid their cells lie side by side (PCBWorld's MAGFest
    # badge: two test points that touch, no track between them, one connection missing, 2026-12-03)
    d = os.path.join(root, "touching")
    os.makedirs(d, exist_ok=True)
    made = subprocess.run([sys.executable, "-c", TOUCHING, os.path.join(d, "touching.kicad_pcb")], capture_output=True, text=True)
    code, last, err = plumb(d, "route", "touching.kicad_pcb", "--tries", "1")
    check(made.returncode == 0 and last.startswith("COMPLETE"), "touching: pads that touch or nearly touch are each joined by copper, and KiCad finds it complete (%s) %s" % (last[:70], made.stderr[-200:]))

    # 7b6. a surface pad with copper on both sides and no hole, and a pad of its net on the back either
    # side of it. KiCad's connectivity has such a pad on its first copper layer only, so tracks ending
    # on its back copper are joined to nothing: the back pads have to be joined to each other and
    # through a via to the pad's front (PCBWorld's Kefersender: an SMA edge connector, 2026-12-03)
    d = os.path.join(root, "both-sides")
    os.makedirs(d, exist_ok=True)
    made = subprocess.run([sys.executable, "-c", BOTH_SIDES, os.path.join(d, "both-sides.kicad_pcb")], capture_output=True, text=True)
    code, last, err = plumb(d, "route", "both-sides.kicad_pcb", "--tries", "1")
    check(made.returncode == 0 and last.startswith("COMPLETE") and ", 0 vias" not in last, "both sides: a pad with no hole joins on its first layer only, and KiCad finds the board complete (%s) %s" % (last[:70], made.stderr[-200:]))

    # 7b7. an opening drawn in the solder mask across a track's straight way. KiCad calls copper of two
    # nets under one opening a bridge, so with no pad of the net in it a track keeps out: it goes
    # round or under. Where the board's own project turns that check off (solder_mask_bridge: ignore),
    # there is no rule to keep, and the track goes straight through (an RF board's bared track:
    # PCBWorld's radar board, whose designer ran one under an opening, 2026-12-03)
    def length(folder, stem):
        try:
            tr = json.load(open(os.path.join(folder, ".plumb", stem, "routed.json")))
        except (OSError, ValueError):
            return None, None
        return round(sum(((t["a"][0] - t["b"][0]) ** 2 + (t["a"][1] - t["b"][1]) ** 2) ** 0.5 for t in tr["tracks"]), 2), len(tr["vias"])
    said = {}
    for stem, severity in (("masked", None), ("masked-off", "ignore")):
        d = os.path.join(root, stem)
        os.makedirs(d, exist_ok=True)
        made = subprocess.run([sys.executable, "-c", MASKED, os.path.join(d, stem + ".kicad_pcb")], capture_output=True, text=True)
        pro = os.path.join(d, stem + ".kicad_pro")
        settings = json.load(open(pro)) if os.path.exists(pro) else {}
        severities = settings.setdefault("board", {}).setdefault("design_settings", {}).setdefault("rule_severities", {})
        severities.pop("solder_mask_bridge", None)
        if severity:
            severities["solder_mask_bridge"] = severity
        json.dump(settings, open(pro, "w"))
        code, last, err = plumb(d, "route", stem + ".kicad_pcb", "--tries", "1")
        said[stem] = (last[:40], made.returncode) + length(d, stem)
    kept, off = said["masked"], said["masked-off"]
    check(kept[0].startswith("COMPLETE") and kept[2] is not None and (kept[2] > 12.5 or kept[3] > 0), "masked: with the bridge check on, the track keeps out of the opening (%s)" % (kept,))
    check(off[0].startswith("COMPLETE") and off[2] is not None and off[2] < 11.5 and off[3] == 0, "masked: with the check turned off in the project, it goes straight through (%s)" % (off,))

    # 7b. a ground pin boxed in by another net's track but for one window to its left, where neither of
    # the pin's own spokes can go: one track into the pour is one connection of the two the rule asks,
    # so it is given a second beside it (the macro pad stalled at 80 mm on this: every smaller size had a
    # switch pin between the USB pair with one track and a spoke the fill model could not confirm)
    d = os.path.join(root, "boxed")
    os.makedirs(d, exist_ok=True)
    made = subprocess.run([sys.executable, "-c", BOXED, os.path.join(d, "boxed-pin.kicad_pcb")], capture_output=True, text=True)
    with open(os.path.join(HERE, "fixtures", "starved-header.kicad_pro"), "rb") as f:
        open(os.path.join(d, "boxed-pin.kicad_pro"), "wb").write(f.read())
    code, last, err = plumb(d, "route", "boxed-pin.kicad_pcb", "--tries", "1")
    try:
        r = json.load(open(os.path.join(d, "boxed-pin.route.json")))
    except (OSError, ValueError):
        r = {}
    starved = [v for v in (r.get("drc") or {}).get("violations", []) if v["type"] == "starved_thermal"]
    doubted = (r.get("router") or {}).get("doubtful", [])
    check(made.returncode == 0 and starved == [] and last.startswith("COMPLETE"), "boxed pin: two tracks into the one window, and KiCad finds it complete (%s; %d starved) %s" % (last[:60], len(starved), made.stderr[-200:]))
    check(doubted == [], "boxed pin: and the router is sure of it (%s)" % doubted)

    # 7c. the circuit's pins against KiCad's symbols, before there is a board. As written (no symbol
    # named): the resistor, the capacitor and the header are checked as what they plainly are, the LED
    # is not and that is said, and the board is built with what was checked beside it
    d = folder("pins")
    code, last, err = plumb(d, "build", "blink.net")
    try:
        built = json.load(open(os.path.join(d, "blink.build.json")))
    except (OSError, ValueError):
        built = {}
    rev = built.get("review") or {}
    check(code == 0 and last.startswith("BUILT") and (rev.get("verdict"), rev.get("checked"), rev.get("parts")) == ("pass", 3, 4), "pins: the circuit as written is built, reviewed first (%s; %s)" % (last[:50], rev))
    check("pins not checked for 1 part (D1)" in err, "pins: the part with no symbol named is said (%s)" % [l for l in err.splitlines() if l.startswith("note")])
    # the LED named as Device:LED, its pin 1 written as the anode (on the library's symbol pin 1 is K):
    # an LED in backwards on a board that passes every rule. Stopped, and where A is, said
    backwards = NET.replace('(comp (ref "D1") (value "LED") (footprint "LED_SMD:LED_0603_1608Metric")', '(comp (ref "D1") (value "LED") (footprint "LED_SMD:LED_0603_1608Metric") (libsource (lib "Device") (part "LED"))')
    assert backwards != NET
    backwards = backwards.replace('(node (ref "D1") (pin "1"))', '(node (ref "D1") (pin "1") (pinfunction "A"))')
    d = folder("pins-backwards")
    open(os.path.join(d, "blink.net"), "w").write(backwards)
    code, last, err = plumb(d, "build", "blink.net")
    check(code == 2 and not os.path.exists(os.path.join(d, "blink.kicad_pcb")), "pins: an LED written backwards stops the build, no board (exit %d)" % code)
    check("D1 pin 1 is written as A (on GND), but on Device:LED pin 1 is K; A is pin 2" in err, "pins: and what the library has is said (%s)" % err.strip()[-160:])
    code, last, err = plumb(d, "place", "blink.net", "--check")
    check(code == 2 and "D1 pin 1 is written as A" in err, "pins: place from the circuit stops the same way (exit %d)" % code)
    code, last, err = plumb(d, "build", "blink.net", "--no-pin-check")
    check(code == 0 and last.startswith("BUILT"), "pins: --no-pin-check builds it as written (%s)" % last[:50])
    # 7d. `plumb review`: the same review by itself. The LED written backwards: FAIL, exit 1
    code, last, err = plumb(d, "review", "blink.net")
    check(code == 1 and last.startswith("FAIL: 1 error") and "error    pin_name: D1 pin 1 is written as A" in err, "review: the backwards LED fails the review (%s)" % last[:70])
    # a comparator from KiCad's own library (LM393: open-collector outputs), one half used with no
    # pull-up, the other half's inputs left open: three warnings, each naming its pin
    d = folder("review")
    open(os.path.join(d, "blink.net"), "w").write(COMPARATOR)
    code, last, err = plumb(d, "review", "blink.net")
    try:
        r = json.load(open(os.path.join(d, "blink.review.json")))
    except (OSError, ValueError):
        r = {}
    found = sorted((w["rule"], w["at"]) for w in r.get("warnings", []))
    check(code == 0 and last.startswith("WARN: 0 errors, 3 warnings") and found == [("input_floating", "U1.5"), ("input_floating", "U1.6"), ("open_drain_pull_up", "U1.1")], "review: no pull-up and two open inputs are warned of (%s; %s)" % (last[:50], found))
    # the build goes ahead with them said, and carries the review
    code, last, err = plumb(d, "build", "blink.net")
    built = json.load(open(os.path.join(d, "blink.build.json"))) if code == 0 else {}
    check(code == 0 and err.count("warning  ") == 3 and (built.get("review") or {}).get("verdict") == "warn", "review: warnings do not stop the build, and are in its report (exit %d, %d said)" % (code, err.count("warning  ")))
    # the pull-up added, and the unused half accepted in the intent file: PASS, the accepts listed
    fixed = COMPARATOR.replace('(comp (ref "R2") (value "10k") (footprint "Resistor_SMD:R_0603_1608Metric"))', '(comp (ref "R2") (value "10k") (footprint "Resistor_SMD:R_0603_1608Metric"))\n    (comp (ref "R3") (value "10k") (footprint "Resistor_SMD:R_0603_1608Metric"))')
    fixed = fixed.replace('(node (ref "R1") (pin "1")))', '(node (ref "R1") (pin "1")) (node (ref "R3") (pin "1")))').replace('(node (ref "J1") (pin "3")))', '(node (ref "J1") (pin "3")) (node (ref "R3") (pin "2")))')
    open(os.path.join(d, "blink.net"), "w").write(fixed)
    open(os.path.join(d, "blink.intent.toml"), "a").write('\n[[accept]]\nrule = "input_floating"\nat = "U1.5"\nreason = "the second comparator is not used"\n\n[[accept]]\nrule = "input_floating"\nat = "U1.6"\nreason = "the second comparator is not used"\n')
    code, last, err = plumb(d, "review", "blink.net")
    r = json.load(open(os.path.join(d, "blink.review.json")))
    check(code == 0 and last.startswith("PASS") and len(r.get("accepted", [])) == 2 and any("pulled up to +5V through R3" in x for x in r.get("recognised", [])), "review: fixed and accepted, it passes, and says what it found in order (%s; %s)" % (last[:40], r.get("recognised")))
    # and a rule that goes by what things are: the comparator's capacitor taken out, its supply has none
    bare = fixed.replace('(comp (ref "C1") (value "100n") (footprint "Capacitor_SMD:C_0603_1608Metric"))', '').replace('(node (ref "C1") (pin "1")) ', '').replace('(node (ref "C1") (pin "2")) ', '')
    open(os.path.join(d, "bare.net"), "w").write(bare)
    code, last, err = plumb(d, "review", "bare.net", "--intent", "blink.intent.toml")
    check(code == 0 and last.startswith("WARN") and "decoupling at +5V: +5V supplies 1 IC (U1) and has no capacitor to ground" in err, "review: an IC with no decoupling capacitor is warned of (%s)" % last[:40])

    # an accept left behind after the circuit changed is said
    open(os.path.join(d, "blink.intent.toml"), "a").write('\n[[accept]]\nrule = "open_drain_pull_up"\nat = "U1.1"\nreason = "was true once"\n')
    code, last, err = plumb(d, "review", "blink.net")
    check(code == 0 and last.startswith("WARN") and "matches no finding" in err, "review: an accept that matches nothing is said (%s)" % last[:50])

    # and the lookup an agent writes pin numbers from: a symbol's pins, a footprint's pads, a search
    code, last, err = plumb(d, "lookup", "symbol", "Device:LED", "--json")
    pins = {p["number"]: p["name"] for p in (json.loads(last).get("pins") if code == 0 else [])}
    check(pins == {"1": "K", "2": "A"}, "lookup: Device:LED's pins from the library (%s)" % pins)
    code, last, err = plumb(d, "lookup", "footprint", "LED_SMD:LED_0603_1608Metric", "--json")
    pads = [p["number"] for p in (json.loads(last).get("pads") if code == 0 else [])]
    check(pads == ["1", "2"], "lookup: the footprint's pads (%s)" % pads)
    code, last, err = plumb(d, "lookup", "symbol", "atmega328p", "tqfp")
    check(code == 0 and "MCU_Microchip_ATmega:ATmega328P-A" in err and "TQFP-32" in err, "lookup: words find the symbol, with what it is (%s)" % err.strip()[:90])
    code, last, err = plumb(d, "lookup", "footprint", "led", "0603", "1608metric")
    check(code == 0 and err.splitlines()[0].strip() == "LED_SMD:LED_0603_1608Metric", "lookup: words find the footprint (%s)" % err.strip()[:60])
    code, last, err = plumb(d, "lookup", "symbol", "Device:LEDD")
    check(code == 1 and "NOT FOUND" in last and "LED" in last, "lookup: what is not there says so, and what is (%s)" % last[:90])

    # 7e. the guide: the order of work an agent is told, and the reference by topic
    code, last, err = plumb(d, "guide")
    check(code == 0 and all(t in err for t in ("`lookup_part`", "`review_circuit`", "`place_board`", "the-circuit-review")), "guide: the order of work, every tool in it, and the topics (exit %d)" % code)
    code, last, err = plumb(d, "guide", "circuit", "review")
    check(code == 0 and "open_drain_pull_up" in err and "[[accept]]" in err, "guide: a topic by words of its heading (exit %d)" % code)
    code, last, err = plumb(d, "guide", "antenna")
    check(code == 1 and "The topics:" in err, "guide: what is not a topic lists the topics (exit %d)" % code)

    # 8. a 14-part USB-UART circuit asked for at 16 x 19 mm, a cap held within 2.5 mm of an IC pin: legal
    # from scratch (it was "no room": the cap kept out of the pin's neighbours' lanes, the IC put down with
    # no room left at that pin, and the connectors put down first where a staggered packing was needed)
    d = os.path.join(root, "tight-start")
    os.makedirs(d, exist_ok=True)
    for name in ("usb-uart.net", "usb-uart.intent.toml"):
        with open(os.path.join(HERE, "fixtures", name), "rb") as f:
            open(os.path.join(d, name), "wb").write(f.read())
    code, last, err = plumb(d, "place", "usb-uart.net", "--check")
    check(code == 0 and last.startswith("LEGAL"), "tight start: 16 x 19 with the near rule is legal from scratch (%s)" % last[:100])
    # and placed for real it comes out complete for its maker (JLCPCB: a reference tidied to 0.8 mm,
    # under the maker's 1 mm text, once failed the fab check of an otherwise complete board)
    code, last, err = plumb(d, "place", "usb-uart.net", "--time", "60", "--threads", "4")
    r = json.load(open(os.path.join(d, "usb-uart.place.json")))
    near = r.get("near") or [{}]
    check(code == 0 and last.startswith("COMPLETE"), "tight start: placed and routed, it is complete (%s)" % last[:150])
    check(near[0].get("mm", 99) <= near[0].get("within", 0) + 1e-6, "tight start: the cap is within its near rule (%s)" % near)

    print("%d failed" % bad if bad else "all passed")
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
