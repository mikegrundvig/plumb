"""KiCad custom design rules (.kicad_dru): the language, read in full.

KiCad's rule engine cannot be reached from its Python API, so this reads the
rule file itself. It parses every rule, evaluates conditions over items, and
answers: what does constraint T ask of item A (and item B)?

Items are anything with `get(prop)` and `call(function, args, other)`; a
property or function an item cannot answer raises NotUnderstood. `DictItem`
is the plain kind (tests, and the copper the router has yet to draw);
kicad_export.py wraps real board items.

Kinds of constraint:
  FOLLOWED      the router plans for it.
  NOT_ROUTING   about silk, paste, mask, courtyards, text: nothing for a
                router to follow, skipped.
  NOT_KICAD_10  KiCad 10 does not read it, and on meeting one it drops the
                whole rule file without a word (tried with 10.0.8,
                2026-11-27): its DRC would then judge by no custom rule at
                all. Named as a problem.
  anything else is a rule the router cannot honour: `Rules.problems` names
                it and kicad_export.py stops unless told otherwise.

Language notes (KiCad 10 documentation and drc_rule_parser.cpp, read
2026-11-27): boolean operators all have the same precedence and associate
left to right; `*` and `?` in a string are wildcards; string comparison
ignores case; a NetClass matches if any of its comma-separated names does;
a number without a unit is nanometres when compared with a length; later
rules win over earlier ones; a condition is tried with the two items both
ways round.
"""
import fnmatch
import re

FOLLOWED = ("clearance", "hole_clearance", "hole_to_hole", "edge_clearance", "creepage",
            "length", "skew", "track_width", "via_diameter", "hole_size", "annular_width",
            "diff_pair_gap", "disallow", "zone_connection", "thermal_relief_gap",
            "thermal_spoke_width", "physical_clearance", "physical_hole_clearance",
            "connection_width", "assertion", "via_dangling", "via_count", "min_resolved_spokes", "track_angle", "track_segment_length")
NOT_ROUTING = ("courtyard_clearance", "silk_clearance", "solder_mask_expansion",
               "solder_paste_abs_margin", "solder_paste_rel_margin", "text_height",
               "text_thickness", "bridged_mask", "line_width", "solder_mask_sliver")
NOT_KICAD_10 = ("hole_aspect_ratio", "microvia_aspect_ratio", "microvia_stack_depth", "net_chain_length",
                "stub_length", "return_path")
# constraints whose values are plain numbers, not lengths
COUNTS = ("via_count", "track_angle", "min_resolved_spokes")
ALIASES = {"hole": "hole_size", "mechanical_clearance": "physical_clearance",
           "mechanical_hole_clearance": "physical_hole_clearance"}
UNITS = {"mm": 1.0, "mil": 0.0254, "th": 0.0254, "in": 25.4, '"': 25.4, "um": 0.001}
# functions that ask where an item is: the router answers these per cell
AREA_FUNCTIONS = {"intersectsArea": "intersectsArea", "insideArea": "intersectsArea",
                  "enclosedByArea": "enclosedByArea",
                  "intersectsCourtyard": "intersectsCourtyard", "insideCourtyard": "intersectsCourtyard",
                  "intersectsFrontCourtyard": "intersectsFrontCourtyard",
                  "insideFrontCourtyard": "intersectsFrontCourtyard",
                  "intersectsBackCourtyard": "intersectsBackCourtyard",
                  "insideBackCourtyard": "intersectsBackCourtyard"}


class NotUnderstood(Exception):
    pass


class Dim(float):
    """A length in mm (as opposed to a plain number)."""


class Whole(str):
    """A string that is compared as a whole: a list of component classes
    equals only the same list (KiCad 10.0.8), unlike a net class list."""


class _Missing:
    """The value of a property the item's type does not have (a track's
    Pad_Type). It equals nothing, itself included."""

    def __bool__(self):
        return False

    def __repr__(self):
        return "MISSING"


MISSING = _Missing()

# Which properties each type of item has (KiCad 10 documentation). A name in
# none of these is not a property at all.
COMMON = {"Type", "Layer", "Locked", "Parent", "Position_X", "Position_Y"}
COPPER = {"Net", "NetName", "NetClass"}
FROM_FOOTPRINT = {"Reference", "Value", "Keywords", "Library_Link", "Library_Description", "Do_not_Populate",
                  "Component_Class", "Exclude_From_Bill_of_Materials", "Exclude_From_Position_Files",
                  "Not_in_Schematic", "Exempt_From_Courtyard_Requirement"}
