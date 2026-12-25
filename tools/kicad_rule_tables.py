"""What the design rules ask of the router, worked out for one board.

The router draws tracks, vias and pours of nets it knows, on layers it
knows, in places it knows cell by cell. So every rule can be answered ahead
of time for each combination of:

  group   nets that every rule treats alike (usually a net class);
  layer   a copper layer;
  place   which of the rules' area tests hold there (inside a named area,
          inside a part's courtyard): yes, no, or "on the edge", where the
          stricter answer is taken. Only the combinations of answers that
          occur somewhere on the board are places (`place_digits`).

The tables say, for each fixed thing on the board and for copper already
routed, how far a track, via or pour of each group must stay on each layer
in each kind of place. Lists run group, then layer, then place:
index = (group * layers + layer) * places + place.

Anything a rule asks that cannot be worked out is collected in `problems`;
kicad_export.py stops on those.
"""
import itertools

import pcbnew

from kicad_items import BoardItem, Context, drawn
from kicad_rules import MISSING, DictItem, NotUnderstood, evaluate, pair_base, same

MM = 1e6
MAX_AREA_TESTS = 20
MAX_PLACES = 255


def poly_set(polys):
    out = pcbnew.SHAPE_POLY_SET()
    for pts in polys:
        one = pcbnew.SHAPE_POLY_SET()
        one.NewOutline()
        for x, y in pts:
            one.Append(int(round(x * MM)), int(round(y * MM)))
        out.BooleanAdd(one)
    return out


def chain(c):
    return [[c.CPoint(i).x / MM, c.CPoint(i).y / MM] for i in range(c.PointCount())]


def shape_polys(obj, layer):
    """A drawing or text as polygons (its outlines; text by its box if
    KiCad will not give its strokes)."""
    poly = pcbnew.SHAPE_POLY_SET()
    try:
        obj.TransformShapeToPolygon(poly, layer, 0, 5000, pcbnew.ERROR_OUTSIDE)
    except Exception:
        poly = pcbnew.SHAPE_POLY_SET()
    if poly.OutlineCount() == 0:
        box = obj.GetBoundingBox()
        if box.GetWidth() <= 0 or box.GetHeight() <= 0:
            return []
        x0, y0, x1, y1 = box.GetLeft() / MM, box.GetTop() / MM, box.GetRight() / MM, box.GetBottom() / MM
        return [[[x0, y0], [x1, y0], [x1, y1], [x0, y1]]]
    return [chain(poly.Outline(k)) for k in range(poly.OutlineCount())]


def condition_facts(rules):
    """What the rules' conditions look at in a net: name patterns, pair
    patterns, whether any asks if two items are the two sides of a pair, and
    the pad-to-pad paths they name."""
    names, pairs, coupled, paths = set(), set(), False, set()

    def walk(node):
        nonlocal coupled
        if node[0] == "cmp":
            sides = [node[2], node[3]]
            for a, b in (sides, sides[::-1]):
                if a[0] == "prop" and a[2] == "NetName" and b[0] == "str":
                    names.add(b[1])
                if a[0] == "prop" and a[2] == "Net" and b[0] == "num":
                    raise NotUnderstood("compares a net with a number: KiCad 10 drops the whole rule file over that")
        if node[0] == "call":
            if node[2] == "inDiffPair":
                pairs.add(node[3][0])
            if node[2] == "isCoupledDiffPair":
                coupled = True
            if node[2] == "fromTo":
                if len(node[3]) != 2:
                    raise NotUnderstood("fromTo() wants two pads")
                paths.add((node[3][0].lower(), node[3][1].lower()))
        for child in node[1:]:
            if isinstance(child, tuple):
                walk(child)

    for tree in rules.trees():
        walk(tree)
    return sorted(names), sorted(pairs), coupled, sorted(paths)


