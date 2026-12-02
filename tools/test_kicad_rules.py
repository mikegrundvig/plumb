#!/usr/bin/env python3
"""Tests for kicad_rules.py: python3 tools/test_kicad_rules.py"""
import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from kicad_rules import MISSING, DictItem, Dim, NotUnderstood, Rules, Whole, compile_condition, evaluate, length  # noqa: E402

NETS = {"SCL", "+5V", "GND", "EN", "CC1", "USB_D+", "USB_D-", "CLK_P"}


def item(kind, net_class=None, net=None, parent=None, pad_type=None, layer="F.Cu", areas=None, **more):
    props = {"Type": kind, "NetClass": net_class, "NetName": net, "Parent": parent, "Layer": layer}
    if pad_type:
        props["Pad_Type"] = pad_type
    props.update(more)
    return DictItem(props, areas=areas, nets=NETS)


TRACK = item("Track", "Default", "SCL", Width=Dim(0.25), free=True)
POWER = item("Track", "Power,Default", "+5V", Width=Dim(0.5), free=True)
ZONE = item("Zone", "Default", "GND")
VIA = item("Via", "Default", "SCL", Via_Type="Through", Diameter=Dim(0.8), Hole=Dim(0.4))
J1_PAD = item("Pad", "Default", "CC1", parent="J1", pad_type="Through-hole", Hole_Size_X=Dim(0.6), Hole_Size_Y=Dim(1.2))
J1_SLOT = item("Pad", None, None, parent="J1", pad_type="NPTH, mechanical")
J6_PAD = item("Pad", "Default", "EN", parent="J6", pad_type="SMD")
R1_PAD = item("Pad", "Default", "EN", parent="R1", pad_type="SMD")
HOLE = item("Pad", None, None, parent="H1", pad_type="NPTH, mechanical")
DP = item("Track", "Default", "USB_D+", free=True)
DN = item("Track", "Default", "USB_D-", free=True)
LONELY = item("Track", "Default", "CLK_P", free=True)      # its _N partner does not exist

# the three rule files our boards carry
OURS = """
(version 1)
# clock board
(rule "usb_c_maker_geometry"
  (condition "A.Parent == 'J1' && B.Parent == 'J1'")
  (constraint hole_to_hole (min 0.1mm))
  (constraint hole_clearance (min 0.05mm)))
(rule "usb_c_slot_ring"
  (condition "A.Parent == 'J1' && A.Type == 'Pad'")
  (constraint annular_width (min 0mm)))
(rule "npth_pour"
  (condition "A.Pad_Type == 'NPTH, mechanical' && B.Type == 'Zone'")
  (constraint clearance (min 0.3mm))
  (constraint hole_clearance (min 0.3mm)))
# lights board
(rule "tag_connect_pads"
  (condition "A.Parent == 'J6' && A.Type == 'Pad' && B.Parent != 'J6'")
  (constraint clearance (min 0.51mm)))
"""


class OurRules(unittest.TestCase):
    def test_what_each_pair_is_asked(self):
        rules = Rules(OURS)
        self.assertEqual(rules.problems, [])
        # constraint, A, B, default, expected
        rows = [
            ("clearance", J6_PAD, TRACK, 0.15, 0.51),      # Tag-Connect pad to any track
            ("clearance", TRACK, J6_PAD, 0.15, 0.51),      # ... whichever way round it is asked
            ("clearance", J6_PAD, ZONE, 0.2, 0.51),        # ... and to the pour
            ("clearance", J6_PAD, J6_PAD, 0.15, 0.15),     # but not to its own connector's pads
            ("clearance", R1_PAD, TRACK, 0.15, 0.15),      # an ordinary pad: the default
            ("clearance", HOLE, ZONE, 0.2, 0.3),           # pour off a mounting hole
            ("hole_clearance", HOLE, ZONE, 0.25, 0.3),
            ("clearance", HOLE, TRACK, 0.15, 0.15),        # that rule is about zones only
            ("hole_to_hole", J1_PAD, J1_SLOT, 0.25, 0.1),  # the maker's geometry inside J1
            ("hole_to_hole", J1_PAD, HOLE, 0.25, 0.25),    # not between J1 and anything else
            ("hole_clearance", J1_PAD, J1_SLOT, 0.25, 0.05),
            ("edge_clearance", TRACK, None, 0.3, 0.3),     # no rule: the default
        ]
        for constraint, a, b, default, want in rows:
            self.assertEqual(rules.ask(constraint, a, b, default), want, (constraint, a.props, b and b.props))