BY_TYPE = {
    "Pad": {"Pad_Type", "Pad_Number", "Pin_Name", "Pin_Type", "Pad_Shape", "Fabrication_Property",
            "Hole_Size_X", "Hole_Size_Y", "Size_X", "Size_Y", "Orientation", "Pad_To_Die_Length",
            "Clearance_Override", "Zone_Connection_Style", "Corner_Radius_Ratio",
            "Soldermask_Margin_Override", "Solderpaste_Margin_Override", "Solderpaste_Margin_Ratio_Override",
            "Thermal_Relief_Gap", "Thermal_Relief_Spoke_Angle", "Thermal_Relief_Spoke_Width"} | FROM_FOOTPRINT,
    "Track": {"Width", "Origin_X", "Origin_Y", "End_X", "End_Y"},
    "Via": {"Diameter", "Hole", "Layer_Top", "Layer_Bottom", "Via_Type"},
    "Zone": {"Name", "Priority", "Min_Width", "Clearance_Override", "Pad_Connections", "Hatch_Gap",
             "Hatch_Width", "Hatch_Orientation", "Hatch_Minimum_Hole_Ratio", "Thermal_Relief_Gap",
             "Thermal_Relief_Width"},
}
EVERY_PROPERTY = COMMON | COPPER | set().union(*BY_TYPE.values())


# ---- items --------------------------------------------------------------------

def pair_base(name):
    """(base, polarity) if a net name is one side of a differential pair by
    KiCad's naming, else None."""
    for plus, minus in (("+", "-"), ("_P", "_N"), ("_p", "_n")):
        for suffix, pol in ((plus, 1), (minus, -1)):
            if name and name.endswith(suffix) and len(name) > len(suffix):
                return name[:-len(suffix)], pol, (minus if pol == 1 else plus)
    return None


class DictItem:
    """An item described by a dict of properties.

    Understood by itself: the net functions (hasNetclass, hasExactNetclass,
    inDiffPair), isPlated and the via-type tests from the properties given,
    existsOnLayer from `layers` (a set of layer names, or "Layer"), and the
    area functions from `areas`, a dict {(function, argument): bool}.
    `nets` is the set of all net names (to know whether a pair partner
    exists)."""

    def __init__(self, props, areas=None, nets=(), layers=None):
        self.props, self.areas, self.nets, self.layers = props, areas or {}, set(nets), layers

    def get(self, name):
        if name in self.props:
            return self.props[name]
        if name not in EVERY_PROPERTY:
            raise NotUnderstood("%s is not a property" % name)
        kind = self.props.get("Type")
        if name not in COMMON | COPPER | BY_TYPE.get(kind, set()):
            return MISSING                      # its type has no such property
        raise NotUnderstood("property %s of this %s" % (name, kind or "item"))

    def classes(self):
        return [c.strip() for c in (self.props.get("NetClass") or "").split(",") if c.strip()]

    def call(self, name, args, other):
        if name in AREA_FUNCTIONS:
            key = (AREA_FUNCTIONS[name], args[0])
            if key not in self.areas:
                raise NotUnderstood("%s('%s') of a %s" % (name, args[0], self.props.get("Type", "item")))
            return self.areas[key]
        if name == "existsOnLayer":
            mine = self.layers if self.layers is not None else {self.props.get("Layer")}
            return any(same(layer, args[0]) for layer in mine if layer)
        if name == "hasNetclass":
            return any(same(c, args[0]) for c in self.classes())
        if name == "hasExactNetclass":
            return fnmatch.fnmatchcase((self.props.get("NetClass") or "").lower(), args[0].lower())
        if name == "inDiffPair":
            p = pair_base(self.props.get("NetName") or "")
            return bool(p and p[0] + p[2] in self.nets and same(p[0], args[0]))
        if name == "isCoupledDiffPair":
            a, b = pair_base(self.props.get("NetName") or ""), pair_base(other.get("NetName") or "") if other else None
            return bool(a and b and a[0] == b[0] and a[1] == -b[1])
        if name == "isPlated":
            return self.props.get("Type") == "Via" or self.props.get("Pad_Type") == "Through-hole"
        if name in ("isMicroVia", "isBlindVia", "isBuriedVia", "isBlindBuriedVia"):
            kind = self.props.get("Via_Type")
            return self.props.get("Type") == "Via" and kind in {
                "isMicroVia": ("Micro",), "isBlindVia": ("Blind",), "isBuriedVia": ("Buried",),
                "isBlindBuriedVia": ("Blind", "Buried")}[name]
        if name == "memberOfFootprint":
            return self.props.get("Parent") is not None and same(self.props["Parent"], args[0])
        if name in ("memberOfGroup", "memberOf", "memberOfSheet", "memberOfSheetOrChildren", "getField",
                    "hasComponentClass"):
            if self.props.get("free"):          # copper yet to be drawn belongs to nothing
                return None if name == "getField" else False
        if name == "fromTo":
            # is it on the copper path between two pads: given per net, as `paths`
            answer = (self.props.get("paths") or {}).get((args[0].lower(), args[1].lower()))
            if answer is None:
                raise NotUnderstood("fromTo('%s', '%s') on net %s: only worked out for a net of exactly two pads"
                                    % (args[0], args[1], self.props.get("NetName")))
            return answer
        raise NotUnderstood("%s() of a %s" % (name, self.props.get("Type", "item")))


