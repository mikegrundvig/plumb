"""Board items as KiCad's rule conditions see them.

`BoardItem` wraps a pad, track, via or zone that is on the board, and
answers the properties and functions a rule condition may ask of it, with
real geometry for the area tests. `drawn` describes copper the router has
yet to draw: a track, a via or a pour of some net on some layer, whose
answers to the area tests are given (the router knows them per cell).

A property or function not listed here raises NotUnderstood, which stops
the export: a rule is never answered with a guess.
"""
import pcbnew

from kicad_rules import AREA_FUNCTIONS, Dim, DictItem, NotUnderstood, Whole, same

MM = 1e6
PAD_TYPE = {pcbnew.PAD_ATTRIB_PTH: "Through-hole", pcbnew.PAD_ATTRIB_SMD: "SMD",
            pcbnew.PAD_ATTRIB_CONN: "Edge connector", pcbnew.PAD_ATTRIB_NPTH: "NPTH, mechanical"}
PAD_SHAPE = {pcbnew.PAD_SHAPE_CIRCLE: "Circle", pcbnew.PAD_SHAPE_RECTANGLE: "Rectangle",
             pcbnew.PAD_SHAPE_OVAL: "Oval", pcbnew.PAD_SHAPE_TRAPEZOID: "Trapezoid",
             pcbnew.PAD_SHAPE_ROUNDRECT: "Rounded rectangle",
             pcbnew.PAD_SHAPE_CHAMFERED_RECT: "Chamfered rectangle", pcbnew.PAD_SHAPE_CUSTOM: "Custom"}
PAD_PROPERTY = {pcbnew.PAD_PROP_NONE: "None", pcbnew.PAD_PROP_BGA: "BGA pad",
                pcbnew.PAD_PROP_FIDUCIAL_GLBL: "Fiducial, global to board",
                pcbnew.PAD_PROP_FIDUCIAL_LOCAL: "Fiducial, local to footprint",
                pcbnew.PAD_PROP_TESTPOINT: "Test point pad", pcbnew.PAD_PROP_HEATSINK: "Heatsink pad",
                pcbnew.PAD_PROP_CASTELLATED: "Castellated pad"}
VIA_TYPE = {pcbnew.VIATYPE_THROUGH: "Through", pcbnew.VIATYPE_BLIND: "Blind",
            pcbnew.VIATYPE_BURIED: "Buried", pcbnew.VIATYPE_MICROVIA: "Micro"}


class Context:
    """What every item needs to know about its board."""

    def __init__(self, board):
        self.board = board
        self.nets = {p.GetNetname() for fp in board.GetFootprints() for p in fp.Pads() if p.GetNetname()}
        self.settings = board.GetDesignSettings().m_NetSettings
        self.footprints = list(board.GetFootprints())
        self.zones = list(board.Zones())
        self.copper = [layer for layer in board.GetEnabledLayers().CuStack()] if hasattr(
            board.GetEnabledLayers(), "CuStack") else []
        self.pads = {}           # net name -> ["REF-PAD", ...], one per pad
        for fp in self.footprints:
            for p in fp.Pads():
                if p.GetNetname():
                    self.pads.setdefault(p.GetNetname(), []).append("%s-%s" % (fp.GetReference(), p.GetNumber()))
        self.path_tests = []     # every (from, to) a rule's fromTo() names, lower case

    def paths(self, net):
        """For each fromTo(from, to) the rules ask: is copper of this net on
        the path between those two pads? False if the net has no such two
        pads; True if they are its only two (KiCad 10.0.8 counts both pads
        and every track between them); None if the net has more pads, where
        the answer depends on how it is routed."""
        pads = self.pads.get(net, [])
        out = {}
        for a, b in self.path_tests:
            ends = any(i != j and same(pads[i], a) and same(pads[j], b) for i in range(len(pads)) for j in range(len(pads)))
            out[(a, b)] = False if not ends else True if len(pads) == 2 else None
        return out

    @staticmethod
    def component_classes(fp):
        return [c for c in fp.GetComponentClassAsString().split(",") if c] if fp is not None else []

    def net_class(self, name):
        return self.settings.GetEffectiveNetClass(name).GetName() if name else None

    def footprints_matching(self, selector):
        """A footprint selector: a reference with wildcards, library:name, or
        ${Class:name} for a component class (the exact name, as KiCad 10.0.8
        matches it: no wildcards, case counts)."""
        if selector.upper().startswith("${CLASS:") and selector.endswith("}"):
            return [fp for fp in self.footprints if selector[8:-1] in self.component_classes(fp)]
        if selector.startswith("${"):
            raise NotUnderstood("footprint selector %s" % selector)
        if ":" in selector:
            return [fp for fp in self.footprints if same(fp.GetFPIDAsString(), selector)]
        return [fp for fp in self.footprints if same(fp.GetReference(), selector)]

    def areas_named(self, name):
        return [z for z in self.zones if same(z.GetZoneName(), name)]