class TheLanguage(unittest.TestCase):
    def test_conditions(self):
        inside = item("Track", "Default", "SCL", free=True, areas={("intersectsArea", "tight"): True, ("intersectsCourtyard", "U3"): False})
        # condition, A, B, does it hold (None = cannot be read)
        rows = [
            ("A.NetClass == 'Power'", POWER, TRACK, True),              # one of its classes
            ("A.NetClass == 'Power'", TRACK, TRACK, False),
            ("A.hasNetclass('Default')", POWER, TRACK, True),
            ("A.hasExactNetclass('Default')", POWER, TRACK, False),
            ("A.NetClass == 'Power' && B.NetClass == 'Power'", POWER, TRACK, False),
            ("A.NetClass == 'Power' || B.Type == 'Zone'", TRACK, ZONE, True),
            # all of && and || at one level, left to right: (T || F) && F, not T || (F && F)
            ("A.Type == 'Track' || A.Type == 'Via' && A.NetName == 'nope'", TRACK, TRACK, False),
            ("A.Type == 'Track' || (A.Type == 'Via' && A.NetName == 'nope')", TRACK, TRACK, True),
            ("!(A.Type == 'Zone')", TRACK, TRACK, True),
            ("A.NetName == '+5*'", POWER, TRACK, True),                 # wildcard
            ("A.Type == '*ack'", TRACK, TRACK, True),
            ("a.type == 'track'", TRACK, TRACK, None),                  # objects are A and B
            ("A.Type == 'TRACK'", TRACK, TRACK, True),                  # case does not matter
            ("A.Width > 0.3mm", POWER, TRACK, True),
            ("A.Width > 0.3mm", TRACK, TRACK, False),
            ("A.Width >= 250000", TRACK, TRACK, True),                  # a bare number is nanometres
            ("A.Width == 0.2mm + 0.05mm", TRACK, TRACK, True),
            ("A.Width == 10mil", item("Track", Width=Dim(0.254)), TRACK, True),
            ("A.Hole_Size_X != A.Hole_Size_Y", J1_PAD, TRACK, True),
            ("A.isPlated()", J1_PAD, TRACK, True),
            ("A.isPlated()", J1_SLOT, TRACK, False),
            ("A.isPlated() && A.Hole_Size_X == A.Hole_Size_Y", VIA, TRACK, False),  # a via has no Hole_Size_X: equal to nothing
            ("A.Pad_Type != 'SMD'", TRACK, TRACK, True),                # nor a track a Pad_Type
            ("A.Pad_Tpye == 'SMD'", J6_PAD, TRACK, None),               # not a property at all
            ("A.Parent == null", TRACK, TRACK, True),
            ("A.Parent != null", J1_PAD, TRACK, True),
            ("A.memberOfFootprint('J*')", J6_PAD, TRACK, True),
            ("A.memberOfFootprint('J*')", R1_PAD, TRACK, False),
            ("A.memberOfFootprint('J*')", TRACK, TRACK, False),
            ("A.memberOfGroup('rf')", TRACK, TRACK, False),             # copper yet to be drawn is in no group
            ("A.memberOfGroup('rf')", R1_PAD, TRACK, None),             # for a pad we would have to look
            ("A.existsOnLayer('F.Cu')", TRACK, TRACK, True),
            ("A.existsOnLayer('B.Cu')", TRACK, TRACK, False),
            ("A.inDiffPair('USB_D')", DP, TRACK, True),
            ("A.inDiffPair('*')", LONELY, TRACK, False),                # no partner net
            ("A.inDiffPair('*') && !AB.isCoupledDiffPair()", DP, DN, False),
            ("A.inDiffPair('*') && !AB.isCoupledDiffPair()", DP, TRACK, True),
            ("A.isBlindBuriedVia()", VIA, TRACK, False),
            ("A.intersectsArea('tight')", inside, TRACK, True),
            ("A.insideCourtyard('U3')", inside, TRACK, False),          # the old name for intersectsCourtyard
            ("A.intersectsArea('elsewhere')", inside, TRACK, None),     # nobody said
            ("A.fromTo('U1-1', 'U2-3')", TRACK, TRACK, None),
            ("A.Type == 'Pad' && A.Position_X > 10mm", TRACK, TRACK, False),   # never gets to ask a track where it is
            ("A.Position_X > 10mm", TRACK, TRACK, None),
        ]
        for cond, a, b, want in rows:
            try:
                got = bool(evaluate(compile_condition(cond), a, b))
            except NotUnderstood:
                got = None
            self.assertEqual(got, want, cond)

    def test_lengths(self):
        # text, mm
        for text, want in [("0.2mm", 0.2), ("10mil", 0.254), ("10th", 0.254), ("1in", 25.4), ("250000", 0.25),
                           ("0.5mm + 0.1mm", 0.6), ("1mm - 0.25mm", 0.75)]:
            self.assertAlmostEqual(length(text), want, msg=text)
        for text in ("0.2furlongs", "wide"):
            self.assertRaises(NotUnderstood, length, text)