class Tables:
    def __init__(self, board, rules, nets, classes, cu):
        self.board, self.rules, self.cu = board, rules, cu
        self.bds = board.GetDesignSettings()
        self.ctx = Context(board)
        self.ctx.copper = cu
        self.layer_names = [board.GetLayerName(layer) for layer in cu]
        self.problems = list(rules.problems)
        self.nets, self.net_classes = nets, classes
        self.tests = rules.area_tests()
        if len(self.tests) > MAX_AREA_TESTS:
            self.problems.append("the rules test %d different areas or courtyards; the router handles %d"
                                 % (len(self.tests), MAX_AREA_TESTS))
            self.tests = self.tests[:MAX_AREA_TESTS]
        # "on the edge" of an area: within the widest track or via's reach of
        # its outline (any width a rule might yet set counted in)
        sizes = [v for c in classes.values() for v in (c["track"], c["via_d"])]
        sizes += [w.get(b, 0.0) for rule in rules.rules for k, w in rule.wants.items()
                  if k in ("track_width", "via_diameter", "connection_width") for b in ("min", "opt", "max")]
        self.reach = max(sizes, default=0.0) / 2 + 0.1
        self.region_list = self.regions()
        self.make_places()
        self.physical = any(k in rule.wants for rule in rules.rules for k in ("physical_clearance", "physical_hole_clearance"))
        self.make_groups()

    # ---- the kinds of place there are -----------------------------------------

    def make_places(self):
        """Every combination of answers to the area tests that occurs
        somewhere on some copper layer: a digit per test, 0 = outside, 1 =
        inside, 2 = on the edge. Worked out with polygons, so twenty tests
        that seldom overlap make a few dozen places, not 3^20."""
        box = self.board.GetBoardEdgesBoundingBox()
        box.Inflate(int(2 * MM))
        whole = poly_set([[[box.GetLeft() / MM, box.GetTop() / MM], [box.GetRight() / MM, box.GetTop() / MM],
                           [box.GetRight() / MM, box.GetBottom() / MM], [box.GetLeft() / MM, box.GetBottom() / MM]]])
        reach, combos = int(self.reach * MM), set()
        for li in range(len(self.cu)):
            parts = []
            for region in self.region_list:
                base = poly_set(region["polys"].get(str(li), []))
                other = pcbnew.SHAPE_POLY_SET(base)
                if region["enclosed"]:           # wholly inside: only well in
                    other.Deflate(reach, pcbnew.CORNER_STRATEGY_ROUND_ALL_CORNERS, 5000)
                    core, band = other, pcbnew.SHAPE_POLY_SET(base)
                    band.BooleanSubtract(other)
                else:                            # touches: anywhere in it, and its edge is just outside
                    other.Inflate(reach, pcbnew.CORNER_STRATEGY_ROUND_ALL_CORNERS, 5000)
                    core, band = base, other
                    band.BooleanSubtract(base)
                parts.append((core, band))

            def walk(k, here, digits):
                if k == len(parts):
                    combos.add(tuple(digits))
                    return
                core, band = parts[k]
                inside, edge, out = (pcbnew.SHAPE_POLY_SET(here) for _ in range(3))
                inside.BooleanIntersection(core)
                edge.BooleanIntersection(band)
                out.BooleanSubtract(core)
                out.BooleanSubtract(band)
                for digit, piece in ((0, out), (1, inside), (2, edge)):
                    if not piece.IsEmpty():
                        walk(k + 1, piece, digits + [digit])
            walk(0, whole, [])
        self.place_digits = sorted(combos) or [()]
        if len(self.place_digits) > MAX_PLACES:
            self.problems.append("the rules' areas and courtyards cut the board into %d kinds of place; the router handles %d"
                                 % (len(self.place_digits), MAX_PLACES))
            self.place_digits = self.place_digits[:MAX_PLACES]
        self.places = len(self.place_digits)

    # ---- nets the rules cannot tell apart ------------------------------------

    def make_groups(self):
        try:
            names, pairs, coupled, self.ctx.path_tests = condition_facts(self.rules)
        except NotUnderstood as e:
            self.problems.append("a rule %s" % e)
            names, pairs, coupled = [], [], False
        all_names = {n["name"] for n in self.nets}
        keys, self.group_of, self.members = {}, [], []
        self.group_names, self.groups = [], {}
        for i, net in enumerate(self.nets):
            name = net["name"]
            base = pair_base(name)
            paired = bool(base and base[0] + base[2] in all_names)
            key = (net["class"], tuple(same(name, p) for p in names),
                   tuple(paired and same(base[0], p) for p in pairs), name if coupled and paired else None,
                   tuple(self.ctx.paths(name).values()))
            if key not in keys:
                keys[key] = len(self.members)
                count = sum(1 for k in keys if k[0] == net["class"])
                label = net["class"] if count == 1 else "%s#%d" % (net["class"], count)
                self.group_names.append(label)
                self.groups[label] = dict(self.net_classes[net["class"]])
                self.members.append([])
            self.group_of.append(keys[key])
            self.members[keys[key]].append(i)

    # ---- copper yet to be drawn ----------------------------------------------

    def yet(self, kind, group, layer, areas, avoid=None, net=None, width=None):
        """A track, via or pour of this group on this layer; `avoid` is a net
        it must not be (so a same-net test comes out false), or `net` the
        one it must be."""
        nets = [net] if net is not None else [i for i in self.members[group] if i != avoid] or self.members[group]
        net = self.nets[nets[0]]
        c = self.groups[self.group_names[group]]
        return drawn(kind, net["name"], self.ctx.net_class(net["name"]), self.board.GetNetcodeFromNetname(net["name"]),
                     self.layer_names[layer], areas, self.ctx, width or c["track"], (c["via_d"], c["via_drill"]), self.layer_names)

    def certain(self, place):
        """Every yes/no answer to the area tests that a place stands for: an
        edge-of-area answer stands for both."""
        digits = self.place_digits[place]
        options = [(False,) if d == 0 else (True,) if d == 1 else (False, True) for d in digits]
        return [dict(zip(self.tests, combo)) for combo in itertools.product(*options)]

    def everywhere(self):
        return [dict(zip(self.tests, combo)) for combo in itertools.product((False, True), repeat=len(self.tests))]

    def trouble(self, why):
        if why not in self.problems:
            self.problems.append(why)

    def ask(self, constraint, a, b, default, layer, bound="min"):
        """`layer`: a copper layer's index, a layer's name, or None."""
        try:
            name = self.layer_names[layer] if isinstance(layer, int) else layer
            return self.rules.ask(constraint, a, b, default, name, bound)
        except NotUnderstood as e:
            why = "a %s rule asks something that cannot be worked out: %s" % (constraint, e)
            if why not in self.problems:
                self.problems.append(why)
            return default

    def find(self, constraint, a, b, layer):
        try:
            return self.rules.find(constraint, a, b, self.layer_names[layer] if layer is not None else None)
        except NotUnderstood as e:
            why = "a %s rule asks something that cannot be worked out: %s" % (constraint, e)
            if why not in self.problems:
                self.problems.append(why)
            return None

    def table(self, value):
        """value(group, layer, areas) for every group, layer and place; a
        place on the edge of an area takes the largest of its answers."""
        return [max(value(g, layer, areas) for areas in self.certain(place))
                for g in range(len(self.members)) for layer in range(len(self.cu)) for place in range(self.places)]

    # ---- the tables ----------------------------------------------------------

    def spacing(self, fixed, own, avoid, override=None, kind=None, hole=False):
        """What a fixed item (or copper already routed) asks of a track, a
        via and a pour of every group: copper clearance, clearance to its
        hole, and hole to hole. `own` is its own clearance; `fixed(layer)`
        gives the item as it is on that layer, possibly several ways.
        `override` is a pad's own clearance setting, which KiCad puts above
        every rule (tried with 10.0.8). `kind` and `hole` say what it is, for
        the rules that hold inside one net.

        As KiCad's engine does: a custom rule's clearance stands as written,
        even below the board's minimum; with no rule, the larger of the two
        net classes' clearances, and never under the board's minimum."""
        floor = self.bds.m_MinClearance / MM

        def clearance(drawn_kind):
            def value(g, layer, areas):
                other = self.yet(drawn_kind, g, layer, areas, avoid)
                most = 0.0
                for it in fixed(layer):
                    rule = None if override else self.find("clearance", it, other, layer)
                    if override:
                        v = max(override, floor)
                    elif rule is not None and rule.severity != "ignore" and "min" in rule.wants["clearance"]:
                        v = rule.wants["clearance"]["min"]
                    else:
                        v = max(floor, own, self.groups[self.group_names[g]]["clearance"])
                    v = max(v, self.ask("creepage", it, other, 0.0, layer))
                    if drawn_kind != "Zone":        # KiCad fills a pour by clearance alone
                        v = max(v, self.ask("physical_clearance", it, other, 0.0, layer))
                    most = max(most, v)
                return most
            return self.table(value)

        def to_hole(drawn_kind, constraint="hole_clearance", default=None):
            default = self.bds.m_HoleClearance / MM if default is None else default
            physical = constraint == "hole_clearance" and drawn_kind != "Zone"

            def value(g, layer, areas):
                other = self.yet(drawn_kind, g, layer, areas, avoid)
                if override and constraint == "hole_clearance":
                    # a pad's own clearance is its hole clearance too, over every
                    # rule, never under the board's (KiCad 10.0.8: "Local override")
                    asked = max(override, self.bds.m_HoleClearance / MM)
                else:
                    asked = max(self.ask(constraint, it, other, default, layer) for it in fixed(layer))
                return max(asked, max((self.ask("physical_hole_clearance", it, other, 0.0, layer) for it in fixed(layer)), default=0.0) if physical else 0.0)
            return self.table(value)

        out = {"clr": {"track": clearance("Track"), "via": clearance("Via"), "zone": clearance("Zone")},
               "hole": {"track": to_hole("Track"), "via": to_hole("Via"), "zone": to_hole("Zone")},
               "h2h": to_hole("Via", "hole_to_hole", self.bds.m_HoleToHoleMin / MM)}
        if self.physical and avoid is not None and kind is not None:
            out.update(self.inside_one_net(fixed, kind, hole, avoid))
        return out

    def inside_one_net(self, fixed, kind, hole, net):
        """The physical clearances count inside one net too (KiCad 10.0.8
        flags a track against the via it ends on). Between a via and a pad,
        or two vias, of one net they can be kept, and are returned; between
        things that must touch to be connected they cannot be met at all."""
        g = self.group_of[net]
        out = {}
        for constraint, key in (("physical_clearance", "own_via"), ("physical_hole_clearance", "own_hole_via")):
            for drawn_kind in ("Track", "Via"):
                if constraint == "physical_hole_clearance" and not (hole or drawn_kind == "Via"):
                    continue                # no hole in the pair
                most, rule = 0.0, None
                for layer in range(len(self.cu)):
                    for areas in self.everywhere():
                        other = self.yet(drawn_kind, g, layer, areas, net=net)
                        for it in fixed(layer):
                            v = self.ask(constraint, it, other, 0.0, layer)
                            if v > most:
                                most, rule = v, self.find(constraint, it, other, layer)
                if most <= 0:
                    continue
                if drawn_kind == "Via" and kind in ("Pad", "Via"):
                    out[key] = most
                else:
                    self.trouble("%s: asks %.3f mm between a %s and a %s of the same net, which have to touch to be "
                                 "connected (KiCad flags every such joint); give the rule a condition that leaves them out"
                                 % (rule.name if rule else constraint, most, kind.lower(), drawn_kind.lower()))
        return out

    def for_item(self, obj, own, override=None):
        item = BoardItem(obj, self.ctx)
        code = obj.GetNetCode() if hasattr(obj, "GetNetCode") else 0
        avoid = next((i for i, n in enumerate(self.nets) if n["name"] == (obj.GetNetname() if code else None)), None)
        hole = isinstance(obj, pcbnew.PCB_VIA) or (isinstance(obj, pcbnew.PAD) and obj.GetDrillSize().x > 0)
        return self.spacing(lambda layer: [item], own, avoid, override, item.props["Type"], hole)

    def for_routed(self, kind, group):
        """Copper of this group once routed: wherever it may lie."""
        own = self.groups[self.group_names[group]]["clearance"]
        net = self.members[group][0]
        # measured against copper of another net (the one it avoids), so a rule about "other nets" applies
        out = self.spacing(lambda layer: [self.yet(kind, group, layer, areas, net=net) for areas in self.everywhere()], own, net)
        if self.physical:
            out.update(self.inside_one_net(lambda layer: [self.yet(kind, group, layer, areas, net=net) for areas in self.everywhere()],
                                           kind, kind == "Via", net))
        return out

    def edge(self, kind):
        """Copper to the board's edge: the edge clearance, and any physical
        clearance to the lines that draw the edge."""
        default = self.bds.m_CopperEdgeClearance / MM
        line = DictItem({"Type": "Graphic", "Layer": "Edge.Cuts", "Net": None, "NetName": None, "NetClass": None,
                         "Parent": None, "Locked": False}, layers={"Edge.Cuts"})

        def value(g, layer, areas):
            it = self.yet(kind, g, layer, areas)
            return max(self.ask("edge_clearance", it, None, default, layer), self.ask("physical_clearance", it, line, 0.0, layer))
        return self.table(value)

    def asserted_false(self, it, layer):
        """Does any rule's assertion fail for this item? (Every assertion
        rule that applies is checked; none overrides another.)"""
        try:
            name = self.layer_names[layer]
            return any(not evaluate(rule.wants["assertion"]["expr"], it, None) for rule in self.rules.every("assertion", it, None, name))
        except NotUnderstood as e:
            self.trouble("an assertion asks something that cannot be worked out: %s" % e)
            return False

    def disallowed(self, kind, words):
        """Where a track, via or pour of each group may not be: where a
        disallow rule says so, or where an assertion would fail for it."""
        def value(g, layer, areas):
            it = self.yet(kind, g, layer, areas)
            rule = self.find("disallow", it, None, layer)
            if rule and rule.severity != "ignore" and set(rule.wants["disallow"]["items"]) & words:
                return True
            return kind != "Zone" and self.asserted_false(it, layer)
        out = self.table(value)
        for g, layer, place in self.no_room.get(kind, ()):       # no size suits both sides of an area's edge
            out[(g * len(self.cu) + layer) * self.places + place] = True
        return out

    def graphics(self):
        """Drawings and text. On a copper layer they are copper of no net.
        On any other layer they matter only under a physical clearance rule,
        and only to vias: a via's hole goes through every layer, so KiCad
        measures it against silk, mask, paste, courtyard and fab drawings
        too (10.0.8). Returns the copper ones with their rules, and the
        others that ask a via to keep away with how far."""
        tech = {}
        for name in ("SilkS", "Mask", "Paste", "Adhes", "CrtYd", "Fab"):
            tech[getattr(pcbnew, "F_" + name)] = 0
            tech[getattr(pcbnew, "B_" + name)] = len(self.cu) - 1
        # each with the footprint it belongs to (None: the board's), so a
        # placement can move it with its part
        items = [(d, None) for d in self.board.GetDrawings()]
        for fp in self.ctx.footprints:
            items += [(g, fp.GetReference()) for g in fp.GraphicalItems()] + [(f, fp.GetReference()) for f in fp.GetFields() if f.IsVisible()]
        copper, other = [], []
        # openings drawn in the solder mask (logos, test areas): KiCad calls
        # copper of two nets under one a bridge, so tracks and vias keep out
        self.mask_openings = []
        for obj, owner in items:
            layer = obj.GetLayer()
            if layer in (pcbnew.F_Mask, pcbnew.B_Mask) and not (hasattr(obj, "IsVisible") and not obj.IsVisible()):
                polys = shape_polys(obj, layer)
                if polys:
                    self.mask_openings.append({"side": tech[layer], "polys": polys, "owner": owner})
            if layer not in self.cu and not (self.physical and layer in tech):
                continue
            if hasattr(obj, "IsVisible") and not obj.IsVisible():
                continue
            polys = shape_polys(obj, layer)
            if not polys:
                continue
            item = BoardItem(obj, self.ctx)
            if layer in self.cu:
                copper.append({"layer": self.cu.index(layer), "polys": polys, "rules": self.for_item(obj, 0.0), "owner": owner})
                continue
            name = self.board.GetLayerName(layer)
            side = tech[layer]
            gap, hole_gap = (self.table(lambda g, _layer, areas: self.ask(c, item, self.yet("Via", g, side, areas), 0.0, name))
                             for c in ("physical_clearance", "physical_hole_clearance"))
            if max(gap) > 0 or max(hole_gap) > 0:
                other.append({"side": side, "polys": polys, "via_gap": gap, "via_hole_gap": hole_gap, "owner": owner})
        if self.physical:
            # whole footprints: KiCad 10.0.8 flags every via on the board against one under such a rule
            for fp in self.ctx.footprints:
                part = DictItem({"Type": "Footprint", "Reference": fp.GetReference(), "Value": fp.GetValue(), "Net": MISSING,
                                 "NetName": MISSING, "NetClass": MISSING, "Parent": None, "Locked": bool(fp.IsLocked()),
                                 "Layer": self.board.GetLayerName(fp.GetLayer())})
                for g in range(len(self.members)):
                    for kind in ("Via", "Track"):
                        if self.ask("physical_clearance", part, self.yet(kind, g, 0, {t: False for t in self.tests}), 0.0, None) > 0:
                            rule = self.find("physical_clearance", part, self.yet(kind, g, 0, {t: False for t in self.tests}), None)
                            self.trouble("%s: asks a physical clearance between a %s and a whole footprint, which is not planned for"
                                         % (rule.name if rule else "physical_clearance", kind.lower()))
        return copper, other

    def regions(self):
        """Where each area test holds: polygons per copper layer."""
        out = []
        for test, arg in self.tests:
            polys = {}
            if test in ("intersectsArea", "enclosedByArea"):
                for area in self.ctx.areas_named(arg):
                    outline = area.Outline()
                    for li, layer in enumerate(self.cu):
                        if area.IsOnLayer(layer):
                            polys.setdefault(str(li), []).extend(chain(outline.Outline(k)) for k in range(outline.OutlineCount()))
            else:
                sides = {"intersectsCourtyard": (pcbnew.F_CrtYd, pcbnew.B_CrtYd),
                         "intersectsFrontCourtyard": (pcbnew.F_CrtYd,), "intersectsBackCourtyard": (pcbnew.B_CrtYd,)}[test]
                try:
                    footprints = self.ctx.footprints_matching(arg)
                except NotUnderstood as e:
                    self.problems.append("%s('%s'): %s" % (test, arg, e))
                    footprints = []
                for fp in footprints:
                    for side in sides:
                        court = fp.GetCourtyard(side)
                        for li in range(len(self.cu)):       # a courtyard counts on every copper layer
                            polys.setdefault(str(li), []).extend(chain(court.Outline(k)) for k in range(court.OutlineCount()))
            if not polys:
                self.problems.append("%s('%s') names nothing on this board" % (test, arg))
            out.append({"test": test, "arg": arg, "enclosed": test == "enclosedByArea", "polys": polys})
        return out

    def sizes(self):
        """Track width and via size per group, where rules set them: one
        value per layer and place. `self.sized` keeps, for a group whose
        sizes are not the same everywhere, the lists the router needs
        (layer, then place): the track's width with the narrowest and widest
        a rule allows there, and the via's diameter and drill.

        On the edge of an area a track might or might not count as touching
        it, so there the width has to suit both answers. A via's size by
        layer, or by an area that is not on every copper layer, is not
        worked out: a via is one size through all its layers."""
        self.sized = {}
        self.notes = []                 # sizes changed from what a class asked, said once per export
        self.no_room = {"Track": set(), "Via": set()}      # (group, layer, place) where no size suits
        floors = {"track_width": self.bds.m_TrackMinWidth / MM, "via_diameter": self.bds.m_ViasMinSize / MM,
                  "hole_size": self.bds.m_MinThroughDrill / MM, "diff_pair_gap": 0.0}
        layers = range(len(self.cu))
        plain = 0                       # the place outside every area (first in the sorted list)
        for g, label in enumerate(self.group_names):
            c = self.groups[label]

            def one(constraint, kind, bound):
                seen = {self.ask(constraint, self.yet(kind, g, layer, areas), None, None, layer, bound)
                        for layer in layers for areas in self.everywhere()}
                if len(seen) > 1:
                    self.trouble("a %s rule gives %s different values by layer or area" % (constraint, label))
                return next(iter(seen))

            def table(constraint, kind, default):
                """(value, narrowest, widest) per layer and place. The board's
                own minimum stands wherever no rule names one (as in KiCad).
                On the edge of an area both answers must be met; where they
                cannot be (inside at most 0.25, outside at least 0.3), the
                edge is closed to this group's tracks or vias."""
                out = []
                for layer in layers:
                    for place in range(self.places):
                        asked = [[self.ask(constraint, self.yet(kind, g, layer, areas), None, floor, layer, b)
                                  for b, floor in (("min", floors[constraint]), ("opt", None), ("max", None))]
                                 for areas in self.certain(place)]
                        lo = max(a[0] for a in asked)
                        hi = min((a[2] for a in asked if a[2] is not None), default=None)
                        value = min(a[1] if a[1] is not None else default for a in asked)
                        if hi is not None and lo > hi + 1e-9:
                            if len(asked) > 1:
                                self.no_room[kind].add((g, layer, place))
                            else:
                                self.trouble("%s rules ask %s for at least %.3f and at most %.3f mm" % (constraint, label, lo, hi))
                        value = max(value, lo)
                        value = min(value, hi) if hi is not None else value
                        out.append((value, lo, hi))
                return out

            track = table("track_width", "Track", c["track"])
            if track[plain][0] > c["track"] + 1e-9:
                self.notes.append("%s tracks are %.3g mm, not the class's %.3g: a rule or the board's minimum track width "
                                  "asks at least %.3g" % (label, track[plain][0], c["track"], track[plain][1]))
            c["track"] = track[plain][0]
            if track[plain][1] > floors["track_width"] + 1e-9:
                c["min_track"] = track[plain][1]            # a neck may not go below it either
            via = {}
            for constraint, field in (("via_diameter", "via_d"), ("hole_size", "via_drill")):
                rows = table(constraint, "Via", c[field])
                values = [r[0] for r in rows]
                if constraint == "via_diameter":
                    # the smallest via this group may have anywhere: the board's own least, or
                    # a rule's (what a via shrunk to fit may not go under)
                    c["min_via"] = max(r[1] for r in rows)
                by_place = values[:self.places]
                if any(values[layer * self.places:(layer + 1) * self.places] != by_place for layer in layers):
                    self.trouble("a %s rule gives %s a different via by layer; a via is one size through all its layers"
                                 % (constraint, label))
                if len(set(by_place)) > 1 and any(len(r["polys"]) != len(self.cu) or len({str(v) for v in r["polys"].values()}) > 1
                                                  for r in self.region_list):
                    self.trouble("a %s rule sizes %s vias by an area that is not the same on every copper layer" % (constraint, label))
                via[field] = values
                c[field] = values[plain]
            if len({t[0] for t in track}) > 1 or len(set(via["via_d"])) > 1 or len(set(via["via_drill"])) > 1:
                self.sized[label] = {"track": [t[0] for t in track], "min": [t[1] for t in track],
                                     "max": [t[2] if t[2] is not None else 1e9 for t in track],
                                     "via_d": via["via_d"], "via_drill": via["via_drill"]}
            # the ring left around the via's hole, place by place; the most asked anywhere is
            # the least ring a via shrunk to fit keeps
            c["min_ring"] = 0.0
            for layer in layers:
                for place in range(self.places):
                    combos = self.certain(place)
                    ring = max(self.ask("annular_width", self.yet("Via", g, layer, areas), None,
                                        self.bds.m_ViasMinAnnularWidth / MM, layer) for areas in combos)
                    c["min_ring"] = max(c["min_ring"], ring)
                    d, h = via["via_d"][layer * self.places + place], via["via_drill"][layer * self.places + place]
                    if (d - h) / 2 < ring - 1e-9:
                        if len(combos) > 1:
                            self.no_room["Via"].add((g, layer, place))
                        else:
                            self.trouble("%s: its via (%.2f / %.2f mm) has less ring than the %.2f mm asked" % (label, d, h, ring))
            # the gap a differential pair keeps, by layer: an impedance rule sets one
            # on the outer layers and another on the inner (KiCad's jetson demo)
            gaps = [row[0] for row in table("diff_pair_gap", "Track", c.get("pair_gap", -1.0))][::self.places]
            if any(gp >= 0 for gp in gaps):
                class_gap = c.get("pair_gap")          # (not `plain`: that is the place index)
                gaps = [gp if gp >= 0 else (class_gap or 0.0) for gp in gaps]
                c["pair_gap"] = gaps[0]
                if len(set(gaps)) > 1:
                    entry = self.sized.setdefault(label, {"track": [t[0] for t in track], "min": [t[1] for t in track],
                                                          "max": [t[2] if t[2] is not None else 1e9 for t in track],
                                                          "via_d": via["via_d"], "via_drill": via["via_drill"]})
                    entry["pair_gap"] = gaps
            # Narrowest copper that may join copper: KiCad measures every
            # corner, junction and pad entry of a narrower track (10.0.8), so
            # the track and its necks may not go under it.
            spots = [(layer, areas) for layer in range(len(self.cu)) for areas in self.everywhere()]
            joint = max(self.ask("connection_width", self.yet("Track", g, layer, areas), None, self.bds.m_MinConn / MM, layer)
                        for layer, areas in spots)
            # where a rule (not just the board's setting) asks it, the shape of the
            # route matters too: see lengths()
            c["joint_rule"] = max(self.ask("connection_width", self.yet("Track", g, layer, areas), None, 0.0, layer)
                                  for layer, areas in spots)
            if joint > 0:
                c["track"] = max(c["track"], joint)
                c["min_track"] = max(c.get("min_track") or 0.0, joint)
                if label in self.sized:
                    for key in ("track", "min"):
                        self.sized[label][key] = [max(v, joint) for v in self.sized[label][key]]
            # an assertion that holds at the class width and fails for a neck: no necks
            thin = max(self.bds.m_TrackMinWidth / MM, c.get("min_track") or 0.0)
            if thin < c["track"] and any(self.asserted_false(self.yet("Track", g, layer, areas, width=thin), layer)
                                         and not self.asserted_false(self.yet("Track", g, layer, areas), layer)
                                         for layer, areas in spots):
                c["min_track"] = c["track"]

    def lengths(self):
        """Per net: shortest, target and longest length; and which nets a
        skew rule ties together."""
        groups = {}
        for i, net in enumerate(self.nets):
            it = drawn("Track", net["name"], self.ctx.net_class(net["name"]), self.board.GetNetcodeFromNetname(net["name"]),
                       self.layer_names[0], {}, self.ctx,
                       self.net_classes[net["class"]]["track"])
            net["length_min"] = self.ask("length", it, None, None, None)
            net["length_opt"] = self.ask("length", it, None, None, None, "opt")
            net["length_max"] = self.ask("length", it, None, None, None, "max")
            net["skew_max"] = net["via_max"] = None
            rule = self.find("via_count", it, None, None)
            if rule is not None and rule.severity != "ignore":
                want = rule.wants["via_count"]
                if want.get("min", 0) > 0:
                    self.trouble("%s: asks for at least %d vias on a net; the router adds none a net does not need"
                                 % (rule.name, want["min"]))
                if "max" in want and net["pour"]:
                    self.trouble("%s: limits the vias of %s, a pour net, whose pour is stitched with vias" % (rule.name, net["name"]))
                elif "max" in want:
                    net["via_max"] = int(want["max"])
            # the shortest and longest a single track may be: the strictest answer over every layer
            net["segment_min"] = net["segment_max"] = None
            for layer in range(len(self.layer_names)):
                lo, hi = self.ask("track_segment_length", it, None, None, layer), self.ask("track_segment_length", it, None, None, layer, "max")
                if lo is not None:
                    net["segment_min"] = max(net["segment_min"] or 0.0, lo)
                if hi is not None:
                    net["segment_max"] = min(net["segment_max"] or hi, hi)
            if net["segment_min"] and net["segment_max"] and net["segment_min"] * 2 > net["segment_max"]:
                self.trouble("track_segment_length: %s may have no track under %.3f mm nor over %.3f mm; cutting a long one "
                             "needs the longest to be twice the shortest" % (net["name"], net["segment_min"], net["segment_max"]))
            # the sharpest angle its tracks may meet at: the strictest answer over every layer
            net["angle_min"] = None
            for name in self.layer_names:
                rule = self.find("track_angle", it, None, self.layer_names.index(name))
                if rule is None or rule.severity == "ignore":
                    continue
                want = rule.wants["track_angle"]
                if want.get("max", 180.0) < 180.0:
                    self.trouble("%s: a largest track angle under 180° forbids a straight joint between two tracks" % rule.name)
                if want.get("min", 0.0) > 134.9:
                    # KiCad 10.0.8 measures a 45° turn as 134.9999°, so 135 itself cannot be relied on
                    self.trouble("%s: asks %g° between tracks; tracks here turn in steps of 45°, which KiCad measures as "
                                 "134.9999°, so 134° is the most that can be kept" % (rule.name, want["min"]))
                elif "min" in want:
                    net["angle_min"] = max(net["angle_min"] or 0.0, want["min"])
            # A connection_width rule: KiCad also measures the notch inside an
            # acute corner (0.21 mm on a 0.3 mm track, 10.0.8), so such a net
            # turns no sharper than 90°.
            if self.groups[self.group_names[self.group_of[i]]].get("joint_rule", 0.0) > 0:
                net["angle_min"] = max(net["angle_min"] or 0.0, 90.0)
            rule = self.find("skew", it, None, None)
            if rule is not None and rule.severity != "ignore" and "max" in rule.wants["skew"]:
                want = rule.wants["skew"]
                if want.get("within_diff_pairs"):
                    net["skew_max"] = want["max"]
                else:
                    groups.setdefault(rule.name, {"max": want["max"], "nets": []})["nets"].append(i)
        return [g for g in groups.values() if len(g["nets"]) > 1]

    def pad_to_pour(self, pad, zones):
        """How a rule says this pad meets its net's pour, if any does."""
        out = {}
        item = BoardItem(pad, self.ctx)
        for zone in zones:
            z = BoardItem(zone, self.ctx)
            rule = self.find("zone_connection", item, z, None)
            if rule is not None and rule.severity != "ignore":
                out["zone_connection"] = {"solid": "full", "thermal_reliefs": "thermal", "none": "none"}.get(
                    rule.wants["zone_connection"]["value"])
            gap = self.ask("thermal_relief_gap", item, z, None, None)
            if gap is not None:
                out["thermal_gap"] = gap
            spoke = self.ask("thermal_spoke_width", item, z, None, None, "opt")
            if spoke is not None:
                out["spoke_width"] = spoke
            out["min_spokes"] = int(self.ask("min_resolved_spokes", item, z, self.bds.m_MinResolvedSpokes, None))
            break
        return out
