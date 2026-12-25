# plumb

A placer and router for KiCad boards, built for boards that programs make: it follows every design rule the board
carries or refuses and names the rule, it leaves the design alone (no parts moved, no pours added), and
when a connection is missing it says why in terms the program placing the parts can act on: which pads,
whether the placement or other nets are in the way, where, and which part to move how far. KiCad stays
the file format, and its DRC stays the judge of every result.

It also places: from a netlist or a board, it searches part placements, routes the best of them and
shrinks the board while it still routes clean, holding parts where an intent file says (an edge, a corner,
near a pin, on the back, facing out).

**State (2026-12-02):** of 72 generated boards (`tools/corpus.sh`), 68 come out complete by KiCad's DRC
and none breaks a rule; the author's own product boards route clean; 25 of KiCad's routing constraints
are followed. On KiCad's own demo boards it is surveyed against Freerouting and KiCadRoutingTools
(`tools/demos.sh`). Alpha: nothing has yet been ordered from a board it routed.

## What it does

A netlist in, a placed and routed board out, in one command (`plumb place circuit.net`): the parts
arrive in a row beside an empty outline, and come back placed, routed, with the ground pour filled and
KiCad's DRC clean.

<p>
<img src="docs/images/netlist-before.png" width="49%" alt="parts from a netlist, beside the empty outline">
<img src="docs/images/netlist-after.png" width="49%" alt="the same circuit placed and routed by plumb">
</p>

An RP2040 macro pad an AI agent designed with it: switches, LEDs and encoder on the front, the
controller, flash, crystal and regulator placed on the back between the switch pins (`[[back]]` in the
intent file), routed on two layers. KiCad's DRC finds nothing wrong.

<p>
<img src="docs/images/macropad-top.png" width="49%" alt="macro pad, front">
<img src="docs/images/macropad-back.png" width="49%" alt="macro pad, back: the electronics under the switches">
</p>

Generated test boards routed by plumb (pours hidden to show the tracks; red top, blue bottom): a 2-layer
board with an LQFP microcontroller, and a 4-layer one (its inner layers are planes).

<p>
<img src="docs/images/board-2layer-copper.png" width="49%" alt="2-layer board, tracks">
<img src="docs/images/board-4layer-copper.png" width="49%" alt="4-layer board, tracks">
</p>

## Install

One binary; the Python half (KiCad's board reader and writer) is inside it. It needs KiCad 10 installed:
its Python with `pcbnew`, and `kicad-cli`. Both are found where KiCad installs them, or named with
`--python` / `PLUMB_PYTHON` and `--kicad-cli` / `KICAD_CLI`.

```
cargo build --release --features mcp        # or a release archive (tools/release.sh)
```

## Use

```
plumb route board.kicad_pcb [--tries 21] [router options]
```

Exports the board, routes it, writes the tracks and vias back (pours refilled), runs KiCad's DRC (with the
schematic when there is one) and checks each pour, then writes `board.route.json` beside the board and
prints one line. The board is routed in place, beside its project and rule files; `.plumb/<board>/`
keeps the board as each run found it (`before.kicad_pcb`) and the last one that came with no copper drawn
(`unrouted.kicad_pcb`). Copper already on the board stays, and the summary says how much was there and how
much was added. Exit status: 0 complete, 1 not complete, 2 bad command line, 3 refused
(a rule it cannot follow; nothing changed), 4 a tool failed.

The report (`--report file` to put it elsewhere):

- `verdict`: `complete`, `not complete`, `refused` or `error`, and `summary` in a sentence.
- `refused_rules`: each rule it will not route under, and why (`--allow-unread-rules` routes without them).
- `router.gaps`: each missing connection: `net`; the pads on each side (`from`, `to`, as `U1.3`); `cause`
  `placement` (no way through even with no other net routed: `hemmed_by` names the parts, keep-outs or
  edge, `moves` the part to move, by how much, and the gap it would open) or `congestion` (`through`
  names the nets holding the way); `at` and `layer`; and `why` in one sentence. Pour copper the fill
  does not reach is listed the same way, where KiCad agrees it is apart.
- `drc`: KiCad's violations, unconnected items and schematic-parity items as `kicad-cli` reports them
  (positions in mm), with counts.
- `pours_split`: pours in more than one piece joined only through tracks. KiCad counts them connected,
  so this is a warning; `--whole-pours` makes it a failure.
- `router`: what it routed and left besides: rules not met or in doubt, necks, lengths, pairs.

For example, on one of the generated boards:

```
SPI_MOSI: U1.22 to U3.5: the way runs through I2C_SDA, LED3, +3V3 first at (16.80, 13.10) on layer 0:
give that area more room, or route those nets elsewhere first (--priority SPI_MOSI)
```

### From a circuit

```
plumb build circuit.net [--intent circuit.intent.toml] [--out board.kicad_pcb]
plumb place circuit.net [--out board.kicad_pcb]      # build, place, route and judge in one
```

A KiCad netlist (s-expression, `(export (components (comp (ref "U1") (value "...") (footprint
"Library:Name")) ...) (nets (net (code "1") (name "GND") (node (ref "U1") (pin "3")) ...)))`, as
`kicad-cli sch export netlist` writes it, or written by a program) or a schematic (exported to one) becomes a
board: each footprint loaded and wired, left beside the outline for `place`; the outline, copper layers,
pours and net classes from the intent file (`[board] width, height, layers`; `[[no_pour]]` parts, margin,
layers: no pour under those parts; `[[pour]]` net, layers,
connect = "solid" | "thermal" | "tht_thermal" (default: surface pads solid, through-hole on spokes),
clearance (default: the Default class's); `[[netclass]]` name, nets, track_width, clearance, via_diameter,
via_drill; `name = "Default"` with no `nets` sets the class every net in no other class is in, so its
clearance and track width are the board's defaults (0.2 mm each unless set); `[limits]` the board's own
minimums, below). A
part the intent file allows one rotation takes it. Footprints are found through an `fp-lib-table` beside the
netlist, then KiCad's own table, then KiCad's stock footprint folder. A footprint that cannot be found, or a
pin a footprint has no pad for, stops the build with the part named. A footprint of your own (one KiCad
has none for, or one carrying a keep-out for copper that must stay clear) goes in a folder beside the
netlist, `mine.pretty/part.kicad_mod`, named by an `fp-lib-table` there: `(fp_lib_table (version 7) (lib
(name "mine")(type "KiCad")(uri "${KIPRJMOD}/mine.pretty")(options "")(descr "")))`; the netlist then names
the footprint `mine:part`. `${KIPRJMOD}` is the netlist's folder.

A netlist written by hand or by an agent, in full (each part names its symbol, each IC pin its function,
which is what the circuit review checks against the library):

```lisp
(export (version "E")
  (components
    (comp (ref "U1") (value "ATmega328P-AU") (footprint "Package_QFP:TQFP-32_7x7mm_P0.8mm")
      (libsource (lib "MCU_Microchip_ATmega") (part "ATmega328P-A")))
    (comp (ref "R1") (value "10k") (footprint "Resistor_SMD:R_0603_1608Metric"))
    (comp (ref "J1") (value "ISP") (footprint "Connector_PinHeader_2.54mm:PinHeader_2x03_P2.54mm_Vertical")))
  (nets
    (net (code "1") (name "+5V")
      (node (ref "U1") (pin "4") (pinfunction "VCC")) (node (ref "U1") (pin "6") (pinfunction "VCC"))
      (node (ref "R1") (pin "1")) (node (ref "J1") (pin "2")))
    (net (code "2") (name "RESET")
      (node (ref "U1") (pin "29") (pinfunction "~{RESET}/PC6")) (node (ref "R1") (pin "2")) (node (ref "J1") (pin "5")))
    ...))
```

The intent file's part of the same board, in TOML:

```toml
[board]
width = 40
height = 30
layers = 2

[[pour]]            # a ground plane on both layers
net = "GND"
layers = ["F.Cu", "B.Cu"]

[[netclass]]        # wider tracks for the supply
name = "Power"
nets = ["+5V"]
track_width = 0.5
clearance = 0.2
```

A pin with nothing on it is left out of the netlist. A pin the symbol gives no name (`~`) is written with
no `pinfunction`. The circuit review's topic says what it then makes of each (an unused input is warned
of; a spare pin that can be an input or an output is not).

### The schematic

A board built from a netlist gets its schematic too: `board.kicad_sch` beside the board, and
`board-schematic.pdf` to read. A netlist is a list of which pins touch, and nobody reviews one; the
schematic is what a person, or a second agent, reads to see what the circuit is.

