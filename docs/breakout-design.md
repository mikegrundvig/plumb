# Breaking out the pins of a dense chip: design

Status, 2026-12-04: both checks done (the second said go); a first version is in the router
behind `--breakout 1`, off by default (`src/breakout.rs`): the breakouts are made only when no
setting completes the board as it is; then the repair goes only to the runs the breakouts are
not ahead of, and a window is routed without a repair of its own (2026-12-05). The via shrunk
to fit is built too, behind `--via-shrink 1`, off by default (2026-12-05). See the end for what
each showed.

## The problem in one paragraph

On a fine-pitch chip a track cannot pass between two neighbouring pins. Every pin has one way out,
and whichever nets route first tend to run their tracks and vias across the ways the others need.
Plumb treats each pin as an ordinary endpoint and lets all connections compete across the whole
board at once, so the contest at the chip is settled late or not at all. A designer settles it
first: each pin gets a short way out, some of them down through a via to another layer, and only
then are the long connections routed. That first step is the breakout.

## What we know

**The check (four boards from PCBWorld's pool, 2026-12-04).** The designer's own breakout of one
dense chip was put on the unrouted board as copper, and Plumb routed the rest.

| Board | As it is | With the designer's breakout |
|---|---|---|
| 0482 | 1 missing, 71 s | 2 missing, 51 s |
| 0583 | 2 missing, 230 s | 1 missing, 180 s |
| 0588 | 1 missing, 477 s | complete, 103 s |
| 0638 (BGA) | 3 missing, 1,343 s | complete, 214 s |

Over all 21 settings of each run the average number of missing connections fell on every board
(4.5 to 2.8, 4.1 to 2.4, 3.5 to 1.0, 6.9 to 3.1). A plain straight stub out of every pin, with no
via, helped one board and hurt another.

**The survey (what designers did).** In the routed reference boards of the pool: 334 fine-pitch
parts (8 netted pads or more, nearest pads 0.8 mm apart or less) on 135 boards, 7,358 netted pins.
"Goes down" means the pin's track reaches a via within 4 mm of the pad.

| Question | Answer |
|---|---|
| How many pins go down? | 21% of routed pins (19% on two layers, 27% on four or more) |
| Per part? | median 17%, a quarter of parts under 6%, a tenth over 42% |
| How far from the pad is the via? | median 1.8 mm; half between 1.3 and 2.5 mm; nine in ten within 3.4 mm |
| Where is it? | 36% under the part, the rest outside it |
| A via in the pad itself? | 13 pins of 7,358: practically never |
| Does the size of the net matter? | No: 21 to 22% for nets of 2, 3 to 5, and 6 or more pads |
| Does the distance to where the net goes matter? | No: 18 to 25% |
| Does it matter if the net's nearest other pad is on the other side of the board? | Yes: 40% against 18% |

**A rule that was tried and is not good enough.** The textbook rule for which pins must change
layer is about order: go round the chip pin by pin, look at where each net is headed, and the pins
whose nets would have to cross their neighbours' are the ones to take down. Tested against the
designers on 6,529 pins: they took down 27% of the pins the rule names and 17% of the pins it does
not. That is better than chance (21%) and far too weak to decide by.

**What this adds up to.**

1. A good breakout helps, in connections made and in time.
2. A blanket pattern does not. Designers take about one pin in five down, not all of them.
3. Which pins those are cannot be read off the board beforehand. It depends on what the
   neighbours do.
4. The vias sit close: within about 3.5 mm of the pad, and often under the part.

## The design

Because no rule picks the pins well, Plumb does not pick them by rule. It lets the pins of one
chip settle it among themselves, in a small area round the chip, before the rest of the board is
routed. The same negotiation that routes the board does the work, so every rule the router keeps
is kept here by construction.

### 1. Which parts get a breakout

A part is dense when a track of the net's own class cannot pass between two of its neighbouring
pads (the gap is less than the track and a clearance each side), and it has at least 8 pads with a
net. This comes from the board's rules, not from a pitch number: a 0.65 mm part is dense at
0.2 mm tracks and may not be at 0.1 mm.

Pads of a poured net are left to the pour's own joining, as today.

### 2. The area: a window round the part

The part's pads, grown by 4 mm each way (nine in ten of the designers' vias are within 3.4 mm of
their pad). The window's size is an option with that default. Everything already in the window
counts: other parts' pads, holes, keep-outs, the board edge, copper that was designed.

