#!/usr/bin/env python3
"""Add a named rule area (one that forbids nothing: only rules refer to it)
to a board, on its front and back copper:
   add_rule_area.py in.kicad_pcb out.kicad_pcb name x0 y0 x1 y1     (mm)
Used by rules.sh to give the test board an area for area rules."""
import sys

import pcbnew

source, target, name = sys.argv[1:4]
x0, y0, x1, y1 = (float(v) for v in sys.argv[4:8])
board = pcbnew.LoadBoard(source)
area = pcbnew.ZONE(board)
area.SetIsRuleArea(True)
area.SetZoneName(name)
layers = pcbnew.LSET()
layers.AddLayer(pcbnew.F_Cu)
layers.AddLayer(pcbnew.B_Cu)
area.SetLayerSet(layers)
for forbid in (area.SetDoNotAllowTracks, area.SetDoNotAllowVias, area.SetDoNotAllowZoneFills,
               area.SetDoNotAllowPads, area.SetDoNotAllowFootprints):
    forbid(False)
outline = area.Outline()
outline.NewOutline()
for x, y in ((x0, y0), (x1, y0), (x1, y1), (x0, y1)):
    outline.Append(int(x * 1e6), int(y * 1e6))
board.Add(area)
board.Save(target)
