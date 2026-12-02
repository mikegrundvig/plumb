#!/usr/bin/env python3
"""KiCadRoutingTools' whole-board autorouter on a stripped board, for the
demo survey to judge beside ours and Freerouting.

    krt_route.py board.krt.kicad_pcb <KiCadRoutingTools dir> <python> <seconds> [autoroute options]

Runs py_router/autoroute.py (by default with --board-rules --keep-placement:
the board's own rules, no part moved) in its own process group, killed
whole at the time limit. The routed board is written over the input, its
pours refilled by KiCad as ours and Freerouting's are, and the original
project file and custom rules put back beside it: autoroute may lower a
net class in the project it writes, and KiCad's DRC must judge against the
rules the board came with. Prints one line, "krt: ...", with the planes it
added and the classes it relaxed. Exit 3 when out of time, 1 on a failure.
"""
import json
import os
import resource
import shutil
import signal
import subprocess
import sys
import time


def zones(path):
    import pcbnew
    b = pcbnew.LoadBoard(path)
    return sorted((z.GetNetname(), b.GetLayerName(z.GetFirstLayer())) for z in b.Zones() if not z.GetIsRuleArea())


def classes(pro):
    try:
        with open(pro) as f:
            d = json.load(f)
        return {c["name"]: c for c in d.get("net_settings", {}).get("classes", [])}
    except (OSError, ValueError):
        return {}


def main():
    path, krt, py, allowed = sys.argv[1], sys.argv[2], sys.argv[3], float(sys.argv[4])
    extra = sys.argv[5:] or ["--board-rules", "--keep-placement"]
    base = path[: -len(".kicad_pcb")]
    out = base + ".out.kicad_pcb"
    keep = {ext: base + ext for ext in (".kicad_pro", ".kicad_dru") if os.path.exists(base + ext)}
    saved = {ext: open(p, "rb").read() for ext, p in keep.items()}
    before = zones(path)
    mem = int(os.environ.get("KRT_MEM_KB", str(10 * 1024 * 1024))) * 1024

    def limit():
        resource.setrlimit(resource.RLIMIT_AS, (mem, mem))

    env = dict(os.environ, PYTHONPATH=os.path.join(krt, "rust_router"))
    t0 = time.time()
    p = subprocess.Popen([py, os.path.join(krt, "py_router", "autoroute.py"), path, out] + extra,
                         cwd=krt, env=env, start_new_session=True, preexec_fn=limit)
    try:
        status = p.wait(timeout=allowed)
    except subprocess.TimeoutExpired:
        os.killpg(p.pid, signal.SIGKILL)
        p.wait()
        print(f"krt: not done in {allowed:.0f} s", flush=True)
        sys.exit(3)
    took = time.time() - t0
    if status != 0 or not os.path.exists(out):
        print(f"krt: autoroute exited {status} after {took:.0f} s", flush=True)
        sys.exit(1)

    # what it changed in the project: classes relaxed
    theirs = classes(base + ".out.kicad_pro")
    ours = classes(keep.get(".kicad_pro", ""))
    relaxed = []
    for name, c in theirs.items():
        o = ours.get(name)
        if o and any(isinstance(c.get(k), (int, float)) and isinstance(o.get(k), (int, float)) and c[k] < o[k] - 1e-9
                     for k in ("clearance", "track_width", "via_diameter", "via_drill", "diff_pair_gap", "diff_pair_width")):
            relaxed.append(name)
    if os.path.exists(base + ".out.kicad_pro"):
        shutil.copy(base + ".out.kicad_pro", base + ".own.kicad_pro")

    # the routed board in place of the input, refilled under the original
    # rules: KiCad fills by the project beside the board, so the original goes
    # beside its output before it is loaded (filled by its own relaxed project,
    # multichannel_mixer's pours broke the board's clearance 499 times)
    for ext, data in saved.items():
        with open(base + ".out" + ext, "wb") as f:
            f.write(data)
    import pcbnew
    board = pcbnew.LoadBoard(out)
    pcbnew.ZONE_FILLER(board).Fill(board.Zones())
    board.Save(path)
    for ext, data in saved.items():
        with open(base + ext, "wb") as f:
            f.write(data)
    after = zones(path)
    added = [z for z in after if z not in before]
    tracks = sum(1 for t in board.GetTracks() if t.GetClass() in ("PCB_TRACK", "PCB_ARC"))
    vias = sum(1 for t in board.GetTracks() if t.GetClass() == "PCB_VIA")
    print(f"krt: {tracks} tracks, {vias} vias; {len(added)} pours added"
          + (f" ({', '.join(f'{n} on {l}' for n, l in added)})" if added else "")
          + (f"; classes relaxed in its project: {', '.join(relaxed)}" if relaxed else "")
          + f"; autoroute {took:.0f} s", flush=True)


main()