class WhichRuleDecides(unittest.TestCase):
    def test_later_rules_win_layers_and_severity(self):
        rules = Rules('''
            (rule "wide" (condition "A.NetClass == 'Power'") (constraint clearance (min 0.4mm)))
            (rule "wider to pours" (condition "A.NetClass == 'Power' && B.Type == 'Zone'") (constraint clearance (min 20mil)))
            (rule "outer only" (layer outer) (condition "A.Type == 'Track' && B.Type == 'Via'") (constraint clearance (min 0.1mm)))
            (rule "inner" (layer inner) (constraint clearance (min 0.3mm)))
            (rule "let it be" (severity ignore) (condition "A.NetName == 'EN'") (constraint clearance (min 5mm)))
        ''')
        self.assertEqual(rules.problems, [])
        # A, B, layer, default, expected
        rows = [
            (POWER, ZONE, "F.Cu", 0.2, 0.508),      # the later, more specific rule
            (POWER, TRACK, "F.Cu", 0.2, 0.4),
            (TRACK, VIA, "F.Cu", 0.2, 0.1),         # a custom rule may ask for less than the default
            (TRACK, VIA, "In1.Cu", 0.2, 0.3),       # "outer" does not reach an inner layer; "inner" does
            (POWER, TRACK, "In2.Cu", 0.2, 0.3),     # and it comes later than "wide"
            (TRACK, TRACK, "F.Cu", 0.2, 0.2),
            (R1_PAD, TRACK, "F.Cu", 0.2, 0.2),      # an ignored rule raises no error, so it asks nothing
        ]
        for a, b, layer, default, want in rows:
            self.assertAlmostEqual(rules.ask("clearance", a, b, default, layer), want, msg=(a.props, b.props, layer))

    def test_bounds_and_lists(self):
        rules = Rules('''
            (rule "clock line" (condition "A.NetName == 'CLK*'") (constraint length (min 30mm) (max 32mm)))
            (rule "usb pair" (condition "A.inDiffPair('USB_D')") (constraint skew (max 0.5mm) (within_diff_pairs)))
            (rule "rf" (condition "A.hasNetclass('Power')") (constraint track_width (min 0.4mm) (opt 0.5mm) (max 0.6mm)))
            (rule "no copper here" (condition "A.intersectsArea('zone3')") (constraint disallow track via zone))
            (rule "heat sink" (condition "A.Pad_Type == 'SMD'") (constraint zone_connection solid))
        ''')
        self.assertEqual(rules.problems, [])
        self.assertEqual(rules.ask("length", LONELY, None, None), 30.0)
        self.assertEqual(rules.ask_max("length", LONELY, None), 32.0)
        self.assertEqual(rules.ask("length", TRACK, None, None), None)
        self.assertEqual(rules.ask_max("skew", DP, None), 0.5)
        self.assertTrue(rules.find("skew", DP, None).wants["skew"]["within_diff_pairs"])
        self.assertEqual(rules.ask("track_width", POWER, None, None, bound="opt"), 0.5)
        self.assertEqual(rules.find("zone_connection", R1_PAD, ZONE).wants["zone_connection"]["value"], "solid")
        self.assertEqual(rules.area_tests(), [("intersectsArea", "zone3")])
        here = item("Track", "Default", "SCL", free=True, areas={("intersectsArea", "zone3"): True})
        there = item("Track", "Default", "SCL", free=True, areas={("intersectsArea", "zone3"): False})
        self.assertEqual(rules.find("disallow", here, None).wants["disallow"]["items"], ["track", "via", "zone"])
        self.assertIsNone(rules.find("disallow", there, None))