### 3. What each pin has to do

Each pin of the part has to get **out of the window**, on any layer, at a place that faces where
its net is going. In the router's terms: the search for that pin stops at the window's edge, and
reaching the edge at a given place costs what the straight run from there to the net's nearest
other copper would cost. A pin whose partner is inside the window (a decoupling capacitor beside
the chip) is simply routed to it.

No pin is told to use a via or not to. A via costs what a via always costs.

### 4. Settling it: who goes down, and where the vias go

All the part's pins are negotiated together inside the window, with the router's ordinary
negotiation. Two nets cannot hold the same copper, so:

- pins whose ways out do not cross stay on their own layer;
- a pin whose way out would cross a neighbour's has to change layer, and takes a via;
- the via lands where the negotiation finds room: outside the pin row or under the part, clear of
  every other pin's way out, by every clearance and hole rule the board has.

So the pins that go down are the ones that had to, and the via spots are the ones that fit beside
everyone else's. The expected outcome, from the survey, is roughly one pin in five going down.

Via rules that hold in the window as everywhere else:

- No via in a surface pad (thermal pads excepted), as today.
- The net's own via size where it fits. Where it fits nowhere (between four balls of a 0.8 mm BGA
  with a 0.6 mm via), Plumb uses the largest via that does fit, with the class's own hole, and
  never one smaller than what is allowed to be made: the board's own minimum via and ring, and
  the named maker's (`--fab`, whose published minimums Plumb already holds). Each such via is
  listed in the report. Where even the smallest allowed via does not fit, or no maker and no
  minimum has been named (see the decisions), the pin has no way down and Plumb says so by name:
  which part, which pin, which via size, what would fit.

### 5. What happens to the breakout afterwards

- The copper found in the window (tracks and vias) becomes each net's first copper. The board's
  negotiation then starts from the ends of the breakouts, not from the pins.
- During the board's negotiation the breakouts are **held**: another net cannot push one out.
  This is the point of the whole step. In the check, it was copper the router could not move that
  helped.
- At the end, the tidy pass already takes each net out and routes it again with everything else
  in place, and keeps the cheaper result. A breakout that turned out not to be needed goes away
  there, with its via.

### 6. Where it sits among the 21 settings

The check shows it helps most boards and can hurt one (0482 went from 1 missing to 2). Plumb
already runs 21 settings and keeps the best, so the breakout starts as an option
(`--breakout 1`), and some of the 21 settings turn it on. A board the breakout hurts still has
the settings without it. Whether it becomes the default for every setting is decided by
measurement, not here.

## What this design does NOT do

- **It does not guarantee a breakout as good as a designer's.** The check used the designer's own
  copper, which leads each pin where the designer's finished route went. The window step knows
  only the direction of each net. Whether it is good enough is what the first build step tests.
- **It does not break out a BGA too fine for the smallest via that may be made.** It reports it.
  Two of the 334 surveyed parts were BGA-like, so there is little evidence on BGAs either way.
- **No blind, buried or micro vias for breakout** beyond what the board already allows the router.
- **Pairs are not broken out as pairs.** A differential pair's two pins leave the window as two
  nets.
- **It does not look at the whole board.** Two dense chips whose windows overlap are settled
  together as one window; two that are near but apart are not coordinated.

## Build order

**Step 1: a second cheap check, before any code in the router.** Imitate the window step with
today's program: cut each dense part and its 4 mm surroundings out as a small board of its own,
with each net's far end stood in by a pad on the window's edge facing its target; route that
small board with Plumb; put the copper it finds onto the full board as fixed copper; route the
full board. This is the same experiment as the first check with Plumb's own breakout in place of
the designer's.

