#!/usr/bin/env python3
"""A KiCad board from a circuit: every part's footprint loaded and wired,
the outline, layers, pours and net classes from the intent file.

    kicad_build.py circuit.net board.intent.toml out.kicad_pcb

circuit.net is a KiCad netlist (s-expression, as `kicad-cli sch export
netlist` writes it, or written by hand or by a program): each component's
reference, value and footprint ("Library:Name"), each net's name and the
pins on it. Footprints are found through an fp-lib-table beside the netlist,
then KiCad's own table in the user's configuration, then KiCad's stock
footprint folder (KICAD_FOOTPRINTS overrides it). Parts are left beside the
board, as KiCad's Update PCB from Schematic leaves them, for `place`; a part
the intent file allows one rotation takes it. Writes out.kicad_pcb and its
project file (net classes, and rules a board-maker preset may raise later).
Prints one JSON line: what was built, or the error.
"""
import json
import os
import re
import sys
import tomllib

import pcbnew

MM = 1e6
ORIGIN = (100.0, 100.0)   # the outline's top-left, where KiCad's sheet puts boards


def fail(why):
    print(json.dumps({"error": why}))
    sys.exit(1)


def sexpr(text):
    """Parse an s-expression into nested lists of strings."""
    tokens = re.findall(r'\(|\)|"(?:[^"\\]|\\.)*"|[^\s()"]+', text)
    stack = [[]]
    for t in tokens:
        if t == "(":
            stack.append([])
        elif t == ")":
            done = stack.pop()
            stack[-1].append(done)
        elif t.startswith('"'):
            stack[-1].append(bytes(t[1:-1], "utf-8").decode("unicode_escape"))
        else:
            stack[-1].append(t)
    return stack[0]


def find(node, key):
    return [x for x in node if isinstance(x, list) and x and x[0] == key]


def value(node, key, default=None):
    f = find(node, key)
    return f[0][1] if f and len(f[0]) > 1 else default


def netlist(path):
    tree = sexpr(open(path, encoding="utf-8").read())
    root = tree[0] if tree and isinstance(tree[0], list) else tree
    comps = find(root, "components")
    nets = find(root, "nets")
    if not comps:
        fail("%s has no (components ...): not a KiCad netlist" % path)
    parts = []
    for c in find(comps[0], "comp"):
        ref, fp = value(c, "ref"), value(c, "footprint")
        if not ref:
            fail("a component without a ref in %s" % path)
        if not fp or ":" not in fp:
            fail("%s has no footprint (write it as Library:Name)" % ref)
        parts.append({"ref": ref, "value": value(c, "value", ""), "footprint": fp})
    pins = {}
    for n in find(nets[0], "net") if nets else []:
        name = value(n, "name")
        for node in find(n, "node"):
            pins[(value(node, "ref"), value(node, "pin"))] = name
    return parts, pins


def library_dirs(netlist_path):
    """Library nickname -> folder, from the tables KiCad would read."""
    proj = os.path.dirname(os.path.abspath(netlist_path))
    stock = os.environ.get("KICAD_FOOTPRINTS", "/usr/share/kicad/footprints")
    env = {"KIPRJMOD": proj}
    for v in ("KICAD10_FOOTPRINT_DIR", "KICAD9_FOOTPRINT_DIR", "KICAD8_FOOTPRINT_DIR", "KICAD_FOOTPRINT_DIR"):
        env[v] = os.environ.get(v, stock)
    out = {}
    tables = [os.path.join(proj, "fp-lib-table")]
    tables += [os.path.expanduser("~/.config/kicad/%s/fp-lib-table" % v) for v in ("10.0", "9.0")]
    for t in reversed(tables):   # the project's table wins
        if not os.path.exists(t):
            continue
        for lib in find(sexpr(open(t, encoding="utf-8").read())[0], "lib"):
            uri = re.sub(r"\$\{(\w+)\}", lambda m: env.get(m.group(1), m.group(0)), value(lib, "uri", ""))
            out[value(lib, "name")] = uri
    return out, stock