class WhatIsNotFollowed(unittest.TestCase):
    def test_sorting_constraints_into_kinds(self):
        # rule text, is it a problem
        rows = [
            ('(rule "silk" (constraint silk_clearance (min 0.2mm)))', False),            # not about routing
            ('(rule "paste" (condition "A.Do_not_Populate") (constraint solder_paste_abs_margin (opt -50mm)))', False),
            ('(rule "phys" (constraint physical_clearance (min 0.5mm)))', False),        # planned for
            ('(rule "old name" (constraint mechanical_clearance (min 0.5mm)))', False),
            ('(rule "vias" (constraint via_count (max 2)))', False),
            ('(rule "spokes" (constraint min_resolved_spokes 3))', False),
            ('(rule "spokes" (constraint min_resolved_spokes (min 3)))', True),          # KiCad wants the bare number
            ('(rule "dangling" (constraint via_dangling))', False),
            ('(rule "neck" (constraint connection_width (min 0.2mm)))', False),
            ('(rule "check" (constraint assertion "A.Type == \'Pad\'"))', False),
            ('(rule "check" (constraint assertion "A.Type = \'Pad\'"))', True),         # not an expression
            ('(rule "ratio" (constraint hole_aspect_ratio (max 2)))', True),             # KiCad 10 drops the file over these
            ('(rule "chain" (constraint net_chain_length (max 20mm)))', True),
            ('(rule "stub" (constraint stub_length (max 2mm)))', True),
            ('(rule "typo" (constraint clearence (min 0.5mm)))', True),
            ('(rule "bad condition" (condition "A.Type = \'Pad\'") (constraint clearance (min 0.5mm)))', True),
            ('(rule "bad unit" (constraint clearance (min 0.5parsecs)))', True),
            ('(rule "hole alias" (constraint hole (min 0.3mm)))', False),               # an old name for hole_size
        ]
        for text, problem in rows:
            self.assertEqual(bool(Rules(text).problems), problem, text)
        mixed = Rules('(rule "a" (constraint silk_clearance (min 1mm)) (constraint clearance (min 0.3mm)))')
        self.assertEqual(mixed.problems, [])
        self.assertEqual(mixed.ask("clearance", TRACK, TRACK, 0.2), 0.3)


