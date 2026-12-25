#!/usr/bin/env python3
"""The schematic `plumb build` draws from a netlist, judged by KiCad:

  ERC: `kicad-cli sch erc` finds no error and no warning in it (libraries
       this machine's KiCad is not set up with aside);
  round trip: `kicad-cli sch export netlist` of the schematic gives the
       circuit back: every part with its value and footprint, every net with
       its name and its pins (one-pin `unconnected-` nets aside);
  nothing in it is drawn over anything else (texts measured by KiCad's own
       font widths: `schematic.overlaps` in the build report is empty), no
       wires cross, and it is on the smallest page it fits (A4, both);
  Plumb's own read-back agrees: before it wrote the file, KiCad gave the
       same circuit back from the drawing (`schematic.same_circuit`);
  the same netlist gives the same file, byte for byte;
  parity: placed and routed from the netlist, KiCad's DRC with the
       schematic beside the board reports no difference between them;
  a schematic Plumb did not write is never replaced;
  a circuit with a part that names no symbol is built all the same, and
       why there is no schematic is said.

Scenarios: the guide's worked example (28 parts in named groups: USB-C, a
regulator, an ATmega328P, a crystal, LEDs); a dual comparator (three units,
no groups, symbols assumed for the passives); the four-part circuit with no
symbol for its LED.

    python3 tools/test_schematic.py [path/to/plumb]
"""
import json
import os
import re
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
PLUMB = sys.argv[1] if len(sys.argv) > 1 else os.path.join(HERE, "..", "target", "release", "plumb")

INTENT = "[board]\nwidth = 30\nheight = 20\nlayers = 2\n"

COMPARATOR = """(export (version "E")
  (components
    (comp (ref "J1") (value "IO") (footprint "Connector_PinHeader_2.54mm:PinHeader_1x04_P2.54mm_Vertical"))
    (comp (ref "U1") (value "LM393") (footprint "Package_SO:SOIC-8_3.9x4.9mm_P1.27mm") (libsource (lib "Comparator") (part "LM393")))
    (comp (ref "R1") (value "10k") (footprint "Resistor_SMD:R_0603_1608Metric"))
    (comp (ref "R2") (value "10k") (footprint "Resistor_SMD:R_0603_1608Metric"))
    (comp (ref "R3") (value "4k7") (footprint "Resistor_SMD:R_0603_1608Metric"))
    (comp (ref "C1") (value "100n") (footprint "Capacitor_SMD:C_0603_1608Metric"))
  )
  (nets
    (net (code "1") (name "+5V") (node (ref "J1") (pin "1")) (node (ref "U1") (pin "8") (pinfunction "V+")) (node (ref "R1") (pin "1")) (node (ref "R3") (pin "1")) (node (ref "C1") (pin "1")))
    (net (code "2") (name "GND") (node (ref "J1") (pin "2")) (node (ref "U1") (pin "4") (pinfunction "V-")) (node (ref "R2") (pin "2")) (node (ref "C1") (pin "2")) (node (ref "U1") (pin "5")) (node (ref "U1") (pin "6")))
    (net (code "3") (name "REF") (node (ref "U1") (pin "2") (pinfunction "-")) (node (ref "R1") (pin "2")) (node (ref "R2") (pin "1")))
    (net (code "4") (name "OUT") (node (ref "U1") (pin "1")) (node (ref "J1") (pin "3")) (node (ref "R3") (pin "2")))
    (net (code "5") (name "SENSE") (node (ref "U1") (pin "3") (pinfunction "+")) (node (ref "J1") (pin "4")))
  )
)
"""

# A supply through a fuse, with no IC: VBUS, +5V and GND are each drawn with a power symbol and
# have passive pins only, so nothing drives them unless each is flagged; and a buzzer, whose two
# pins leave its symbol the same side.
FUSED = """(export (version "E")
  (components
    (comp (ref "J1") (value "IN") (footprint "Connector_PinHeader_2.54mm:PinHeader_1x02_P2.54mm_Vertical"))
    (comp (ref "F1") (value "500mA") (footprint "Fuse:Fuse_1206_3216Metric") (libsource (lib "Device") (part "Fuse")))
    (comp (ref "R1") (value "1k") (footprint "Resistor_SMD:R_0603_1608Metric"))
    (comp (ref "D1") (value "LED") (footprint "LED_SMD:LED_0603_1608Metric") (libsource (lib "Device") (part "LED")))
    (comp (ref "BZ1") (value "Buzzer") (footprint "Buzzer_Beeper:Buzzer_12x9.5RM7.6") (libsource (lib "Device") (part "Buzzer")))
  )
  (nets
    (net (code "1") (name "VBUS") (node (ref "J1") (pin "1")) (node (ref "F1") (pin "1")))
    (net (code "2") (name "+5V") (node (ref "F1") (pin "2")) (node (ref "R1") (pin "1")) (node (ref "BZ1") (pin "1") (pinfunction "+")))
    (net (code "3") (name "GND") (node (ref "J1") (pin "2")) (node (ref "D1") (pin "1") (pinfunction "K")) (node (ref "BZ1") (pin "2") (pinfunction "-")))
    (net (code "4") (name "LED_A") (node (ref "R1") (pin "2")) (node (ref "D1") (pin "2") (pinfunction "A")))
  )
)
"""

