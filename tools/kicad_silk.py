#!/usr/bin/env python3
"""Put each footprint's reference where it can be read, in place:
   kicad_silk.py board.kicad_pcb
Parts placed by a program keep the reference where the footprint drew it,
so on a dense board they pile onto pads and each other (the agent's macro
pad: 41 over copper, 31 over other silk, 2026-12-01). Each visible silk
reference is tried beside its own part (above, below, left, right, at two
gaps, turned to read along the side), the most hemmed-in parts first, and
takes the nearest spot clear of every pad opening on its side, every
part's silk drawings (its own too: KiCad counts a reference lying on its
own outline), references already put down, and the board's edge.
One with no clear spot at its size is tried smaller (0.8 mm, or the
board's own minimum silkscreen text if that is more); one that still has
none is hidden (the fab layer keeps its own copy).
A reference is kept off pads and other silk because KiCad's DRC checks
those (silk_over_copper, silk_overlap). Where the board's own project turns
one of them off, what it kept clear is no longer in the way, and no
reference is hidden for a check nobody runs.
Then each connector's pins are labelled with their nets' names (not with
`--no-labels`): a screw terminal with no +5V / DATA / GND on it is wired
backwards by whoever did not design it (eight boards made by agents, none
with a word of silkscreen, 2026-12-05). A connector is a part whose
reference starts J or P, or whose footprint is from a Connector or
TerminalBlock library. Each pin on a named net gets the name beside the
part, level with the pin (on the nearest side of the courtyard; up the side
for a pin nearest the top or bottom), clear of what a reference is kept clear
of. On the part's own side of the board, but on the front for a part on the
back whose pins come through (a header under a board: the front is read). All of a connector's pins or none: one that has no room for every label
(a USB-C socket's sixteen pads at half a millimetre) gets none, and is
listed. The labels are kept in a group of the board (`plumb pin labels`), so
tidying again replaces them. Then the words asked for beside parts
(`--words file.json`, the intent's [[label]]: RESET by a button), each where
a reference would go, in the same group.
Prints one JSON line: how many moved, shrunk, hidden, left alone, and the
connectors labelled and not."""
import json
import math
import os
import sys

import pcbnew

from kicad_versions import board_outline

MM = pcbnew.FromMM(1.0)
GAPS = (0.25, 0.7)          # mm from the part's courtyard to the text
LABELS = "plumb pin labels" # the group the pin labels are kept in
LONGEST = 10                # letters of a net's name in a label
CLEAR = 0.12                # mm kept from pads, other silk and the edge
FAR = 2.0                   # mm from its own part past which a reference nearer another part is not printed
APART = 0.5                 # mm between two texts (closer, end to end, they read as one: U3C24, RESETJ1)
SMALL = 0.8                 # mm: the smaller text height tried


def box(b, grow=0):
    return (b.GetLeft() - grow, b.GetTop() - grow, b.GetRight() + grow, b.GetBottom() + grow)