- Boards: 0482, 0583, 0588, 0638 again, plus 0630 and 0652.
- Go: the average missing over the 21 settings falls on most boards, and at least one board
  completes that does not today.
- No-go: it does no better than the plain stubs did. Then the designer's advantage is in knowing
  the finished route, and this design is dropped.

**Step 2: the window step in the router**, test-first on small boards made for it:

- a ring of pins whose nets leave in order: no vias;
- the same ring with two nets swapped: one of the two goes down, and its via is clear of the
  others' ways out;
- a grid of balls with a via that fits between four: inner balls go down beside their pads;
- the same grid with a via that does not fit: the report names the part, the pin and the via;
- a breakout the finished board did not need is gone after the tidy.

**Step 3: measure**, on the six boards above, then the generated sets and the eight own boards.
Decide then which of the 21 settings carry it.

## Decisions

1. **A smaller via for breakout: decided 2026-12-04 (Michael).** No second size to name. Plumb
   already knows what a maker allows, so where the class's via does not fit it shrinks the via to
   fit and stops at the smallest that may be made. On board 0638 the designer used 0.5 mm vias
   between the balls where the class says 0.6 mm; in the second check, allowing 0.5 mm for the
   breakout took the average missing from 2.0 to 1.0.
   - The hole stays the class's; only the copper round it shrinks.
   - The floor is the larger of: the board's own minimum via diameter; the hole plus twice the
     minimum ring. The minimum ring is the larger of the board's own and the named maker's.
   - **Where the minimum comes from:** a named maker (`--fab`), or a minimum named by hand (the
     board's own minimum ring in KiCad's board setup, or an option of Plumb's for it).
   - **Nothing named: no shrinking.** Board 0638 is like that (minimum via 0.3 mm on a 0.3 mm
     hole, ring 0): by its own rules a via with no copper round the hole would pass. Plumb then
     keeps the class's via and says that naming a maker or a minimum would allow a smaller one.
2. **How long the breakouts are held: open.** This design holds them through the whole
   negotiation and lets the tidy remove the unused ones. The alternative is to release them after
   a few passes. Holding is what the checks tested, so it is the starting point; the measurement
   in step 3 can change it.

## What the first version showed (2026-12-04)

Built as the second check did it: each window cut out as a small board with the nets' far ends
stood in beyond an empty band, routed by the router itself, its copper inside the window put on
the board as copper already there, and each breakout cut back afterwards to what the result uses.

| Board | As it is | First version (`--breakout 1`), KiCad's DRC judging |
|---|---|---|
| 0482 | 1 missing, 71 s | complete, 28 s |
| 0583 | 2 missing, 230 s | 1 missing, 192 s |
| 0588 | 1 missing, 477 s | 1 missing, 203 s |
| 0638 (BGA) | 3 missing, 1,343 s | 3 missing, 526 s |

- **The breakout is only as good as the small board's result.** Where the small board is one
  connection short, every one of the 21 settings on the full board inherits that miss (0588: all
  21 at exactly 1 missing). In the second check the small board of 0588 was completed by 1 of its
  21 settings, so "complete, all 21" there was partly luck.
- **The time is real.** Every board is quicker, with the small boards' time counted.
- **The dense test finds more than the one chip.** On 0583 it also took a connector and three
  resistor packs, and their windows joined the chip's; on 0638 two windows covered seven parts.
- One fault found and fixed while doing it: a breakout cut at the window's edge can end beside a
  pad of its own net, copper on copper, with the track's end outside the pad; KiCad reads that as
  unconnected. Such an end is drawn back and the board's routing makes the last of the way.

What follows from the first point: holding the breakouts in every setting is too rigid. So, as
section 6 has it, only some settings route from them.

### Every third setting (built the same day)

`--breakout 1`: settings 2, 5, 8, 11, 14, 17 and 20 route the board with the breakouts on it,
the other fourteen the board as it is; the best of all is kept (`--breakout 2`: every setting,
for measuring). Every third because the settings routed from one breakout differ little in what
they leave missing, and because, over 250 pool boards that some setting completes, any two
thirds of the settings still complete 249.

| Board | As it is | Every setting from the breakouts | Every third |
|---|---|---|---|
| 0482 | 1 missing, 71 s | complete, 28 s | complete, 31 s |
| 0583 | 2 missing, 230 s | 1 missing, 192 s | 1 missing, 369 s |
| 0588 | 1 missing, 477 s | 1 missing, 203 s | 1 missing, 565 s |

- The connections are the same as with every setting on the breakouts, and never worse than the
  board as it is: the mix does what it is for.
- **The time is lost where nothing completes.** The fourteen plain settings then go on to the
  slow repair stage as they always did, and the small board's own time comes on top: 0583 and
  0588 take longer than the board as it is. Where a setting from the breakouts completes the
  board (0482), it is as quick as before.

Open after this: whether the plain settings should still go to the repair stage when settings
from the breakouts are already ahead of them; and how much of the small board's time (its own 21
settings and repair) is needed.