NO_SYMBOL = """(export (version "E")
  (components
    (comp (ref "J1") (value "IN") (footprint "Connector_PinHeader_2.54mm:PinHeader_1x03_P2.54mm_Vertical"))
    (comp (ref "R1") (value "1k") (footprint "Resistor_SMD:R_0603_1608Metric"))
    (comp (ref "D1") (value "LED") (footprint "LED_SMD:LED_0603_1608Metric"))
  )
  (nets
    (net (code "1") (name "GND") (node (ref "J1") (pin "2")) (node (ref "D1") (pin "1")))
    (net (code "2") (name "SIG") (node (ref "J1") (pin "3")) (node (ref "R1") (pin "1")))
    (net (code "3") (name "LED_A") (node (ref "R1") (pin "2")) (node (ref "D1") (pin "2")))
  )
)
"""


def circuit(text):
    """A netlist's parts {ref: (value, footprint)} and nets {name: {(ref, pin)}}, unconnected pins aside."""
    parts = {}
    for m in re.finditer(r'\(comp\s*\(ref "([^"]+)"\)\s*\(value "([^"]*)"\)\s*\(footprint "([^"]*)"\)', text):
        parts[m.group(1)] = (m.group(2).replace("~", ""), m.group(3))
    nets = {}
    for chunk in re.split(r'\(net\s+\(code', text)[1:]:
        name = re.search(r'\(name "([^"]*)"\)', chunk).group(1)
        nodes = set(re.findall(r'\(node\s*\(ref "([^"]+)"\)\s*\(pin "([^"]+)"\)', chunk))
        if not name.startswith("unconnected-") and nodes:
            nets[name] = nodes
    return parts, nets