def main():
    net_path, intent_path, out = sys.argv[1], sys.argv[2], sys.argv[3]
    with open(intent_path, "rb") as f:
        intent = tomllib.load(f)
    b = intent.get("board", {})
    if not b.get("width") or not b.get("height"):
        fail("a board built from a circuit needs [board] width and height in the intent file")
    w, h, layers = float(b["width"]), float(b["height"]), int(b.get("layers", 2))
    if layers not in (2, 4, 6, 8):
        fail("[board] layers must be 2, 4, 6 or 8")
    parts, pins = netlist(net_path)
    libs, stock = library_dirs(net_path)

    board = pcbnew.BOARD()
    board.SetCopperLayerCount(layers)
    nets = {}
    for name in sorted({n for n in pins.values() if n}):
        ni = pcbnew.NETINFO_ITEM(board, name)
        board.Add(ni)
        nets[name] = ni
    back = {r for b in intent.get("back", []) for r in b.get("parts", [])}
    one_turn = {}
    for r in intent.get("rotations", []):
        if len(r.get("allow", [])) == 1:
            for p in r.get("parts", []):
                one_turn[p] = float(r["allow"][0])
    missing, unwired = [], []
    x = ORIGIN[0]
    for p in parts:
        lib, name = p["footprint"].split(":", 1)
        folder = libs.get(lib) or os.path.join(stock, lib + ".pretty")
        fp = pcbnew.FootprintLoad(folder, name) if os.path.isdir(folder) else None
        if fp is None:
            missing.append("%s: %s (looked in %s)" % (p["ref"], p["footprint"], folder))
            continue
        fp.SetFPID(pcbnew.LIB_ID(lib, name))
        fp.SetReference(p["ref"])
        fp.SetValue(p["value"])
        if p["ref"] in one_turn:
            fp.SetOrientationDegrees(one_turn[p["ref"]])
        # beside the board, below it, in a row
        fp.SetPosition(pcbnew.VECTOR2I(int(x * MM), int((ORIGIN[1] + h + 10) * MM)))
        bb = fp.GetBoundingBox(False)
        x += bb.GetWidth() / MM + 2
        board.Add(fp)
        if p["ref"] in back:
            # on the back, flipped left to right (placing turns it as KiCad turns a front part);
            # once it is on the board (KiCad crashes flipping a footprint that is not)
            fp.Flip(fp.GetPosition(), pcbnew.FLIP_DIRECTION_LEFT_RIGHT)
        numbers = {pad.GetNumber() for pad in fp.Pads()}
        for pad in fp.Pads():
            n = pins.get((p["ref"], pad.GetNumber()))
            if n:
                pad.SetNet(nets[n])
        for (ref, pin), n in pins.items():
            if ref == p["ref"] and pin not in numbers:
                unwired.append("%s.%s (%s): the footprint has no pad %s" % (ref, pin, n, pin))
    if missing:
        fail("footprints not found: " + "; ".join(missing))
    if unwired:
        fail("pins the footprints do not have: " + "; ".join(unwired))
    refs = {p["ref"] for p in parts}
    if back - refs:
        fail("[[back]] names parts the circuit does not have: " + ", ".join(sorted(back - refs)))
    stray = sorted({r for r, _ in pins if r not in refs})
    if stray:
        fail("the nets name parts the netlist has no component for: " + ", ".join(stray))

    # the outline
    x0, y0 = ORIGIN
    for a, c in (((x0, y0), (x0 + w, y0)), ((x0 + w, y0), (x0 + w, y0 + h)), ((x0 + w, y0 + h), (x0, y0 + h)), ((x0, y0 + h), (x0, y0))):
        s = pcbnew.PCB_SHAPE(board)
        s.SetShape(pcbnew.SHAPE_T_SEGMENT)
        s.SetStart(pcbnew.VECTOR2I(int(a[0] * MM), int(a[1] * MM)))
        s.SetEnd(pcbnew.VECTOR2I(int(c[0] * MM), int(c[1] * MM)))
        s.SetLayer(pcbnew.Edge_Cuts)
        s.SetWidth(int(0.1 * MM))
        board.Add(s)
    # pours over the whole board, at the Default class's clearance unless asked
    default_clearance = next((nc["clearance"] for nc in intent.get("netclass", []) if nc.get("name") == "Default" and "clearance" in nc), 0.2)
    for pour in intent.get("pour", []):
        if pour["net"] not in nets:
            fail("[[pour]] names net %s, which is not in the circuit" % pour["net"])
        for lname in pour["layers"]:
            layer = board.GetLayerID(lname)
            if layer < 0 or not pcbnew.IsCopperLayer(layer) or not board.IsLayerEnabled(layer):
                fail("[[pour]] layer %s is not a copper layer of this %d-layer board" % (lname, layers))
            z = pcbnew.ZONE(board)
            z.SetLayer(layer)
            z.SetNet(nets[pour["net"]])
            ol = z.Outline()
            ol.NewOutline()
            for px, py in ((x0, y0), (x0 + w, y0), (x0 + w, y0 + h), (x0, y0 + h)):
                ol.Append(int(px * MM), int(py * MM))
            # surface pads solid, through-hole pads on spokes, unless asked: a
            # 0.5 mm-pitch QFN's ground pins on thermal reliefs starve (2026-11-29)
            connect = {"solid": pcbnew.ZONE_CONNECTION_FULL, "thermal": pcbnew.ZONE_CONNECTION_THERMAL,
                       "tht_thermal": pcbnew.ZONE_CONNECTION_THT_THERMAL}.get(pour.get("connect", "tht_thermal"))
            if connect is None:
                fail("[[pour]] connect must be solid, thermal or tht_thermal, not %r" % pour.get("connect"))
            z.SetPadConnection(connect)
            z.SetLocalClearance(int(float(pour.get("clearance", default_clearance)) * MM))
            z.SetThermalReliefSpokeWidth(int(0.3 * MM))
            z.SetThermalReliefGap(int(0.3 * MM))
            z.SetMinThickness(int(0.2 * MM))
            z.SetIslandRemovalMode(pcbnew.ISLAND_REMOVAL_MODE_ALWAYS)
            board.Add(z)
    pcbnew.SaveBoard(out, board)

    # the project file: net classes; rules a preset raises later
    pro = out.replace(".kicad_pcb", ".kicad_pro")
    try:
        with open(pro) as f:
            d = json.load(f)
    except (OSError, ValueError):
        d = {}
    base = {"bus_width": 12, "diff_pair_gap": 0.25, "diff_pair_via_gap": 0.25, "diff_pair_width": 0.2, "line_style": 0,
            "microvia_diameter": 0.3, "microvia_drill": 0.1, "pcb_color": "rgba(0, 0, 0, 0.000)", "priority": 2147483647,
            "schematic_color": "rgba(0, 0, 0, 0.000)", "tuning_profile": "", "wire_width": 6,
            "name": "Default", "track_width": 0.2, "clearance": 0.2, "via_diameter": 0.6, "via_drill": 0.3}
    classes, patterns = [dict(base)], []
    for nc in intent.get("netclass", []):
        target = next((c for c in classes if c["name"] == nc["name"]), None)
        if target is None:
            target = dict(base, name=nc["name"], priority=len(classes))
            classes.append(target)
        for k in ("track_width", "clearance", "via_diameter", "via_drill"):
            if k in nc:
                target[k] = nc[k]
        patterns += [{"netclass": nc["name"], "pattern": n} for n in nc.get("nets", [])]
    d["net_settings"] = {"classes": classes, "meta": {"version": 5}, "net_colors": None, "netclass_assignments": None, "netclass_patterns": patterns}
    rules = d.setdefault("board", {}).setdefault("design_settings", {}).setdefault("rules", {})
    rules.setdefault("min_copper_edge_clearance", 0.3)
    # the board's minimum track width no wider than the narrowest class asked
    # (KiCad's 0.2 default made a 0.15 mm Default class route at 0.2, 2026-12-01);
    # a maker's preset raises it again where the maker needs more
    narrow = min(c["track_width"] for c in classes)
    if rules.get("min_track_width", 0.2) > narrow:
        rules["min_track_width"] = narrow
    with open(pro, "w") as f:
        json.dump(d, f, indent=2)
    print(json.dumps({"built": out, "parts": len(parts), "nets": len(nets), "layers": layers, "size": [w, h],
                      "pours": [[p["net"], p["layers"]] for p in intent.get("pour", [])], "classes": [c["name"] for c in classes]}))


main()
