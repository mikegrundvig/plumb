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


# (reference, pad number): the pin's name, as the netlist gives it
NAMES = {}
# (reference, pad number): the pin's type, as the netlist gives it (input, power_in, passive ...)
TYPES = {}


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
        # its other fields (LCSC, MPN ...): they ride on the footprint, for the parts list
        fields = {}
        for group in find(c, "fields"):
            for f in find(group, "field"):
                name = value(f, "name")
                text = f[-1] if len(f) > 2 and isinstance(f[-1], str) else ""
                if name and name not in ("Footprint", "Datasheet", "Description", "Reference", "Value"):
                    fields[name] = text
        parts.append({"ref": ref, "value": value(c, "value", ""), "footprint": fp, "fields": fields})
    pins = {}
    for n in find(nets[0], "net") if nets else []:
        name = value(n, "name")
        for node in find(n, "node"):
            pins[(value(node, "ref"), value(node, "pin"))] = name
            # what the pin is called rides on the pad, as KiCad's own netlist import leaves it
            # (the assembly match reads a diode's K and A from it)
            NAMES[(value(node, "ref"), value(node, "pin"))] = value(node, "pinfunction", "")
            TYPES[(value(node, "ref"), value(node, "pin"))] = value(node, "pintype", "")
    return parts, pins


def without_unreadable(text):
    """A footprint file's text without the drawings that have a `NaN` where a number belongs
    (JLCPCB's converter writes an arc it could not work out so, and KiCad then reads none of the
    file), and how many those were with the line of the first."""
    out, dropped, first = [], 0, None
    depth, start, line = 0, None, 1
    for i, ch in enumerate(text):
        if ch == "\n":
            line += 1
        if ch == "(":
            depth += 1
            if depth == 2:
                start, at = i, line
        elif ch == ")":
            if depth == 2 and start is not None:
                item = text[start:i + 1]
                if re.match(r"\((fp_arc|fp_line|fp_circle|fp_poly|fp_rect|fp_curve)\b", item) and re.search(r"[\s(]-?(NaN|nan|inf|Infinity)[\s)]", item):
                    dropped += 1
                    if first is None:
                        first = at + item[:re.search(r"[\s(]-?(NaN|nan|inf|Infinity)[\s)]", item).start() + 1].count("\n")
                    out.append((start, i + 1))
                start = None
            depth -= 1
    for a, b in reversed(out):
        text = text[:a] + text[b:]
    return text, dropped, first