def same(left, right):
    """KiCad's ==: strings by wildcard without case, a net class list by any
    of its members, lengths and numbers by value."""
    if left is MISSING or right is MISSING:
        return False
    if isinstance(left, str) and isinstance(right, str):
        l, r = left.lower(), right.lower()
        if fnmatch.fnmatchcase(l, r) or fnmatch.fnmatchcase(r, l):
            return True
        return "," in l and not isinstance(left, Whole) and any(fnmatch.fnmatchcase(part.strip(), r) for part in l.split(","))
    if left is None or right is None:
        return left is None and right is None
    if isinstance(left, bool) or isinstance(right, bool):
        return bool(left) == bool(right)
    if isinstance(left, str) or isinstance(right, str):
        return False
    return abs(float(left) - float(right)) < 1e-9


# ---- the file: S-expressions --------------------------------------------------

def _tokens(text):
    text = re.sub(r"^\s*#.*$", "", text, flags=re.M)
    return re.findall(r"""\(|\)|"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|[^\s()]+""", text)


def _parse(tokens):
    out, stack = [], []
    cur = out
    for t in tokens:
        if t == "(":
            new = []
            cur.append(new)
            stack.append(cur)
            cur = new
        elif t == ")":
            if not stack:
                raise NotUnderstood("unbalanced )")
            cur = stack.pop()
        else:
            cur.append(t[1:-1] if t[0] in "\"'" and len(t) > 1 else t)
    if stack:
        raise NotUnderstood("unbalanced (")
    return out


def length(text):
    """A length with a unit and optional + / - sums, in mm; a bare number is
    nanometres."""
    total, sign = 0.0, 1.0
    parts = re.findall(r"[+-]|[0-9.]+\s*[a-z\"]*", text.strip())
    if not parts or "".join(parts).replace(" ", "") != text.replace(" ", ""):
        raise NotUnderstood("length %r" % text)
    for part in parts:
        if part in "+-":
            sign = 1.0 if part == "+" else -1.0
            continue
        m = re.fullmatch(r"([0-9.]+)\s*([a-z\"]*)", part)
        if m.group(2) and m.group(2) not in UNITS:
            raise NotUnderstood("unit in %r" % text)
        total += sign * float(m.group(1)) * (UNITS[m.group(2)] if m.group(2) else 1e-6)
    return total


# ---- conditions ---------------------------------------------------------------

_TOKEN = re.compile(r"""\s*(&&|\|\||==|!=|<=|>=|<|>|!|\(|\)|,|\+|-|'[^']*'|"[^"]*"|[0-9.]+\s*(?:mm|mil|th|in|um|deg|rad)?|[A-Za-z_][A-Za-z_0-9.%-]*)""")