def outline_of(obj, layer):
    """The copper of an item on a layer as a polygon set."""
    if isinstance(obj, pcbnew.PAD):
        return pcbnew.SHAPE_POLY_SET(obj.GetEffectivePolygon(layer, pcbnew.ERROR_OUTSIDE))
    if isinstance(obj, pcbnew.ZONE):
        return pcbnew.SHAPE_POLY_SET(obj.Outline())
    poly = pcbnew.SHAPE_POLY_SET()
    obj.TransformShapeToPolygon(poly, layer, 0, 5000, pcbnew.ERROR_OUTSIDE)
    return poly


def overlap(a, b):
    """Do two polygon sets share any area?"""
    both = pcbnew.SHAPE_POLY_SET(a)
    both.BooleanIntersection(b)
    return both.OutlineCount() > 0


def inside(a, b):
    """Is polygon set a wholly inside b?"""
    rest = pcbnew.SHAPE_POLY_SET(a)
    rest.BooleanSubtract(b)
    return rest.OutlineCount() == 0


class BoardItem(DictItem):
    """A pad, track, via or zone on the board."""

    def __init__(self, obj, ctx):
        self.obj, self.ctx = obj, ctx
        graphic = not isinstance(obj, (pcbnew.PAD, pcbnew.PCB_TRACK, pcbnew.ZONE))
        self.parent = obj.GetParentFootprint() if isinstance(obj, pcbnew.PAD) or graphic else None
        name = obj.GetNetname() if hasattr(obj, "GetNetname") else ""
        kind = "Graphic" if graphic else {pcbnew.PAD: "Pad", pcbnew.PCB_VIA: "Via", pcbnew.ZONE: "Zone"}.get(type(obj), "Track")
        props = {"Type": kind, "NetName": name or None, "NetClass": ctx.net_class(name),
                 "Parent": self.parent.GetReference() if self.parent else None}
        if graphic:
            props["Net"] = None
        elif name:
            props["paths"] = ctx.paths(name)
        if isinstance(obj, pcbnew.PAD):
            props["Pad_Type"] = PAD_TYPE.get(obj.GetAttribute())
        if isinstance(obj, pcbnew.PCB_VIA):
            props["Via_Type"] = VIA_TYPE.get(obj.GetViaType())
        DictItem.__init__(self, props, nets=ctx.nets)
        self.answers = {}        # the geometry tests are slow and never change

    def cu_layers(self):
        return [layer for layer in self.ctx.copper if self.obj.IsOnLayer(layer)] or [self.obj.GetLayer()]

    def get(self, name):
        o, b = self.obj, self.ctx.board
        if name in self.props:
            return self.props[name]
        if name == "Layer":
            return b.GetLayerName(self.cu_layers()[0])
        if name == "Locked":
            return bool(o.IsLocked())
        if name in ("Position_X", "Position_Y"):
            p = o.GetPosition()
            return Dim((p.x if name.endswith("X") else p.y) / MM)
        if name == "Net":
            return float(o.GetNetCode())
        if self.parent and name in ("Reference", "Value", "Keywords", "Library_Link", "Do_not_Populate",
                                    "Exclude_From_Bill_of_Materials", "Exclude_From_Position_Files",
                                    "Not_in_Schematic", "Component_Class"):
            fp = self.parent
            return {"Reference": fp.GetReference, "Value": fp.GetValue, "Keywords": fp.GetKeywords,
                    "Component_Class": lambda: Whole(fp.GetComponentClassAsString()),
                    "Library_Link": fp.GetFPIDAsString, "Do_not_Populate": fp.IsDNP,
                    "Exclude_From_Bill_of_Materials": fp.IsExcludedFromBOM,
                    "Exclude_From_Position_Files": fp.IsExcludedFromPosFiles,
                    "Not_in_Schematic": lambda: not fp.GetPath().AsString()}[name]()
        if isinstance(o, pcbnew.PAD):
            if name in ("Hole_Size_X", "Hole_Size_Y"):
                d = o.GetDrillSize()
                return Dim((d.x if name.endswith("X") else d.y) / MM)
            if name in ("Size_X", "Size_Y"):
                s = o.GetSize(self.cu_layers()[0])
                return Dim((s.x if name.endswith("X") else s.y) / MM)
            simple = {"Pad_Number": o.GetNumber, "Pin_Name": o.GetPinFunction, "Pin_Type": o.GetPinType,
                      "Pad_Shape": lambda: PAD_SHAPE.get(o.GetShape(self.cu_layers()[0])),
                      "Fabrication_Property": lambda: PAD_PROPERTY.get(o.GetProperty()),
                      "Orientation": o.GetOrientationDegrees,
                      "Pad_To_Die_Length": lambda: Dim(o.GetPadToDieLength() / MM)}
            if name in simple:
                return simple[name]()
        if isinstance(o, pcbnew.PCB_VIA):
            simple = {"Diameter": lambda: Dim(o.GetWidth(pcbnew.F_Cu) / MM), "Hole": lambda: Dim(o.GetDrillValue() / MM),
                      "Layer_Top": lambda: b.GetLayerName(o.TopLayer()),
                      "Layer_Bottom": lambda: b.GetLayerName(o.BottomLayer())}
            if name in simple:
                return simple[name]()
        elif isinstance(o, pcbnew.PCB_TRACK):
            simple = {"Width": lambda: Dim(o.GetWidth() / MM),
                      "Origin_X": lambda: Dim(o.GetStart().x / MM), "Origin_Y": lambda: Dim(o.GetStart().y / MM),
                      "End_X": lambda: Dim(o.GetEnd().x / MM), "End_Y": lambda: Dim(o.GetEnd().y / MM)}
            if name in simple:
                return simple[name]()
        if isinstance(o, pcbnew.ZONE):
            simple = {"Name": o.GetZoneName, "Priority": lambda: float(o.GetAssignedPriority()),
                      "Min_Width": lambda: Dim(o.GetMinThickness() / MM)}
            if name in simple:
                return simple[name]()
        return DictItem.get(self, name)      # not one of its type's: MISSING; else not answerable

    def call(self, name, args, other):
        o, ctx = self.obj, self.ctx
        if name == "isCoupledDiffPair":         # depends on the other item: not remembered
            return DictItem.call(self, name, args, other)
        key = (name, tuple(args))
        if key not in self.answers:
            self.answers[key] = self.answer(name, args, other)
        return self.answers[key]

    def answer(self, name, args, other):
        o, ctx = self.obj, self.ctx

        if name == "existsOnLayer":
            return any(same(ctx.board.GetLayerName(layer), args[0]) for layer in self.cu_layers())
        if name in AREA_FUNCTIONS:
            test = AREA_FUNCTIONS[name]
            if test in ("intersectsArea", "enclosedByArea"):
                for area in ctx.areas_named(args[0]):
                    for layer in self.cu_layers():
                        if area.IsOnLayer(layer):
                            mine, theirs = outline_of(o, layer), pcbnew.SHAPE_POLY_SET(area.Outline())
                            if (overlap if test == "intersectsArea" else inside)(mine, theirs):
                                return True
                return False
            sides = {"intersectsCourtyard": (pcbnew.F_CrtYd, pcbnew.B_CrtYd),
                     "intersectsFrontCourtyard": (pcbnew.F_CrtYd,), "intersectsBackCourtyard": (pcbnew.B_CrtYd,)}[test]
            for fp in ctx.footprints_matching(args[0]):
                for side in sides:
                    court = fp.GetCourtyard(side)
                    if court.OutlineCount() and any(overlap(outline_of(o, layer), court) for layer in self.cu_layers()):
                        return True
            return False
        if name == "memberOfFootprint":
            return self.parent is not None and any(fp.GetReference() == self.parent.GetReference()
                                                   for fp in ctx.footprints_matching(args[0]))
        if name in ("memberOfGroup", "memberOf"):
            holder = self.parent if self.parent is not None else o
            group = holder.GetParentGroup()
            while group is not None:
                if same(group.GetName(), args[0]):
                    return True
                group = group.GetParentGroup()
            return False
        if name in ("memberOfSheet", "memberOfSheetOrChildren"):
            if self.parent is None:
                return False
            sheet, want = self.parent.GetSheetname().rstrip("/"), args[0].rstrip("/")
            return same(sheet, want) or (name.endswith("Children") and sheet.lower().startswith(want.lower() + "/"))
        if name == "getField":
            return self.parent.GetFieldText(args[0]) if self.parent and self.parent.HasField(args[0]) else None
        if name == "hasComponentClass":
            return args[0] in ctx.component_classes(self.parent)
        return DictItem.call(self, name, args, other)


def drawn(kind, net, net_class, net_code, layer, areas, ctx, width, via=(0.0, 0.0), all_copper=()):
    """Copper the router has yet to draw: a Track, Via or Zone of a net on a
    layer, with its answers to the area tests."""
    props = {"Type": kind, "NetName": net, "NetClass": net_class, "Net": float(net_code), "Layer": layer,
             "Locked": False, "Parent": None, "free": True, "paths": ctx.paths(net)}
    if kind == "Track":
        props["Width"] = Dim(width)
    if kind == "Via":
        props.update({"Diameter": Dim(via[0]), "Hole": Dim(via[1]), "Via_Type": "Through",
                      "Layer_Top": "F.Cu", "Layer_Bottom": "B.Cu"})
    return DictItem(props, areas=areas, nets=ctx.nets, layers=set(all_copper) if kind == "Via" else {layer})