def load_footprint(folder, name, ref, full, notes):
    """The footprint, or (None, why not) in words that say which of three things it is: no such
    library folder, no such file in it, or a file KiCad cannot read ("not found" for a file that was
    there sent an agent after library names for eight calls, 2026-12-08)."""
    if not os.path.isdir(folder):
        return None, "%s: %s (its library's folder is not there: %s)" % (ref, full, folder)
    path = os.path.join(folder, name + ".kicad_mod")
    if not os.path.isfile(path):
        names = sorted(f[:-10] for f in os.listdir(folder) if f.endswith(".kicad_mod"))
        close = [n for n in names if name.lower() in n.lower() or n.lower() in name.lower()][:3]
        if not close:   # a name a letter or two out
            import difflib
            close = difflib.get_close_matches(name, names, 3, 0.7)
        return None, "%s: %s (the folder %s has no file %s.kicad_mod%s)" % (ref, full, folder, name, "; near names there: " + ", ".join(close) if close else "")
    try:
        fp = pcbnew.FootprintLoad(folder, name)
        err = ""
    except Exception as e:   # KiCad's parser says where it stopped
        fp, err = None, str(e).strip().splitlines()[-1] if str(e).strip() else ""
    if fp is not None:
        return fp, None
    with open(path, encoding="utf-8", errors="replace") as f:
        text = f.read()
    cleaned, dropped, line = without_unreadable(text)
    if dropped:
        import tempfile
        tmp = tempfile.mkdtemp(suffix=".pretty")
        with open(os.path.join(tmp, name + ".kicad_mod"), "w", encoding="utf-8") as f:
            f.write(cleaned)
        try:
            fp = pcbnew.FootprintLoad(tmp, name)
        except Exception:
            fp = None
        if fp is not None:
            notes.append("%s: KiCad cannot read its footprint file as it is (%s, line %d: `NaN` where a number belongs, in %d drawing%s; its maker's converter wrote them): built without %s. Pads, courtyard and the other drawings are as the file has them; KiCad's own editor will not open the file until the line is taken out"
                         % (ref, path, line, dropped, "" if dropped == 1 else "s", "it" if dropped == 1 else "them"))
            return fp, None
    return None, "%s: %s (the file is there and KiCad cannot read it: %s%s)" % (ref, full, path, "; " + err if err else "; open it in KiCad's footprint editor for the line")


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
    # each pin's type as its symbol gives it ({"U1.7": "input"}), for the pins the netlist gives none
    symbol_types = {}
    if "--types" in sys.argv[4:]:
        with open(sys.argv[sys.argv.index("--types") + 1]) as f:
            symbol_types = json.load(f)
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
    missing, unwired, notes = [], [], []
    x = ORIGIN[0]
    for p in parts:
        lib, name = p["footprint"].split(":", 1)
        folder = libs.get(lib) or os.path.join(stock, lib + ".pretty")
        fp, why = load_footprint(folder, name, p["ref"], p["footprint"], notes)
        if fp is None:
            missing.append(why)
            continue
        fp.SetFPID(pcbnew.LIB_ID(lib, name))
        fp.SetReference(p["ref"])
        fp.SetValue(p["value"])
        for name, text in p["fields"].items():
            fp.SetField(name, text)
            field = fp.GetField(name)
            if field is not None:
                field.SetVisible(False)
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
        # no pour under it, where the intent asks ([[no_pour]]): a keep-out for pours only, in the
        # board's copy of the footprint, so it goes where the part goes
        for bare in intent.get("no_pour", []):
            if p["ref"] not in bare.get("parts", []):
                continue
            court = fp.GetCourtyard(pcbnew.B_CrtYd if fp.IsFlipped() else pcbnew.F_CrtYd)
            cb = court.BBox() if court.OutlineCount() else fp.GetBoundingBox(False)
            m = int(float(bare.get("margin", 0.0)) * MM)
            area = pcbnew.ZONE(fp)
            area.SetIsRuleArea(True)
            area.SetZoneName("no pour under %s" % p["ref"])
            lset = pcbnew.LSET()
            wanted = bare.get("layers") or [board.GetLayerName(l) for l in board.GetEnabledLayers().CuStack()]
            for lname in wanted:
                layer = board.GetLayerID(lname)
                if layer < 0 or not pcbnew.IsCopperLayer(layer) or not board.IsLayerEnabled(layer):
                    fail("[[no_pour]] layer %s is not a copper layer of this %d-layer board" % (lname, layers))
                lset.AddLayer(layer)
            area.SetLayerSet(lset)
            for forbid in (area.SetDoNotAllowTracks, area.SetDoNotAllowVias, area.SetDoNotAllowPads, area.SetDoNotAllowFootprints):
                forbid(False)
            (area.SetDoNotAllowZoneFills if hasattr(area, "SetDoNotAllowZoneFills") else area.SetDoNotAllowCopperPour)(True)
            ol = area.Outline()
            ol.NewOutline()
            for px, py in ((cb.GetLeft() - m, cb.GetTop() - m), (cb.GetRight() + m, cb.GetTop() - m), (cb.GetRight() + m, cb.GetBottom() + m), (cb.GetLeft() - m, cb.GetBottom() + m)):
                ol.Append(int(px), int(py))
            fp.Add(area)
        numbers = {pad.GetNumber() for pad in fp.Pads()}
        for pad in fp.Pads():
            n = pins.get((p["ref"], pad.GetNumber()))
            if n:
                pad.SetNet(nets[n])
            # (KiCad leaves a pad whose pin TYPE says no_connect out of its pours, which would change
            # what the board is for a type somebody wrote in a netlist: such a type is not carried.
            # Any other is: the board review tells an IC's supply pin from an input tied to a rail
            # by it)
            called = NAMES.get((p["ref"], pad.GetNumber()), "")
            if called:
                pad.SetPinFunction(called)
            kind = TYPES.get((p["ref"], pad.GetNumber()), "") or symbol_types.get("%s.%s" % (p["ref"], pad.GetNumber()), "")
            if kind and "no_connect" not in kind:
                pad.SetPinType(kind)
        for (ref, pin), n in pins.items():
            if ref == p["ref"] and pin not in numbers:
                unwired.append("%s.%s (%s): the footprint has no pad %s" % (ref, pin, n, pin))
    if missing:
        fail("footprints that could not be loaded: " + "; ".join(missing))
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
    print(json.dumps({"built": out, "parts": len(parts), "nets": len(nets), "layers": layers, "size": [w, h], "notes": notes,
                      "pours": [[p["net"], p["layers"]] for p in intent.get("pour", [])], "classes": [c["name"] for c in classes]}))


main()