def ink(ref):
    """The box of a reference's strokes. KiCad's bounding box of a text is
    taller than its letters (1.7 mm for 1 mm text): that margin comes off
    across the letters' height. Not along the text: its box is as long as
    its letters there, and with the margin off each end two texts end to
    end were taken to be apart when their letters met (U1CHG, RESETBOOT)."""
    b = ref.GetBoundingBox()
    flat = int(round(ref.GetTextAngleDegrees())) % 180 == 0
    across = b.GetHeight() if flat else b.GetWidth()
    m = max(0, (across - ref.GetTextHeight() - ref.GetTextThickness()) // 2)
    if flat:
        return (b.GetLeft(), b.GetTop() + m, b.GetRight(), b.GetBottom() - m)
    return (b.GetLeft() + m, b.GetTop(), b.GetRight() - m, b.GetBottom())


def hits(a, b):
    return a[0] < b[2] and a[2] > b[0] and a[1] < b[3] and a[3] > b[1]


def ignored_checks(path):
    """The DRC checks the board's own project turns off (rule_severities: ignore)."""
    try:
        with open(os.path.splitext(path)[0] + ".kicad_pro") as f:
            severities = json.load(f)["board"]["design_settings"]["rule_severities"]
        return {name for name, severity in severities.items() if severity == "ignore"}
    except (OSError, ValueError, KeyError, TypeError, AttributeError):
        return set()


def is_connector(fp):
    letters = "".join(c for c in fp.GetReference() if c.isalpha())
    lib = str(fp.GetFPID().GetLibNickname())
    return letters in ("J", "P") or lib.startswith("Connector") or lib.startswith("TerminalBlock")


def label_of(pad):
    """What a pin's label says: its net's name, the last part of it, cut to
    LONGEST letters; nothing for a pin on no net or on one nobody named."""
    name = pad.GetNetname()
    if not name or name.startswith("Net-(") or name.startswith("unconnected-"):
        return ""
    return name.rsplit("/", 1)[-1][:LONGEST]


def main():
    path = sys.argv[1]
    want_labels = "--no-labels" not in sys.argv[2:]
    # words asked for beside parts (the intent's [[label]]): [{"part": "SW1", "text": "RESET"}]
    words = []
    if "--words" in sys.argv[2:]:
        with open(sys.argv[sys.argv.index("--words") + 1]) as f:
            words = json.load(f)
    board = pcbnew.LoadBoard(path)
    # no smaller than the board allows (a maker's preset sets the board's minimum silkscreen text).
    # Read before anything is taken off the board: once the labels of an earlier tidy were
    # removed, KiCad's Python gave the design settings back as an object with nothing in it, and
    # tidying a board a second time failed outright (2026-12-08)
    bds = board.GetDesignSettings()
    small = max(int(SMALL * MM), bds.m_MinSilkTextHeight)
    thin = max(int(0.12 * MM), bds.m_MinSilkTextThickness)
    # the labels of an earlier tidy go: they are made again for where the parts are now. Each is
    # taken out of its group before it is taken off the board, and kept hold of until the end:
    # an item off the board is Python's to free, and freed while its group still pointed at it
    # the board was left corrupt (the settings came back empty, or KiCad's Python crashed)
    gone = []
    for group in list(board.Groups()):
        if group.GetName() == LABELS:
            for item in list(group.GetItems()):
                group.RemoveItem(item)
                board.Remove(item)
                gone.append(item)
            board.Remove(group)
            gone.append(group)
    off = ignored_checks(path)
    keep_off_pads, keep_off_silk = "silk_over_copper" not in off, "silk_overlap" not in off
    clear = int(CLEAR * MM)
    outline = pcbnew.SHAPE_POLY_SET()
    has_outline = board_outline(board, outline, False)
    sides = {pcbnew.F_SilkS: (pcbnew.F_Mask, pcbnew.F_CrtYd), pcbnew.B_SilkS: (pcbnew.B_Mask, pcbnew.B_CrtYd)}

    # what a reference must keep clear of, per silk layer: (box, owner reference or None)
    fixed = {layer: [] for layer in sides}
    for fp in board.GetFootprints():
        for pad in fp.Pads():
            for silk, (mask, _) in sides.items():
                if pad.IsOnLayer(mask) and keep_off_pads:
                    fixed[silk].append((box(pad.GetBoundingBox(), clear), None))
        for g in fp.GraphicalItems():
            if g.GetLayer() in sides and keep_off_silk:
                fixed[g.GetLayer()].append((box(g.GetBoundingBox(), clear), fp.GetReference()))
        for f in fp.GetFields():
            if not f.IsReference() and f.IsVisible() and f.GetLayer() in sides and keep_off_silk:
                fixed[f.GetLayer()].append((box(f.GetBoundingBox(), clear), fp.GetReference()))
    for d in board.GetDrawings():
        if d.GetLayer() in sides and keep_off_silk:
            fixed[d.GetLayer()].append((box(d.GetBoundingBox(), clear), None))
    # where other parts stand: a reference inside another part's courtyard reads as that part's
    # (a module's "U1" inside a buzzer's outline, and the person told to look at the mark at U1;
    # KiCad checks no such thing, so this is kept whatever the project turns off)
    courts = {layer: [] for layer in sides}
    for fp in board.GetFootprints():
        for silk, (_, crtyd) in sides.items():
            court = fp.GetCourtyard(crtyd)
            if court.OutlineCount():
                courts[silk].append((box(court.BBox()), fp.GetReference()))

    # and where other parts' bodies are (their fabrication drawing; without one, their pads):
    # a text there is under the part once it is fitted, read by nobody, whatever else gives way
    # (a controller's "U1" between the pad rows of the memory chip beside it, counted as
    # printed; 2026-12-09)
    bodies = {layer: [] for layer in sides}
    whole = {layer: {} for layer in sides}
    fabs = {pcbnew.F_SilkS: pcbnew.F_Fab, pcbnew.B_SilkS: pcbnew.B_Fab}
    for fp in board.GetFootprints():
        for silk, (mask, _) in sides.items():
            # What it draws of itself on that side, as one box: its body on the fabrication layer,
            # its outline on the silkscreen, its pads. Not the fabrication layer alone: a small
            # part's pads reach past the body drawn there, and a maker's footprint may draw
            # nothing there but a pin-1 dot (a knob 14 mm across was a 0.1 mm dot at its corner,
            # so every spot beside it was "far from its own part": its word was not written and
            # its reference hidden, on two placements; 2026-12-09).
            # (`whole`, with the silkscreen outline, is the part as its own reference is measured
            # from; another part's outline is kept off as silkscreen is, not as a body)
            drawn = [g.GetBoundingBox() for g in fp.GraphicalItems() if g.GetLayer() == fabs[silk] and not isinstance(g, pcbnew.PCB_TEXT)]
            drawn += [pad.GetBoundingBox() for pad in fp.Pads() if pad.IsOnLayer(mask)]
            lines = drawn + [g.GetBoundingBox() for g in fp.GraphicalItems() if g.GetLayer() == silk and not isinstance(g, pcbnew.PCB_TEXT)]
            if lines:
                wb = pcbnew.BOX2I(lines[0].GetPosition(), lines[0].GetSize())
                for d in lines[1:]:
                    wb.Merge(d)
                whole[silk][fp.GetReference()] = box(wb)
            if drawn:
                bb = drawn[0]
                for d in drawn[1:]:
                    bb.Merge(d)
                bodies[silk].append((box(bb), fp.GetReference()))

    def inside(b):
        if not has_outline:
            return True
        return all(outline.Contains(pcbnew.VECTOR2I(int(x), int(y)))
                   for x in (b[0] - clear, b[2] + clear) for y in (b[1] - clear, b[3] + clear))

    # the board's own box, less the room silkscreen keeps from the edge: where a text's end may
    # stand level with at the furthest
    board_box = None
    if has_outline:
        ob = outline.BBox()
        m = clear + int(0.05 * MM)
        board_box = (ob.GetLeft() + m, ob.GetTop() + m, ob.GetRight() - m, ob.GetBottom() - m)

    def spots(fp, ref, slid=False):
        """Candidate (x, y, angle) for the reference, nearest first: round
        the part's courtyard, then round its own silk drawings where they
        reach beyond it (a key switch's outline). `slid`: the same sides
        with the text's end level with the part's, each end in turn, not
        its middle on the part's middle (a word longer than a part near
        the board's edge stands over the edge when centred; "MAGNET" above
        a SOT-23 found no spot on a board with 9 mm clear, 2026-12-06)."""
        # (the part's own courtyard: a word for a part on the back may be written on the front)
        court = fp.GetCourtyard(pcbnew.B_CrtYd if fp.IsFlipped() else pcbnew.F_CrtYd)
        cb = box(court.BBox() if court.OutlineCount() else fp.GetBoundingBox(False))
        drawn = [box(g.GetBoundingBox()) for g in fp.GraphicalItems() if g.GetLayer() == ref.GetLayer()]
        outer = (min([cb[0]] + [d[0] for d in drawn]), min([cb[1]] + [d[1] for d in drawn]),
                 max([cb[2]] + [d[2] for d in drawn]), max([cb[3]] + [d[3] for d in drawn]))
        half = (ref.GetTextHeight() + ref.GetTextThickness()) // 2
        ref.SetTextAngleDegrees(0)
        b0 = ink(ref)
        reach = (b0[2] - b0[0]) // 2   # half the text's length
        out = []
        rings = [cb] if outer == cb else [cb, outer]
        # round what the part draws of itself first, where its courtyard reaches well past that (a
        # module whose courtyard takes in its antenna's clear area: its reference beside the
        # courtyard stood 5 mm from the module and read as a resistor's; 2026-12-08). Inside its
        # own courtyard nothing else stands.
        if drawn:
            own = (min(d[0] for d in drawn), min(d[1] for d in drawn), max(d[2] for d in drawn), max(d[3] for d in drawn))
            far = int(1.0 * MM)
            # (as much of it as lies in the courtyard: a line's own width may reach just past it)
            own = (max(own[0], cb[0]), max(own[1], cb[1]), min(own[2], cb[2]), min(own[3], cb[3]))
            inside_cb = own[0] < own[2] and own[1] < own[3]
            # (an outline of the part, not a mark or two inside it: a quarter of the courtyard or more)
            outline = 4 * (own[2] - own[0]) * (own[3] - own[1]) >= (cb[2] - cb[0]) * (cb[3] - cb[1])
            if inside_cb and outline and (own[0] - cb[0] > far or own[1] - cb[1] > far or cb[2] - own[2] > far or cb[3] - own[3] > far):
                rings.insert(0, own)
        for ring in rings:
            cx, cy = (ring[0] + ring[2]) // 2, (ring[1] + ring[3]) // 2
            for gap in GAPS:
                g = int(gap * MM)
                # above and below read along the top; left and right turned to read up the side
                if not slid:
                    out += [(cx, ring[1] - g - half, 0), (cx, ring[3] + g + half, 0), (ring[0] - g - half, cy, 90), (ring[2] + g + half, cy, 90)]
                    continue
                # (the part's end, or the board's where the part reaches to the edge or past it: a
                # part on an edge had its word's end level with the edge itself, off the board by
                # the room silkscreen keeps from it, and "MAGNET" was not written above a sensor
                # with 9 mm clear there; 2026-12-09)
                lo = (max(ring[0], board_box[0]), max(ring[1], board_box[1])) if board_box else (ring[0], ring[1])
                hi = (min(ring[2], board_box[2]), min(ring[3], board_box[3])) if board_box else (ring[2], ring[3])
                for x in (lo[0] + reach, hi[0] - reach):
                    out += [(x, ring[1] - g - half, 0), (x, ring[3] + g + half, 0)]
                for y in (lo[1] + reach, hi[1] - reach):
                    out += [(ring[0] - g - half, y, 90), (ring[2] + g + half, y, 90)]
        return out

    def gap(a, b):
        """How far apart two boxes are (0 where they touch or overlap)."""
        dx, dy = max(a[0] - b[2], b[0] - a[2], 0), max(a[1] - b[3], b[1] - a[3], 0)
        return math.hypot(dx, dy)

    def try_spots(fp, ref, placed):
        # a spot clear of every other part's courtyard first; where there is none (parts packed
        # close), one that is only clear of what KiCad checks
        layer = ref.GetLayer()
        for off_others in (True, False):
            for x, y, angle in spots(fp, ref) + spots(fp, ref, True):
                ref.SetPosition(pcbnew.VECTOR2I(int(x), int(y)))
                ref.SetTextAngleDegrees(angle)
                b = ink(ref)
                if not inside(b):
                    continue
                if any(hits(b, ob) for ob, owner in fixed[layer]):
                    continue
                if keep_off_silk and any(hits(b, ob) for ob in placed[layer]):
                    continue
                if off_others and any(hits(b, ob) for ob, owner in courts[layer] if owner != fp.GetReference()):
                    continue
                # (where the project keeps silkscreen off pads; one that lets it lie on them has
                # said a name on a part is better than none)
                if keep_off_pads and any(hits(b, ob) for ob, owner in bodies[layer] if owner != fp.GetReference()):
                    continue
                # nor where it reads as another part's: well away from its own part and nearer
                # another (a module's "U2" 6 mm from it beside a terminal's pin names, as a fourth
                # name), or less than half as far from another part as from its own ("C6" against
                # C5; "C2" against R1, whose own reference was hidden; 2026-12-09). Between two
                # rows of parts, a little nearer the next row, it is still read by the rows'
                # pattern, and is left.
                if keep_off_pads:
                    own = [gap(b, whole[layer][fp.GetReference()])] if fp.GetReference() in whole[layer] else []
                    others = [gap(b, ob) for ob, owner in bodies[layer] if owner != fp.GetReference()]
                    if own and others and min(others) < min(own) and (min(own) > FAR * MM or min(others) < 0.5 * min(own)):
                        continue
                return b
        return None

    placed = {layer: [] for layer in sides}
    # each connector's pins named, before the references: a reference has more places it can go
    labelled, unlabelled = [], []
    kept = []   # the group the labels and words are kept in, made when the first is written

    def keep(item):
        if not kept:
            g = pcbnew.PCB_GROUP(board)
            g.SetName(LABELS)
            board.Add(g)
            kept.append(g)
        board.Add(item)
        kept[0].AddItem(item)

    if want_labels:
        for fp in sorted(board.GetFootprints(), key=lambda f: f.GetReference()):
            if not is_connector(fp):
                continue
            # on the part's own side; on the front for a part on the back whose pins come through
            # the board (a header under a board that plugs into a breadboard: the front is read)
            through = any(pad.GetAttribute() == pcbnew.PAD_ATTRIB_PTH for pad in fp.Pads())
            silk = pcbnew.B_SilkS if fp.IsFlipped() and not through else pcbnew.F_SilkS
            pins = [(pad, label_of(pad)) for pad in fp.Pads()]
            pins = [(pad, text) for pad, text in pins if text]
            if not pins:
                continue
            court = fp.GetCourtyard(pcbnew.B_CrtYd if fp.IsFlipped() else pcbnew.F_CrtYd)
            cb = box(court.BBox() if court.OutlineCount() else fp.GetBoundingBox(False))
            # The labels go on the two sides the pins run along (a row of pins: above or below it,
            # each word up the side beside its pin), each pin's on the nearer of the two. Tried
            # in turn until every pin has room: each on its nearer side, a pin midway on the
            # first side, then on the second; then all on the first, all on the second.
            xs, ys = [pad.GetPosition().x for pad, _ in pins], [pad.GetPosition().y for pad, _ in pins]
            pair = ("top", "bottom") if max(xs) - min(xs) >= max(ys) - min(ys) else ("left", "right")

            def along_of(pad):
                return pad.GetPosition().x if pair[0] == "top" else pad.GetPosition().y

            # two pins across a two-row header that carry one name (a breadboard plug's pairs): the
            # name is written once
            seen, once = set(), []
            for pad, text in pins:
                key = (round(along_of(pad) / 10000), text)
                if key not in seen:
                    seen.add(key)
                    once.append((pad, text))
            pins = once

            def far(pad, side):
                p = pad.GetPosition()
                return {"left": p.x - cb[0], "right": cb[2] - p.x, "top": p.y - cb[1], "bottom": cb[3] - p.y}[side]

            def nearer(pad, midway):
                d0, d1 = far(pad, pair[0]), far(pad, pair[1])
                return pair[midway] if abs(d0 - d1) < 1000 else (pair[0] if d0 < d1 else pair[1])

            def lay(side_of):
                """A label for every pin, each on the side `side_of` gives its pad: the texts
                and their boxes, or the pin that has no room."""
                made, boxes, own = [], [], []
                # (the pins nearest their side first: where two rows' names go on one side, the
                # nearer row's is the nearer name)
                for pad, text in sorted(pins, key=lambda it: far(it[0], side_of(it[0]))):
                    t = pcbnew.PCB_TEXT(board)
                    t.SetText(text)
                    t.SetLayer(silk)
                    t.SetTextSize(pcbnew.VECTOR2I(small, small))
                    t.SetTextThickness(thin)
                    t.SetMirrored(silk == pcbnew.B_SilkS)
                    t.SetKeepUpright(True)
                    p, side, found = pad.GetPosition(), side_of(pad), None
                    # Out from the courtyard; out from the name already written on this pin's line
                    # where there is one (the other row's pin of a two-row header whose names all go
                    # on one side: a header on the board's edge, or one with a part along one side).
                    past = 0
                    for ob, oside, opos in own:
                        if oside == side and abs(opos - along_of(pad)) < small:
                            past = max(past, {"left": cb[0] - ob[0], "right": ob[2] - cb[2], "top": cb[1] - ob[1], "bottom": ob[3] - cb[3]}[side])
                    for gap in GAPS:
                        g = int(gap * MM) + past
                        t.SetTextAngleDegrees(0 if side in ("left", "right") else 90)
                        t.SetPosition(pcbnew.VECTOR2I(0, 0))
                        b0 = ink(t)
                        along = (b0[2] - b0[0]) if side in ("left", "right") else (b0[3] - b0[1])
                        x, y = {"left": (cb[0] - g - along // 2, p.y), "right": (cb[2] + g + along // 2, p.y),
                                "top": (p.x, cb[1] - g - along // 2), "bottom": (p.x, cb[3] + g + along // 2)}[side]
                        t.SetPosition(pcbnew.VECTOR2I(int(x), int(y)))
                        b = ink(t)
                        if not inside(b) or any(hits(b, ob) for ob, owner in fixed[silk]):
                            continue
                        if any(hits(b, ob) for ob in placed[silk]) or any(hits(b, ob) for ob in boxes):
                            continue
                        found = b
                        break
                    if not found:
                        return None, "pin %s (%s) on the %s" % (pad.GetNumber(), text, side)
                    made.append(t)
                    boxes.append((found[0] - clear, found[1] - clear, found[2] + clear, found[3] + clear))
                    own.append((boxes[-1], side, along_of(pad)))
                return (made, boxes), None

            done, failed, fails = None, None, []
            for how, side_of in (("each on its nearer side", lambda pad: nearer(pad, 0)), ("each on its nearer side", lambda pad: nearer(pad, 1)),
                                 ("all on the %s" % pair[0], lambda pad: pair[0]), ("all on the %s" % pair[1], lambda pad: pair[1])):
                done, failed = lay(side_of)
                if done:
                    break
                if not any(h == how for h, _ in fails):
                    fails.append((how, failed))
            made, boxes = done if done else ([], [])
            if failed:
                longest = max(len(text) for _, text in pins)
                # pins closer together than a label is tall can never each have one beside it (a USB-C
                # socket's): said apart, since nothing about the board would change it
                along = sorted({round((pad.GetPosition().x if pair[0] == "top" else pad.GetPosition().y) / 10000) for pad, _ in pins})
                pitch = min((b - a) * 10000 for a, b in zip(along, along[1:])) if len(along) > 1 else None
                if pitch is not None and pitch < small + 2 * clear:
                    unlabelled.append({"part": fp.GetReference(), "pins": len(pins), "tight": True,
                                       "why": "its pins are %.2f mm apart and a label is %.1f mm tall: no board has room to name each pin beside it (a [[label]] names the part itself)" % (pitch / MM, small / MM)})
                    continue
                unlabelled.append({"part": fp.GetReference(), "pins": len(pins), "sides_tried": list(pair),
                                   "why": "no room for every pin's label: the labels go on its %s or %s side as it stands (the sides its pins run along), each %.1f mm of clear board out from the courtyard for the longest name (%d letters), clear of pads, other silkscreen and the edge; two rows' names on one side stand one beyond the other, and take twice that. Tried: %s" % (
                                       pair[0], pair[1], (longest * small * 1.0 + GAPS[0] * MM) / MM + 0.5, longest,
                                       "; ".join("%s, no room for %s" % (how, pin) for how, pin in fails))})
                continue
            for t in made:
                keep(t)
            placed[silk] += boxes
            labelled.append({"part": fp.GetReference(), "pins": len(made)})

    # the words asked for beside parts: each where a reference would go, at a reference's size
    # (smaller where only that fits), before the references, which may be hidden where a word may not
    written, unwritten = [], []
    # a word that is the part's own reference asks for the reference to be printed, not for a
    # second copy of it: the reference is put down before the others and never hidden in
    # silence (D2 printed twice, and R9 listed as not printed with its label beside it)
    first = {}
    for w in words:
        fp = board.FindFootprintByReference(w.get("part", ""))
        if fp is None:
            unwritten.append({"part": w.get("part", ""), "text": w.get("text", ""), "why": "the board has no such part"})
            continue
        if w.get("text", "").strip() == fp.GetReference():
            first[fp.GetReference()] = w
            continue
        through = any(pad.GetAttribute() == pcbnew.PAD_ATTRIB_PTH for pad in fp.Pads())
        silk = pcbnew.B_SilkS if fp.IsFlipped() and not through else pcbnew.F_SilkS
        t = pcbnew.PCB_TEXT(board)
        t.SetText(w["text"])
        t.SetLayer(silk)
        t.SetMirrored(silk == pcbnew.B_SilkS)
        t.SetKeepUpright(True)
        b = None
        for height in (max(small, int(1.0 * MM)), small):
            t.SetTextSize(pcbnew.VECTOR2I(height, height))
            t.SetTextThickness(max(thin, int(0.15 * height)))
            b = try_spots(fp, t, placed)
            if b is not None:
                break
        if b is None:
            unwritten.append({"part": w["part"], "text": w["text"], "why": "no clear spot beside the part (above, below, left or right of its courtyard, off pads, other silkscreen and the edge)"})
            continue
        keep(t)
        apart = int(APART * MM)
        placed[silk].append((b[0] - apart, b[1] - apart, b[2] + apart, b[3] + apart))
        written.append({"part": w["part"], "text": w["text"]})

    refs = []
    for fp in board.GetFootprints():
        ref = fp.Reference()
        if ref.IsVisible() and ref.GetLayer() in sides and ref.GetText().strip():
            refs.append((fp, ref))

    # how many clear spots each has before any other reference is put down: the fewest go first
    def free(item):
        fp, ref = item
        keep = (ref.GetPosition(), ref.GetTextAngleDegrees())
        layer, n = ref.GetLayer(), 0
        for x, y, angle in spots(fp, ref):
            ref.SetPosition(pcbnew.VECTOR2I(int(x), int(y)))
            ref.SetTextAngleDegrees(angle)
            b = ink(ref)
            if inside(b) and not any(hits(b, ob) for ob, owner in fixed[layer]):
                n += 1
        ref.SetPosition(keep[0])
        ref.SetTextAngleDegrees(keep[1])
        return n
    # (and a part of more than two pads before the two-pad ones: a chip's or a connector's name is
    # the one a person looks for, and a controller's was hidden for the capacitors round it; 2026-12-09)
    def few_pads(fp):
        return len({pad.GetNumber() for pad in fp.Pads() if pad.GetNumber()}) <= 2
    # (and of the two-pad parts, one that shares its footprint with a part of another value
    # before the rest: two resistors of one size and two values are told apart by their
    # references alone, and both of a pair 3 mm apart were hidden on a board half empty)
    kinds = {}
    for fp, _ in refs:
        kinds.setdefault(fp.GetFPID().GetUniStringLibItemName(), set()).add(fp.GetValue())
    def alone(fp):
        return len(kinds[fp.GetFPID().GetUniStringLibItemName()]) < 2
    order = sorted(refs, key=lambda it: (it[0].GetReference() not in first, few_pads(it[0]), alone(it[0]), free(it), it[0].GetReference()))

    moved = shrunk = hidden = 0
    hidden_parts = []
    for fp, ref in order:
        ref.SetKeepUpright(True)
        was = (ref.GetTextSize(), ref.GetTextThickness(), ref.GetPosition(), ref.GetTextAngleDegrees())
        b = try_spots(fp, ref, placed)
        if b is None and ref.GetTextHeight() > small:
            scale = small / ref.GetTextHeight()
            ref.SetTextSize(pcbnew.VECTOR2I(int(ref.GetTextWidth() * scale), small))
            ref.SetTextThickness(max(thin, int(ref.GetTextThickness() * scale)))
            b = try_spots(fp, ref, placed)
            if b is not None:
                shrunk += 1
        if b is None:
            # hidden as the footprint drew it, to be shown again by hand if wanted
            ref.SetTextSize(was[0])
            ref.SetTextThickness(was[1])
            ref.SetPosition(was[2])
            ref.SetTextAngleDegrees(was[3])
            ref.SetVisible(False)
            hidden += 1
            hidden_parts.append(fp.GetReference())
            if fp.GetReference() in first:
                unwritten.append({"part": fp.GetReference(), "text": fp.GetReference(), "why": "no clear spot beside the part for its reference (above, below, left or right of its courtyard, off pads, other silkscreen and the edge)"})
            continue
        apart = int(APART * MM)
        placed[ref.GetLayer()].append((b[0] - apart, b[1] - apart, b[2] + apart, b[3] + apart))
        moved += 1
        if fp.GetReference() in first:
            written.append({"part": fp.GetReference(), "text": fp.GetReference(), "as": "its reference"})
    # parts hidden that only their references tell apart: one footprint, different values
    # (not one with a word of its own written beside it: that tells it apart as a reference would,
    # and two LEDs marked POWER and FAN were listed as told apart by nothing; 2026-12-09)
    worded = {w["part"] for w in written if w.get("as") != "its reference"}
    alike = {}
    for fp, _ in refs:
        if fp.GetReference() in hidden_parts and fp.GetReference() not in worded:
            alike.setdefault(fp.GetFPID().GetUniStringLibItemName(), []).append((fp.GetReference(), fp.GetValue()))
    hidden_alike = [{"footprint": name, "parts": ["%s (%s)" % p for p in sorted(parts)]} for name, parts in sorted(alike.items()) if len({v for _, v in parts}) > 1]
    pcbnew.SaveBoard(path, board)
    del gone[:]
    print(json.dumps({"references": len(refs), "placed": moved, "smaller": shrunk, "hidden": hidden, "hidden_parts": sorted(hidden_parts), "hidden_alike": hidden_alike, "labelled": labelled, "not_labelled": unlabelled, "words": written, "words_not_written": unwritten}))


main()