One sheet. Every part is its KiCad library symbol (the one it names, as for the review), in blocks: the
parts of each `Group` field together (`(fields (field (name "Group") "Microcontroller"))` in the `comp`;
a part with none goes with the part it shares most signal nets with). In a block the part with the most
pins is drawn first; each of its pins ends in a power symbol, a no-connect flag, a two-pin part hung
straight off it (a pull-up, an LED's resistor, and on through what follows), or a wire and the net's
label. A two-pin part is hung in a wire only where its pins leave it opposite ways: one whose pins both
leave the same side (KiCad's buzzer) would lie across the rows beside it. The rest stand in a row
below, decoupling capacitors first. Every unit of a part is drawn.

- KiCad's ERC is run on it; what it finds is in `board.build.json` under `schematic.erc` (libraries this
  machine's KiCad is not set up with aside). ERC findings do not stop the build. `place` and its
  `--check` carry the same `schematic` section in their own reports (ERC counts and first findings,
  `overlaps`, `open_pins`), and say ERC errors and overlaps in their notes.
- A supply net with nothing driving it is flagged (`PWR_FLAG`) so that ERC does not call it undriven: a
  net with a power input pin and no power output, and any net drawn with a power symbol whatever its
  pins are (VBUS through a fuse, a rail with passive pins only: the symbol is a power input itself).
- KiCad's netlist of the schematic is the circuit: every part with its value and footprint, every net
  with its name and pins. Plumb has KiCad read the circuit back from the drawing before it writes the
  file (`schematic.same_circuit`), and a drawing that says another circuit is not written:
  `schematic.why` and `schematic.differences` say how it differs, and the board is built all the same.
  (A net named `/LED1`, as KiCad's own export names a sheet's nets, gets a sheet label `LED1`; any
  other name gets a global label, which names the net as written.)
- With the schematic beside the board, the DRC `place` and `route` run sets the board against it
  (`drc.counts.schematic_parity` in their reports).
- The same netlist gives the same file, byte for byte.
- Each build writes it again. A `.kicad_sch` beside the board that Plumb did not write is never replaced:
  the build stops. A schematic given as the input is the schematic.
- A circuit with a part that names no symbol gets no schematic (`schematic.why` names the parts); the
  board is built all the same. Pins on no net are drawn with a no-connect flag and listed as
  `schematic.open_pins`.

Nothing is drawn over anything else: every text is measured (by KiCad's own font widths) and kept off
its own symbol's pins as well as its body (a part's power unit has its reference and value beside it,
not on its two pins), two supply symbols on neighbouring pins step apart, and each
wire, hung part and label is put where what it brings is clear of what is already there. A net's
global label does not lie on a wire that joins a pin to a part (the wire would run through its
frame): it hangs beside the wire on a short wire of its own. Anything that could not be kept clear is
listed in `schematic.overlaps`, and `place` names them in its notes; it is empty for the circuits Plumb
is tested on. A part standing in a wire has its reference (and its value, where that is not drawn in its
body) on the side of the wire drawn first, above a wire across the sheet: what is in the way there is
already drawn, so the part moves along its wire clear of it, and the parts hung from one chip's pins
step out like a staircase. (Two pins of one chip on one net with a part hung from one of them can still
leave a label over that part.)

Wires of two nets never touch: not end to end, not one ending on another, not one along another, and
no wire runs on over a pin's end or under another net's label (KiCad would join them). Wires may
cross, since KiCad does not join wires that cross, but a place where they do not is taken first;
`schematic.crossings` counts the pairs that still do (none, for the circuits Plumb is tested on).

The page is the smallest the blocks fit on (`schematic.paper`: A4 up to A0), in rows as wide as that
page, inside the frame and clear of the title block. A drawing too large for A0 is drawn on A0 all
the same, running off it, and `schematic.off_page` says so.

`place` and `route` also leave pictures beside the board (`--no-picture`: none): `board.png` from the top,
`board-back.png` where parts are on the back, and `board-schematic.png` where it has a schematic.

### The circuit review

```
plumb review circuit.net [--intent circuit.intent.toml]
```

The circuit read against KiCad's symbols, before there is a board; `build` and `place` run the same
review on a circuit first. A board can pass every design rule and not work, and none of what follows is a
design rule. The last line is the verdict (`PASS`, `WARN` or `FAIL`; exit 1 on `FAIL`), the report is
`circuit.review.json`, and a build's is in `board.build.json` under `review`.

**Errors: the circuit contradicts the library.** A build stops on these (`--no-pin-check` builds the
circuit as written). Each part's symbol is the one it names (`(libsource (lib "MCU_Microchip_ATmega")
(part "ATmega328P-A"))` in the `comp`, as KiCad's own export writes it); a resistor, capacitor, inductor,
ferrite bead, pin header or mounting hole with none named is taken as KiCad's usual symbol for it, where
the pins the circuit gives it are pins that symbol has (an R with a pin 3 is a potentiometer or a network:
it is not checked, and that is said, until its symbol is named).

- `pin_number`: a net on a pin number the symbol does not have;
- `pin_name`: a pin's `(pinfunction "PB0")` in the netlist is not the symbol's name for that pin (any part
  of a name like `~{RESET}/PC6`, an alternate name, or KiCad 10's `PB0_12` all count as the same); the
  message says which pin does carry the name: an LED written anode-first on a symbol whose pin 1 is K
  stops here;
- `power_pin_open`: a power input of the symbol on no net;
- `stacked_pin`: a pin drawn on another in the symbol (a second ground pin under the first) not on the
  same net.

A pin left unused goes on no net: leave it out of the netlist (the schematic draws it with a no-connect
flag). Where the review then warns that an input floats and it is meant, either accept the warning with a
reason, or write the pin as KiCad writes an unused one: alone on a net named `unconnected-(U1-Pad3)`, its
node carrying `(pintype "input+no_connect")`. A pin the symbol gives no name (`~`, as some of a 74AHCT1G125's
are) takes no pinfunction.

**Warnings: by the pin types the library gives.** Said, and in the report; they do not stop a build.

- `input_floating`: an input on no net, or alone on one. (One marked unused as KiCad marks it, an
  `unconnected-` net with a pintype ending `+no_connect`, is meant.) Only a pin the symbol types an
  input: a spare pin typed bidirectional (a microcontroller's unused port pin) on no net is not judged.
- `open_drain_pull_up`: an open-collector output on a net with no resistor to a supply, nor a load from
  one (an LED with its resistor); an open-emitter output likewise to ground.
- `outputs_tied`: two outputs on one net.

**Warnings: the usual parts round what is recognised.** By pin and net names, and by what a part is
(a resistor, a capacitor, an LED, a crystal: by its symbol, or its reference where it names none).

- `i2c_pull_up`: a net on a pin named SDA or SCL, or named so itself (`I2C_SDA`), with no resistor to a
  supply. (A microcontroller's `PC4/SDA` is a port pin that can be SDA: the net's name says if it is.)
- `usb_c_cc`: a connector with CC1 and CC2. A device port has 5.1k to ground on each, apart: warned of
  are a CC pin left open or with no resistor, the two tied together, and a resistor to ground that is
  not 5.1k. A pull-up (a source port) or an IC on the pin (a port controller) is recognised and left.
- `crystal_load`: a crystal with no capacitor to ground on one of its sides.
- `regulator_capacitor`: a part with a power output (a regulator) with no capacitor to ground on its
  input or on its output. A part of more than eight pins with a power output is a chip with a
  regulator of its own (a controller's core supply): its output's capacitor is looked for, and it is
  counted with the chips on its supply like any other. A net its output pin is on is its output.
- `decoupling`: a supply with fewer capacitors to ground than ICs taking power from it.
- `led_resistor`: an LED with no resistor in series. Where there is one, and a supply whose name gives
  its voltage on one side and ground on the other, the current is said as a range (an LED drops 1.8 to
  3.2 V by its colour, which the review does not know).
- `control_pin_open`: a pin named RESET, NRST, EN, SHDN and the like on no net.

These know no datasheet: a chip with its pull-ups or load capacitors inside is warned of all the same,
which is what the accept below is for; and a part that names its pins otherwise is not seen.

A warning that is meant is accepted in the intent file, and is then listed as accepted with its reason
and not repeated; an accept that no longer matches a finding is itself a warning:

```toml
[[accept]]
rule = "open_drain_pull_up"
at = "U1.1"             # the pin or net, as the review names it
reason = "pulled up inside the microcontroller"
```

The same block accepts four findings made later: a package match looked at by hand (`rule = "package"`,
`at` a reference or the part number: the assembly match, under "Files for the board maker"), a part taken
for one with a polarity that has none (`rule = "no_polarity"`, `at` a reference or the part number: a
piezo disc called BZ1, a bidirectional TVS called D1; it is then told by its pads like any other part
and listed in `assembly.rotation.no_polarity_said`), a part of two ends whose pad 1 is seen to be the
same end on the maker's footprint as on KiCad's (`rule = "polarity_by_numbers"`, `at` a reference or
the part number, the reason what was seen: the maker's footprint prints a + by pad 1; the part is then
turned by its pad numbers, the turn written into the file to upload, and listed in
`assembly.rotation.polarity_judged`; on the maker's own footprint there is nothing to turn and it counts
as judged; where it can change nothing it is listed in `rotation.by_numbers_unused` with why), and a pin the board review's decoupling check
should not count (`rule = "decoupling_distance"`, `at` the pin: under "The review"). An accept that
matches nothing where a warning of another rule stands is told that rule's name. The three read by the
fab files alone (`package`, `no_polarity`, `polarity_by_numbers`) change nothing on the board: after
adding one, `fab_files` is called again and the board is not placed again.

The report also lists `recognised` (what was looked for and found in order: "U1 pin 1, an
open-collector output on OUT, is pulled up to +5V through R3") and `not_checked` (parts with no symbol
named, or whose symbol was not found): a pass is a pass of what was checked, and the verdict line says
how many parts that was. Two more lists say what a checked part's pass does not cover:
`names_not_compared` (pins of a part of three pins or more given by number only: the symbol has such a
pin, and which pin it is was set against nothing) and `pins_on_no_net` (a symbol's pins the netlist
leaves out, taken as unused). A netlist written by hand or by an agent should name each part's symbol and each
IC pin's function: that is what makes a remembered pinout a checked one.

It does not know datasheets: whether a value is right (a crystal's 22 pF, a pull-up's 4.7k), or what a
pin tolerates, is not judged.

### What the library says

```
plumb lookup symbol MCU_Microchip_ATmega:ATmega328P-A     # its pins: number, name, type
plumb lookup symbol atmega328p tqfp                       # the symbols that hold every word
plumb lookup footprint Package_QFP:TQFP-32_7x7mm_P0.8mm   # its pads: number, type, place, size, drill
plumb lookup footprint tqfp 32 0.8                        # the footprints whose names hold every word
```

Pin numbers and pad numbers read from KiCad's libraries (the project's `sym-lib-table` and `fp-lib-table`
in `--project folder`, the user's own tables, then KiCad's installed folders; `KICAD_SYMBOLS` and
`KICAD_FOOTPRINTS` name other folders), so a netlist is written from the library and not from memory.
A symbol search reads names, descriptions and keywords; a footprint search reads names only. Every word
must be found, so search a part by its part number alone ("TS-1187", not "SW_SPST TS-1187"). When nothing
holds every word the answer says what holds less (`near`): each word that finds something alone, and for
a word that finds nothing the longest start and the longest end of it that do (74LVC1G74, which KiCad
lacks: 74LVC1G79 by its start, 74AUC1G74 by its end), so a part named otherwise is told from a part the
library does not have. A footprint's answer gives, as it is drawn (mm from its origin, y down, so its top
is the side of least y: what `[[facing]]` and `[[edge]]` mean by a part's own side): its courtyard's box,
where pad 1 is, which side it most likely opens on (a socket's mouth, a holder's slot, a module's antenna
end: the side its body lies toward from its pads; a part whose pads are in the middle of its body has
none; one whose body lies under a tenth of its own depth to one side has none either, and the figure is
given apart as `opening_too_slight`, with which way the body leans and no `side`: a screw terminal's
wire mouths are on a long side whatever its drawing's middle says; a footprint KiCad names Vertical
has none, and `upright` says so: its plug or shaft comes square to the board, from the side the part is on; a footprint
that draws no body, as one converted from another tool does not, is read by its silkscreen outline, and
`read_from` says so), and its keep-out areas with what each forbids. A footprint that draws itself more
than 0.3 mm past its own courtyard is said (`courtyard_short_of_drawing`): parts are placed clear of
courtyards only. A drawing with a number that is none (an arc whose middle is `NaN`, as one converter
writes) is left out of every box. Building a board says the same of any part drawn half a millimetre or
more past its courtyard, in `place`'s notes. A footprint's keep-out (a module's antenna
area) goes with the part, and routing honours it wherever the part is placed; one only drawn as lines or
words on a drawing layer keeps nothing out. `--json` gives either answer as JSON. Exit 0 found, 1 not
found.

### Placing

```
plumb place board.kicad_pcb [--intent board.intent.toml] [--check] [--budget n] [--time 300] [--width 16] [--anneal 200000] [--rounds 6] [--threads n] [router options]
```

Takes a board with its footprints loaded (KiCad's Update PCB from Schematic, or a generator's output), moves
the parts as the intent file allows until the board routes clean, makes the outline as small as asked
while it still does, then routes and judges the result as `route` does. At each size it first anneals: one
chain per core, from the start and from random scatters of it, each trying `--anneal` (200000) legal moves
scored without routing (pads with no lane out, then room round each part for its tracks, decaps at their
pins, wire length, crossings); each chain's best is routed and the best kept. Then rounds of candidates
judged by the router itself (one run each, as many at once as there are cores), its report of why
connections are missing steering the next move: a part it names moves the way it says, parts beside a
congested spot are pushed away from it. Shrinking, a size is given up at once when the best annealed
placement still leaves 3 or more connections missing, and its routed rounds stop after 2 without a better
candidate (a size that came complete always did within 3). `--time` (300 s; 0: none) bounds the search: when
it runs out, the smallest complete size so far is the result, or the best found if none was, and the report
says so (`search.stopped`). While shrinking, a size is only proven complete; the size kept then gets the
review's polishing rounds. Where that size, routed in full, does not pass KiCad's DRC (a pour's thermal
left starved between pads, which only the filled board shows), the complete size before it is the
result, and the report says which size was left and why (`stepped_back`): one step back, once (where
that size fails the same way, the summary says the size is not the cause). The final route takes one try, as the search judged the placement (`--tries n` for
more). Writes `board.place.json`: the verdict, the size, each size tried, where every part
went, how near the held parts came, and the routing report. The work folder (`.plumb/<board>/`) keeps
the unplaced board; each size that comes out complete, placed and ready to route, as it is found
(`best-so-far.kicad_pcb` with its project file: a run stopped partway loses nothing); and, when a circuit
is placed again, the board that was there (`previous.kicad_pcb`). `--check` on a circuit builds its own
copy there and never touches a board of that name. No room at the size asked is `illegal` from both.
After the final route each reference is put where it can be read: beside its own part, off every pad
opening and other silkscreen (half a millimetre from any other text, so that two do not read as one
word), on the board; smaller (0.8 mm) where only that fits, hidden where nothing
does (`route.silk` in the report counts them; `--keep-silk` leaves them as drawn; `plumb route --silk`
does the same for a board placed by hand). Nothing is made smaller than the board's own minimum
silkscreen text, which a maker's preset sets.

**Silkscreen: connector pins labelled.** In the same step each connector's pins are labelled with their
nets' names (GND, +5V, SDA), beside the part and level with each pin, on the side its pins run along: a
screw terminal with nothing written on it is wired backwards by whoever did not design it. A connector is a
part whose reference starts J or P, or whose footprint is from a Connector or TerminalBlock library; a pin
on a net nobody named gets no label, and a name is cut to ten letters. They are written on the part's own
side of the board, but on the front for a part on the back whose pins come through (a header under a
board that plugs into a breadboard: the front is what is read). The placement keeps the room the
words need beside each connector of two pins or more (other parts stand clear of it, and it is kept on
the board; a connector on an edge keeps it on the sides that are on the board), so the labels are there
where the parts are close. A part held `[[near]]` one of the connector's pins keeps clear of that
room like any other where its `within` leaves it a spot clear of it; where it leaves none the part
stands in the room (the rule was asked for), and where the board as it is has no room for both a note
says which held parts may stand there. A header of two rows has each row's names on its own side; on an edge, or
wherever one side has no room, both rows' names go on the one side, the nearer row's nearest and the
other's beyond it (the room kept is both), and two pins across the rows that carry one name (a
breadboard plug's pairs) have it written once. Three things come before that room: two parts each given its place (`[[at]]`,
`[[fixed]]`, a `[[grid]]`) stand there whatever room their labels have; a board size asked for that has
room for the parts and not for the labels' room is placed without it, and a note says so; and `[board]
labels = false` leaves labels out and keeps no room. All of a connector's pins or none: one with no room
for every label (a USB-C socket's pads at half a millimetre) gets none, and `route.silk` lists it
(`labelled`, `not_labelled` with the sides tried, the room a label takes, and for each way the names
were laid the pin that had none; `hidden_parts` names the parts whose reference found no room, and the
verdict line names them too: a `[[label]]` with the reference as its text keeps room for one;
`hidden_alike` names those of them that share a package and differ in value, which only a printed
reference tells apart, and such parts are given their references before other two-pad parts). A
reference is measured from its own part's whole drawing, outline included, and is not printed where it
would lie less than half as far from another part as from its own.

**Silkscreen: a word beside a part.** A button, a switch or an LED means nothing to whoever holds the
board until it says RESET, ON or DRY. `[[label]] part = "SW1", text = "RESET"` in the intent file writes
the word beside the part, where a reference would go (above, below or beside its courtyard, off pads and
other silkscreen), at a reference's size, smaller where only that fits; on the front for a through-hole
part on the back. Where the word is longer than the part it is also tried with its end level with the
part's, so a part near the board's edge is not left without. The placement keeps a strip for it along
one side of the part, and a part held `near` one of its pins stands clear of that strip like any other.
A word that is the part's own reference (`text = "U2"`) asks for the reference to be printed: it is put
down before the other references, once.
A word that found no room is said in the report's notes and listed in `silk.words_not_written`: a word that was asked for is
not dropped in silence.

**Where each part went.** The report's `at` gives every part as `[[at]]` takes a place (the middle of its
courtyard in mm from the board's top-left corner, and its rotation), so a part can be held where a run put
it. `parts` holds the footprints' origins in KiCad's own sheet coordinates, and `board_origin` is the
board's top-left corner there.
The search's budget is `--time` seconds by default, so how far it gets depends on the machine and what
else it is doing. `--budget n` counts routed candidates instead (checked between rounds): the same board,
intent file, `--seed`, `--width` and budget give the same placement on any machine and any number of
`--threads` (`search.candidates` in the report says how many a run used, to set a budget by). The search
is `--width` candidates wide (16) whatever the cores.
`--check` only says whether the parts can be placed at the intent's size, and if not which part has no room
and why, in seconds, without routing. Both refuse at once (verdict `illegal`, `blockers` in the report)
what no placement can fix: pads of one part so close that no track of their nets' classes can leave them
(a 0.4 mm-pitch QFN at 0.2 / 0.2 mm: the sizes that would fit are named; not a part's thermal pad on a
board of two layers or more, which is left through a via), a footprint that fails the rules by
itself wherever it stands (its own pads closer than their nets' clearance; a pad closer to one of its own
holes than the board's hole clearance, which is the maker's where one is named: KiCad's own footprint
`Connector_USB:USB_C_Receptacle_HCTL_HC-TYPE-C-16P-01A` has four pads 0.185 mm from its locating holes
and JLCPCB asks 0.2; a plated pad whose own hole runs out of its copper, a slot drawn across its pad,
which KiCad reports only as a pad starved of spokes at every size; the message
says to change the footprint, not the placement), and parts that keep their places
together (fixed, a group) with courtyards overlapping, which KiCad's DRC fails. Where a `[[near]]` has no
room, the message says how near the part can stand and what `within` has room; a `within` below what
the two parts can ever stand at, courtyard against courtyard with nothing else on the board, is
refused at once with that distance. A part held near a pin is looked for on rings of spots round
the pin and, where those find nothing, flush against the part it is held to. Where parts in the way
are held near a pin themselves, the message says a larger `within` does not move those and a place
of their own (`[[at]]`) does. `notes` in the report lists
what setup changed from the intent (a part held further in than its overhang asks, to keep its pads the edge
clearance in; `[[netclass]]` and `[[pour]]` given for a board that was not built from a circuit, where they
do nothing). The search counts a size complete by the router's own checks (a thermal spoke the fill model
cannot confirm keeps it from complete, and the progress lines say so); the verdict is KiCad's DRC, and the
summary says where the two disagree. Router options (`--priority`, `--tries`, ...) go to the router, in the
search and at the end.

The intent file (`board.intent.toml`; TOML; unknown keys and names not on the board stop the job) says
what KiCad's own files cannot: what may move where, and what the review holds the board to.

```toml
[board]
width = 50          # mm, from the input outline's top-left; left out: the input's size
height = 36
shrink = true       # then smaller, `step` mm at a time (off the width, then the height, turn about), while it routes clean
step = 1.0
min_width = 30
min_height = 30
whole_pours = true  # done only with every pour one piece joined by vias and pads
tabs_fixed = false  # a breakaway tab beyond the bottom or right edge may slide along it
labels = true       # each connector's pins labelled on the silkscreen with their nets' names (the default):
                    # see "Silkscreen" below; false leaves them out

[[at]]              # exactly here, and held: the middle of the part's courtyard, mm from the board's
part = "D1"         # top-left corner (x right, y down). How a part of a board built from a circuit
x = 12.0            # is given its place (its parts arrive beside the board, so [[fixed]] has
y = 8.0             # nothing to hold them to): an LED under its window, a connector at the
rotation = 90       # case's opening. rotation: degrees as KiCad turns (default: as the part is). A
                    # part on the back ([[back]]) is turned over top to bottom first (seen from the
                    # front, its left stays on the left and its top goes to the bottom) and then
                    # turned: the angle is the one KiCad shows for it, counter-clockwise seen from
                    # the front. check_placement's `turned_parts` says where pad 1 of each part
                    # given a rotation lands, before anything is placed

[[fixed]]           # exactly where they are on the input
parts = ["J10", "J11"]

[[facing]]          # this side of each part (its own, as drawn in its footprint) faces out on whichever edge suits:
parts = ["BT1"]     # a battery clip's opening, a cable connector's mouth; the part is turned to face out there
side = "top"        # which side that is: `plumb lookup footprint` says where a footprint most likely opens
                    # (the side as the library draws the part, on the back too: a `[[back]]` part's
                    # side is the one that drawing has there, whichever way the flip leaves it lying)
edge = "bottom"     # on this edge of the board and no other (left out: whichever suits)
overhang = 0.0      # mm its courtyard may hang past the edge. Left out: as on the input if it stands at an
                    # edge facing out; a part that arrives off the board (built from a circuit) stands
                    # with its BODY flush with the edge, so a socket's mouth is where a plug reaches it
                    # (its courtyard past the edge by as much as that takes: a radio module's
                    # courtyard takes in its antenna's clear area, which then lies off the board;
                    # only where the courtyard runs further past the body than the body is deep
                    # is it held to 2 mm, and a note gives the overhang that brings the body flush)

[[corner]]          # each as far from its two nearest edges as on the input (flush in TL, TR, BL, BR if off it)
parts = ["H1", "H2", "H3", "H4"]
corners = ["top-left", "bottom-left", "bottom-right", "top-right"]
                    # optional: which corner each part takes, one for each part in the same order
                    # (two holes at the bottom and none at the top: two parts, two corners)

[[group]]           # move together, keeping their layout (a switching loop, a module block)
name = "buck"
parts = ["U3", "C13", "L1"]

[[edge]]            # on an edge, sliding along it
side = "bottom"
parts = ["J1", "J2"]
overhang = 0.5      # mm its courtyard hangs past the edge (else as on the input; flush if off the board);
                    # never so far its pads come within the board's edge clearance of the edge
                    # A part of a board built from a circuit lies with its length along the edge (a row
                    # of pins runs along it), unless a [[rotations]] gives it one angle; a part that
                    # opens to one side (its pads at its back) is left as drawn: [[facing]] is for it

[[back]]            # on the back (built from a circuit: put there; on a board: must be there already)
parts = ["U1", "C3"]

[[grid]]            # parts on a regular layout, put there and held: LEDs in rows, test pads in a line
parts = "D{}"       # {}: the part's number in the grid's order, counted from `start` (default 1); or a
                    # list, row by row: ["D3", "D1", "D7"]
rows = 3            # rows and cols; where the parts are listed one of them is enough (the last row may
cols = 3            # be short). Or layout = "file.json": the places of a KLE layout, as [[keyboard]]
pitch = [10.0, 8.0] # mm from one part's middle to the next, across and down (one number: both ways)
first = [6.0, 6.0]  # the first part's middle, mm from the board's top-left corner; left out: the grid
                    # is centred on the board, at the size the intent file gives
rotation = 0        # every part turned this much, degrees
[[grid.each]]       # a part that goes with each: where it stands from that part's middle
parts = "R{}"
at = [0.0, 3.0]

[[keyboard]]        # a grid in a keyboard's words: switches and the parts of each key where a key layout puts them
layout = "pad.json" # a KLE layout (keyboard-layout-editor.com's JSON) beside this file; or, in its place,
                    # the two lines `rows = 2` and `cols = 3`: a plain grid of keys
pitch = 19.05       # mm a key unit (the default)
origin = [2.0, 2.0] # the layout's top-left corner, mm from the board's
switches = "SW{}"   # {}: the key's number in the layout's order, counted from `start` (default 1)
[[keyboard.each]]   # a part every key has: where it stands from the key's centre, in the key's own frame
parts = "D{}"
at = [0.0, 9.5]
rotation = 0

[[near]]            # the part's pad within `within` mm of that pad (centres): its pad on that pad's
part = "C6"         # net where it has one (a capacitor's supply pad at a supply pin, as the board
to = "U2.5"         # review measures decoupling), else whichever of its pads is nearest; where the
within = 3.0        # number names several pads (a SOT-223's pin 2: the middle pin and the tab), the
                    # nearest of them. 3 is what the review asks of a decoupling capacitor; a small
                    # capacitor against a chip's courtyard comes to about 2, and a `within` below
                    # what the two parts can ever stand at is refused at once, with that distance

[[no_pour]]         # no pour under these parts: a sensor whose datasheet asks for no copper under it
parts = ["U4"]      # but its pads, a part that must not take the heat a ground pour carries. A keep-out
margin = 0.5        # for pours over each part's courtyard and `margin` mm past it (default 0), on every
                    # copper layer (or layers = ["B.Cu"]); it goes where the part goes; tracks may cross.
                    # For a board built from a circuit (on a board that is there, draw it in KiCad)

[[label]]           # a word on the silkscreen beside a part: RESET by a button, ON by a switch, DRY by
part = "SW1"        # an LED (a connector's pins are labelled with their nets' names without asking).
text = "RESET"      # At most 16 letters; room for it is kept beside the part; the report's
                    # silk.words lists what was written, silk.words_not_written what found no room

[[apart]]           # these parts at least this far from those, courtyard to courtyard (a sensor away
parts = ["U3"]      # from what warms it); with no `from`, the parts from each other (LEDs not in
from = ["U2", "U1"] # a cluster). The report's `apart` says how far each pair stands
at_least = 10.0

[[rotations]]       # the rotations a free part may take (default 0, 90, 180, 270); an [[edge]] part takes one
parts = ["C1"]      # (it keeps that rotation); naming a fixed, corner, group or facing part is an error
allow = [270]

[[accept]]          # a finding that is meant: listed with its reason, no longer counted or repeated
rule = "decoupling_distance"  # the rule as its report names it: a circuit review rule (open_drain_pull_up,
at = "U1.7"         # input_floating ...) at its pin or net; "decoupling_distance" at a pin of the board
reason = "VBUS sense, not a supply"  # review; "package" at a part or part number of the assembly match

[[current]]         # what these nets carry: drawn as wide as the current needs (IPC-2221) where that is more
                    # than the class width, necked only into pins too narrow for it; its vias drilled as
                    # large as the current needs (up to 1 mm); the review checks both
nets = ["+9V", "MOTOR_*"]
amps = 1.5

[review]
decap_within = 3.0  # mm, a small decoupling cap to the IC pin it serves (pad centres)
copper_oz = 1.0
temp_rise = 10.0    # deg C, IPC-2221
rails = ["VMOT"]    # supply rails whose names do not say so
```

Legal means every courtyard on the board (an edge part may hang past its own edge; only its part on the
board is held inside the others), every pad the board's edge clearance from the edge, no two courtyards
overlapping, compared as the shapes they are (a module's T-shaped courtyard leaves room beside its narrow
part), unless they did on the input and keep their places together (a fixed block, a group), and every
`near` held. A board whose outline is not a plain rectangle (a tab, a notch) keeps its shape, with parts
held inside it; resized, its body's right and bottom edges move (the rightmost and lowest straight edges
running half the board's height and width) and what lies beyond them moves whole with them: a breakaway
tab, and the parts on it. A tab may also slide along its edge (unless `tabs_fixed`), as far as its body
edge reaches; where it meets the body moves with it. A part with no copper and no courtyard (mouse bites) takes its holes' size. When the parts arrive off the board (built from a circuit),
the first placement starts each where it connects: fixed and edge parts first, then groups and the largest
parts, each small decoupling cap at an IC power pin on its rail (as the review pairs them: not a pin its
symbol calls an input or an output, such as a USB controller's VBUS sense pin), the rest at the
middle of what they connect to. A part held `near` a pin goes to that pin, across the lanes the placement keeps clear at the pin's
neighbours, and the part it is held near is only put down where there is room left at that pin. Held
parts go down after what they are held to and straight after it (a flash chip held to a controller, then
the flash's own capacitor, then the controller's), before any part that is free to stand elsewhere, and no
part is put where it takes the room a part still to come needs at a pad already down (the first of two
capacitors held to one pin leaves the second its place). A part
that finds no room is put down first and the rest fitted round it; if there is still none, the parts are
laid out on a larger board and squeezed down to the size asked in steps, drawn together between them
(what the shrink does, without routing). Only then, when there is no room, the first part that finds none
is named, with its size against the board's, and the parts already standing where it was wanted. Where
what kept it out is a `near` rule and there is a free spot further off, the answer says how far a
`within` would have to reach, and goes on with the part put there, so that every such part is named in
the one answer and not one a call (up to six). A part's pads, courtyard and
the drawings, mask openings and keep-outs it owns move with it, turned as KiCad turns them (checked against
KiCad's own export of the written board: every pad within 0.001 mm). Zones and keep-outs drawn to the
outline's right or bottom edge follow it as the outline shrinks (one beside an edge and narrower than half
the board, an antenna keep-out, moves whole; a pour stretches); the top-left corner stays. A keep-out drawn
on the board goes with the part whose courtyard covers the largest share of it, a quarter or more (a module's
antenna keep-out drawn beside it), and the report lists those (`keepouts_with_parts`). A keep-out that is
part of a footprint (a module's antenna area in its library footprint) needs none of that: it is the part's,
goes where the part goes, and is honoured there (`keepouts_in_footprints` names the parts that have one;
`lookup` says what a footprint's keep-out forbids and on which side of the part it lies). Locked
footprints are fixed. Tracks and vias are taken off (they were drawn for the old places).

`[[keyboard]]` reads a key layout and works out every switch's place: its stem's hole on the key's
centre (the one unplated round hole of 3 mm or more that is larger than every other hole of the part:
4 mm on an MX switch; a footprint of one's own or a maker's that draws a hot-swap socket beside the
switch has it too, KiCad's library ships none), or for a footprint with no
such hole the middle of its courtyard (not its origin: a stock Cherry MX footprint's is a pin), turned as the key is
turned (KLE's `r`, `rx`, `ry`; key sizes `w`, `h` and gaps `x`, `y` are followed; a key's legends are not
read). Each `[[keyboard.each]]` part stands at its offset from its key, turned with it. All of them are then
fixed, and the rest of the board is placed round them; a layout with a key whose switch or part is not on
the board stops the job. With `[[back]]` for the controller this is a keyboard with its electronics under
the switches, from a netlist, a layout and a few lines.

`[[edge]]` holds a part to one named edge; `[[facing]]` only says which of its sides must face out, and the
search may put it on any edge, or move it from one to another. Neither stands where a tab joins the body.

Both sides: courtyards are compared only on the same side, as KiCad's DRC compares them, so a part on the
back may stand under one on the front (a keyboard's controller under its switches); but never over the other
part's holes, where its pins and pegs come through (stricter than KiCad, whose through-hole-in-courtyard
checks are off by default). `[[back]]` names the parts on the back: `build` puts them there (as one lies at rotation 0, it is
its library drawing turned over top to bottom, seen from the front: `[[at]]` above), and `place` refuses an intent whose `[[back]]` part is on the front of the board, since placing never
turns a part over.

Not yet: resizing a round or irregular outline (no straight body edges), the search turning a part over, custom rules
that test areas or courtyards (placing would break their answers, so it refuses), board text and drawings
not owned by a part (a label beside a connector stays where it was unless it is beyond the body's edges),
and intent the file cannot say (keep this region clear).

### Board makers

`--fab maker`, or `[fab] maker = "..."` in the intent file, makes a board maker's published limits a floor on
the board's rules: the project file's board-setup minimums and net classes are raised to them (never
lowered; every change listed in the report's `fab`), so the router and KiCad's DRC both work to them. Then
what routing does not draw is fixed where that is safe (`fab.fixed`): a through-hole pad whose ring is under
the maker's is widened just enough, each way (a slot's ends count), and kept only if it stays clear of every
other net's copper by KiCad's clearance, of every other hole by the hole clearance, and of every other net's
mask opening; silkscreen text under the maker's height grows in proportion, thin text is thickened. Only the
board's copy of a footprint changes. What cannot be fixed safely (a hole's size or place, which decides
whether a part fits; a pad with no room) goes to the review as `fab`: with a maker named, the board is
done only within its limits, so a `fab` finding makes the job not complete (exit 1) even when KiCad's DRC
is clean. A maker that publishes nothing for the board's layer count stops the job. The
project file as it was is kept in the work folder.

The board's own minimums go in the intent file the same way, with or without a maker:

```toml
[limits]                          # mm; any of these, by KiCad's names for them
min_track_width = 0.15
min_clearance = 0.15
min_via_diameter = 0.5
min_through_hole_diameter = 0.3
min_via_annular_width = 0.1       # the least ring: what --via-shrink may shrink a via to
min_hole_clearance = 0.25
min_hole_to_hole = 0.25
min_copper_edge_clearance = 0.3
min_text_height = 0.8
min_text_thickness = 0.1
```

They are a floor as a maker's limits are (board setup and net classes raised, never lowered, each change in
the report's `fab`); with a maker named too, the larger of the two holds. This is how a board built from a
circuit gets minimums at all (it is built with none), how a maker Plumb has no preset for is named, and how
a design is held to more than its maker asks. `tools/pcb_to_circuit.py` writes a board's own copper and
hole minimums there.

| maker | service | 2 layers: track / space, via drill / pad, copper to edge (mm) |
|---|---|---|
| `jlcpcb` | standard rigid FR-4 | 0.10 / 0.10, 0.15 / 0.25, 0.2 (4 layers 0.09 / 0.09) |
| `pcbway` | standard PCB | 0.10 / 0.10, 0.2 / 0.5, 0.25 |
| `oshpark` | standard prototype | 0.152 / 0.152, 0.254 / 0.508, 0.381 (4 layers 0.127 / 0.127) |
| `aisler-hasl` | 2 layers, HASL | 0.2 / 0.15, 0.3 / 0.7, 0.3 |
| `aisler-enig` | 2 and 4 layers, ENIG | 0.125 / 0.125, 0.25 / 0.45, 0.3 |
| `eurocircuits` | PCB proto | 0.15 / 0.15, 0.25 / 0.6, 0.25 (4 layers: 0.4 to the edge) |
| `seeed` | Fusion standard PCB | 0.10 / 0.10 (4 mil), 0.2 / 0.4, 0.3 (4 layers: tracks 0.15) |

No maker is assumed: with none named a board is held to KiCad's own rules and whatever `[limits]` gives.
Every number is from the maker's own pages as read on 2026-11-29 (Seeed's on 2026-12-09; `tools/fab_presets.json` gives each
source and what was left out: surcharged minimums, values a maker does not publish). Makers change their
limits; check the source before ordering anything near them. `python3 tools/test_kicad_fab.py` checks the
script.

### The review

KiCad's DRC says a board is legal; the review says what a person checking it would notice that the DRC does
not. Every `route` and `place` report carries it (`review`), and the summary line ends with its count
(and names any check that had nothing to measure: "all checks pass" is said only where every check ran):

- `vias_in_pads`, fail: a via in a surface pad (solder runs down it); thermal pads excepted (a pad much larger than the pins that ring it).
- `decoupling`, warn: a supply pin of an IC or a regulator with no small cap (1210 or smaller, from a rail
  to ground) within `decap_within`; every pin is listed with its nearest cap and the distance (pad centre to
  pad centre). A regulator's input and output capacitors are held to it as an IC's are; a pin that is two
  pads (a regulator's middle lead and its tab) is judged once, by the nearer. A pin the board says is a
  signal is not counted (its symbol's pin type an input, an output, bidirectional, tri-state or an open
  collector: an enable pin tied to its rail, a controller's VBUS sense pin; a board built from a circuit
  carries each pin's type from its symbol, and a pin of no known type counts), and neither is a pin typed
  passive on a part whose symbol types its supply pins as power inputs (a timer's control voltage pin).
  A pin counted only for what is on its net says so (`counted_because`). Any other pin on a rail
  that is no supply to decouple is accepted in the intent file (an accept that waves off nothing is
  said: one whose pin has its cap near enough in this placement may stay, one that names no pin the
  check counts can go), and is then listed
  with its reason and not counted: `[[accept]] rule = "decoupling_distance", at = "U1.7", reason = "..."`.
  Such an accept shows when the placed board is routed again (`route_board`: seconds, its copper kept, no
  new placement).
  A rail is a net named like one (+3V3, VCC, VBUS, 5V, ...) or listed in `rails`, or one that is a pin's
  own supply whatever its name: pins of one IC and small caps to ground, nothing else (an internal
  regulator's output), or one an IC's pin typed as a power input is on (a sensor's VCC on a net fed
  through a diode or a switch, which `review_circuit` counts the same way). Placement starts each such cap at its pin and the search pulls it back toward
  it, but does NOT hold it there: a cap that must end within reach gets a `[[near]]` (part, `to` the
  pin, `within`), and where the check warns the surest fix is one for every cap in its `items`, not
  only the pins named, since the search moves the others next time.
- `current`, fail: a track narrower than IPC-2221 asks for the current `[[current]]` gives its net. A pad's
  way in, up to 1.5 mm along the track from the pad, is aside (a QFN pin is 0.25 mm whatever the current).
  The router holds such a net to the outer-layer width along its run and necks it only at copper narrower
  than that width; an inner layer asks more, and the review says so.
  Its vias are judged too (warn): a via's barrel carries what a track as wide as its circumference
  does at the plating's 25 um, vias within 1.5 mm of each other sharing the current; where that is less
  than the current needs, more vias side by side or a larger drill.
  The router drills such a net's own vias as large as its current needs, in steps of 0.05 mm, the ring
  round the hole as wide as the class's (2 A at 10 deg C and 1 oz: 0.35 mm where the class has 0.3). It
  stops at a 1 mm drill, which carries about 4 A so judged; it does NOT put vias side by side, so a net
  with more than that still gets this warning. A via whose size a custom rule sets stays as the rule
  has it.
- `planes`, fail or warn: a pour in pieces, fill islands no via reaches (each with its net, layer, place,
  size and why no via went in); and how much signal track runs
  through each pour's layer. Where KiCad's own fill leaves a pour a piece that joins the rest only
  through a track or a surface pad (`pours_split`), this check warns of it too, in the same words.
- `exposed_pads`, warn: an exposed pad with no via in it. An exposed pad is a surface pad more than
  twice the size of any other of its part's, with the part's other pads on all four sides of it or in
  two rows either side of it (a QFN's, an SOIC's or TSSOP's, a module's ground pad), on a net poured on
  another layer; a tab at a part's edge is not one. A board with none: the check is not run, and says so.
- `pairs`: a differential pair beyond its skew rule (fail) or side by side for under half its length (warn).
  A pair is two nets named as KiCad names one (X+ and X-, or X_P and X_N). With none the check is not
  run, and names any two nets that read as a pair and are not named as one (USB_DP and USB_DM): those
  were routed and judged each alone. `place --check` and `place` say the same before any routing, in
  the verdict line and in `notes`: name them as a pair in the circuit to have them routed as one. A pair taken by its names alone, with no skew rule of the board's,
  is said so: two nets named OSC_P and OSC_N are routed side by side whether or not they are one.
- A check with nothing to measure has status `skip`, and the verdict line names it with why (no
  `[[current]]` given, no pour, no pair, no exposed pad): "all checks pass" is said only where every
  check ran. A net a `[[current]]` names that has no track of its own (its pads touch, or a pour joins
  them) is listed as not measured. These checks take no `[[accept]]` but `decoupling_distance` at a
  pin; an `[[accept]]` naming one is said to change nothing, by `review_circuit` and the placement.
- `sharp_corners`, warn: a routed corner under 90 degrees.
- `fab`, fail: a footprint hole or pad ring, or silkscreen text, outside the chosen maker's limits (the
  job is then not complete).
- `kicad_warnings`, warn: KiCad's own warning-level findings (silkscreen off the board or over pads, ...),
  less its footprint-library checks, which are about the machine, not the board. Silkscreen cut by the
  board's edge on a part the intent puts on an edge (`[[edge]]`, `[[facing]]`) is expected, and is said
  without being counted a warning: a mark of the part's that lies beyond its courtyard is over the edge
  there, and the maker trims it.

### Files for the board maker

```
plumb fab board.kicad_pcb [--fab maker] [--out dir] [--parts parts.json]
```

For a board KiCad's DRC passes with nothing unconnected, writes `<board>-fab/`: the Gerbers of every
copper, mask, paste and silkscreen layer and the outline, the drill files (plated and not, apart), those
zipped as `<board>-gerbers.zip`, a placement file `<board>-cpl.csv` and a parts list `<board>-bom.csv`.
For any other board it writes nothing and says what KiCad found (`NOT READY`, exit 1).
Report: `board.fab.json`.

**Whose columns.** No maker is assumed. `--fab` (or the intent file's maker) says whose columns the
placement file and the parts list carry, and which part number the list goes by:

| `--fab` | placement file | parts list | parts go by |
|---|---|---|---|
| `jlcpcb` | Designator, Val, Package, Mid X, Mid Y, Rotation, Layer | Comment, Designator, Footprint, LCSC Part # | LCSC number |
| `pcbway` | Designator, Footprint, Mid X, Mid Y, TB, Rotation, Comment (its sample centroid file's names; mm) | its sample BOM's header: Item #, *Designator, *Qty, Manufacturer, *Mfg Part #, Description / Value, *Package/Footprint, Type, Your Instructions / Notes | MPN (a resistor or capacitor by value and package where it has none) |
| `seeed` | KiCad's position columns | Designator, MPN/Seeed SKU, Quantity first (Seeed reads those three by their place), then Value, Footprint, Manufacturer | MPN |
| any other, or none | KiCad's position columns: Ref, Val, Package, PosX, PosY, Rot, Side | Value, References, Footprint, Quantity, Manufacturer, MPN (and LCSC where a part has one) | MPN, or a supplier's number |

Each maker's columns are from its own pages (`src/fabfiles.rs` says which, and when read). AISLER and
Eurocircuits publish no columns of their own (AISLER takes the project through its KiCad plugin and
matches parts by a property named `MPN`; Eurocircuits asks for clear headings and reads the placement
from the board file), and OSH Park makes bare boards: they get the neutral pair. The report's `columns`
says which was written, `how_to_order` what is uploaded to that maker and how, and `maker_note` what is
known of how it reads a placement (`--fab none` for the neutral pair on a board whose intent names a
maker). A maker that takes no placement file (AISLER, which is ordered from inside KiCad with its own
plugin; OSH Park, which fits no parts) gets `placement_to_upload` null, as does a board with no parts. Places are in mm
from KiCad's page origin with y up, as the Gerbers are; rotations are KiCad's.

A part's numbers come from its footprint's fields, read without regard to case: `MPN` (also `AISLER_MPN`,
`PCBWay_MPN`, `Part Number`, `Manufacturer Part Number` and a few more), `Manufacturer`, and `LCSC`. A board
built from a netlist carries each part's fields: `(fields (field (name "MPN") "AMS1117-3.3") (field (name
"Manufacturer") "AMS") (field (name "LCSC") "C6186"))` in the `comp`, whichever are known. A part with no
number stays in both files, its number empty, and `without_part_number` names the parts with none of the
kind this maker goes by (`part_number_is`): whether such a part is fitted is then chosen where the board
is ordered (a header soldered by hand).

**The assembly match.** A board can pass every check and come back with an SOT-23-5 regulator ordered
for an SOT-23 footprint. Plumb does not look parts up; whoever chose them did. What that search said of
each part number goes in a parts file (`board.parts.json` beside the board, or `--parts`), one entry per
part, keyed by the manufacturer's part number, by an LCSC number as a JLCPCB parts search gives it, or by
both (a part of the board is found by whichever of its own numbers the entry has; each finding carries
that number, as `mpn` or `lcsc`):

```json
[{"mpn": "AMS1117-3.3", "package": "SOT-223", "stock": 5200},
 {"lcsc": "C6186", "package": "SOT-223", "stock": 1064894, "library_type": "basic"}]
```

and the report's `assembly` sets each against the board: `do_not_fit` (the part's package is not the
footprint's: a size code such as 0603, or a family and its pin count, SOT-23-5 against SOT-23; names
that are one outline are taken as one: SOP and SOIC, LQFP and TQFP, SOT-25 and SOT-23-5, SC-70-5 and
SOT-353), `cannot_tell` (a package name that says nothing, such as `SMD` or `SMA(DO-214AC)`: for a person
to look at), `not_enough_stock`, `extended` (for JLCPCB: parts outside its basic and preferred tiers, which cost a
loading fee each; left out for any other maker, where `stock_is` says the stock figures are the search's
catalogue's and not that maker's), and `no_facts` (part numbers not in the file). None of these stops the files being written; the
verdict line says what was found. `notes` holds what fits with a word to say: a part whose package names
an exposed pad on a footprint drawn without one.

**The maker's own footprint settles more.** Where a part's entry gives the maker's own footprint for
that part number (`"footprint_file": "path/to/it.kicad_mod"`, as a parts tool that installs the maker's
footprint writes it; `files.footprint` is read too), Plumb lays it on the board's footprint. A package
whose name says nothing then fits where the two are one land pattern, pad for pad (every pad number of
each on a pad of the other, within 0.3 mm, 0.15 mm for a part with holes: a hole is drawn a few tenths
over its pin): `fit_by_pads` lists those,
each with how near its pads lay (`pads_within`), `fit_by_name_pads_differ` lists a footprint that fits by
its name while the maker's own footprint for the part lies more than 0.3 mm (a pin and its hole) or 0.5 mm
(a pad) off it, and `fit_by_name` counts the rest of `fit` (which counts
lines of the parts list: one part number on two footprints is two). A name that says the two differ still
stands (a 0603 lies close enough to an 0805 to pass such a test). A part still in `cannot_tell` with its
maker's footprint given says why the pads did not settle it (`pads`: which pad lies furthest from its
fellow and by how much). A pad's fellow may be a pad the other footprint draws with no number, or a hole
with no pad: a switch's lugs, numbered by its maker and not by KiCad, are one pattern. Whether a part's pads are the board's is judged apart from which way round it
goes: a polarised capacitor whose way round is not judged still fits by its pads. And a footprint named
for the maker's part number fits by that name (`"mpn"` in the parts file: the number, or its start up to
one of its dashes where that is five letters and digits or more and at least half of it, found in the
footprint's name with punctuation left out: TS-1187A of TS-1187A-B-A-B in `SW_Push_1P1T_XKB_TS-1187A`).

**Placement rotation, as a warning, for JLCPCB.** What follows is judged with `--fab jlcpcb` alone: it
comes from laying JLCPCB's own footprint for a part on the board's, and says how JLCPCB reads a placement
file. No other maker's footprints or rotation rule are known here (PCBWay and Seeed publish none and
review the files themselves; AISLER goes by pad 1), so for any other maker `assembly.rotation` holds only
a note that says so, no second placement file is written, and the file keeps KiCad's rotations for that
maker's own review or preview to settle. An assembler's zero for a part is not KiCad's: an SOIC lies a
quarter turn round. From the same two footprints Plumb finds the turn that lays the maker's on the
board's: by the shape of the pads where only one turn fits, by pin 1 on pin 1 where the shape fits more
than one way (a pad number is one pad however many pieces it is drawn in, so a module whose ground pad
is nine squares in one footprint and one in the other is judged). `assembly.rotation.turned` lists each
part that is not as KiCad has it: "U1 (C7950): the maker's footprint lies 270 degrees round from
KiCad's, by pin 1; the placement file's rotation likely needs 270 added". It comes from the two
footprints themselves, not from a table of package names. `rotation.as_kicad_parts` lists the parts
judged to lie as KiCad's, each with what it was judged by ("the two footprints are one, pad for pad"
where the board's footprint is the maker's own or drawn the same); `without_maker_footprint_parts` those nothing
was looked at for; the counts are lines of the parts list (`lines` of them), not parts. Where the one
turn that fits leaves pin 1 off pin 1, the maker numbers its pads otherwise: the turn stands (the land
pattern lies one way whatever its pads are called) and is in `turned`, and `rotation.numbered_otherwise`
says which pads ("KiCad's 1 is the maker's 3"): the netlist's pin numbers are KiCad's and the part is
soldered by the maker's, so the datasheet's pinout is set against both.

A part of two pads with a polarity is the exception: a diode, an LED, a polarised capacitor, a battery
or its holder, a buzzer (known by pads named for a polarity, by a footprint named `LED_`, `D_`, `CP_`,
`Battery` or `Buzzer`, or by a reference D, LED, BT, BZ or LS). KiCad numbers a diode's cathode 1 and a
battery's positive 1; a maker may number the other end 1 with the part lying the same way, and by pad
numbers it would be called half a turn round when it is right (or right when it is reversed: one
maker's coin cell holder marks pad 1 negative). So its way round is judged by what the pads are called,
K and A or + and - (one end named + or - names the other): KiCad's from the board (the netlist's `pinfunction`, else KiCad's own habit for a
footprint named `LED_`, `D_` or `CP_`), the maker's from its symbol for the part (`"symbol_file":
"path/to/library.kicad_sym"`; the symbol is found by its LCSC property or the footprint it names).
Without names on both sides it is not judged, and `rotation.polarity_not_judged` says so, with what is
missing and what the numbers would have said: do not turn such a part on that alone. Every such part
whose way round is not judged is in that list, whether or not the parts file gives a maker's footprint
for it, and each entry says where the part's ends are on the board (`on_board`: "C2's pad 1 (+) is its
end toward the board's top, pad 2 (-) toward the bottom", seen from the front), which is what a person
compares with the maker's preview and the mark on the part. `rotation.polarity_judged` lists the parts
whose way round was judged by their pads' names, each with the same `on_board`, or by their pad
numbers where the intent says those name the same ends on both footprints (`[[accept]] rule =
"polarity_by_numbers"`; without it, the summary names a part whose numbers ask a turn that is not
written). A part on the maker's own footprint has its turn
settled and its polarity not: the netlist's pins are those of the symbol it was drawn with, the pads
are the maker's. With names on both sides the two are set against each other, and a part wired the
other way round from the maker's symbol is in `rotation.polarity_reversed`; without, it is listed as
not judged like any other. (`lines[].pads`, `pegs` and `frames` are
the match's own working figures, the footprint as its library draws it and its axes as the placement
file's, y up: not for reading a way round from.)

A part's holes with no pad tell two ways round apart where its pads alone do not: a key switch's two
pins look the same turned half round and its centre post does not. And where the maker's footprint
lies as KiCad's with its two pads numbered the other way, on a part with no polarity, that is said in
`notes` and is no turn. A path in the parts file that is not a whole path is taken from the board's
folder.

**The maker's origin.** A maker's footprint may have its origin elsewhere than KiCad's (KiCad's pin
header and coin cell holder at pad 1, the maker's in the middle), and the placement file gives KiCad's.
`assembly.origin_offset` lists each such part with how far apart the two are and how each part's place
in the placement file would move (`moves`: x and y as the file has them, y up), said in board words too:
which way that is on the board seen from the front, and which way the preview shows the part off its
pads while it is not moved. The offset is told by the part's holes where it has any (its pins go into
them), else by its pads; and it is reported for a part whose way round is not judged where both ways
round put the origin in one place (where they do not, a note says so); the same for a part that
looks the same at more than one turn (a socket of two rows). A pad drawn as a polygon is measured by
the middle of all it draws, on both footprints, not by its anchor.

**A second placement file with the answers written in.** (Where none is written,
`placement_for_maker.why` says why: nothing judged, nothing turned or moved, or only parts on the
back.) Where any turn or move was judged,
`<board>-cpl-maker.csv` is written beside the placement file: the same file with each front part's
rotation turned as judged and its place moved by its maker's origin (`placement_for_maker` in the report
lists what changed). Parts on the back are left as KiCad has them, and listed (`left_as_kicad`, each
with the turn and move judged for it and not written, or `turn_one_of` where the part fits at several
turns and at none as KiCad has it; the summary names them): which
way a turn adds there is the maker's own rule. So are the parts nothing was judged for (no maker's
footprint given), listed by name in `not_judged`; one of those that shares its footprint with a part
that was turned or moved is said to likely need the same. It saves copying the figures into the
maker's preview by hand (`placement_to_upload` at the top of the report names the file for the maker,
this one where it was written; `summary` there is the verdict line). Upload this file, not the plain one, and look at the preview (it is not proven
against it): a part that looks wrong there is turned or moved there, that part alone, since going back
to the plain file undoes every other correction.

The placement file itself is not changed: it keeps KiCad's rotations and places. These are warnings because
they are not proven: set against the published corrections for five parts the turns agreed on four
(SOT-223, SOIC-8, TQFP-32, 0603) and gave 180 where they give -90 for an SOT-23. The maker's placement
preview decides. A part on the back is judged like any other, with a word that the maker's own rule for
bottom parts decides which way a turn adds there. What could not be judged is in
`assembly.rotation.not_judged` with why (no turn fits; one turn fits and pin 1 is elsewhere, which is a
different numbering and wants the pinouts compared). A package match looked at by hand is said in the
intent file, and the finding is then listed as accepted with its reason and no longer repeated:
`[[accept]] rule = "package", at = "U3"` (a reference, or the part number) `, reason = "..."`. A
parts-file entry may carry the maker's part number (`"mpn": "USB4125-GF-A"`): a footprint named for
that number fits, whatever the package is called where the part is sold. So does a footprint whose name
ends in the start of the number, the part's series (`SW_SPST_TL3342` for TL3342F160QG; a small x in the
name stands for any character), where the package's name settles nothing: `notes` then says it is taken
on the series. A package that is the footprint's own name (`SC-59`) fits whatever outline it is. `assembly.rotation.judged`
says how many lines of the parts list it was judged for (a part number on a footprint) and
`judged_parts` how many parts those are: with no maker's footprint given for any part both are 0, and
the note says nothing was judged.

### Is this copper legal?

```
plumb probe board.kicad_pcb items.json [--apply]
```

`items.json` holds tracks (`net`, `layer`, `from`, `to`, `width`) and vias (`net`, `at`, `diameter`,
`drill`), in mm in the board's own coordinates. They are drawn on a copy, the pours refilled, and KiCad's
DRC compared with the board's as it stands: `LEGAL` if they add no violation (exit 0), else `ILLEGAL` with
each new finding (exit 1). `--apply` then draws a legal set on the board; an illegal one is never written.
It is for the one connection a run left: its report's `gaps` name the pads, an agent draws the link, and
the same judge as every routed track decides. Report: `board.probe.json`.

### From an agent (MCP)

`plumb mcp` is an MCP server on stdio. What it tells an agent that connects is the order of work below
(the same text, read from this file), so an agent that has seen no guide and has no skill can use it:

<!-- workflow -->
Plumb turns a circuit into a placed, routed KiCad board that KiCad's own DRC has judged. Needs KiCad
installed (its Python and kicad-cli). Work in this order:

1. `lookup_part`: find each part's symbol and footprint and read its pins from KiCad's library. Never write
   a pin number from memory.
2. Write the circuit as a KiCad netlist (`name.net`): each part with ref, value, footprint
   "Library:Name" and a libsource naming its symbol; each net with its nodes, and for every IC pin a
   pinfunction holding the name you believe that pin has (a pin you leave unused goes on no net). Beside it write the intent file
   (`name.intent.toml`): the board's size and layers, pours, what goes where (`[[at]]`), near or apart
   from what, on which edge.
   With no file tools, give both as text to the tools below (`netlist` with `name`, `intent_text`).
3. `review_circuit`: fix every error (a build stops on them). Fix each warning, or accept it in the
   intent file with a reason. Name a symbol for each part it lists as not checked.
4. `check_placement`: in seconds, whether the parts fit at the intent's size at all.
5. `place_board` with the netlist: it builds, places, routes, and KiCad's DRC judges. COMPLETE means
   KiCad found nothing; anything else says what is missing and why. It takes minutes: an answer of
   `state: running` with a `job` means it is still at work, and `job_status` gives the report when it
   is done. Look at the pictures that come with the report.
6. `route_board` for a board already placed; `probe_copper` to try a track for a connection a run left.
7. `fab_files` once the verdict is COMPLETE: the maker's files.

`guide` gives the reference for each step (`guide` alone lists the topics): the netlist, the intent
file, the review's rules, the reports. Plumb is not for boards carrying mains voltage: it checks
KiCad's rules and its own review, and knows no creepage, isolation or safety rule.
<!-- /workflow -->

Nine tools, each returning a report: `guide` (optional `topic`),
`lookup_part` (`kind`: symbol or footprint, `query`: a `Library:Name` or words; optional `project`),
`review_circuit` (`circuit`: a netlist; optional `intent`), `check_placement` (as `place_board`: what
`place --check` says), `place_board` (`board`: a netlist, a schematic or a board; optional `intent`,
`out`, `time`, `budget`, `rounds`, `tries`, `fab`), `route_board` (`board`; optional `intent`, `fab`,
`options`, `allow_unread_rules`), `job_status` (`job`; optional `cancel`), `probe_copper` (`board`,
`tracks`, `vias`; optional `apply`) and `fab_files` (`board`; optional `fab`, `out`, `parts`).

It is made to serve any client, with or without a shell or file tools:

- **A command is a job.** A placement runs for minutes, and how long a client waits for one call is the
  client's affair. Each tool that runs a command takes `wait` (seconds, default 30): done by then, the
  report is the result; not done, the result is `{job, state: "running", progress}`, and `job_status`
  with that job waits again and gives the report when the job has ended. A job is a process of its own
  with a record on disk, so it goes on if the call or the connection is lost and is found by its id
  from a new session. One job at a time on a board: the same call made again is given the job that is
  running, another command on that board is told to wait (a `check_placement` is a job called `check`,
  a `place_board` one called `place`: neither is handed the other's). `cancel` stops one.
- **A circuit may come as text.** `review_circuit`, `check_placement` and `place_board` take `netlist`
  (the netlist itself) with `name`, written to `<folder>/<name>.net` first (`folder`: default
  `plumb-boards/<name>` in the home folder), and `intent_text`, written beside it. Reports come back
  whole in the result; nothing has to be read from a file.
- **Pictures come with the report** of `place_board` and `route_board`, as images: the board from the
  top, from the back where parts are there, and the schematic where the board was built from a
  circuit. They are for what no rule checks: connectors at the edge with their mouths out, nothing
  hanging off the board. `pictures: false` leaves them out.

`plumb guide [topic]` prints the same guide. For Claude Code:

```
claude mcp add plumb -- /path/to/plumb mcp
```

It changes the board file (marked destructive); the board as it was is kept in the work folder.

## Checks

```
cargo test                         # scenario tests: small boards routed end to end and checked like a DRC
python3 tools/test_schematic.py    # the schematic from a netlist: KiCad's ERC, the round trip, parity with the board
tools/corpus.sh                    # boards made the way generators make them (tools/gen_corpus.py), routed
tools/eval.sh tag [base-tag]       # the batch run: every board, then the regression gate (PASS, WARN or FAIL by
                                   # written rules: tools/eval_compare.py) against an earlier run; half an hour
python3 tools/test_kicad_rules.py  # the rule-file reader
python3 tools/test_kicad_silk.py   # references tidied on boards built to force each case, KiCad's DRC judging
python3 tools/test_cli.py          # place, route and fab on small circuits: what is kept, refused and said (about a minute)
python3 tools/test_mcp.py          # `plumb mcp` driven as a client drives it: text in, jobs, pictures (build with --features mcp)
python3 tools/test_conformance.py  # clearance against KiCad: slots sized at what the rules need, give or take, by six
                                   # kinds of obstacle: never an illegal track, always through with 0.1 mm to spare
tools/demos.sh                     # a survey: KiCad's own demo boards stripped, routed by us, Freerouting, KiCadRoutingTools
tools/release.sh                   # release archives for Linux and Windows in target/dist (macOS: .github/workflows)
```

`gen_corpus.py` makes small boards the way programs make them: an MCU (LQFP-48/64, QFN-32 or TSSOP-20)
with a cap on each supply pin, an LDO, and a random choice of flash, an I2C sensor, a crystal, LEDs and
connectors, all KiCad library footprints, the MCU pins picked at random; placed on a plain grid, packed in
shelves, or clustered around the MCU; at four densities, on 2 or 4 layers. A board is kept only if
KiCad's DRC finds no error in it before routing. They stay in `target/corpus`.

`demos.sh` takes every board in KiCad's demo folder (they keep their own licences; nothing is copied into
this repository), takes its tracks and vias off, and routes it twice from that same start, once with this
router and once each with Freerouting and KiCadRoutingTools (`ROUTERS`) under the same time limit, with
KiCad's DRC judging all of them. It is a survey,
not a pass/fail check. `PLUMB_PROFILE=1` makes the router print where its time went.

`tools/route.sh` (what `demos.sh` uses) runs the same steps as `plumb route` with
the scripts from this folder, writing the work files beside the board:

```
python3 tools/kicad_export.py board.kicad_pcb board.json    # pads, copper, keep-outs, pours, and what the rules ask
target/release/plumb board.json routed.json            # tracks, arcs and vias
python3 tools/kicad_import.py board.kicad_pcb routed.json   # adds them, refills the pours, saves in place
kicad-cli pcb drc --schematic-parity --severity-error --exit-code-violations --output drc.txt board.kicad_pcb
python3 tools/pour_check.py board.kicad_pcb                 # is each pour one group, joined by vias and plated pads
```

A board passes only at 0 violations, 0 unconnected (with schematic parity), every pour in one group,
and every net's length equal to KiCad's own figure (`tools/length_check.py`).

Custom rules are checked one at a time (a physical clearance, an assertion, a via count, a spoke count, a
width by area, a track angle, ...): KiCad counts that rule's violations twice, for the designed copper
alone and after routing. A case passes when routing adds none; a rule the router cannot follow
must stop the export with the reason. `tools/shape_check.py` sets the router's own angle and length
checks against KiCad's, place by place.

## How it works

The code is in `src/`: `model` (board in, result out), `raster` (grid and obstacles), `search` (stamping,
flooding, A*), `job` (signals), `pour`, `tune` (lengths and pairs), `length` (KiCad's length measure),
`round` (arcs), `spokes` (thermal pads), `shape` and `check` (track angles and single-track lengths),
`rules`, `setup`, `run`. The rule file is read in `tools/`: `kicad_rules.py` (the
language), `kicad_items.py` (board items as rules see them), `kicad_rule_tables.py` (the answers).

- **A grid, and rasters that make clearance automatic.** The board is sampled every 0.05 mm, or every
  0.0635 mm (2.54 / 40) on a board whose pads sit on an inch lattice, the cells on whole multiples of the
  pitch so that pad centres, and the midlines between pins, are cell centres. For each net
  class and track width there is a raster per layer saying who may put a track centre in each cell: anyone,
  one net only, or nobody. A search over legal cells gives tracks that clear everything by construction,
  with 0.01 mm to spare (a straight step between legal cells comes at most about 0.002 mm nearer a sharp
  corner). What is drawn off the grid (pad entries, rounded corners, thermal spoke tracks, straightened
  short pieces) is checked by exact geometry instead. Vias have their own rasters, one per kind of via.
- **The rules come from KiCad's files, and none is skipped.** KiCad's rule engine cannot be called from
  its Python API, so the export reads the `.kicad_dru` itself: the whole condition language (operators,
  units, wildcards, every documented property, the layer clause, the area, courtyard, footprint, group,
  net-class, component-class, differential-pair and pad-to-pad-path functions). It answers every rule
  ahead of time for each group of nets the rules cannot tell apart, each copper layer and each kind of
  place (in, out of, or on the edge of each area or courtyard a rule tests; only the combinations that
  occur on the board), and the rasters follow those answers. Where KiCad's behaviour was in doubt it was
  asked: a pad's own clearance beats a rule (or, where the pad has none, the one set on its footprint), a rule may go under the board's
  minimum, a physical clearance counts inside one net and against drawings on silk. A rule about silk,
  paste, mask or courtyards is not the router's business, but an opening drawn in the solder mask (a
  logo, a test area) is: KiCad calls copper of two nets under one a bridge, so no track or via goes
  under one (unless the board's own project turns that check off: see below). Any other rule it cannot follow **stops the
  job** with the rule named (`--allow-unread-rules` routes anyway); so does one KiCad 10 itself does not
  read, since KiCad then drops the whole file without a word.
- **What the board's own project turns off.** A KiCad project can set a check to "ignore". Where the
  check is a check and nothing more, Plumb stops avoiding what it finds: with `solder_mask_bridge`
  ignored, tracks run under openings drawn in the mask (a track bared on purpose on an RF board); with
  `silk_over_copper` or `silk_overlap` ignored, the silkscreen tidy-up no longer keeps references off
  pads or off other silk, and hides none for a check nobody runs; with `courtyards_overlap` below
  error, a job whose fixed parts already overlap is not refused. A custom rule with
  `(severity ignore)` is no rule, as in KiCad's own router. It does NOT do this for a check with a
  number or a drawn area behind it: clearance, hole and edge clearance, track width, annular ring,
  the least thermal spokes and rule areas stand whatever the check's severity, as they do for KiCad's
  own router. Ignoring the check silences the report; to relax the rule, change the number. Nor does
  placement start overlapping parts: courtyards kept apart and off other parts' holes is parts not
  colliding, whatever is reported. Shorts and missing connections are never a matter of severity.
- **Sizes by place.** A rule may set the track width by layer or area, or the via's size by area (a
  neck-down under a fine-pitch part): each raster carries a width per layer and place, a track is cut
  at an area's edge, and on the edge it takes a width both sides allow; where none exists the edge is
  closed to that net.
- **Rules about a net's vias and shape.** A via limit is a budget in the search. A smallest angle
  between tracks limits how sharply the search may turn; a shortest track length is met afterwards by
  straightening across short pieces (any angle, exact geometry), running a loose end on, or stretching
  a jog; a longest by cutting. The router then checks its own result the way KiCad does and names
  anything left (`RULE NOT MET`).
- **Thermal spokes.** Each thermal pad's spokes are counted as KiCad's DRC counts them
  (drc_test_provider_zone_connections.cpp) against the board's minimum (or a rule's): spokes into fill
  that something besides the pad reaches; when short, the net's tracks from inside the pad to over the
  fill, on any layer; when that is still none, the spokes into islands after all. The fill is modelled
  as KiCad pours it: out of the pad's thermal gap but for the spokes, reaching half the minimum
  thickness past where a disc that thick fits. A pad short of them gets a track from its centre into the
  fill; one still short is reported `RULE IN DOUBT`, and the run ends `UNSURE` rather than `COMPLETE`
  (the model and KiCad's fill still differ by the grid); a pad no spoke could reach at all (foreign
  copper all round) is not counted, as KiCad does not count it. On the macro pad's 15 doubted candidates
  (2026-12-02) it caught all 4 pads KiCad called starved, with 3 needless doubts where there had been 12.
- **Exact pad entries.** From each pad's centre, a straight stub to the first cell a full-width track may
  use, checked with exact geometry. A track leaves a fine-pitch pad dead centre at the widest width that
  truly fits, grid or no grid.
- **Necks only where needed.** A track keeps its class width and narrows only within 2.5 mm of its own
  copper, down to the board's minimum track width (0.2 mm where it sets none; `--min-width`). Every
  neck is listed (`necks`).
- **Negotiation.** Each net takes its best path as if no other signal were there, paying for cells another
  net holds. Nets that overlap go again while that price rises and the ground around each conflict stays
  dearer, so the net holding a contested corridor is pushed to move too.
- **A rescue when negotiation does not settle.** For each net left unconnected: the nets in the way of
  the connections it is missing are taken out, it is routed, they are routed again around it (those that
  will not go back negotiated again among themselves); kept only if fewer nets end unconnected and no
  pour copper is cut off. Pour pads boxed in by signals get the same: the signals out, the pad its own
  way to the pour, the signals back.
- **A region routed again, when the best of the tries is still short of a connection.** Where a missing
  connection's way first runs into another net, the routed copper in a box round that place (3 mm either
  way, then 5, then 8) is taken off, every net's alike, and the nets that lost some are negotiated again
  from what they have left, the rest of the board as it is. Kept only if fewer connections are then
  missing, no more pour copper is cut off and no pour's fill is left in more pieces than it was; else
  the board goes back exactly as it was. Rescue moves
  whole nets on the one way it found; this lets the neighbours in a region trade places. It is a second
  stage of `--tries`: every try that left a net unconnected runs again with it, and only when no try
  completed the board, so a board some setting completes pays nothing. It may route up to twice as many
  nets again as the run already had (a count, not seconds: the same answer on any machine), which made
  the boards it ran on take 3 to 4 times as long. One run alone (`--tries 1`, and the placer's search)
  does not repair; `--repair 1` turns it on for every run and `--repair 0` off for all. On the generated
  boards it completed one of the four a whole run left incomplete (2026-12-03). Allowed to leave a
  ground pour in pieces it completed a second and took a third from 5 unconnected to 3; that is not
  allowed, and those two are as they were. It does NOT help a connection the placement itself rules
  out.
- **A clean-up pass.** Each net is then routed again with the others in place and no memory of the
  arguments; the new route is kept if it costs less and cuts no pour copper off.
- **Pours are part of the job.** The fill is modelled as KiCad makes it: inside the zone's outline, clear of
  foreign copper, off its own pads' thermal gaps except along the spokes. Islands get a stitch via; a pad
  the fill cannot reach gets a track; signals that box a pad in are taken out and routed again around a
  link of its own. Inner planes work the same way, and signals stay off them.
- **Length rules.** A net's length is computed exactly as KiCad's DRC computes it (`src/length.rs`: via
  heights from the stackup, tracks joined end to end, the part inside a via or pad run to its centre,
  pad-to-die added); `tools/length_check.py` compares every net with KiCad's figure. A net short of its
  rule gets a meander on one of its own straight tracks; a pair or group under a skew rule has its shorter
  nets lengthened. A maximum is reported, not enforced.
- **Differential pairs** (nets named `X+`/`X-` or `X_P`/`X_N`): the second net is drawn beside the first,
  a cell one pitch from the partner costing half. With `--couple 1` (the second of the `--tries`
  settings) a pair is instead routed as one where its pads sit side by side at both ends: a centreline is searched in a raster as wide as both tracks and the gap
  (45° turns at most), then split into the two tracks at the exact pitch the rules ask (the netclass's
  pair width and gap, or a rule's by layer), and each end pad is joined to its own end of its track.
  The two go out and come back together in negotiation. A coupled section stays on one layer; a pair
  whose ends are too close to be worth it, or that arrives crossed (its two pads the other way round at
  one end), falls back to the first way. Not the default yet: on CM5 it ran 78 % of pair length side by
  side against 73 %, but the wide centrelines crowd a dense board (26 connections left against 5); on
  StickHub it took the USB pair from 0 % to 91 % and the board to complete.
- **Kinds of via.** Through vias by default; `--via-spans 0-1,2-3` allows blind and buried ones.
- **Arcs.** `--round 0.5` rounds every corner to that radius where it fits (smaller where a track is short),
  each arc checked point by point like any track; a net under a length rule is tuned again afterwards.
- **Say which nets matter.** `--priority CLASS_OR_NET,...` routes those first and makes the others give way
  to them; `--ignore ...` leaves nets unrouted. `--directions h,v` gives each layer a way its tracks should
  run (`--against-cost`, 2.5).
- Existing copper is kept and used; arcs already on a board are obstacles; keep-outs are honoured by their
  flags; a pour via the routing cuts off is dropped. The same input gives the same output.

Options: `--grid`, `--margin`, `--via-cost`, `--back-cost`, `--plane-cost`, `--iters`, `--rounds`, `--pres`,
`--pres-growth`, `--hist`, `--hist-radius`, `--tidy`, `--min-width`, `--neck-len`, `--neck-cost`,
`--stitch-min-area`, `--pair-gain`, `--via-spans`, `--round`, `--priority`, `--ignore`, `--directions`,
`--against-cost`, `--astar`, `--corridor`, `--order longest`, `--couple`, `--tries`, `--stop-early`,
`--threads`, `--repair`, `--allow-unread-rules`.

## What it does not do

- **Rules that still stop the job.**
  - `diff_pair_uncoupled`: a pair is routed as one only where it can be, and the ways in from its pads
    are not coupled, so a most-uncoupled length cannot be promised yet.
  - A via's size set by layer, or by an area that is not the same on every copper layer.
  - `fromTo()` on a net of more than two pads (which copper is "on the path" depends on the routing).
    KiCad 10.0.8's own DRC aborts on `fromTo` rules more often than not.
  - `via_count` with a minimum, or on a pour net.
  - A physical clearance between things of one net that must touch (a track and its pad), or between
    a via and a whole footprint: KiCad itself flags every such pair.
  - `track_angle` of 135° or more: tracks turn in 45° steps, which KiCad measures as 134.9999°.
  - What KiCad 10 does not read: the aspect-ratio, microvia-stack, net-chain, stub-length and
    return-path constraints, `customProperty()`, a net compared with a number.
- **Rules followed only so far.**
  - `track_segment_length`: a short piece pinned at both ends (pad centre to via) stays, and is named.
    On the author's boards at 0.3 mm: one left in three.
  - `track_angle`: corners, and junctions where centre lines meet. Meanders for a length rule have
    square corners, so an angle rule above 90° and a length rule on one net do not mix.
  - `connection_width`: track and necks are kept at the width and corners at 90° or more. KiCad still
    warns where such a track enters a pad narrower than the width, and at the odd corner.
  - `physical_clearance`: KiCad's own pour fill ignores it, so pour against pad or track at less than
    the physical clearance is KiCad's doing, not routed copper.
  - Not yet tried on a real board: rules for how a pad meets its pour (`zone_connection`,
    `thermal_relief_gap`, `thermal_spoke_width`).
- **Large boards are slow, and the hardest do not finish.** A long connection is searched coarse first
  and the fine search kept to a corridor; removing a net rebuilds only the cells around it; a negotiation
  that stalls stops. Our boards take 0.1-13 s. On KiCad's interf_u demo (116 x 108 mm, two layers,
  stripped) the best of 20 tries leaves nothing unconnected by KiCad and 3 starved thermals (the board
  as shipped has 2), 52 s; Freerouting takes 119 s on 16 cores and leaves 12 ground items unconnected and
  6 starved thermals. On the CM5 carrier demo (6 layers) one run takes 178 s and leaves 5 connections;
  Freerouting does not finish in 900 s. The jetson baseboard (10 layers, 180 x 100 mm, 72 M grid
  nodes) needs about 14 GB and some 4 minutes a negotiation pass. A board whose grid would need more
  memory than allowed is not started.
- **Breaking out a dense part's pins is there to try, off by default** (`--breakout 1`; design and what it
  showed in `docs/breakout-design.md`). The board is routed as it is first; only if no setting completes it
  is each part no track can pass between the pins of routed in a window of its own (`--breakout-window`,
  4 mm round its pads) and the board routed again from the ends of those breakouts by every third setting
  (`--breakout 2`: the breakouts first and every setting from them). A board some setting completes is
  untouched. One that none completes is never left worse; a setting routed from the breakouts inherits
  whatever the window left unconnected. To keep the time down, a window is routed without a repair of its
  own, and once runs from the breakouts are ahead, the runs of the board as it is that are behind them are
  not repaired (their lines say so). That gives up a run the repair alone would have completed while the
  breakouts stay short: the repair alone completed 1 of 260 boards of PCBWorld's hard pool.
- **A via shrunk to fit is there to try, off by default** (`--via-shrink 1`). Where a net's own via does not
  fit (between the balls of a fine grid), a smaller one is taken: down from the class's size in steps of
  0.1 mm, the largest that fits, on the class's own hole, and never under the smallest that may be made:
  the larger of the board's least via and the hole with the least ring round it. The least ring is the
  board's own (KiCad's board setup, raised to a maker's by `--fab`), or one named with `--via-ring` (mm)
  where that is more. **Where nothing names a ring no via is shrunk**, and the report says so: a board with
  a ring of 0 would allow a via with no copper round its hole. Each shrunk via is listed in the report
  (`router.shrunk_vias`). It does NOT pick a size between the steps, shrink a via a rule sizes, or shrink
  the vias that stitch a pour; and a run with it holds a few more grids in memory than the estimate counts.
- **No via in a surface pad** (`--via-in-pad 1` allows it), but for a thermal pad's vias: a pad with its
  part's pins on all four sides and more than twice the area of any of them (a QFN's middle pad), whether
  its net is poured underneath or not. A ball in a grid of balls is not one.
- **One run is one thread.** By default 21 fixed settings run at once (`--tries 1` for one run), one per core (as many as
  fit in memory), and keeps the best: fewest connections missing (pours included), then rules not met,
  unconnected nets, unstitched islands, then copper. The same board and N give the same answer on any
  number of threads. Carrier: 16 tries in 22 s, against 9 s for one run.
  On a very big board (over about 28 million grid cells, all layers counted: 150 x 120 mm on four
  layers at a 0.05 mm grid) the tries run in groups, in order, and stop after the first group in
  which one completes the board with every rule met; the size of a group comes from the board alone.
- **A setting far behind the quickest is stopped.** Once a setting completes the board, any other that
  has done more than twice its work is stopped and left out (`--stop-early 2`; `0`: every setting runs to
  its end, for the best copper of all 21). Work is steps of the searches, not seconds, so the same
  settings are left out on any machine and any number of threads; its line says "left out". On eight
  small boards: 87% of the time, copper 1.5% more on average (three boards 1.6 to 7.2% more, five the
  same). The boards it is for are those where the slowest setting takes several times the quickest.
- **Placement is a search, not a solver.** The annealing score predicts what the router will leave
  missing only roughly (a study of 280 placements), so several of its best are routed
  and the router has the last word; a dense corner (a stepper driver's support parts) can still take
  several runs, and a missing connection's report names the part to move and how far.
- **The plane under an exposed pad is not kept for its net by default.** Signals may run on the pour
  layer under a QFN's thermal pad, which can leave the ground there joined to the rest only through a
  track (KiCad counts it connected). `--keep-under-pads 1` keeps other nets off the pour's layers under
  every exposed pad (a thermal pad, as above, whose net is poured on another layer); on 48 generated
  boards it changed nothing, so it is not the default.

## License

Copyright (c) 2026 Michael Grundvig. Licensed under the GNU Affero General Public License v3.0
(`LICENSE`): free to use, change and share, including in a service you run for others, as long as you
share your changes under the same license. For use on other terms (closed-source products, services that
keep their changes), a commercial license is available: open an issue at
github.com/mikegrundvig/plumb or contact the author through GitHub. Contributions are welcome under
`CONTRIBUTING.md`.