### Only when the board has shown it needs them (built the same day, in place of every third)

Michael: detect when it is dense and do it only then, not every third time. From the pool's
records (259 boards, routed as they are):

| | Boards | No setting completes |
|---|---|---|
| With a dense part | 154 | 9 |
| Without one | 105 | 0 |

Every board the plain routing fails has a dense part, and 145 boards with one route without
help, 72 of them by all 21 settings. No number read off the board beforehand tells the 9 from
the 145: pins leaving the part against the room round it, pads per area, the nets on dense
parts (25 or more catches the 9 and 90 of the 145), or that with those nets per area (the 9 and
77 of the 145). So the detector is the outcome:

1. Every setting routes the board as it is.
2. If one completes it, that is the result, as without breakouts and in the same time.
3. If none does and the board has a dense part, the breakouts are made then, the settings
   `with_breakout` names (every third: they differ little) route from them, and the best of all
   is kept.

`--breakout 2` makes the breakouts first and routes every setting from them, for measuring.

| Board | As it is | `--breakout 1` |
|---|---|---|
| 0482 | 1 missing, 71 s | complete, 39 s |
| 0583 | 2 missing, 230 s | 1 missing, 410 s |
| 0588 | 1 missing, 477 s | 1 missing, 703 s |
| 0440 (some setting completes it) | complete, 194 s | complete, 200 s, no breakout made |

