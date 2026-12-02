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
prints one line. The board is routed in place, beside its project and rule files; the unrouted board is
kept in `.plumb/<board>/`. Exit status: 0 complete, 1 not complete, 2 bad command line, 3 refused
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
pours and net classes from the intent file (`[board] width, height, layers`; `[[pour]]` net, layers,
connect = "solid" | "thermal" | "tht_thermal" (default: surface pads solid, through-hole on spokes),
clearance (default: the Default class's); `[[netclass]]` name, nets, track_width, clearance, via_diameter,
via_drill). A
part the intent file allows one rotation takes it. Footprints are found through an `fp-lib-table` beside the
netlist, then KiCad's own table, then KiCad's stock footprint folder. A footprint that cannot be found, or a
pin a footprint has no pad for, stops the build with the part named.

### Placing

```
plumb place board.kicad_pcb [--intent board.intent.toml] [--check] [--time 300] [--anneal 200000] [--rounds 6] [--threads n] [router options]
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
review's polishing rounds. The final route takes one try, as the search judged the placement (`--tries n` for
more). Writes `board.place.json`: the verdict, the size, each size tried, where every part
went, how near the held parts came, and the routing report. The unplaced board is kept in the work folder.
`--check` only says whether the parts can be placed at the intent's size, and if not which part has no room
and why, in seconds, without routing. Both refuse at once (verdict `illegal`, `blockers` in the report)
what no placement can fix: pads of one part so close that no track of their nets' classes can leave them
(a 0.4 mm-pitch QFN at 0.2 / 0.2 mm: the sizes that would fit are named), and parts that keep their places
together (fixed, a group) with courtyards overlapping, which KiCad's DRC fails. `notes` in the report lists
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
shrink = true       # then smaller, `step` mm at a time, while it routes clean
step = 1.0
min_width = 30
min_height = 30
whole_pours = true  # done only with every pour one piece joined by vias and pads
tabs_fixed = false  # a breakaway tab beyond the bottom or right edge may slide along it

[[fixed]]           # exactly where they are on the input
parts = ["J10", "J11"]

[[facing]]          # this side of each part (its own, as drawn in its footprint) faces out on whichever edge suits:
parts = ["BT1"]     # a battery clip's opening, a cable connector's mouth; the part is turned to face out there
side = "top"
overhang = 0.0      # mm its courtyard may hang past the edge (else as on the input if it stands at an edge facing out)

[[corner]]          # each as far from its two nearest edges as on the input (flush in TL, TR, BL, BR if off it)
parts = ["H1", "H2", "H3", "H4"]

[[group]]           # move together, keeping their layout (a switching loop, a module block)
name = "buck"
parts = ["U3", "C13", "L1"]

[[edge]]            # on an edge, sliding along it
side = "bottom"
parts = ["J1", "J2"]
overhang = 0.5      # mm its courtyard hangs past the edge (else as on the input; flush if off the board);
                    # never so far its pads come within the board's edge clearance of the edge

[[back]]            # on the back (built from a circuit: put there; on a board: must be there already)
parts = ["U1", "C3"]

[[near]]            # a pad of the part within `within` mm of that pad (centres)
part = "C6"
to = "U2.5"
within = 2.0

[[rotations]]       # the rotations a free part may take (default 0, 90, 180, 270); an [[edge]] part takes one
parts = ["C1"]      # (it keeps that rotation); naming a fixed, corner, group or facing part is an error
allow = [270]

[[current]]         # what these nets carry: the router keeps their tracks this wide, the review checks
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
parts, each small decoupling cap at an IC power pin on its rail (as the review pairs them), the rest at the
middle of what they connect to. When there is no room, the first part that finds none is named, with its
size against the board's, and the parts already standing where it was wanted. A part's pads, courtyard and
the drawings, mask openings and keep-outs it owns move with it, turned as KiCad turns them (checked against
KiCad's own export of the written board: every pad within 0.001 mm). Zones and keep-outs drawn to the
outline's right or bottom edge follow it as the outline shrinks (one beside an edge and narrower than half
the board, an antenna keep-out, moves whole; a pour stretches); the top-left corner stays. A keep-out drawn
on the board goes with the part whose courtyard covers the largest share of it, a quarter or more (a module's
antenna keep-out drawn beside it), and the report lists those (`keepouts_with_parts`). Locked
footprints are fixed. Tracks and vias are taken off (they were drawn for the old places).

`[[edge]]` holds a part to one named edge; `[[facing]]` only says which of its sides must face out, and the
search may put it on any edge, or move it from one to another. Neither stands where a tab joins the body.

Both sides: courtyards are compared only on the same side, as KiCad's DRC compares them, so a part on the
back may stand under one on the front (a keyboard's controller under its switches); but never over the other
part's holes, where its pins and pegs come through (stricter than KiCad, whose through-hole-in-courtyard
checks are off by default). `[[back]]` names the parts on the back: `build` puts them there (flipped left to
right), and `place` refuses an intent whose `[[back]]` part is on the front of the board, since placing never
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

| maker | service | 2 layers: track / space, via drill / pad, copper to edge (mm) |
|---|---|---|
| `jlcpcb` | standard rigid FR-4 | 0.10 / 0.10, 0.15 / 0.25, 0.2 (4 layers 0.09 / 0.09) |
| `pcbway` | standard PCB | 0.10 / 0.10, 0.2 / 0.5, 0.25 |
| `oshpark` | standard prototype | 0.152 / 0.152, 0.254 / 0.508, 0.381 (4 layers 0.127 / 0.127) |
| `aisler-hasl` | 2 layers, HASL | 0.2 / 0.15, 0.3 / 0.7, 0.3 |
| `aisler-enig` | 2 and 4 layers, ENIG | 0.125 / 0.125, 0.25 / 0.45, 0.3 |
| `eurocircuits` | PCB proto | 0.15 / 0.15, 0.25 / 0.6, 0.25 (4 layers: 0.4 to the edge) |

Every number is from the maker's own pages as read on 2026-11-29 (`tools/fab_presets.json` gives each
source and what was left out: surcharged minimums, values a maker does not publish). Makers change their
limits; check the source before ordering anything near them. `python3 tools/test_kicad_fab.py` checks the
script.

### The review

KiCad's DRC says a board is legal; the review says what a person checking it would notice that the DRC does
not. Every `route` and `place` report carries it (`review`), and the summary line ends with its count:

- `vias_in_pads`, fail: a via in a surface pad (solder runs down it); exposed pads excepted.
- `decoupling`, warn: an IC power pin with no small cap (0805 or smaller, from a rail to ground) within
  `decap_within`; every pin is listed with its nearest cap and the distance (pad centre to pad centre).
  A rail is a net named like one (+3V3, VCC, VBUS, 5V, ...) or listed in `rails`.
- `current`, fail: a track narrower than IPC-2221 asks for the current `[[current]]` gives its net. A pad's
  way in, up to 1.5 mm along the track from the pad, is aside (a QFN pin is 0.25 mm whatever the current).
  The router holds such a net to the outer-layer width along its run and necks it only at copper narrower
  than that width; an inner layer asks more, and the review says so.
- `planes`, fail or warn: a pour in pieces, fill islands no via reaches; and how much signal track runs
  through each pour's layer.
- `exposed_pads`, warn: an exposed pad with no via in it.
- `pairs`: a differential pair beyond its skew rule (fail) or side by side for under half its length (warn).
- `sharp_corners`, warn: a routed corner under 90 degrees.
- `fab`, fail: a footprint hole or pad ring, or silkscreen text, outside the chosen maker's limits (the
  job is then not complete).
- `kicad_warnings`, warn: KiCad's own warning-level findings (silkscreen off the board or over pads, ...),
  less its footprint-library checks, which are about the machine, not the board.

### From an agent (MCP)

`plumb mcp` is an MCP server on stdio with two tools: `place_board` (`board`, optional `constraints`
and `rounds`) and `route_board` (`board`, optional `options` and `allow_unread_rules`), each running the
command of that name and returning its report. For Claude Code:

```
claude mcp add plumb -- /path/to/plumb mcp
```

It changes the board file (marked destructive); the unrouted board is kept.

## Checks

```
cargo test                         # scenario tests: small boards routed end to end and checked like a DRC
tools/corpus.sh                    # boards made the way generators make them (tools/gen_corpus.py), routed
python3 tools/test_kicad_rules.py  # the rule-file reader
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
  asked: a pad's own clearance beats a rule, a rule may go under the board's
  minimum, a physical clearance counts inside one net and against drawings on silk. A rule about silk,
  paste, mask or courtyards is not the router's business, but an opening drawn in the solder mask (a
  logo, a test area) is: KiCad calls copper of two nets under one a bridge, so no track or via goes
  under one. Any other rule it cannot follow **stops the
  job** with the rule named (`--allow-unread-rules` routes anyway); so does one KiCad 10 itself does not
  read, since KiCad then drops the whole file without a word.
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
`--against-cost`, `--astar`, `--corridor`, `--order longest`, `--couple`, `--tries`, `--threads`,
`--allow-unread-rules`.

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
- **No via in a surface pad** (`--via-in-pad 1` allows it), but for an exposed pad's thermal vias.
- **One run is one thread.** By default 21 fixed settings run at once (`--tries 1` for one run), one per core (as many as
  fit in memory), and keeps the best: fewest connections missing (pours included), then rules not met,
  unconnected nets, unstitched islands, then copper. The same board and N give the same answer on any
  number of threads. Carrier: 16 tries in 22 s, against 9 s for one run.
- **Placement is a search, not a solver.** The annealing score predicts what the router will leave
  missing only roughly (a study of 280 placements), so several of its best are routed
  and the router has the last word; a dense corner (a stepper driver's support parts) can still take
  several runs, and a missing connection's report names the part to move and how far.
- **The plane under an exposed pad is not kept for its net by default.** Signals may run on the pour
  layer under a QFN's thermal pad, which can leave the ground there joined to the rest only through a
  track (KiCad counts it connected). `--keep-under-pads 1` keeps other nets off the pour's layers under
  every exposed pad (a pour net's surface pad with its part's pins on all four sides); on 48 generated
  boards it changed nothing, so it is not the default.

## License

Copyright (c) 2026 Michael Grundvig. Licensed under the GNU Affero General Public License v3.0
(`LICENSE`): free to use, change and share, including in a service you run for others, as long as you
share your changes under the same license. For use on other terms (closed-source products, services that
keep their changes), a commercial license is available: open an issue at
github.com/mikegrundvig/plumb or contact the author through GitHub. Contributions are welcome under
`CONTRIBUTING.md`.
