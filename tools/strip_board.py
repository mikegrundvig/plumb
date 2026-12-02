#!/usr/bin/env python3
"""Take every track, arc and via off a board, in place, and say what is left:
   strip_board.py board.kicad_pcb
Prints one line starting "STRIPPED": copper layers, width and height of the
board (mm), pads, nets with two or more pads, and the tracks and vias
removed. Used by demos.sh to turn a finished board into a routing job."""
import sys

import pcbnew

board = pcbnew.LoadBoard(sys.argv[1])
pads = {}
for fp in board.GetFootprints():
    for pad in fp.Pads():
        if pad.GetNetname():
            pads[pad.GetNetname()] = pads.get(pad.GetNetname(), 0) + 1
box = board.GetBoardEdgesBoundingBox()
size = (round(box.GetWidth() / 1e6, 1), round(box.GetHeight() / 1e6, 1))
layers = board.GetCopperLayerCount()
tracks = vias = 0
for item in list(board.GetTracks()):
    if item.GetClass() == "PCB_VIA":
        vias += 1
    else:
        tracks += 1
    board.Delete(item)
pcbnew.SaveBoard(sys.argv[1], board)
print("STRIPPED", layers, size[0], size[1], sum(pads.values()), sum(1 for n in pads.values() if n > 1), tracks, vias)