def compile_condition(text):
    """A condition as a tree: ("or"|"and", a, b), ("not", a), ("cmp", op, a,
    b), ("prop", "A", name), ("call", "A", name, [args]), ("num", value,
    has_unit), ("str", s), ("null",)."""
    tokens, pos = [], 0
    while pos < len(text):
        m = _TOKEN.match(text, pos)
        if not m:
            if text[pos:].strip():
                raise NotUnderstood("condition text %r" % text[pos:])
            break
        tokens.append(m.group(1))
        pos = m.end()
    i = 0

    def peek():
        return tokens[i] if i < len(tokens) else None

    def take():
        nonlocal i
        i += 1
        return tokens[i - 1]

    def boolean():          # all of && and || at one level, left to right
        node = unary()
        while peek() in ("&&", "||"):
            op = take()
            node = ("and" if op == "&&" else "or", node, unary())
        return node

    def unary():
        if peek() == "!":
            take()
            return ("not", unary())
        return comparison()

    def comparison():
        left = sum_()
        if peek() in ("==", "!=", "<", ">", "<=", ">="):
            op = take()
            return ("cmp", op, left, sum_())
        return left

    def sum_():
        node = operand()
        while peek() in ("+", "-"):
            op = take()
            node = ("sum", op, node, operand())
        return node

    def operand():
        t = take() if peek() is not None else None
        if t is None:
            raise NotUnderstood("condition ends early")
        if t == "(":
            node = boolean()
            if peek() != ")":
                raise NotUnderstood("missing )")
            take()
            return node
        if t[0] in "'\"":
            return ("str", t[1:-1])
        m = re.fullmatch(r"([0-9.]+)\s*([a-z]*)", t)
        if m:
            unit = m.group(2)
            if unit in ("deg", "rad"):
                return ("num", float(m.group(1)), False)
            return ("num", float(m.group(1)) * (UNITS[unit] if unit else 1.0), bool(unit))
        if t == "null":
            return ("null",)
        which, _, name = t.partition(".")
        if which not in ("A", "B", "AB", "L") or not name:
            raise NotUnderstood("%r in a condition" % t)
        if peek() == "(":
            take()
            args = []
            while peek() != ")":
                a = take()
                if a is None:
                    raise NotUnderstood("missing ) after %s" % t)
                if a != ",":
                    args.append(a[1:-1] if a[0] in "'\"" else a)
            take()
            return ("call", which, name, args)
        return ("prop", which, name)

    tree = boolean()
    if peek() is not None:
        raise NotUnderstood("%r after the end of a condition" % peek())
    return tree


def evaluate(node, a, b):
    kind = node[0]
    if kind == "and":
        return bool(evaluate(node[1], a, b)) and bool(evaluate(node[2], a, b))
    if kind == "or":
        return bool(evaluate(node[1], a, b)) or bool(evaluate(node[2], a, b))
    if kind == "not":
        return not evaluate(node[1], a, b)
    if kind == "str":
        return node[1]
    if kind == "null":
        return None
    if kind == "num":
        return Dim(node[1]) if node[2] else node[1]
    if kind == "sum":
        l, r = evaluate(node[2], a, b), evaluate(node[3], a, b)
        return type(l)(l + r if node[1] == "+" else l - r)
    if kind in ("prop", "call"):
        item = a if node[1] in ("A", "AB") else b
        other = b if node[1] in ("A", "AB") else a
        if item is None:
            return None if kind == "prop" else False
        return item.get(node[2]) if kind == "prop" else item.call(node[2], node[3], other)
    op, l, r = node[1], evaluate(node[2], a, b), evaluate(node[3], a, b)
    if l is MISSING or r is MISSING:
        # A property the item's type lacks is unlike anything; but a net
        # compared with the net of something that has none (a footprint) is
        # neither equal nor unequal (KiCad 10.0.8).
        about_net = any(n[0] == "prop" and n[2] == "Net" for n in (node[2], node[3]))
        return op == "!=" and not about_net
    # a bare number against a length is nanometres
    if isinstance(l, Dim) and isinstance(r, float) and not isinstance(r, Dim):
        r = Dim(r * 1e-6)
    if isinstance(r, Dim) and isinstance(l, float) and not isinstance(l, Dim):
        l = Dim(l * 1e-6)
    if op == "==":
        return same(l, r)
    if op == "!=":
        return not same(l, r)
    if l is None or r is None or l is MISSING or r is MISSING or isinstance(l, str) or isinstance(r, str):
        return False
    return {"<": l < r, ">": l > r, "<=": l <= r, ">=": l >= r}[op]


def area_calls(node, found):
    """Every (function, argument) of an area test in a condition tree."""
    if node[0] == "call" and node[2] in AREA_FUNCTIONS:
        found.add((AREA_FUNCTIONS[node[2]], node[3][0]))
    for child in node[1:]:
        if isinstance(child, tuple):
            area_calls(child, found)
    return found


# ---- the rules ----------------------------------------------------------------

class Rule:
    def __init__(self, name):
        self.name, self.condition, self.layer, self.severity = name, None, None, None
        self.wants = {}      # constraint -> {"min": mm, "opt": mm, "max": mm, "items": [...], "value": str}


