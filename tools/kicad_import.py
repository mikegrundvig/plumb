#!/usr/bin/env python3
"""Add the router's tracks and vias to a board, refill the pours, save in place.
Usage: kicad_import.py board.kicad_pcb routed.json"""
import json
import sys

import pcbnew

from kicad_versions import VIATYPE_BLIND, VIATYPE_BURIED


def main():
    board = pcbnew.LoadBoard(sys.argv[1])
    with open(sys.argv[2]) as f:
        res = json.load(f)
    n_cu = board.GetCopperLayerCount()
    inner = [getattr(pcbnew, "In%d_Cu" % k) for k in range(1, n_cu - 1)]
    cu = [pcbnew.F_Cu] + inner + [pcbnew.B_Cu]
    mm = pcbnew.FromMM
    # pour vias the router found stranded (a seeded stitch via the routing cut off)
    dropped = 0
    for d in res.get("dropped_vias", []):
        at = pcbnew.VECTOR2I(mm(d["p"][0]), mm(d["p"][1]))
        for t in list(board.GetTracks()):
            if t.GetClass() == "PCB_VIA" and t.GetNetname() == d["net"] and (t.GetPosition() - at).EuclideanNorm() < 2000:
                board.Remove(t)
                dropped += 1
    for t in res["tracks"]:
        k = pcbnew.PCB_TRACK(board)
        k.SetStart(pcbnew.VECTOR2I(mm(t["a"][0]), mm(t["a"][1])))
        k.SetEnd(pcbnew.VECTOR2I(mm(t["b"][0]), mm(t["b"][1])))
        k.SetWidth(mm(t["w"]))
        k.SetLayer(cu[t["layer"]])
        k.SetNet(board.FindNet(t["net"]))
        board.Add(k)
    for t in res.get("arcs", []):
        k = pcbnew.PCB_ARC(board)
        k.SetStart(pcbnew.VECTOR2I(mm(t["start"][0]), mm(t["start"][1])))
        k.SetMid(pcbnew.VECTOR2I(mm(t["mid"][0]), mm(t["mid"][1])))
        k.SetEnd(pcbnew.VECTOR2I(mm(t["end"][0]), mm(t["end"][1])))
        k.SetWidth(mm(t["w"]))
        k.SetLayer(cu[t["layer"]])
        k.SetNet(board.FindNet(t["net"]))
        board.Add(k)
    for v in res["vias"]:
        k = pcbnew.PCB_VIA(board)
        k.SetPosition(pcbnew.VECTOR2I(mm(v["p"][0]), mm(v["p"][1])))
        k.SetDrill(mm(v["drill"]))
        k.SetWidth(pcbnew.F_Cu, mm(v["d"]))
        first, last = v.get("layers", [0, n_cu - 1])
        if (first, last) != (0, n_cu - 1):
            # blind reaches an outer layer, buried does not (KiCad 10 tells them apart; 9 has one kind)
            k.SetViaType(VIATYPE_BLIND if first == 0 or last == n_cu - 1 else VIATYPE_BURIED)
            k.SetLayerPair(cu[first], cu[last])
        k.SetNet(board.FindNet(v["net"]))
        board.Add(k)
    pcbnew.ZONE_FILLER(board).Fill(board.Zones())
    pcbnew.SaveBoard(sys.argv[1], board)
    print("imported %d tracks, %d arcs, %d vias; removed %d stranded vias" % (
        len(res["tracks"]), len(res.get("arcs", [])), len(res["vias"]), dropped))


if __name__ == "__main__":
    main()