def main():
    root = os.path.join(tempfile.gettempdir(), "plumb-schematic-test")
    bad = 0

    def check(ok, what):
        nonlocal bad
        print(("ok    " if ok else "FAIL  ") + what)
        bad += 0 if ok else 1

    def folder(name, net, intent):
        d = os.path.join(root, name)
        os.makedirs(d, exist_ok=True)
        for f in os.listdir(d):
            p = os.path.join(d, f)
            if os.path.isfile(p):
                os.replace(p, os.path.join(tempfile.gettempdir(), "plumb-schematic-test-old-" + f))
        open(os.path.join(d, name + ".net"), "w").write(net)
        open(os.path.join(d, name + ".intent.toml"), "w").write(intent)
        return d

    def build(d, name):
        r = subprocess.run([PLUMB, "build", name + ".net"], cwd=d, capture_output=True, text=True)
        try:
            report = json.load(open(os.path.join(d, name + ".build.json")))
        except (OSError, ValueError):
            report = {}
        return r.returncode, r.stdout + r.stderr, report.get("schematic") or {}

    fixtures = os.path.join(HERE, "fixtures")
    scenarios = [("blinky", open(os.path.join(fixtures, "blinky.net")).read(), open(os.path.join(fixtures, "blinky.intent.toml")).read()),
                 ("comparator", COMPARATOR, INTENT)]
    # a supply with passive pins only is flagged as driven, each net of it, and a part whose pins
    # leave the same side is not drawn across its neighbours
    d = folder("fused", FUSED, INTENT)
    code, said, sch = build(d, "fused")
    erc = sch.get("erc") or {}
    check(code == 0 and sch.get("written") is True and erc.get("ran") is True and erc.get("errors") == 0, "fused: a supply through a fuse, with no IC on it, passes KiCad's ERC without an undriven power net (%s errors: %s; %s)" % (
        erc.get("errors"), [(f["type"], f["description"][:60]) for f in erc.get("first", [])][:4], sch.get("why", "")))
    check(sch.get("overlaps") == [], "fused: and nothing is drawn over anything else, its buzzer in the row below (%s)" % (sch.get("overlaps") or [])[:5])
    for name, net, intent in scenarios:
        d = folder(name, net, intent)
        code, said, sch = build(d, name)
        path = os.path.join(d, name + ".kicad_sch")
        check(code == 0 and sch.get("written") is True and os.path.exists(path), "%s: built, and its schematic written (exit %d; %s)" % (name, code, sch.get("why", "")))
        erc = sch.get("erc") or {}
        check(erc.get("ran") is True and erc.get("errors") == 0 and erc.get("warnings") == 0, "%s: KiCad's ERC finds nothing (%s errors, %s warnings: %s)" % (
            name, erc.get("errors"), erc.get("warnings"), [(f["type"], f["description"][:60]) for f in erc.get("first", [])][:4]))
        check(os.path.exists(os.path.join(d, name + "-schematic.pdf")), "%s: a PDF of it beside the board" % name)
        check(sch.get("overlaps") == [], "%s: nothing is drawn over anything else (%s)" % (name, (sch.get("overlaps") or [])[:5]))
        check(sch.get("crossings") == 0 and sch.get("paper") == "A4" and not sch.get("off_page"), "%s: no wires cross, and it is on the smallest page (%s crossings, %s)" % (name, sch.get("crossings"), sch.get("paper")))
        check((sch.get("same_circuit") or {}).get("checked") is True, "%s: KiCad read the same circuit back from the drawing before it was written (%s)" % (name, sch.get("same_circuit")))
        # round trip: the schematic's own netlist is the circuit
        back = os.path.join(d, "back.net")
        subprocess.run(["kicad-cli", "sch", "export", "netlist", "--format", "kicadsexpr", "--output", back, path], capture_output=True)
        want_parts, want_nets = circuit(net)
        got_parts, got_nets = circuit(open(back).read()) if os.path.exists(back) else ({}, {})
        wrong_parts = sorted(r for r in set(want_parts) | set(got_parts) if want_parts.get(r) != got_parts.get(r))
        wrong_nets = sorted(n for n in set(want_nets) | set(got_nets) if want_nets.get(n) != got_nets.get(n))
        check(not wrong_parts, "%s: round trip: all %d parts come back with their value and footprint (wrong: %s)" % (name, len(want_parts), [(r, want_parts.get(r), got_parts.get(r)) for r in wrong_parts][:4]))
        check(not wrong_nets, "%s: round trip: all %d nets come back with their name and pins (wrong: %s)" % (
            name, len(want_nets), [(n, sorted(want_nets.get(n, set()) ^ got_nets.get(n, set()))[:6]) for n in wrong_nets][:5]))
        # the same netlist, the same file
        first = open(path, "rb").read()
        build(d, name)
        check(open(path, "rb").read() == first, "%s: built again, the schematic is the same file byte for byte" % name)

    # parity: placed and routed from the netlist, KiCad's DRC sets the board against the schematic
    # beside it (same name) and finds nothing; and a picture of the board is beside it too
    d = os.path.join(root, "comparator")
    r = subprocess.run([PLUMB, "place", "comparator.net", "--time", "30", "--threads", "4"], cwd=d, capture_output=True, text=True)
    last = (r.stdout.strip().splitlines() or [""])[-1]
    try:
        counts = (((json.load(open(os.path.join(d, "comparator.place.json"))).get("route") or {}).get("drc") or {}).get("counts")) or {}
    except (OSError, ValueError):
        counts = {}
    check(r.returncode == 0 and last.startswith("COMPLETE") and counts.get("schematic_parity") == 0, "comparator: placed and routed, the board agrees with its schematic (%s; parity %s)" % (last[:40], counts.get("schematic_parity")))
    check(os.path.exists(os.path.join(d, "comparator.png")), "comparator: a picture of the board beside it")

    # a schematic someone else drew beside the board is never replaced
    d = folder("theirs", COMPARATOR, INTENT)
    theirs = os.path.join(d, "theirs.kicad_sch")
    open(theirs, "w").write('(kicad_sch (version 20250114) (generator "eeschema") (paper "A4") (lib_symbols))\n')
    code, said, sch = build(d, "theirs")
    check(code == 2 and "Plumb did not write it" in said and open(theirs).read().startswith('(kicad_sch (version 20250114) (generator "eeschema") (paper "A4")') and not os.path.exists(os.path.join(d, "theirs.kicad_pcb")),
          "theirs: a schematic Plumb did not write stops the build, untouched (exit %d)" % code)

    # a part that names no symbol: no schematic and why, and the board all the same
    d = folder("nosymbol", NO_SYMBOL, INTENT)
    code, said, sch = build(d, "nosymbol")
    check(code == 0 and os.path.exists(os.path.join(d, "nosymbol.kicad_pcb")) and sch.get("written") is False and "D1 names no symbol" in sch.get("why", "") and not os.path.exists(os.path.join(d, "nosymbol.kicad_sch")),
          "nosymbol: the board is built, no schematic is, and the reason names the part (%s)" % sch.get("why", "")[:70])
    check("no schematic is drawn: D1 names no symbol" in said, "nosymbol: and it is said")

    print("%d failed" % bad if bad else "all passed")
    sys.exit(1 if bad else 0)


main()