class Rules:
    def __init__(self, text=""):
        self.rules = []
        self.problems = []           # "rule: why it cannot be followed"
        try:
            forms = _parse(_tokens(text))
        except NotUnderstood as e:
            self.problems.append("the rule file: %s" % e)
            return
        for form in forms:
            if not form or form[0] != "rule":
                continue
            rule = Rule(form[1] if len(form) > 1 else "?")
            try:
                for part in form[2:]:
                    if not isinstance(part, list) or not part:
                        raise NotUnderstood("clause %r" % (part,))
                    if part[0] == "condition":
                        rule.condition = compile_condition(part[1])
                    elif part[0] == "layer":
                        rule.layer = part[1]
                    elif part[0] == "severity":
                        rule.severity = part[1]
                    elif part[0] == "constraint":
                        self._constraint(rule, part)
                    else:
                        raise NotUnderstood("clause (%s ...)" % part[0])
            except NotUnderstood as e:
                self.problems.append("%s: %s" % (rule.name, e))
                continue
            if rule.wants:
                self.rules.append(rule)

    def _constraint(self, rule, part):
        kind = ALIASES.get(part[1], part[1])
        if kind in NOT_ROUTING:
            return
        if kind in NOT_KICAD_10:
            raise NotUnderstood("KiCad 10 does not read constraint %s, and drops the whole rule file over it" % kind)
        if kind not in FOLLOWED:
            raise NotUnderstood("constraint %s is not one the router plans for" % kind)
        want = {}
        if kind == "disallow":
            want["items"] = [p for p in part[2:] if isinstance(p, str)]
        elif kind == "zone_connection":
            want["value"] = part[2]
        elif kind == "assertion":
            if len(part) != 3 or not isinstance(part[2], str):
                raise NotUnderstood("assertion wants one quoted expression")
            want["expr"] = compile_condition(part[2])
        elif kind == "via_dangling":
            pass
        elif kind == "min_resolved_spokes":
            if len(part) != 3 or not re.fullmatch(r"[0-9]+", str(part[2])):
                raise NotUnderstood("min_resolved_spokes wants a whole number")
            want["min"] = float(part[2])
        elif kind in COUNTS:
            for sub in part[2:]:
                if not (isinstance(sub, list) and len(sub) == 2 and sub[0] in ("min", "opt", "max")
                        and re.fullmatch(r"[0-9.]+", sub[1])):
                    # KiCad 10.0.8 drops the file over "90deg" here
                    raise NotUnderstood("%s argument %r: KiCad reads a bare number here" % (kind, sub))
                want[sub[0]] = float(sub[1])
        else:
            for sub in part[2:]:
                if isinstance(sub, list) and sub and sub[0] in ("min", "opt", "max"):
                    want[sub[0]] = length(" ".join(sub[1:]))
                elif isinstance(sub, list) and sub and sub[0] == "within_diff_pairs":
                    want["within_diff_pairs"] = True
                else:
                    raise NotUnderstood("%s argument %r" % (kind, sub))
        rule.wants[kind] = want

    def area_tests(self):
        found = set()
        for tree in self.trees():
            area_calls(tree, found)
        return sorted(found)

    def trees(self):
        """Every expression in the file: conditions and assertions."""
        out = [rule.condition for rule in self.rules if rule.condition]
        return out + [rule.wants["assertion"]["expr"] for rule in self.rules if "assertion" in rule.wants]

    def applies(self, rule, a, b, layer):
        """Does this rule's layer clause and condition hold for the pair on
        this layer (a layer name, or None for "whichever")?"""
        if rule.layer is not None and layer is not None and not layer_matches(rule.layer, layer):
            return False
        if rule.condition is None:
            return True
        if evaluate(rule.condition, a, b):
            return True
        return b is not None and bool(evaluate(rule.condition, b, a))

    def every(self, constraint, a, b, layer=None):
        """Every rule with this constraint that applies (an assertion is
        checked rule by rule; nothing overrides it)."""
        return [rule for rule in self.rules
                if constraint in rule.wants and rule.severity != "ignore" and self.applies(rule, a, b, layer)]

    def find(self, constraint, a, b, layer=None):
        """The rule that decides `constraint` for a and b on this layer: the
        last one in the file that applies. None if none does."""
        for rule in reversed(self.rules):
            if constraint in rule.wants and self.applies(rule, a, b, layer):
                return rule
        return None

    def ask(self, constraint, a, b, default, layer=None, bound="min"):
        """The value `constraint` sets between a and b (b None for a
        one-item constraint), else `default`. A rule marked `ignore` raises
        no error in KiCad, so it asks nothing: the default stands."""
        rule = self.find(constraint, a, b, layer)
        if rule is None or rule.severity == "ignore" or bound not in rule.wants[constraint]:
            return default
        return rule.wants[constraint][bound]

    def ask_max(self, constraint, a, b, default=None, layer=None):
        return self.ask(constraint, a, b, default, layer, "max")


def layer_matches(clause, layer):
    if clause == "outer":
        return layer in ("F.Cu", "B.Cu")
    if clause == "inner":
        return layer.endswith(".Cu") and layer not in ("F.Cu", "B.Cu")
    return fnmatch.fnmatchcase(layer, clause)