class NewerConstraints(unittest.TestCase):
    def test_plain_numbers_and_bare_forms(self):
        rules = Rules('''(rule "few" (condition "A.NetName == 'SCL'") (constraint via_count (max 2)))
                         (rule "spokes" (condition "A.Parent == 'J1'") (constraint min_resolved_spokes 3))''')
        self.assertEqual(rules.problems, [])
        self.assertEqual(rules.ask_max("via_count", TRACK, None), 2)
        self.assertIsNone(rules.ask_max("via_count", POWER, None))
        self.assertEqual(rules.ask("min_resolved_spokes", J1_PAD, ZONE, 2), 3)
        self.assertEqual(rules.ask("min_resolved_spokes", R1_PAD, ZONE, 2), 2)

    def test_every_assertion_that_applies_is_checked(self):
        rules = Rules('''(rule "a" (condition "A.Type == 'Via'") (constraint assertion "A.Hole >= 0.3mm"))
                         (rule "b" (condition "A.Type == 'Via'") (constraint assertion "A.Diameter >= 0.9mm"))
                         (rule "c" (condition "A.Type == 'Track'") (constraint assertion "A.Width >= 0.2mm"))''')
        failing = [r.name for r in rules.every("assertion", VIA, None) if not evaluate(r.wants["assertion"]["expr"], VIA, None)]
        self.assertEqual(failing, ["b"])                    # 0.8 mm via: "a" holds, "b" fails, "c" is not about vias
        self.assertEqual([r.name for r in rules.every("assertion", TRACK, None)], ["c"])

    def test_functions_and_comparisons_as_kicad_10_answers_them(self):
        two = item("Track", "Default", "LED_DRV", free=True, paths={("u3-4", "r5-1"): True})
        many = item("Track", "Default", "EN", free=True, paths={("u3-4", "r5-1"): False, ("r1-2", "u1-3"): None})
        part = item("Footprint", Net=MISSING, NetName=MISSING)
        drawing = item("Graphic", Net=None)
        net5 = item("Via", "Default", "SCL", Net=5.0)
        # expression, A, B, expected (None = cannot be worked out)
        rows = [
            ("A.fromTo('U3-4', 'R5-1')", two, None, True),
            ("A.fromTo('U3-4', 'R5-1')", many, None, False),
            ("A.fromTo('R1-2', 'U1-3')", many, None, None),          # three pads: depends on the routing
            ("A.hasComponentClass('Driver')", two, None, False),     # copper yet to be drawn has no part
            ("A.Net != B.Net", part, net5, False),                   # a footprint has no net: neither equal...
            ("A.Net == B.Net", part, net5, False),                   # ...nor unequal
            ("A.Net != B.Net", drawing, net5, True),                 # a drawing's net is "none", unlike any net
            ("A.Pad_Type != 'SMD'", two, None, True),                # a property the type lacks is unlike anything
        ]
        for text, a, b, want in rows:
            tree = compile_condition(text)
            if want is None:
                with self.assertRaises(NotUnderstood, msg=text):
                    evaluate(tree, a, b)
            else:
                self.assertEqual(bool(evaluate(tree, a, b)), want, text)
        # a list of component classes equals only the whole list; a net class list matches any member
        self.assertFalse(evaluate(compile_condition("A.Component_Class == 'Driver'"), item("Pad", Component_Class=Whole("Driver,Fast")), None))
        self.assertTrue(evaluate(compile_condition("A.Component_Class == 'Driver,Fast'"), item("Pad", Component_Class=Whole("Driver,Fast")), None))
        self.assertTrue(evaluate(compile_condition("A.NetClass == 'Power'"), POWER, None))

    def test_area_tests_inside_assertions_are_found(self):
        rules = Rules('''(rule "a" (condition "A.Type == 'Via'") (constraint assertion "!A.intersectsArea('quiet')"))''')
        self.assertEqual(rules.area_tests(), [("intersectsArea", "quiet")])


if __name__ == "__main__":
    unittest.main()