A board that completes today is untouched. A board that does not is never left with more
missing, and where the breakouts complete it it is quicker (no repair stage); where they do not,
it pays for the plain settings, the windows and the repair stage, and takes longer. The two open
points above (the plain settings' repair when settings from the breakouts are ahead; the small
board's own cost) are where that time is.

### The two time savers (2026-12-05)

Where the breakouts did not complete the board either, the time went to two things, and both
are cut now.

1. **The repair on runs the breakouts are ahead of.** After the first stage, a run of the board
   as it is goes on to the repair only if no run from the breakouts stands ahead of it (fewer
   connections missing); a run level with the best of them still goes on (`tries::for_repair`).
   Its line says "left as it stood: the breakouts are ahead". On 0588 the 21 plain runs took 100
   to 270 s each with the repair and none came out ahead of the seven from the breakouts, at 9
   to 17 s each.
2. **The window's own repair.** A window is routed by the 21 settings without the repair. A net
   the window leaves unconnected is not lost: it gets no breakout, or part of one, and the
   board's own runs route it and repair round it. With the repair, a window no setting
   completed sent all 21 through it (0588: 171 s; 0638's first window: 303 s), and the setting
   kept on 0588, 0583 and 0638 was not one the repair had bettered. The windows' results are the
   same without it on the three boards routed: 0482 complete, 0583 and 0588 one missing.

| Board | As it is | `--breakout 1` before | Now |
|---|---|---|---|
| 0482 | 1 missing, 71 s | complete, 39 s | complete, 37 s |
| 0583 | 2 missing, 230 s | 1 missing, 410 s | 1 missing, 164 s |
| 0588 | 1 missing, 477 s | 1 missing, 703 s | 1 missing, 358 s |

KiCad's DRC judging, no rule broken; one run each. The windows now take 57 s (0583) and 61 s
(0588). What is left on 0588 is the first stage of the board as it is (its slowest run 187 s),
which has to be run to know the board needs breakouts at all.

**What this does NOT do.** It gives up a plain run that the repair would have completed, on a
board whose breakouts are ahead after the first stage and still do not complete it. How often:
of the 260 boards of the hard pool, the repair alone completed one (0601), and 251 were
completed by the first stage.

That board, 0601, came back from this check with a clearance KiCad faulted, and the cause was
not the breakouts: one of its parts has a clearance set on the footprint (0.127 mm on a board
of 0.1), and the export read a pad's own clearance but not its footprint's. Fixed in the
export, with a test board in `tools/test_cli.py`; 0601 is then completed by a setting as it is
(156 s, no breakout made, KiCad's DRC clean).

### The via shrunk to fit (2026-12-05)

Built as decided (decision 1), behind `--via-shrink 1`, off by default.

- Where a net's own via does not fit, the largest smaller one that does is taken, down from the
  class's size in steps of 0.1 mm, on the class's own hole. The router judges a via by a grid
  per size, so "the largest that fits" is the largest of those steps; the last step is the
  smallest that may be made.
- The smallest that may be made: the larger of the board's least via (or a rule's) and the hole
  with the least ring round it. The least ring is the board's own, which `--fab` has already
  raised to the maker's before the board is read, or `--via-ring` (mm) where that is more.
- Nothing names a ring: no via is shrunk, and the report says what would allow it.
- A smaller size costs a little more than the class's in the search (`--shrink-cost`, per step),
  so the class's size is taken wherever a way has room for it. Each shrunk via is listed in the
  report (`router.shrunk_vias`).
- While nets are still being argued over, a via that another net is in the way of at its class's
  size and not at a smaller one is drawn at the smaller one. The tidy routes each net again on
  the settled board, so such a via goes back to the class's size wherever that then fits.

It does NOT: pick a size between the steps; shrink a via a rule sizes; shrink the vias that
stitch a pour; and the account of why a connection is missing still reckons with the class's
via alone. A run with it holds a few more grids in memory than the estimate counts.

The four PCBWorld boards all name a least ring of 0, so on them nothing shrinks unless a ring is
named by hand. With `--breakout 1 --via-shrink 1 --via-ring 0.1`, one run each, KiCad's DRC
judging, no rule broken:

| Board | `--breakout 1` | With the via shrunk to fit | Vias shrunk in the result |
|---|---|---|---|
| 0482 | complete, 37 s | complete, 21 s, as it is (no breakout made) | 4 of 31 |
| 0583 | 1 missing, 164 s | complete, 175 s | none |
| 0588 | 1 missing, 358 s | 1 missing, 328 s | 3 of 60 (two of 0.7, one of 0.6) |
| 0638 | 3 missing, 1,062 s | 2 missing, 1,012 s | none |

On 0583 and 0638 no via is smaller than its class's in the result: what changed there is the
arguing along the way (the fifth point above), not a via that fits where the class's did not.
On 0638 a ring of 0.1 mm allows a 0.5 mm via, the size its designer put between U1's balls
(0.8 mm pitch, 0.33 mm pads). There it has 0.401 mm to the nearest ball where 0.400 is needed:
it fits by a thousandth of a millimetre at one exact point, and Plumb keeps 0.01 mm in hand, so
it is not taken. 0588 cannot be completed at all (one of its pads lies outside the outline).

With the ring a maker allows instead (`--via-ring 0.05`, JLCPCB's: 0.4 mm at the least on the
0.3 mm hole), **0638 is complete**: 338 s, KiCad's DRC clean, and 19 of the 21 settings complete
it as it is, so no breakout is made. 7 of its 89 vias are shrunk, every one of them 0.4 mm and
under U1; the other 82 are the class's 0.6 mm. Before this no setting had completed that board
(3 missing at best, over 1,000 s).
