#!/usr/bin/env python3
"""Route a KiCad board in place with Freerouting, for comparison:
   freeroute.py board.kicad_pcb freerouting.jar [seconds allowed]
Specctra out, Freerouting headless, session back in, pours refilled, saved.
Nothing is tidied afterwards: the board is what Freerouting gives.
JAVA names the Java to run it with (Freerouting 2.x wants a recent one).
Exit status 3 if Freerouting ran out of time, 1 on any other failure."""
import os
import subprocess
import sys

import pcbnew


def main():
    path, jar = sys.argv[1], sys.argv[2]
    allowed = float(sys.argv[3]) if len(sys.argv) > 3 else 1200.0
    base = os.path.splitext(path)[0]
    dsn, ses = base + ".dsn", base + ".ses"
    for old in (dsn, ses):
        if os.path.exists(old):
            os.remove(old)
    board = pcbnew.LoadBoard(path)
    if not pcbnew.ExportSpecctraDSN(board, dsn):
        sys.exit("freeroute: KiCad could not export the board to Specctra")
    java = os.environ.get("JAVA", "java")
    try:
        subprocess.run([java, "-jar", jar, "--gui.enabled=false", "-de", dsn, "-do", ses, "-mp", "100"],
                       check=True, timeout=allowed, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    except subprocess.TimeoutExpired:
        print("freeroute: not done in %d s" % allowed)
        sys.exit(3)
    except subprocess.CalledProcessError as e:
        sys.exit("freeroute: Freerouting failed (%d)" % e.returncode)
    if not os.path.exists(ses):
        sys.exit("freeroute: Freerouting wrote no session file")
    board = pcbnew.LoadBoard(path)
    if not pcbnew.ImportSpecctraSES(board, ses):
        sys.exit("freeroute: KiCad could not read Freerouting's session back")
    pcbnew.ZONE_FILLER(board).Fill(board.Zones())
    pcbnew.SaveBoard(path, board)
    tracks = board.GetTracks()
    vias = sum(1 for t in tracks if t.GetClass() == "PCB_VIA")
    print("freeroute: %d tracks, %d vias" % (len(tracks) - vias, vias))


if __name__ == "__main__":
    main()
