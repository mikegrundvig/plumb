//! Placement: parts moved as a constraints file allows (`constraints.rs`)
//! until the board routes clean, and, if asked, the outline made as small as
//! it can be while it still does.
//!
//! Two stages at each size. First the fast one (`anneal.rs`): one simulated
//! annealing chain a thread, from the start and from random scatters of it,
//! each trying a few hundred thousand legal moves scored without routing
//! (pads with no lane out first, then room round each part, decaps at their
//! pins, wire length and crossings); each chain's best is routed and the best
//! of those kept. Then rounds of candidates judged by the router itself (one
//! run each, several at once), the router's report of why connections are
//! missing steering the moves: a part it names is moved the way it says,
//! parts beside a congested place are pushed away from it. A candidate is first made legal
//! by building it up: fixed parts where they are, edge parts along their
//! edge, groups whole, parts held near a pad within reach of it, then the
//! rest largest first, each at the free spot nearest where it is wanted.
//! Legal means every courtyard on the board (an edge part may hang over its
//! own edge, as on the input), every pad clear of the edge, and no two
//! courtyards overlapping unless they already did on the input and keep
//! their places together (a fixed block, a group).
//!
//! A footprint's pads, courtyard and the drawings, mask openings and
//! keep-outs it owns move with it, turned the way KiCad turns them. Zones
//! and keep-outs drawn to the outline's right or bottom edge follow it when
//! the outline shrinks (its top-left corner stays where it is).

use crate::constraints::{Constraints, Side};
use crate::geom::P;
use crate::model::*;
use crate::{run, setup};
use std::collections::HashMap;
use std::sync::Mutex;

pub mod anneal;
pub mod blockers;

/// A rotation in [0, 360): KiCad reports 270 as -90.
pub fn norm(deg: f64) -> f64 {
    let d = deg.rem_euclid(360.0);
    if (d - 360.0).abs() < 1e-9 {
        0.0
    } else {
        d
    }
}

/// KiCad's sense of rotation (measured on pcbnew 10.0.8, 2026-11-29): a
/// point (x, y) turned by `deg` is (x cos + y sin, -x sin + y cos).
pub fn turn(p: P, deg: f64) -> P {
    let (s, c) = deg.to_radians().sin_cos();
    [p[0] * c + p[1] * s, -p[0] * s + p[1] * c]
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Pose {
    pub at: P,
    pub rot: f64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Fixed,
    /// Held at its distances from its two nearest edges of the board's body.
    Corner,
    /// On an outline feature beyond the body (a breakaway tab): moves with it.
    Follow,
    /// This side of the part (its own, unturned) faces out on some edge.
    Facing(Side),
    Edge(Side),
    Group(usize),
    Free,
}

/// The ways a first placement is looked for: all of them; all but the last (the squeeze from a
/// larger board); the last alone.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ways {
    All,
    Quick,
    Last,
}

/// A distance as said beside the limit it broke: to a tenth of a millimetre, or to a hundredth
/// where a tenth would print the limit itself ("3.0 mm ... its `within` is 3" read as no failure).
fn shown_against(d: f64, limit: f64) -> String {
    if format!("{d:.1}") == format!("{limit:.1}") { format!("{d:.2}") } else { format!("{d:.1}") }
}

/// Where the outline's anchored sides are, and what lies within this of
/// one follows it.
const ANCHOR: f64 = 1.0;
/// The most a facing part's courtyard is put past the edge unasked, to bring its body flush,
/// where that is more than the body's own depth (a courtyard that runs further past the body
/// than the body is deep is a drawing to look at, not a margin).
const FLUSH_MOST: f64 = 2.0;
/// A pin label's size, for the room a connector keeps for its labels: mm a letter along the
/// text (at the 1 mm height a maker's least silkscreen text comes to), the gap from the
/// courtyard, and the most letters of a net's name a label holds (as `tools/kicad_silk.py`).
const LABEL_LETTER: f64 = 1.0;
const LABEL_GAP: f64 = 0.3;
const LABEL_LONGEST: usize = 10;
/// Courtyard size assumed round the pads of a footprint that has none.
const NO_COURTYARD: f64 = 0.25;

pub struct Placer<'a> {
    input: &'a Board,
    /// For the review that ranks complete candidates.
    intent: Constraints,
    base: Board,
    kind: Vec<Kind>,
    groups: Vec<Vec<usize>>,
    /// (footprint, board pad index, within mm)
    near: Vec<(usize, usize, f64)>,
    /// For each of `near`: every pad its number names (a SOT-223's pin 2 is the middle pin and
    /// the tab). The distance is to the nearest of them.
    near_pads: Vec<Vec<usize>>,
    /// The pads of each `near`'s part that its distance is measured from.
    near_from: Vec<Vec<usize>>,
    /// Per `near`: the held part has no spot within its `within` clear of the pin labels' room of
    /// the part it is held to (then it may stand in that room).
    near_tight: Vec<bool>,
    /// The first placement found (or refused) at each size asked so far: asking twice is one search.
    first_memo: std::sync::Mutex<Vec<((f64, f64), Result<Vec<Pose>, String>)>>,
    /// Pairs of parts kept apart (`[[apart]]`): the two, the lower first, and how far.
    apart: Vec<(usize, usize, f64)>,
    /// Whether a part is in any such pair.
    apart_any: Vec<bool>,
    /// For a connector whose pins are to be labelled: the room the labels take beside it, boxes
    /// in the part's own frame (from its origin, unturned). Other parts keep out of it.
    label_room: Vec<Vec<[f64; 4]>>,
    /// The part of `label_room` that is for a `[[label]]`'s word (always its last entry).
    word_rooms: Vec<Option<[f64; 4]>>,
    /// Each part's body as its fabrication layer draws it, a box in the part's own frame
    /// (from its origin, unturned); none drawn: None.
    body_rel: Vec<Option<[f64; 4]>>,
    /// For a facing part: the one edge it is to face out on, where the intent names one.
    facing_on: Vec<Option<Side>>,
    /// For a part fixed where it is: whether it stood on the board, its pads clear of the edge,
    /// at the input's size (`held_on`).
    fixed_in: Vec<bool>,
    rotations: Vec<Vec<f64>>,
    /// Points of each footprint's courtyard, relative to its origin, unturned.
    court: Vec<Vec<P>>,
    /// The same as polygons, for the real overlap test.
    court_polys: Vec<Vec<Vec<P>>>,
    /// Each part's courtyard on the side it is not on (most have none).
    court_other: Vec<Vec<Vec<P>>>,
    /// Each edge part's overhang, if the intent file gives one.
    overhang: Vec<Option<f64>>,
    /// Parts the input left off the board (a board built from a circuit).
    fresh: Vec<bool>,
    /// Each small decoupling cap's IC power pin (a board pad), as the review
    /// pairs them: where a fresh placement starts it. (Seeding every small
    /// support part at its pin too ringed the TMC2209 with parts and blocked
    /// its outgoing nets: 2 then 6 missing on the agent's board, 2026-11-29.)
    decap_pin: Vec<Option<usize>>,
    /// Each footprint's pads (board indices), and each pad's points relative
    /// to its footprint, unturned, for the edge check.
    pads_of: Vec<Vec<usize>>,
    pad_pts: Vec<Vec<P>>,
    /// The input outline's box, and each edge part's distance from its edge.
    outline: [f64; 4],
    edge_dist: Vec<f64>,
    allowed: Vec<(usize, usize)>,
    by_ref: HashMap<String, usize>,
    /// Router options for every candidate (from `place`'s command line).
    router_args: Vec<String>,
    /// Annealing moves per chain before routing (0: none, the old search).
    anneal_moves: usize,
    /// When the search must stop and return its best (the time budget).
    deadline: Option<std::time::Instant>,
    /// The same counted in routed candidates, which is the same on any
    /// machine and under any load; how many have been routed; and how many
    /// run at once (the search is as wide whatever that is).
    budget: Option<usize>,
    spent: std::sync::atomic::AtomicUsize,
    workers: usize,
    /// The outline is not a plain rectangle (a tab, a notch, a cut-out): it is
    /// kept as drawn, parts are held inside its real shape, and the board is
    /// not resized.
    shaped: bool,
    /// Which ways the first placement is looked for (`ways`).
    ways: Ways,
    /// The body's right and bottom edges: outline beyond them (a tab, a
    /// breakaway) moves with them when the board is resized, and the parts
    /// on it too. For a plain rectangle, its own right and bottom edges.
    cut: P,
    /// Each corner part: (on the right?, distance from that side, on the
    /// bottom?, distance from that side), from its origin.
    corner_off: Vec<Option<(bool, f64, bool, f64)>>,
    /// Keep-outs drawn on the board that move with a part (index, part):
    /// the part whose courtyard covers the largest share of it, a quarter or
    /// more (a module's antenna keep-out).
    adopted: Vec<(usize, usize)>,
    /// A tab may slide along its edge: per axis (0: a tab below the body,
    /// sliding in x; 1: a tab to its right, sliding in y) the part whose
    /// place says how far, each tab part's axis, and the tab's extent along
    /// its axis on the input.
    slide_lead: [Option<usize>; 2],
    slide_axis: Vec<Option<usize>>,
    slide_span: [[f64; 2]; 2],
    /// Each facing part's gap from its courtyard's outward side to the edge
    /// (negative: hanging past it).
    facing_gap: Vec<f64>,
    /// Each part's holes (a pin's pad, or a bare hole drawn round) and its
    /// pads on the side it is not on (a card-edge connector's far row),
    /// relative to its origin, unturned: what a part on the other side must
    /// keep clear of, the leads and pegs that pass through the board and the
    /// copper that is on that side already.
    holes: Vec<Vec<Vec<P>>>,
    /// An edge part's rotation when [[rotations]] gives it one, instead of
    /// the input's (a part from a circuit comes in at 0).
    start_rot: Vec<Option<f64>>,
    /// What setup changed from what the intent file asked, one line each
    /// (an overhang that would put pads within the edge clearance).
    pub notes: Vec<String>,
    /// Called with each size that comes out complete, so the caller can keep
    /// it: a search stopped partway must not lose what it had (a trial run's
    /// killed `place` kept nothing, 2026-12-02).
    on_complete: Option<Box<dyn Fn(&Placer, &[Pose], f64, f64) + Send + Sync + 'a>>,
}

#[derive(Clone, Copy, Debug)]
pub struct StudyRun {
    pub missing: usize,
    pub broken: usize,
    pub vias: usize,
    pub track_mm: f64,
    pub secs: f64,
    /// Missing connections by cause: placement, congestion, missed.
    pub causes: [usize; 3],
}

pub struct StudyRow {
    pub label: String,
    /// The annealer's score of the placement, and its parts.
    pub cost: f64,
    pub terms: anneal::Terms,
    pub runs: [StudyRun; 2],
}

/// What a placement came to.
pub struct Placed {
    pub poses: Vec<Pose>,
    pub w: f64,
    pub h: f64,
    pub out: Output,
    pub complete: bool,
    /// Each size tried: width, height, whether it routed complete, the
    /// connections still missing at best, candidates routed there.
    pub tried: Vec<(f64, f64, bool, usize, usize)>,
    /// Why the search stopped before it was through, if it did (the time
    /// budget): the result is the best found by then.
    pub stopped: Option<String>,
}

/// A size smaller than one that routed complete is given up at once when the
/// best of its annealed short list still leaves this many connections missing
/// (the stepper, clock boards: a best of 0 always came complete, 1 half the
/// time, 2 or 3 not in three tries; but a stepper size whose list came 1 one
/// run and 2 the next, the draws differing, came complete: 2 gave up a size
/// that would have routed; 2026-11-30).
const GIVE_UP: usize = 3;

/// At such a size, the routed rounds stop after this many without a strictly
/// better candidate (every size that came complete did so within three).
const STALL: usize = 2;

struct Rng(u64);

/// The box round a hole: a slot from one end to the other (a round hole: both ends its centre),
/// `r` out all round; turned with the slot, so a slanted one gets no more room than it takes.
fn hole_box(ends: [P; 2], r: f64) -> Vec<P> {
    let [a, b] = ends;
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let len = (dx * dx + dy * dy).sqrt();
    let (ux, uy) = if len > 1e-9 { (dx / len, dy / len) } else { (1.0, 0.0) };
    let (nx, ny) = (-uy, ux);
    vec![
        [a[0] - ux * r + nx * r, a[1] - uy * r + ny * r],
        [b[0] + ux * r + nx * r, b[1] + uy * r + ny * r],
        [b[0] + ux * r - nx * r, b[1] + uy * r - ny * r],
        [a[0] - ux * r - nx * r, a[1] - uy * r - ny * r],
    ]
}

impl Rng {
    fn next(&mut self) -> u64 {
        // splitmix64
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    fn range(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * self.unit()
    }
    fn pick(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

/// How far apart two courtyards must be: KiCad's DRC calls courtyards that
/// only touch "overlapping" (U2 and C3 sharing an edge line on the agent's
/// board, 0 mm2 in common, flagged; 2026-11-29).
const COURT_GAP: f64 = 0.005;

fn overlap(a: &[f64; 4], b: &[f64; 4]) -> bool {
    a[0] < b[2] + COURT_GAP && b[0] < a[2] + COURT_GAP && a[1] < b[3] + COURT_GAP && b[1] < a[3] + COURT_GAP
}

impl<'a> Placer<'a> {
    pub fn new(input: &'a Board, c: &Constraints) -> Result<Placer<'a>, String> {
        if input.footprints.is_empty() {
            return Err("the board has no footprints to place (an export from before placement existed?)".into());
        }
        if !input.regions.is_empty() {
            return Err("the board's custom rules test areas or courtyards, and those answers are worked out for where the parts are now: placing would break them, so nothing was placed".into());
        }
        let n = input.footprints.len();
        let by_ref: HashMap<String, usize> = input.footprints.iter().enumerate().map(|(k, f)| (f.reference.clone(), k)).collect();
        let find = |r: &str| by_ref.get(r).copied().ok_or_else(|| format!("the intent file names {r}, which is not on the board"));
        let mut kind = vec![Kind::Free; n];
        let set = |k: usize, v: Kind, kind: &mut Vec<Kind>| -> Result<(), String> {
            if kind[k] != Kind::Free && kind[k] != v {
                let word = |x: Kind| match x {
                    Kind::Fixed => "fixed where it is ([[fixed]], [[at]], [[grid]], [[keyboard]] or locked on the board)",
                    Kind::Corner => "[[corner]]",
                    Kind::Follow => "on a tab of the outline",
                    Kind::Facing(_) => "[[facing]]",
                    Kind::Edge(_) => "[[edge]]",
                    Kind::Group(_) => "[[group]]",
                    Kind::Free => "free",
                };
                return Err(format!(
                    "{} is named by two constraints that cannot both hold: {} and {}. A part is held one way. For a part on one named edge with a side of it facing out, give [[facing]] that `edge`",
                    input.footprints[k].reference,
                    word(kind[k]),
                    word(v)
                ));
            }
            kind[k] = v;
            Ok(())
        };
        for (k, f) in input.footprints.iter().enumerate() {
            if f.locked {
                kind[k] = Kind::Fixed;
            }
        }
        for f in &c.fixed {
            for r in &f.parts {
                set(find(r)?, Kind::Fixed, &mut kind)?;
            }
        }
        let mut groups = Vec::new();
        for g in &c.group {
            let members: Vec<usize> = g.parts.iter().map(|r| find(r)).collect::<Result<_, _>>()?;
            for &k in &members {
                set(k, Kind::Group(groups.len()), &mut kind)?;
            }
            groups.push(members);
        }
        for e in &c.edge {
            for r in &e.parts {
                set(find(r)?, Kind::Edge(e.side), &mut kind)?;
            }
        }
        let mut facing_on: Vec<Option<Side>> = vec![None; n];
        for fc in &c.facing {
            for r in &fc.parts {
                // The side is named as the footprint is drawn in its library, and a footprint on
                // the back is kept by KiCad with its top and bottom changed over (flipped, then
                // turned): for a part there the other one is meant. Without this a USB socket on
                // the back, `side = "bottom"`, stood with its mouth into the board and its pads at
                // the edge, and nothing said so (an agent's keypad, 2026-12-08).
                let k = find(r)?;
                set(k, Kind::Facing(if input.footprints[k].side != 0 { across(fc.side) } else { fc.side }), &mut kind)?;
                facing_on[k] = fc.edge;
            }
        }
        for r in c.back.iter().flat_map(|p| p.parts.iter()) {
            if input.footprints[find(r)?].side == 0 {
                return Err(format!("[[back]] names {r}, which is on the front of this board: placing never turns a part over (flip it in KiCad, or build the board again from the circuit, where [[back]] puts it there)"));
            }
        }
        // (each corner part, and the corner asked for it: on the right?, at the bottom?)
        let mut corner_parts: Vec<(usize, Option<(bool, bool)>)> = Vec::new();
        for rule in &c.corner {
            if let Some(names) = &rule.corners {
                if names.len() != rule.parts.len() {
                    return Err(format!("[[corner]] names {} parts and {} corners: `corners` gives one corner for each part, in the parts' order", rule.parts.len(), names.len()));
                }
            }
            for (i, r) in rule.parts.iter().enumerate() {
                let asked = match rule.corners.as_ref().map(|names| names[i].as_str()) {
                    None => None,
                    Some("top-left") => Some((false, false)),
                    Some("top-right") => Some((true, false)),
                    Some("bottom-left") => Some((false, true)),
                    Some("bottom-right") => Some((true, true)),
                    Some(other) => return Err(format!("[[corner]] `corners` has \"{other}\" for {r}: a corner is \"top-left\", \"top-right\", \"bottom-left\" or \"bottom-right\"")),
                };
                if let Some(taken) = asked.and_then(|a| corner_parts.iter().find(|x| x.1 == Some(a))) {
                    return Err(format!("[[corner]] `corners` gives {r} the corner {} already has", input.footprints[taken.0].reference));
                }
                corner_parts.push((find(r)?, asked));
            }
        }
        for &(k, _) in &corner_parts {
            set(k, Kind::Corner, &mut kind)?;
        }
        let mut near = Vec::new();
        let mut near_pads: Vec<Vec<usize>> = Vec::new();
        let mut near_from: Vec<Vec<usize>> = Vec::new();
        for nr in &c.near {
            let k = find(&nr.part)?;
            if kind[k] != Kind::Free {
                return Err(format!("{} is held near {}, so it cannot also be fixed, on an edge or in a group", nr.part, nr.to));
            }
            let (r, num) = nr.to.rsplit_once('.').ok_or_else(|| format!("near: {} is not a pad (write it as U2.5)", nr.to))?;
            let pad = input.pads.iter().position(|p| p.reference == r && p.num == num).ok_or_else(|| format!("near: there is no pad {}", nr.to))?;
            near.push((k, pad, nr.within));
            near_pads.push((0..input.pads.len()).filter(|&i| input.pads[i].reference == r && input.pads[i].num == num).collect());
            // measured from the part's pad on that pad's net where it has one (a capacitor held to
            // a supply pin: its supply pad, as the board review's decoupling check measures), else
            // from whichever of its pads is nearest. A capacitor "within 2.5" by its ground pad was
            // 3.8 mm off by the review's measure, and the two reports disagreed (2026-12-06).
            let net = input.pads[pad].net;
            let own: Vec<usize> = (0..input.pads.len()).filter(|&i| input.pads[i].reference == nr.part).collect();
            let same: Vec<usize> = own.iter().copied().filter(|&i| net.is_some() && input.pads[i].net == net).collect();
            near_from.push(if same.is_empty() { own } else { same });
        }
        // (a word for a part the board does not have is an error here, not a silence later)
        for l in &c.label {
            find(&l.part)?;
        }
        for b in &c.no_pour {
            for p in &b.parts {
                find(p)?;
            }
        }
        // parts kept apart: every pair asked for, the furthest where one is asked twice
        let mut apart: Vec<(usize, usize, f64)> = Vec::new();
        for ap in &c.apart {
            if !(ap.at_least.is_finite() && ap.at_least > 0.0) {
                return Err(format!("apart: at_least = {} is not a distance", ap.at_least));
            }
            let these: Vec<usize> = ap.parts.iter().map(|r| find(r)).collect::<Result<_, _>>()?;
            let those: Vec<usize> = ap.from.iter().map(|r| find(r)).collect::<Result<_, _>>()?;
            if these.len() + those.len() < 2 {
                return Err("apart: one part alone is apart from nothing (name more `parts`, or what it is kept `from`)".to_string());
            }
            for (x, &a) in these.iter().enumerate() {
                let others: Vec<usize> = if those.is_empty() { these[x + 1..].to_vec() } else { those.clone() };
                for b in others.into_iter().filter(|&b| b != a) {
                    let pair = (a.min(b), a.max(b));
                    match apart.iter_mut().find(|p| (p.0, p.1) == pair) {
                        Some(p) => p.2 = p.2.max(ap.at_least),
                        None => apart.push((pair.0, pair.1, ap.at_least)),
                    }
                }
            }
        }
        let apart_any: Vec<bool> = (0..n).map(|k| apart.iter().any(|p| p.0 == k || p.1 == k)).collect();
        let mut rotations: Vec<Vec<f64>> = (0..n).map(|k| if kind[k] == Kind::Free { vec![0.0, 90.0, 180.0, 270.0] } else { vec![norm(input.footprints[k].rot)] }).collect();
        // a rotation rule a part's kind would ignore is an error, not a silence
        // (the agent's USB-C, an edge part, came out at 0 with allow = [90], 2026-12-01)
        let mut start_rot: Vec<Option<f64>> = vec![None; n];
        for r in &c.rotations {
            for p in &r.parts {
                let k = find(p)?;
                match kind[k] {
                    Kind::Free => rotations[k] = r.allow.iter().map(|&a| norm(a)).collect(),
                    Kind::Edge(_) if r.allow.len() == 1 => {
                        start_rot[k] = Some(norm(r.allow[0]));
                        rotations[k] = vec![norm(r.allow[0])];
                    }
                    Kind::Edge(_) => return Err(format!("{p} is on an edge, where it keeps one rotation: [[rotations]] may give it one angle, not {} ([[facing]] turns a part to face out by itself)", r.allow.len())),
                    Kind::Facing(_) => return Err(format!("{p} faces out ([[facing]]), which sets its rotation; [[rotations]] cannot also")),
                    _ => return Err(format!("{p} is fixed, in a corner, on a tab or in a group, which keeps its rotation; [[rotations]] cannot turn it")),
                }
            }
        }
        // geometry relative to each footprint, unturned
        let rel = |k: usize, p: P| {
            let f = &input.footprints[k];
            turn([p[0] - f.at[0], p[1] - f.at[1]], -f.rot)
        };
        let mut pads_of: Vec<Vec<usize>> = vec![Vec::new(); n];
        for (i, p) in input.pads.iter().enumerate() {
            if let Some(&k) = by_ref.get(&p.reference) {
                pads_of[k].push(i);
            }
        }
        // a pad's copper, or its hole where it has none (mouse bites, a non-plated hole)
        let pad_corners = |i: usize| -> Vec<P> {
            let p = &input.pads[i];
            let pts: Vec<P> = p.polys.values().flatten().copied().collect();
            match (pts.is_empty(), p.drill) {
                (true, Some([x, y, d])) => hole_box(p.slot.unwrap_or([[x, y], [x, y]]), d / 2.0),
                _ => pts,
            }
        };
        let pad_pts: Vec<Vec<P>> = (0..n).map(|k| pads_of[k].iter().flat_map(|&i| pad_corners(i)).map(|q| rel(k, q)).collect()).collect();
        // each drilled pad's largest copper, else its hole as an octagon round it; and a pad with no
        // hole that is on the far side of the board from its part, as it is there (pw0593's edge
        // connector, pads on both sides: a resistor on the back went across two of them, 2026-12-05)
        let holes: Vec<Vec<Vec<P>>> = (0..n)
            .map(|k| {
                let far = if input.footprints[k].side == 0 { input.layers.saturating_sub(1) } else { 0 };
                pads_of[k]
                    .iter()
                    .filter_map(|&i| {
                        let p = &input.pads[i];
                        let Some([x, y, d]) = p.drill else {
                            let there = p.polys.get(&far.to_string()).filter(|poly| !poly.is_empty() && far != input.footprints[k].side)?;
                            return Some(there.iter().map(|&q| rel(k, q)).collect());
                        };
                        let area = |poly: &Vec<P>| {
                            let b = bbox(poly);
                            (b[2] - b[0]) * (b[3] - b[1])
                        };
                        let shape: Vec<P> = match p.polys.values().max_by(|a, b| area(a).total_cmp(&area(b))) {
                            Some(poly) if !poly.is_empty() => poly.clone(),
                            _ if p.slot.is_some() => hole_box(p.slot.unwrap(), d / 2.0),
                            _ => {
                                let r = d / 2.0 / (std::f64::consts::PI / 8.0).cos();
                                (0..8).map(|j| { let a = j as f64 * std::f64::consts::PI / 4.0 + std::f64::consts::PI / 8.0; [x + r * a.cos(), y + r * a.sin()] }).collect()
                            }
                        };
                        Some(shape.into_iter().map(|q| rel(k, q)).collect())
                    })
                    .collect()
            })
            .collect();
        let court: Vec<Vec<P>> = (0..n)
            .map(|k| {
                // (with what it draws on the other side's courtyard layer: the part's box is the
                // room it takes on either side, and `collide` tells the sides apart)
                let pts: Vec<P> = input.footprints[k].courtyard.iter().chain(&input.footprints[k].courtyard_other).flatten().map(|&q| rel(k, q)).collect();
                if !pts.is_empty() {
                    return pts;
                }
                // none: the pads' box and a margin; no pads either (a drawing: a logo, a barcode):
                // the margin round its own origin, so it has a size and a place like any part (with
                // no points at all its size came out as "inf x inf mm", and no board had room for it)
                if pad_pts[k].is_empty() {
                    return vec![[-NO_COURTYARD, -NO_COURTYARD], [NO_COURTYARD, NO_COURTYARD]];
                }
                let b = bbox(&pad_pts[k]);
                vec![[b[0] - NO_COURTYARD, b[1] - NO_COURTYARD], [b[2] + NO_COURTYARD, b[3] + NO_COURTYARD]]
            })
            .collect();
        // An edge part of a board built from a circuit (it arrives off the board, at the turn its
        // footprint is drawn at) that is given no rotation lies with its longer side along its edge:
        // a row of pins held to an edge came out standing across it, because KiCad draws a pin
        // header upright, and the agent had to know that to add a [[rotations]] (2026-12-06). Not a
        // part that opens to one side (a socket whose pads are at its back: its mouth, not its
        // length, says how it lies, and [[facing]] is for it), nor one near square, nor a part with
        // no pads.
        let off_board = |k: usize| {
            let (a, o) = (input.footprints[k].at, bbox(&input.outline.iter().flatten().copied().collect::<Vec<P>>()));
            !(a[0] >= o[0] && a[0] <= o[2] && a[1] >= o[1] && a[1] <= o[3])
        };
        let mut laid_along: Vec<String> = Vec::new();
        for k in 0..n {
            let Kind::Edge(side) = kind[k] else { continue };
            if start_rot[k].is_some() || !off_board(k) {
                continue;
            }
            let (cb, pb) = (bbox(&court[k]), if pad_pts[k].is_empty() { None } else { Some(bbox(&pad_pts[k])) });
            // (its pads to one side of its body, or of its courtyard where no body is drawn)
            let opens = pb.is_some_and(|p| {
                let body = input.footprints[k].body.map(|b| bbox(&[rel(k, [b[0], b[1]]), rel(k, [b[2], b[1]]), rel(k, [b[2], b[3]]), rel(k, [b[0], b[3]])])).unwrap_or(cb);
                ((body[0] + body[2]) / 2.0 - (p[0] + p[2]) / 2.0).abs().max(((body[1] + body[3]) / 2.0 - (p[1] + p[3]) / 2.0).abs()) >= 0.25
            });
            let (w, h) = (cb[2] - cb[0], cb[3] - cb[1]);
            if opens || pb.is_none() || w.max(h) < 1.5 * w.min(h) {
                continue;
            }
            // how it lies at the turn it has: its length along x (unturned or half a turn) or along y
            let now = norm(input.footprints[k].rot);
            let quarter = (now / 90.0).round() as i64 % 2 != 0;
            let long_along_x = (w > h) != quarter;
            if long_along_x != matches!(side, Side::Top | Side::Bottom) {
                let to = norm(now + 90.0);
                start_rot[k] = Some(to);
                rotations[k] = vec![to];
                laid_along.push(format!("{} is laid with its length along its edge (turned to {to:.0} degrees); a [[rotations]] with one angle sets another", input.footprints[k].reference));
            }
        }
        // Room for a connector's pin labels (`tools/kicad_silk.py` writes them where the silkscreen
        // is tidied): beside the courtyard, on the side nearest each named pin, as long as the
        // longest name there. Without it the parts round a connector stand against it and there
        // is nowhere for the words (a three-pin header with a resistor one side and a switch the
        // other, on a board two thirds empty, 2026-12-05). A connector, here: two pads or more
        // and a reference of J or P. One on an edge keeps its room on the sides that are on the
        // board (a screen's socket along the bottom edge had its labels dropped for want of room
        // on a board with space beside it, 2026-12-06).
        let body_rel: Vec<Option<[f64; 4]>> = (0..n).map(|k| input.footprints[k].body.map(|b| bbox(&[rel(k, [b[0], b[1]]), rel(k, [b[2], b[1]]), rel(k, [b[2], b[3]]), rel(k, [b[0], b[3]])]))).collect();
        let labels = c.board.labels != Some(false);
        // (the side of its own that a facing part, or an edge part at the one turn it keeps, turns
        // toward the board's edge: nothing is written there)
        let outward = |k: usize| -> Option<Side> {
            match kind[k] {
                Kind::Facing(s) => Some(s),
                Kind::Edge(s) => {
                    let rot = start_rot[k].unwrap_or(norm(input.footprints[k].rot));
                    let toward = |side: Side| match side {
                        Side::Left => [-1.0, 0.0],
                        Side::Right => [1.0, 0.0],
                        Side::Top => [0.0, -1.0],
                        Side::Bottom => [0.0, 1.0],
                    };
                    [Side::Left, Side::Right, Side::Top, Side::Bottom].into_iter().find(|own| {
                        let v = turn(toward(*own), rot);
                        (v[0] - toward(s)[0]).abs() < 0.01 && (v[1] - toward(s)[1]).abs() < 0.01
                    })
                }
                _ => None,
            }
        };
        // Room for a word asked for beside a part (`[[label]]`): a strip along one side of its
        // courtyard as long as the word, where the silkscreen step looks first. Without it the
        // parts round a labelled part stand against it, as round a connector (a word for an LED
        // on a board three quarters empty found no clear spot, 2026-12-06).
        let word_room = |k: usize, pin_rooms: &[[f64; 4]]| -> Option<[f64; 4]> {
            let word = c.label.iter().find(|l| l.part == input.footprints[k].reference)?;
            let cb = bbox(&court[k]);
            let long = word.text.chars().count() as f64 * LABEL_LETTER + 0.5;
            let (mid, deep) = ((cb[0] + cb[2]) / 2.0, LABEL_LETTER + 0.8);
            // A connector whose pins are named has the room for those names on the sides its pins
            // run along: its own word then goes at an end, where nothing is written (a terminal's
            // "J2" was kept the strip its pin names were written in, and was the one word asked
            // for and not written, on a board made larger for it; 2026-12-09).
            if !pin_rooms.is_empty() {
                let tall = long.max(cb[3] - cb[1]);
                let wide = long.max(cb[2] - cb[0]);
                let (mx, my) = ((cb[0] + cb[2]) / 2.0, (cb[1] + cb[3]) / 2.0);
                let sides = [
                    (Side::Top, [mx - wide / 2.0, cb[1] - deep, mx + wide / 2.0, cb[1]]),
                    (Side::Bottom, [mx - wide / 2.0, cb[3], mx + wide / 2.0, cb[3] + deep]),
                    (Side::Left, [cb[0] - deep, my - tall / 2.0, cb[0], my + tall / 2.0]),
                    (Side::Right, [cb[2], my - tall / 2.0, cb[2] + deep, my + tall / 2.0]),
                ];
                let clear = |b: &[f64; 4]| !pin_rooms.iter().any(|r| r[0] < b[2] - 1e-6 && b[0] < r[2] - 1e-6 && r[1] < b[3] - 1e-6 && b[1] < r[3] - 1e-6);
                if let Some((_, b)) = sides.iter().find(|(side, b)| outward(k) != Some(*side) && clear(b)) {
                    return Some(*b);
                }
            }
            let long = long.max(cb[2] - cb[0]);
            // (a part whose left or right is toward the board's edge: the strip starts at that
            // side and runs inward, none of it past the edge. Centred, a six-letter word beside a
            // SOT-23 on the left edge ran 1.7 mm off the board, so the part had no spot with its
            // word, on a board near empty; two placements and two checks, 2026-12-08)
            let (x0, x1) = match outward(k) {
                Some(Side::Left) => (cb[0], cb[0] + long),
                Some(Side::Right) => (cb[2] - long, cb[2]),
                _ => (mid - long / 2.0, mid + long / 2.0),
            };
            Some(if outward(k) == Some(Side::Top) { [x0, cb[3], x1, cb[3] + deep] } else { [x0, cb[1] - deep, x1, cb[1]] })
        };
        let pin_label_room = |k: usize| -> Vec<[f64; 4]> {
                let letters: String = input.footprints[k].reference.chars().filter(|c| c.is_ascii_alphabetic()).collect();
                if !labels || !(letters == "J" || letters == "P") || pads_of[k].len() < 2 {
                    return Vec::new();
                }
                let cb = bbox(&court[k]);
                let out = outward(k);
                // the pins that get a label: on a net somebody named
                let named: Vec<(P, usize, usize)> = pads_of[k]
                    .iter()
                    .filter_map(|&i| {
                        let pad = &input.pads[i];
                        let name = &input.nets[pad.net?].name;
                        (!name.is_empty() && !name.starts_with("Net-(") && !name.starts_with("unconnected-")).then_some(())?;
                        Some((rel(k, pad.at?), name.rsplit('/').next().unwrap_or(name).chars().count().min(LABEL_LONGEST), pad.net?))
                    })
                    .collect();
                if named.is_empty() {
                    return Vec::new();
                }
                // pins closer together than a label is tall are never labelled (a USB-C socket's): no
                // room is kept for words that cannot be written
                {
                    let wide = named.iter().map(|q| q.0[0]).fold(f64::MIN, f64::max) - named.iter().map(|q| q.0[0]).fold(f64::MAX, f64::min);
                    let tall = named.iter().map(|q| q.0[1]).fold(f64::MIN, f64::max) - named.iter().map(|q| q.0[1]).fold(f64::MAX, f64::min);
                    let mut along: Vec<f64> = named.iter().map(|q| if wide >= tall { q.0[0] } else { q.0[1] }).collect();
                    along.sort_by(f64::total_cmp);
                    along.dedup_by(|a, b| (*a - *b).abs() < 0.01);
                    if along.windows(2).any(|w| w[1] - w[0] < LABEL_LETTER + 0.24) {
                        return Vec::new();
                    }
                }
                // the labels go on the two sides the pins run along (a row of pins: above or below it),
                // each pin's on the nearer of the two, as the silkscreen step lays them
                let span = |axis: usize| named.iter().map(|q| q.0[axis]).fold(f64::MIN, f64::max) - named.iter().map(|q| q.0[axis]).fold(f64::MAX, f64::min);
                let across = span(0) >= span(1);
                // per side (left, right, top, bottom): the room out from the courtyard, and the pins'
                // extent along it. Two pins on one line across the rows whose names go on one side (a
                // two-row header on an edge: nothing is written past the edge) stand one name beyond
                // the other, and the room is both; two that carry one name have it written once (a
                // breadboard plug's pairs; a header on the bottom edge was shrunk past its names'
                // room, then refused for the pin against the edge, 2026-12-06).
                let mut sides: [Option<(f64, f64, f64)>; 4] = [None; 4];
                let mut lines: Vec<(usize, f64, usize, f64)> = Vec::new();
                for &(q, letters, net) in &named {
                    let mut near = if across { vec![((q[1] - cb[1]).abs(), 2, Side::Top), ((cb[3] - q[1]).abs(), 3, Side::Bottom)] } else { vec![((q[0] - cb[0]).abs(), 0, Side::Left), ((cb[2] - q[0]).abs(), 1, Side::Right)] };
                    near.retain(|x| Some(x.2) != out);
                    near.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
                    let Some(&(_, side, _)) = near.first() else { continue };
                    let (along, long) = (if side < 2 { q[1] } else { q[0] }, letters as f64 * LABEL_LETTER + 0.5);
                    let before: Vec<&(usize, f64, usize, f64)> = lines.iter().filter(|l| l.0 == side && (l.1 - along).abs() < 0.01).collect();
                    if before.iter().any(|l| l.2 == net) {
                        continue;
                    }
                    let stacked: f64 = before.iter().map(|l| l.3 + LABEL_GAP).sum();
                    lines.push((side, along, net, long));
                    let long = stacked + long;
                    sides[side] = Some(match sides[side] {
                        Some((l, lo, hi)) => (l.max(long), lo.min(along), hi.max(along)),
                        None => (long, along, along),
                    });
                }
                let half = LABEL_LETTER * 0.75;
                sides
                    .iter()
                    .enumerate()
                    .filter_map(|(side, s)| {
                        let (long, lo, hi) = (*s)?;
                        Some(match side {
                            0 => [cb[0] - LABEL_GAP - long, lo - half, cb[0], hi + half],
                            1 => [cb[2], lo - half, cb[2] + LABEL_GAP + long, hi + half],
                            2 => [lo - half, cb[1] - LABEL_GAP - long, hi + half, cb[1]],
                            _ => [lo - half, cb[3], hi + half, cb[3] + LABEL_GAP + long],
                        })
                    })
                    .collect()
        };
        let pin_rooms: Vec<Vec<[f64; 4]>> = (0..n).map(pin_label_room).collect();
        let word_rooms: Vec<Option<[f64; 4]>> = (0..n).map(|k| word_room(k, &pin_rooms[k])).collect();
        let label_room: Vec<Vec<[f64; 4]>> = (0..n)
            .map(|k| {
                let mut rooms = pin_rooms[k].clone();
                rooms.extend(word_rooms[k]);
                rooms
            })
            .collect();
        let court_polys: Vec<Vec<Vec<P>>> = (0..n)
            .map(|k| {
                let polys: Vec<Vec<P>> = input.footprints[k].courtyard.iter().filter(|r| r.len() >= 3).map(|r| r.iter().map(|&q| rel(k, q)).collect()).collect();
                if !polys.is_empty() {
                    return polys;
                }
                let b = bbox(&court[k]);
                vec![vec![[b[0], b[1]], [b[2], b[1]], [b[2], b[3]], [b[0], b[3]]]]
            })
            .collect();
        let court_other: Vec<Vec<Vec<P>>> = (0..n).map(|k| input.footprints[k].courtyard_other.iter().filter(|r| r.len() >= 3).map(|r| r.iter().map(|&q| rel(k, q)).collect()).collect()).collect();
        let mut overhang: Vec<Option<f64>> = vec![None; n];
        for e in &c.edge {
            for r in &e.parts {
                overhang[find(r)?] = e.overhang;
            }
        }
        let outline = bbox(&input.outline.iter().flatten().copied().collect::<Vec<P>>());
        // off the board on the input: placed from scratch
        let fresh: Vec<bool> = (0..n)
            .map(|k| {
                let a = input.footprints[k].at;
                !(a[0] >= outline[0] && a[0] <= outline[2] && a[1] >= outline[1] && a[1] <= outline[3])
            })
            .collect();
        // small decoupling caps (as the review knows them: a two-pad C part no
        // bigger than an 0805 from a rail to ground) each paired with an IC power
        // pin on its rail, one cap a pin while there are pins
        let mut decap_pin: Vec<Option<usize>> = vec![None; n];
        {
            let rails = &c.review.rails;
            let area = |k: usize| {
                let b = bbox(&court[k]);
                (b[2] - b[0]) * (b[3] - b[1])
            };
            let digit_after = |r: &str, pre: &str| r.starts_with(pre) && r[pre.len()..].chars().next().map(|ch| ch.is_ascii_digit()).unwrap_or(false);
            let mut caps: Vec<(usize, usize)> = Vec::new(); // (cap, rail net)
            for k in 0..n {
                let r = &input.footprints[k].reference;
                if !digit_after(r, "C") || pads_of[k].len() != 2 || area(k) > 17.0 {
                    continue;
                }
                let nets: Vec<Option<usize>> = pads_of[k].iter().map(|&i| input.pads[i].net).collect();
                let name = |x: Option<usize>| x.map(|i| input.nets[i].name.as_str()).unwrap_or("");
                for (a, b) in [(0, 1), (1, 0)] {
                    if crate::review::is_ground(name(nets[b])) && !crate::review::is_ground(name(nets[a])) && nets[a].is_some_and(|x| crate::review::supply_net(input, x, rails)) {
                        caps.push((k, nets[a].unwrap()));
                    }
                }
            }
            let mut ics: Vec<usize> = (0..n).filter(|&k| { let r = &input.footprints[k].reference; (digit_after(r, "U") || digit_after(r, "IC")) && pads_of[k].len() >= 3 }).collect();
            ics.sort_by_key(|&k| std::cmp::Reverse(pads_of[k].len()));
            let pins: Vec<usize> = ics.iter().flat_map(|&k| pads_of[k].iter().copied()).filter(|&i| input.pads[i].net.map(|x| caps.iter().any(|c| c.1 == x)).unwrap_or(false) && crate::review::supply_pin(input, &input.pads[i])).collect();
            let mut taken = vec![false; pins.len()];
            for &(cap, rail) in &caps {
                let free = pins.iter().enumerate().find(|(j, &i)| !taken[*j] && input.pads[i].net == Some(rail));
                let pick = free.map(|(j, &i)| { taken[j] = true; i }).or_else(|| pins.iter().copied().find(|&i| input.pads[i].net == Some(rail)));
                decap_pin[cap] = pick;
            }
        }
        // a plain rectangle: one ring, every corner on its box, its area the box's
        let ring_pts: Vec<P> = input.outline.iter().flatten().copied().collect();
        let area = |r: &Vec<P>| (0..r.len()).map(|i| { let (a, b) = (r[i], r[(i + 1) % r.len()]); a[0] * b[1] - b[0] * a[1] }).sum::<f64>().abs() / 2.0;
        let on_box = ring_pts.iter().all(|q| (q[0] - outline[0]).abs() < 1e-6 || (q[0] - outline[2]).abs() < 1e-6 || (q[1] - outline[1]).abs() < 1e-6 || (q[1] - outline[3]).abs() < 1e-6);
        let shaped = !(input.outline.len() == 1 && on_box && (area(&input.outline[0]) - (outline[2] - outline[0]) * (outline[3] - outline[1])).abs() < 1e-3);
        let cut = if shaped { body_edges(&input.outline, &outline) } else { Some([outline[2], outline[3]]) };
        let resized = c.board.shrink || c.board.width.map(|w| (w - (outline[2] - outline[0])).abs() > 1e-6).unwrap_or(false) || c.board.height.map(|h| (h - (outline[3] - outline[1])).abs() > 1e-6).unwrap_or(false);
        if shaped && cut.is_none() && resized {
            return Err("the board's outline has no straight right and bottom edge to resize by (a round or irregular board): place keeps it as drawn (leave [board] width, height and shrink out)".into());
        }
        let cut = cut.unwrap_or([outline[2], outline[3]]);
        // parts on an outline feature beyond the body (a tab) move with it
        if shaped {
            for k in 0..n {
                if !matches!(kind[k], Kind::Free | Kind::Fixed) {
                    continue;
                }
                let b = bbox(&court[k].iter().map(|&q| add(input.footprints[k].at, turn(q, norm(input.footprints[k].rot)))).collect::<Vec<P>>());
                let m = centre(&b);
                let on = m[0] >= outline[0] && m[0] <= outline[2] && m[1] >= outline[1] && m[1] <= outline[3];
                if on && (m[0] > cut[0] + 1e-6 || m[1] > cut[1] + 1e-6) {
                    kind[k] = Kind::Follow;
                }
            }
        }
        // corner parts: their distances from the two nearest body edges (or
        // flush in the corners, in the order listed, if off the board)
        let mut corner_off: Vec<Option<(bool, f64, bool, f64)>> = vec![None; n];
        // (the corners asked for by name are not handed to a part that names none)
        let mut free: Vec<(bool, bool)> = [(false, false), (true, false), (false, true), (true, true)].into_iter().filter(|c| !corner_parts.iter().any(|x| x.1 == Some(*c))).collect();
        let any_asked = corner_parts.iter().any(|x| x.1.is_some());
        for (i, &(k, asked)) in corner_parts.iter().enumerate() {
            let f = &input.footprints[k];
            let rel = bbox(&court[k].iter().map(|&q| turn(q, norm(f.rot))).collect::<Vec<P>>());
            let a = f.at;
            let on = a[0] >= outline[0] && a[0] <= cut[0] && a[1] >= outline[1] && a[1] <= cut[1];
            corner_off[k] = Some(if on && asked.is_none() {
                let right = cut[0] - a[0] < a[0] - outline[0];
                let bottom = cut[1] - a[1] < a[1] - outline[1];
                (right, if right { cut[0] - a[0] } else { a[0] - outline[0] }, bottom, if bottom { cut[1] - a[1] } else { a[1] - outline[1] })
            } else {
                let (right, bottom) = match asked {
                    Some(c) => c,
                    // (with no corner named anywhere: by the part's place in the list, as ever)
                    None if !any_asked => {
                        if i >= 4 {
                            return Err(format!("{} is a corner part off the board, and the four corners are taken", f.reference));
                        }
                        (i % 2 == 1, i >= 2)
                    }
                    None => {
                        if free.is_empty() {
                            return Err(format!("{} is a corner part off the board, and the four corners are taken", f.reference));
                        }
                        free.remove(0)
                    }
                };
                (right, if right { rel[2] } else { -rel[0] }, bottom, if bottom { rel[3] } else { -rel[1] })
            });
        }
        let edge_dist: Vec<f64> = (0..n)
            .map(|k| {
                let a = input.footprints[k].at;
                match kind[k] {
                    Kind::Edge(Side::Top) => a[1] - outline[1],
                    Kind::Edge(Side::Bottom) => cut[1] - a[1],
                    Kind::Edge(Side::Left) => a[0] - outline[0],
                    Kind::Edge(Side::Right) => cut[0] - a[0],
                    _ => 0.0,
                }
            })
            .collect();
        let mut base = input.clone();
        base.tracks.clear();
        base.vias.clear();
        // board keep-outs that belong to a part: the one whose courtyard covers most of it, a quarter or more
        let mut adopted: Vec<(usize, usize)> = Vec::new();
        for (i, z) in input.keepouts.iter().enumerate() {
            if z.owner.is_some() || z.poly.len() < 3 {
                continue;
            }
            let kb = bbox(&z.poly);
            let area = (kb[2] - kb[0]) * (kb[3] - kb[1]);
            let mut best: Option<(usize, f64)> = None;
            for k in 0..n {
                if fresh[k] {
                    continue;
                }
                let f = &input.footprints[k];
                let cb = bbox(&court[k].iter().map(|&q| add(f.at, turn(q, norm(f.rot)))).collect::<Vec<P>>());
                let (x, y) = (kb[2].min(cb[2]) - kb[0].max(cb[0]), kb[3].min(cb[3]) - kb[1].max(cb[1]));
                if x > 0.0 && y > 0.0 && best.map(|b| x * y > b.1).unwrap_or(true) {
                    best = Some((k, x * y));
                }
            }
            if let Some((k, _)) = best.filter(|b| area > 0.0 && b.1 >= area * 0.25) {
                base.keepouts[i].owner = Some(input.footprints[k].reference.clone());
                adopted.push((i, k));
            }
        }
        let mut placer = Placer { input, intent: c.clone(), router_args: Vec::new(), anneal_moves: 0, deadline: None, budget: None, spent: std::sync::atomic::AtomicUsize::new(0), workers: usize::MAX, shaped, ways: Ways::All, cut, corner_off, adopted, slide_lead: [None, None], slide_axis: vec![None; n], slide_span: [[0.0; 2]; 2], facing_gap: vec![0.0; n], start_rot, notes: Vec::new(), on_complete: None, holes, base, kind, groups, near, near_pads, near_from, near_tight: Vec::new(), first_memo: std::sync::Mutex::new(Vec::new()), apart, apart_any, label_room, word_rooms, body_rel, facing_on, fixed_in: vec![false; n], rotations, court, court_polys, court_other, overhang, fresh, decap_pin, pads_of, pad_pts, outline, edge_dist, allowed: Vec::new(), by_ref };
        placer.notes.extend(laid_along);
        // A power pin's capacitor held further than the review looks: said before the placement,
        // not by the review after it (a `within` raised to 3.5 on the check's own advice passed
        // the next check in silence, and the placed board was warned of at 3.26 mm; 2026-12-09).
        let limit = placer.intent.review.decap_within;
        for &(d, pad, within) in &placer.near {
            let power_pin = placer.decap_pin[d].is_some_and(|pin| placer.input.pads[pin].net == placer.input.pads[pad].net && placer.input.pads[pin].reference == placer.input.pads[pad].reference);
            // (not where another capacitor is held within the limit of the same pin: a 10 uF held
            // at 5 mm beside the 100 nF held at 2.5 is the pin's second, and no warning follows)
            let has_one = placer.near.iter().any(|&(e, other, w)| e != d && other == pad && w <= limit + 1e-9 && placer.decap_pin[e].is_some());
            if power_pin && within > limit + 1e-9 && !has_one {
                let (cap, pin) = (placer.reference(d).to_string(), format!("{}.{}", placer.input.pads[pad].reference, placer.input.pads[pad].num));
                // (a pin counted for what is on its net alone is said as that: "a power pin" of a
                // fan controller's timing capacitor went into a report as decoupling; 2026-12-09)
                let what = if placer.input.pads[pad].net.is_some_and(|x| crate::review::supply_by_shape_only(placer.input, x, &placer.intent.review.rails)) { "counted as a supply pin for what is on its net (only that pin and capacitors to ground, as on an internal regulator's pin; a timing or filter capacitor's pin looks the same, and is waved off with [[accept]] rule = \"decoupling_distance\" at the pin)" } else { "a power pin" };
                placer.notes.push(format!("{cap} is held within {within} mm of {pin}, {what}: the review's decoupling check asks a small capacitor within {limit} mm of it, and warns of the placed board where {cap} stands further than that (a `within` of {limit} or less holds it there)"));
            }
        }
        // A part held near a pad far longer than the reach asked: said before the placement, where
        // the hold can be met and so nothing else says it (a resistor "within 12 mm" of a probe's
        // 56 mm pad was met at its middle, in the soil; 2026-12-09). One note a pad.
        let mut long: Vec<(usize, Vec<String>, String)> = Vec::new();
        for &(d, pad, within) in &placer.near {
            let note = placer.long_pad_note(pad, within);
            if note.is_empty() {
                continue;
            }
            let part = format!("{} (within {within} mm)", placer.reference(d));
            match long.iter_mut().find(|l| l.0 == pad) {
                Some(l) => l.1.push(part),
                None => long.push((pad, vec![part], note)),
            }
        }
        for (_, parts, note) in long {
            placer.notes.push(format!("held near a long pad: {}{note}", parts.join(", ")));
        }
        placer.near_tight = (0..placer.near.len()).map(|j| placer.no_spot_clear_of_labels(j)).collect();
        // an edge part the input left off the board (a board built from a
        // circuit): flush on its edge, its courtyard against it
        let poses = placer.input_poses();
        let edge_clear = placer.input.edge_clearance + 0.01;
        for k in 0..n {
            let Kind::Edge(side) = placer.kind[k] else { continue };
            let c = centre(&placer.court_box(k, poses[k]));
            let o = placer.outline;
            let on_board = c[0] >= o[0] && c[0] <= o[2] && c[1] >= o[1] && c[1] <= o[3];
            if on_board && placer.overhang[k].is_none() && placer.start_rot[k].is_none() {
                continue;
            }
            let at0 = Pose { at: [0.0, 0.0], rot: poses[k].rot };
            let (rel, pads) = (placer.court_box(k, at0), placer.pad_box(k, at0));
            let past = placer.overhang[k].unwrap_or(0.0);
            let out = |b: [f64; 4]| match side {
                Side::Top => -b[1],
                Side::Bottom => b[3],
                Side::Left => -b[0],
                Side::Right => b[2],
            };
            // its pads the edge clearance in, whatever the courtyard does (the
            // agent's buttons stood flush, pads 0.245 mm from the edge against
            // a 0.3 mm rule, and KiCad failed the board, 2026-12-01)
            let want = out(rel) - past;
            let least = out(pads) + edge_clear;
            placer.edge_dist[k] = want.max(least);
            // (said from a tenth of a millimetre: "0.06 mm further in than flush" is a note to read
            // about nothing a person could see or a case could feel; 2026-12-09)
            // (an overhang asked for and not given in full is said whatever the shortfall)
            if !pads.iter().any(|v| v.is_nan()) && least > want + if placer.overhang[k].is_some() { 1e-6 } else { 0.1 - 1e-6 } {
                placer.notes.push(format!(
                    "{} stands {:.2} mm further in than {}: its pads keep the board's {:.2} mm edge clearance",
                    placer.reference(k),
                    least - want,
                    if placer.overhang[k].is_some() { "its overhang asks" } else { "flush" },
                    placer.input.edge_clearance
                ));
            }
        }
        // facing parts: the gap as on the input if it stands at an edge facing out there, else flush (or the overhang)
        for fc in &c.facing {
            for r in &fc.parts {
                let k = placer.by_ref[r];
                let p = poses[k];
                let gap = match facing_edge(fc.side, p.rot) {
                    Some(e) if !placer.fresh[k] => {
                        let b = placer.court_box(k, p);
                        let body = [placer.outline[0], placer.outline[1], placer.cut[0], placer.cut[1]];
                        let g = match e {
                            Side::Top => b[1] - body[1],
                            Side::Bottom => body[3] - b[3],
                            Side::Left => b[0] - body[0],
                            Side::Right => body[2] - b[2],
                        };
                        if g.abs() <= 1.0 { g } else { 0.0 }
                    }
                    _ => 0.0,
                };
                // A part that arrives off the board (a board built from a circuit) stands with its
                // BODY flush with the edge, its courtyard hanging past by its own margin: a
                // connector's mouth at the edge, where a plug reaches it. Flush by the courtyard
                // left a USB-C socket's face 0.5 mm inside the board (eight agent boards,
                // 2026-12-05). With no body drawn: flush by the courtyard, as before.
                let own = if placer.fresh[k] && fc.overhang.is_none() {
                    placer.body_rel[k].map(|b| {
                        let c = bbox(&placer.court[k]);
                        // (a part on the back lies turned over top to bottom: the side its library
                        // calls its bottom is its top as it stands. Read unturned, a back socket's
                        // note said "courtyard 1.61 mm past" of one that stood 0.19 past; 2026-12-09)
                        let past = match if placer.input.footprints[k].side != 0 { across(fc.side) } else { fc.side } {
                            Side::Left => b[0] - c[0],
                            Side::Right => c[2] - b[2],
                            Side::Top => b[1] - c[1],
                            Side::Bottom => c[3] - b[3],
                        };
                        // (a radio module's courtyard takes in its antenna's clear area, 5 mm past
                        // its body: held to 2 mm, its body stood 3 mm inside the edge and every
                        // board with one took a round to ask for the overhang; 2026-12-09)
                        let depth = match fc.side {
                            Side::Left | Side::Right => b[2] - b[0],
                            Side::Top | Side::Bottom => b[3] - b[1],
                        };
                        (past.clamp(0.0, FLUSH_MOST.max(depth)), past)
                    })
                } else {
                    None
                };
                match own {
                    // (a module whose courtyard runs far past its body, for an antenna's keep-out: only
                    // so far is taken unasked, and "flush" was said of a body 3 mm inside the edge)
                    Some((past, whole)) if whole > past + 1e-6 => placer.notes.push(format!(
                        "{}'s courtyard stands {past:.2} mm past the edge it faces out of, the most taken unasked, which leaves its body {:.2} mm inside the edge (its courtyard reaches {whole:.2} mm past its body); `overhang = {whole:.2}` in [[facing]] brings the body flush",
                        placer.reference(k),
                        whole - past
                    )),
                    Some((past, _)) if past > FLUSH_MOST => placer.notes.push(format!("{}'s body stands flush with the edge it faces out of, its courtyard {past:.2} mm past it: a courtyard that runs so far past the body is most often the clear area a module's antenna asks for, which then lies off the board, as it should; `overhang` in [[facing]] sets it otherwise (0 keeps the whole courtyard on the board)", placer.reference(k))),
                    Some((past, _)) if past > 1e-6 => placer.notes.push(format!("{}'s body stands flush with the edge it faces out of (its courtyard {past:.2} mm past it): its body as its footprint draws it, which may take in a switch's lever or a plug's lip, so that is what ends at the edge; `overhang` in [[facing]] sets it otherwise", placer.reference(k))),
                    _ => {}
                }
                let own = own.map(|p| p.0);
                placer.facing_gap[k] = fc.overhang.map(|o| -o).or(own.map(|p| -p)).unwrap_or(gap);
                // its pads the edge clearance in, the same on every edge (its own side faces out)
                if placer.fresh[k] || fc.overhang.is_some() {
                    let at0 = Pose { at: [0.0, 0.0], rot: facing_rot(if placer.input.footprints[k].side != 0 { across(fc.side) } else { fc.side }, Side::Right) };
                    let (rel, pads) = (placer.court_box(k, at0), placer.pad_box(k, at0));
                    let least = edge_clear - (rel[2] - pads[2]);
                    if least > placer.facing_gap[k] + 1e-6 {
                        if fc.overhang.is_some() || least > placer.facing_gap[k] + 0.1 - 1e-6 {
                            placer.notes.push(format!(
                                "{} stands {:.2} mm further in than {}: its pads keep the board's {:.2} mm edge clearance",
                                r,
                                least - placer.facing_gap[k],
                                if fc.overhang.is_some() { "its overhang asks" } else { "flush" },
                                placer.input.edge_clearance
                            ));
                        }
                        placer.facing_gap[k] = least;
                    }
                }
            }
        }
        // tabs that may slide: their parts by axis, the lead, the tab's extent along it
        if shaped && !c.board.tabs_fixed {
            for axis in 0..2 {
                let mut lo = f64::MAX;
                let mut hi = f64::MIN;
                for r in &input.outline {
                    for (q, fl) in r.iter().zip(placer.feature_flags(r)) {
                        if fl[axis] {
                            lo = lo.min(q[axis]);
                            hi = hi.max(q[axis]);
                        }
                    }
                }
                if lo > hi {
                    continue;
                }
                placer.slide_span[axis] = [lo, hi];
                for k in 0..n {
                    if placer.kind[k] != Kind::Follow {
                        continue;
                    }
                    let m = centre(&placer.court_box(k, poses[k]));
                    let beyond = [m[1] > placer.cut[1] + 1e-6, m[0] > placer.cut[0] + 1e-6];
                    if beyond[axis] && !beyond[1 - axis] {
                        placer.slide_axis[k] = Some(axis);
                        placer.slide_lead[axis].get_or_insert(k);
                    }
                }
            }
        }
        // overlaps the input already has, kept by parts that keep their places together
        let boxes: Vec<[f64; 4]> = (0..n).map(|k| placer.court_box(k, poses[k])).collect();
        for a in 0..n {
            for b in a + 1..n {
                let together = matches!((placer.kind[a], placer.kind[b]), (Kind::Fixed, Kind::Fixed) | (Kind::Follow, Kind::Follow)) || matches!((placer.kind[a], placer.kind[b]), (Kind::Group(x), Kind::Group(y)) if x == y);
                if together && overlap(&boxes[a], &boxes[b]) && placer.collide(a, poses[a], b, poses[b]) {
                    placer.allowed.push((a, b));
                }
            }
        }
        // which fixed parts stand on the board as it is drawn
        let (start, whole) = (placer.input_poses(), placer.outline);
        placer.fixed_in = (0..n).map(|k| placer.kind[k] == Kind::Fixed && placer.inside(k, start[k], &whole, [0.0, 0.0])).collect();
        Ok(placer)
    }

    /// The IC pin a small decoupling cap is started at, as "U1.4".
    #[cfg(test)]
    pub fn decap_of(&self, cap: &str) -> Option<String> {
        let pin = self.decap_pin[*self.by_ref.get(cap)?]?;
        Some(format!("{}.{}", self.input.pads[pin].reference, self.input.pads[pin].num))
    }

    pub fn input_poses(&self) -> Vec<Pose> {
        self.input.footprints.iter().zip(&self.start_rot).map(|(f, r)| Pose { at: f.at, rot: r.unwrap_or(norm(f.rot)) }).collect()
    }

    /// The edge a part stands on at this pose: an edge part's own, or the one
    /// a facing part's side faces at its rotation.
    fn edge_side(&self, k: usize, p: Pose) -> Option<Side> {
        match self.kind[k] {
            Kind::Edge(s) => Some(s),
            Kind::Facing(local) => facing_edge(local, p.rot),
            _ => None,
        }
    }

    /// Where a facing part stands on an edge: its rotation and the
    /// coordinate across the edge, `along` kept.
    fn facing_pose(&self, k: usize, edge: Side, along: P, f: &[f64; 4]) -> Pose {
        let Kind::Facing(local) = self.kind[k] else { unreachable!("a facing part") };
        let rot = facing_rot(local, edge);
        let rel = self.court_box(k, Pose { at: [0.0, 0.0], rot });
        let (b, g) = (self.body(f), self.facing_gap[k]);
        let at = match edge {
            Side::Top => [along[0], b[1] + g - rel[1]],
            Side::Bottom => [along[0], b[3] - g - rel[3]],
            Side::Left => [b[0] + g - rel[0], along[1]],
            Side::Right => [b[2] - g - rel[2], along[1]],
        };
        Pose { at, rot }
    }

    /// A part placement does not choose: fixed, in a corner, or on a tab.
    fn pinned(&self, k: usize) -> bool {
        matches!(self.kind[k], Kind::Fixed | Kind::Corner | Kind::Follow)
    }

    /// The body of the board in this frame: its top-left as the input's, its
    /// right and bottom edges where the resize put them.
    fn body(&self, f: &[f64; 4]) -> [f64; 4] {
        [f[0], f[1], self.cut[0] + f[2] - self.outline[2], self.cut[1] + f[3] - self.outline[3]]
    }

    /// A point of the input moved as a resize to this frame moves it: what
    /// lies at or beyond the body's right (bottom) edge, or within ANCHOR of
    /// it, moves with that edge.
    fn follow(&self, q: P, f: &[f64; 4]) -> P {
        let (dx, dy) = (f[2] - self.outline[2], f[3] - self.outline[3]);
        [q[0] + if q[0] >= self.cut[0] - ANCHOR { dx } else { 0.0 }, q[1] + if q[1] >= self.cut[1] - ANCHOR { dy } else { 0.0 }]
    }

    /// A drawn area (a zone, a keep-out) moved by a resize: one drawn beside
    /// an edge, narrower than half the board, moves whole with that edge (an
    /// antenna keep-out); one spanning the board stretches, its points at the
    /// edge moving with it (a pour).
    fn follow_area(&self, pts: &mut [P], f: &[f64; 4], off: [f64; 2]) {
        if pts.is_empty() {
            return;
        }
        let flags = self.feature_flags(pts);
        let (dx, dy) = (f[2] - self.outline[2], f[3] - self.outline[3]);
        let b = bbox(pts);
        let (bw, bh) = (self.outline[2] - self.outline[0], self.outline[3] - self.outline[1]);
        let whole_x = b[2] >= self.cut[0] - ANCHOR && b[2] - b[0] < bw * 0.5;
        let whole_y = b[3] >= self.cut[1] - ANCHOR && b[3] - b[1] < bh * 0.5;
        for (q, fl) in pts.iter_mut().zip(flags) {
            let m = self.follow(*q, f);
            *q = [if whole_x { q[0] + dx } else { m[0] }, if whole_y { q[1] + dy } else { m[1] }];
            *q = self.slid(*q, fl, off);
        }
    }

    /// The outline's rings in this frame, a tab slid by `off`.
    fn rings_at(&self, f: &[f64; 4], off: [f64; 2]) -> Vec<Vec<P>> {
        self.input.outline.iter().map(|r| r.iter().zip(self.feature_flags(r)).map(|(&q, fl)| self.slid(self.follow(q, f), fl, off)).collect()).collect()
    }

    /// Which points of a ring are on a tab, per axis (0: below the body's
    /// bottom edge; 1: beyond its right): beyond the edge, or on it beside a
    /// point beyond (where the tab meets the body).
    fn feature_flags(&self, ring: &[P]) -> Vec<[bool; 2]> {
        let n = ring.len();
        let beyond: Vec<[bool; 2]> = ring.iter().map(|q| [q[1] > self.cut[1] + 1e-6, q[0] > self.cut[0] + 1e-6]).collect();
        (0..n)
            .map(|i| {
                let q = ring[i];
                let on = [(q[1] - self.cut[1]).abs() <= 1e-6, (q[0] - self.cut[0]).abs() <= 1e-6];
                let (a, b) = (beyond[(i + n - 1) % n], beyond[(i + 1) % n]);
                [beyond[i][0] || (on[0] && (a[0] || b[0])), beyond[i][1] || (on[1] && (a[1] || b[1]))]
            })
            .collect()
    }

    fn slid(&self, q: P, fl: [bool; 2], off: [f64; 2]) -> P {
        [q[0] + if fl[0] { off[0] } else { 0.0 }, q[1] + if fl[1] { off[1] } else { 0.0 }]
    }

    /// How far each tab has slid in this placement (0 where none may).
    fn slide(&self, poses: &[Pose], f: &[f64; 4]) -> [f64; 2] {
        let mut off = [0.0, 0.0];
        for axis in 0..2 {
            if let Some(k) = self.slide_lead[axis] {
                off[axis] = poses[k].at[axis] - self.pinned_pose(k, f).at[axis];
            }
        }
        off
    }

    /// The slides a tab may take in this frame: its extent within the body's edge.
    fn slide_range(&self, axis: usize, f: &[f64; 4]) -> [f64; 2] {
        let b = self.body(f);
        let (lo, hi) = if axis == 0 { (b[0], b[2]) } else { (b[1], b[3]) };
        [lo - self.slide_span[axis][0], hi - self.slide_span[axis][1]]
    }

    fn slide_ok(&self, off: [f64; 2], f: &[f64; 4]) -> bool {
        (0..2).all(|a| {
            let r = self.slide_range(a, f);
            self.slide_lead[a].is_none() || (off[a] >= r[0] - 1e-9 && off[a] <= r[1] + 1e-9)
        })
    }

    /// A pinned part's place with the tabs slid by `off`.
    fn placed_pose(&self, k: usize, f: &[f64; 4], off: [f64; 2]) -> Pose {
        let mut p = self.pinned_pose(k, f);
        if let Some(a) = self.slide_axis[k] {
            p.at[a] += off[a];
        }
        p
    }

    /// Where a pinned part goes in this frame.
    fn pinned_pose(&self, k: usize, f: &[f64; 4]) -> Pose {
        let fp = &self.input.footprints[k];
        let at = fp.at;
        let rot = norm(fp.rot);
        match self.kind[k] {
            Kind::Corner => {
                let (right, ox, bottom, oy) = self.corner_off[k].expect("a corner part's distances");
                let b = self.body(f);
                Pose { at: [if right { b[2] - ox } else { b[0] + ox }, if bottom { b[3] - oy } else { b[1] + oy }], rot }
            }
            Kind::Follow => {
                let (dx, dy) = (f[2] - self.outline[2], f[3] - self.outline[3]);
                let m = centre(&self.court_box(k, Pose { at, rot }));
                Pose { at: [at[0] + if m[0] > self.cut[0] + 1e-6 { dx } else { 0.0 }, at[1] + if m[1] > self.cut[1] + 1e-6 { dy } else { 0.0 }], rot }
            }
            _ => Pose { at, rot },
        }
    }

    /// Keep-outs drawn on the board that move with a part: the keep-out's
    /// box on the input, and the part's reference.
    pub fn adopted(&self) -> Vec<([f64; 4], String)> {
        self.adopted.iter().map(|&(i, k)| (bbox(&self.input.keepouts[i].poly), self.reference(k).to_string())).collect()
    }

    /// The outline's change for the writer: the body's edges and how far
    /// they moved, for an outline kept as drawn but resized.
    pub fn resize(&self, w: f64, h: f64) -> (P, P) {
        let f = self.frame(w, h);
        (self.cut, [f[2] - self.outline[2], f[3] - self.outline[3]])
    }

    /// How far the tabs slid in this placement, for the writer.
    pub fn slide_of(&self, poses: &[Pose], w: f64, h: f64) -> [f64; 2] {
        self.slide(poses, &self.frame(w, h))
    }

    pub fn reference(&self, k: usize) -> &str {
        &self.input.footprints[k].reference
    }

    pub fn input_size(&self) -> (f64, f64) {
        (self.outline[2] - self.outline[0], self.outline[3] - self.outline[1])
    }

    pub fn origin(&self) -> P {
        [self.outline[0], self.outline[1]]
    }

    fn court_box(&self, k: usize, p: Pose) -> [f64; 4] {
        let pts: Vec<P> = self.court[k].iter().map(|&q| add(p.at, turn(q, p.rot))).collect();
        bbox(&pts)
    }

    fn court_at(&self, k: usize, p: Pose) -> Vec<Vec<P>> {
        self.court_polys[k].iter().map(|r| r.iter().map(|&q| add(p.at, turn(q, p.rot))).collect()).collect()
    }

    /// Do two parts' courtyards overlap, as the shapes they are (a T-shaped
    /// module courtyard leaves room beside its narrow part)?
    ///
    /// Parts on opposite sides are compared as KiCad compares them, not by
    /// courtyard (a cap on the back under an LED on the front is legal); but
    /// neither may stand over the other's holes, where its pins and pegs come
    /// through (the agent's keyboard: back parts under the switches, between
    /// their pins, 2026-12-02), nor over a pad the other has on that side.
    ///
    /// A part may draw a courtyard on the side it is not on (a hot-swap socket on the back, its
    /// switch on the front): each side's courtyards are compared with that side's. It was not: a
    /// chip was placed in a back socket's front courtyard, the check said legal, and KiCad
    /// failed the placed board (courtyards_overlap, 2026-12-09).
    fn collide(&self, a: usize, pa: Pose, b: usize, pb: Pose) -> bool {
        if !overlap(&self.court_box(a, pa), &self.court_box(b, pb)) {
            return false;
        }
        if self.court_other[a].is_empty() && self.court_other[b].is_empty() {
            if !self.same_side(a, b) {
                return self.over_holes(a, pa, b, pb) || self.over_holes(b, pb, a, pa);
            }
            return polys_overlap(&self.court_at(a, pa), &self.court_at(b, pb));
        }
        let on = |k: usize, p: Pose, front: bool| -> Vec<Vec<P>> {
            let own = (self.input.footprints[k].side == 0) == front;
            if own { self.court_at(k, p) } else { self.court_other[k].iter().map(|r| r.iter().map(|&q| add(p.at, turn(q, p.rot))).collect()).collect() }
        };
        for front in [true, false] {
            let (x, y) = (on(a, pa, front), on(b, pb, front));
            if !x.is_empty() && !y.is_empty() && polys_overlap(&x, &y) {
                return true;
            }
        }
        !self.same_side(a, b) && (self.over_holes(a, pa, b, pb) || self.over_holes(b, pb, a, pa))
    }

    /// Is a part that is fixed where it is still on the board at this size? The board's right and
    /// bottom edges move as it shrinks, and a fixed part does not: a part that stood on the board
    /// must still stand on it, its pads clear of the edge; one that hung past the right or bottom
    /// edge as drawn may not hang further. It was never asked: a board shrunk onto the middles of
    /// LEDs held by a `[[grid]]`, every size called complete, and KiCad found the copper at the
    /// edge at the end (an agent's night light, 2026-12-05).
    fn held_on(&self, k: usize, p: Pose, f: &[f64; 4], off: [f64; 2]) -> bool {
        if self.kind[k] != Kind::Fixed {
            return true;
        }
        if self.fixed_in[k] {
            return self.inside(k, p, f, off);
        }
        let (b, was) = (self.court_box(k, p), self.outline);
        b[2] - f[2] <= (b[2] - was[2]).max(0.0) + 1e-9 && b[3] - f[3] <= (b[3] - was[3]).max(0.0) + 1e-9
    }

    /// Do these two parts, standing as given (their courtyards' boxes too), break what is asked
    /// between them beyond their courtyards: closer than an `[[apart]]` allows, or one in the
    /// room the other keeps for its pin labels?
    fn too_near(&self, a: usize, pa: Pose, ba: &[f64; 4], b: usize, pb: Pose, bb: &[f64; 4]) -> bool {
        if self.apart_any[a] && self.apart_any[b] {
            let pair = (a.min(b), a.max(b));
            if self.apart.iter().any(|p| (p.0, p.1) == pair && box_gap(ba, bb) < p.2 - 1e-9) {
                return true;
            }
        }
        self.in_label_room(a, pa, ba, b, pb, bb)
    }

    /// Is the placed part `o` in the way of `k` standing here, and how: 0 their courtyards, 1 the
    /// distance an [[apart]] keeps between them, 2 the room one keeps for its pin labels.
    fn in_way(&self, k: usize, pk: Pose, b: &[f64; 4], o: usize, po: Pose, ob: &[f64; 4]) -> Option<u8> {
        if overlap(b, ob) && !self.allowed.contains(&(k.min(o), k.max(o))) && self.collide(k, pk, o, po) {
            return Some(0);
        }
        if !self.too_near(k, pk, b, o, po, ob) {
            return None;
        }
        Some(if self.in_label_room(k, pk, b, o, po, ob) { 2 } else { 1 })
    }

    /// Does one of the two stand in the room the other keeps for its pin labels (or do their
    /// labels' rooms overlap)?
    fn in_label_room(&self, a: usize, pa: Pose, ba: &[f64; 4], b: usize, pb: Pose, bb: &[f64; 4]) -> bool {
        if self.label_room[a].is_empty() && self.label_room[b].is_empty() {
            return false;
        }
        // two parts a person put where they are: their places stand, and the labels take what
        // room is left (two header rows 7.62 mm apart, each given its place, were refused for
        // standing where the other's labels would go, 2026-12-06)
        if self.pinned(a) && self.pinned(b) {
            return false;
        }
        // a part held near a pin of the other stands where that rule puts it: the rule was asked
        // for, the room is a default (one resistor held within 4 mm of a USB socket's pin took
        // the socket's label strip, and every connector on the board lost its room; 2026-12-06)
        // (a word asked for beside the part keeps its strip all the same: the word was asked for
        // too, and the held part has the part's other sides; a capacitor held to a sensor's pin
        // stood in the strip kept for the sensor's word, which was then not written, 2026-12-06)
        // (and only where the rule leaves it no spot clear of that room: a capacitor held
        // within 10 mm of a socket's pin stood in the socket's label strip with the board open
        // all round, and the socket's pins went unnamed; 2026-12-08)
        let held = self.near.iter().enumerate().any(|(j, &(d, pad, _))| {
            let owner = self.by_ref.get(&self.input.pads[pad].reference).copied();
            self.near_tight[j] && ((d == a && owner == Some(b)) || (d == b && owner == Some(a)))
        });
        if held && self.word_rooms[a].is_none() && self.word_rooms[b].is_none() {
            return false;
        }
        // (each part's labels against the other's courtyard where that is on the labels' side of
        // the board, and against the other's labels where the two sets are on one side)
        let (side_a, side_b) = (self.input.footprints[a].side, self.input.footprints[b].side);
        let (la, lb) = (self.label_side(a), self.label_side(b));
        let (mut ra, mut rb) = (self.room_at(a, pa), self.room_at(b, pb));
        if held {
            ra = ra.split_off(ra.len() - usize::from(self.word_rooms[a].is_some()));
            rb = rb.split_off(rb.len() - usize::from(self.word_rooms[b].is_some()));
        }
        let over = |r: &[f64; 4], q: &[f64; 4]| r[2].min(q[2]) - r[0].max(q[0]) > 1e-6 && r[3].min(q[3]) - r[1].max(q[1]) > 1e-6;
        (la == side_b && ra.iter().any(|r| over(r, bb))) || (lb == side_a && rb.iter().any(|r| over(r, ba))) || (la == lb && ra.iter().any(|r| rb.iter().any(|q| over(r, q))))
    }

    /// Has the part of the j-th `near` no spot within its `within` that is clear of the room the
    /// part it is held to keeps for its pin labels? Asked of the two alone, the part held to as
    /// the input has it: where there is such a spot the room is kept against the held part as
    /// against any other, and where there is none the rule asked for wins over the room.
    fn no_spot_clear_of_labels(&self, j: usize) -> bool {
        let (d, pad, within) = self.near[j];
        let Some(&o) = self.by_ref.get(&self.input.pads[pad].reference) else { return true };
        if self.label_room[o].is_empty() || d == o {
            return true;
        }
        let mut poses = self.input_poses();
        let po = poses[o];
        let (ob, rooms) = (self.court_box(o, po), self.room_at(o, po));
        let on_label_side = self.label_side(o) == self.input.footprints[d].side;
        let over = |r: &[f64; 4], q: &[f64; 4]| r[2].min(q[2]) - r[0].max(q[0]) > 1e-6 && r[3].min(q[3]) - r[1].max(q[1]) > 1e-6;
        let centre = self.pad_at(pad, &poses);
        let size = {
            let b = self.court_box(d, Pose { at: [0.0, 0.0], rot: 0.0 });
            (b[2] - b[0]).max(b[3] - b[1])
        };
        let mut r = 0.0;
        while r <= within + size {
            for t in 0..if r == 0.0 { 1 } else { 36 } {
                let a = (t as f64 * 10.0).to_radians();
                for &rot in &self.rotations[d] {
                    let p = Pose { at: [centre[0] + r * a.cos(), centre[1] + r * a.sin()], rot };
                    poses[d] = p;
                    if self.near_gap(j, &poses) > within + 1e-9 {
                        continue;
                    }
                    let b = self.court_box(d, p);
                    if (overlap(&b, &ob) && self.collide(d, p, o, po)) || (on_label_side && rooms.iter().any(|room| over(room, &b))) {
                        continue;
                    }
                    return false;
                }
            }
            r += 0.2;
        }
        true
    }

    /// The side of the board a part's pin labels are written on: its own, but the front for a
    /// part on the back whose pins come through the board (a header under a board that plugs
    /// into a breadboard: its labels on the back face the breadboard, and it is the front that
    /// is read; 2026-12-06).
    fn label_side(&self, k: usize) -> usize {
        let side = self.input.footprints[k].side;
        if side != 0 && self.pads_of[k].iter().any(|&i| self.input.pads[i].drill.is_some() && self.input.pads[i].plated) {
            return 0;
        }
        side
    }

    /// The room a part keeps for its pin labels, where the part stands.
    fn room_at(&self, k: usize, p: Pose) -> Vec<[f64; 4]> {
        self.label_room[k]
            .iter()
            .map(|r| {
                let pts: Vec<P> = [[r[0], r[1]], [r[2], r[1]], [r[2], r[3]], [r[0], r[3]]].iter().map(|&q| add(p.at, turn(q, p.rot))).collect();
                bbox(&pts)
            })
            .collect()
    }

    /// The `[[apart]]` pairs as placed: the two parts, how far apart they stand, and the least asked.
    /// Where pad 1 of each part the intent gives its place and turn ([[at]] with a rotation)
    /// lands: mm from the board's top-left corner, and which way from the part's middle, seen
    /// from the front. What a turn does to a part is read off this before a placement is run
    /// (a socket on the back turned 90 stood with pin 1 in the opposite corner from the one
    /// meant, and only a whole placement showed it; 2026-12-09).
    pub fn pad_one_of_turned(&self, turned: &[(String, f64)], poses: &[Pose], w: f64, h: f64) -> Vec<serde_json::Value> {
        let f = self.frame(w, h);
        let mut out = Vec::new();
        for (part, rotation) in turned {
            let Some(&k) = self.by_ref.get(part) else { continue };
            let first = self.pads_of[k].iter().copied().find(|&i| matches!(self.input.pads[i].num.as_str(), "1" | "A1"));
            let Some(i) = first else { continue };
            let (p, c) = (self.pad_at(i, poses), self::centre(&self.court_box(k, poses[k])));
            let (dx, dy) = (p[0] - c[0], p[1] - c[1]);
            let x = (dx.abs() >= 0.05).then(|| if dx > 0.0 { "right" } else { "left" });
            let y = (dy.abs() >= 0.05).then(|| if dy > 0.0 { "bottom" } else { "top" });
            let toward = match (x, y) { (Some(x), Some(y)) => format!("{y} {x}"), (Some(x), None) => x.to_string(), (None, Some(y)) => y.to_string(), _ => "middle".to_string() };
            out.push(serde_json::json!({ "part": part, "rotation": rotation, "side": if self.input.footprints[k].side == 0 { "front" } else { "back" }, "pad": self.input.pads[i].num, "at": [(( p[0] - f[0]) * 100.0).round() / 100.0, ((p[1] - f[1]) * 100.0).round() / 100.0], "from_its_middle": toward, "by": [(dx * 100.0).round() / 100.0, (dy * 100.0).round() / 100.0] }));
        }
        out
    }

    pub fn apart_report(&self, poses: &[Pose]) -> Vec<(String, String, f64, f64)> {
        self.apart.iter().map(|&(a, b, least)| (self.reference(a).to_string(), self.reference(b).to_string(), box_gap(&self.court_box(a, poses[a]), &self.court_box(b, poses[b])), least)).collect()
    }

    /// Are the two parts on the same side of the board?
    fn same_side(&self, a: usize, b: usize) -> bool {
        self.input.footprints[a].side == self.input.footprints[b].side
    }

    /// Does part `b`'s courtyard reach over a hole of part `a`?
    fn over_holes(&self, a: usize, pa: Pose, b: usize, pb: Pose) -> bool {
        if self.holes[a].is_empty() {
            return false;
        }
        let holes: Vec<Vec<P>> = self.holes[a].iter().map(|r| r.iter().map(|&q| add(pa.at, turn(q, pa.rot))).collect()).collect();
        polys_overlap(&holes, &self.court_at(b, pb))
    }

    fn pad_box(&self, k: usize, p: Pose) -> [f64; 4] {
        let pts: Vec<P> = self.pad_pts[k].iter().map(|&q| add(p.at, turn(q, p.rot))).collect();
        bbox(&pts)
    }

    /// Where a pad's centre is with its footprint at this pose.
    fn pad_at(&self, pad: usize, poses: &[Pose]) -> P {
        let p = &self.input.pads[pad];
        let at = p.at.unwrap_or_else(|| centre(&bbox(&p.polys.values().flatten().copied().collect::<Vec<P>>())));
        match self.by_ref.get(&p.reference) {
            Some(&k) => {
                let f = &self.input.footprints[k];
                add(poses[k].at, turn(turn([at[0] - f.at[0], at[1] - f.at[1]], -f.rot), poses[k].rot))
            }
            None => at,
        }
    }

    /// The outline box for a size, from the input's top-left.
    fn frame(&self, w: f64, h: f64) -> [f64; 4] {
        [self.outline[0], self.outline[1], self.outline[0] + w, self.outline[1] + h]
    }

    /// Is this footprint, at this pose, inside the frame (its edge side
    /// excepted for an edge part) with its pads clear of the edge?
    fn inside(&self, k: usize, p: Pose, f: &[f64; 4], off: [f64; 2]) -> bool {
        // (the room it keeps for its pin labels is on the board too; a part a person put where it
        // is stands there whatever room its labels have)
        self.part_inside(k, p, f, off) && (self.pinned(k) || self.room_at(k, p).iter().all(|r| r[0] >= f[0] - 1e-9 && r[1] >= f[1] - 1e-9 && r[2] <= f[2] + 1e-9 && r[3] <= f[3] + 1e-9))
    }

    fn part_inside(&self, k: usize, p: Pose, f: &[f64; 4], off: [f64; 2]) -> bool {
        let side = self.edge_side(k, p);
        let body = self.body(f);
        if let Kind::Facing(_) = self.kind[k] {
            // turned to face an edge, and standing on it; the one the intent names, where it names one
            let Some(e) = side else { return false };
            if self.facing_on[k].is_some_and(|want| want != e) {
                return false;
            }
            let q = self.facing_pose(k, e, p.at, f);
            if (q.at[0] - p.at[0]).abs() > 1e-6 || (q.at[1] - p.at[1]).abs() > 1e-6 {
                return false;
            }
        }
        // on the bottom (right) edge, not where a tab joins it: the edge is not there
        if let Some(e) = side.filter(|&e| matches!(e, Side::Bottom | Side::Right)) {
            let axis = if e == Side::Bottom { 0 } else { 1 };
            if self.slide_span[axis][1] > self.slide_span[axis][0] {
                let cb = self.court_box(k, p);
                let (lo, hi) = (self.slide_span[axis][0] + off[axis], self.slide_span[axis][1] + off[axis]);
                let (a, b) = if axis == 0 { (cb[0], cb[2]) } else { (cb[1], cb[3]) };
                if a < hi && b > lo {
                    return false;
                }
            }
        }
        // an edge part: what hangs past its edge is off the board; the rest must be on it
        let b = match side {
            Some(s) => {
                let line = match s {
                    Side::Top => body[1],
                    Side::Bottom => body[3],
                    Side::Left => body[0],
                    Side::Right => body[2],
                };
                let kept: Vec<P> = self.court_at(k, p).iter().flat_map(|r| clip(r, s, line)).collect();
                if kept.is_empty() {
                    return false;
                }
                bbox(&kept)
            }
            None => self.court_box(k, p),
        };
        let ok = |s: Side, v: bool| v || side == Some(s);
        if !(ok(Side::Left, b[0] >= f[0] - 1e-9) && ok(Side::Top, b[1] >= f[1] - 1e-9) && ok(Side::Right, b[2] <= f[2] + 1e-9) && ok(Side::Bottom, b[3] <= f[3] + 1e-9)) {
            return false;
        }
        let e = self.input.edge_clearance + 0.01;
        if let Some(s) = side {
            // its pads stand from its own edge as setup put them; from the others, the edge clearance
            if self.shaped {
                return true;
            }
            let pb = self.pad_box(k, p);
            return (s == Side::Left || pb[0] >= f[0] + e) && (s == Side::Top || pb[1] >= f[1] + e) && (s == Side::Right || pb[2] <= f[2] - e) && (s == Side::Bottom || pb[3] <= f[3] - e);
        }
        if self.shaped {
            // the real shape: the courtyard's corners inside it and none of its
            // corners in the courtyard; every pad corner the edge clearance in
            let rings = &self.rings_at(f, off);
            let corners = [[b[0], b[1]], [b[2], b[1]], [b[2], b[3]], [b[0], b[3]]];
            if corners.iter().any(|&q| crate::geom::inside_distance(q, rings) < -1e-9) {
                return false;
            }
            if rings.iter().flatten().any(|q| q[0] > b[0] + 1e-9 && q[0] < b[2] - 1e-9 && q[1] > b[1] + 1e-9 && q[1] < b[3] - 1e-9) {
                return false;
            }
            return self.pad_pts[k].iter().all(|&q| crate::geom::inside_distance(add(p.at, turn(q, p.rot)), rings) >= e);
        }
        let pb = self.pad_box(k, p);
        pb[0] >= f[0] + e && pb[1] >= f[1] + e && pb[2] <= f[2] - e && pb[3] <= f[3] - e
    }

    /// The outline stays as drawn (not a plain rectangle).
    pub fn keeps_outline(&self) -> bool {
        self.shaped
    }

    /// The keep-outs that forbid tracks, where they are with the parts at
    /// these poses: (copper layers as a bit set, polygon, owning part).
    fn track_keepouts(&self, poses: &[Pose]) -> Vec<(u32, Vec<P>, Option<usize>)> {
        self.base
            .keepouts
            .iter()
            .filter(|z| z.no_tracks)
            .map(|z| {
                let mask = z.layers.iter().fold(0u32, |m, &l| m | (1 << l));
                match z.owner.as_ref().and_then(|r| self.by_ref.get(r).copied()) {
                    Some(o) => {
                        let f = &self.input.footprints[o];
                        let p = poses[o];
                        let poly = z.poly.iter().map(|&q| add(p.at, turn(turn([q[0] - f.at[0], q[1] - f.at[1]], -f.rot), p.rot))).collect();
                        (mask, poly, Some(o))
                    }
                    None => (mask, z.poly.clone(), None),
                }
            })
            .collect()
    }

    /// Are the part's pads clear of every keep-out that forbids tracks on
    /// their layers (not its own)? A pad in one, or against one, has no way
    /// out (the TMC2209 against the ESP32's antenna keep-out, 2026-11-29).
    fn pads_clear(&self, k: usize, poses: &[Pose], keepouts: &[(u32, Vec<P>, Option<usize>)]) -> bool {
        const KEEP: f64 = 0.25;
        for &i in &self.pads_of[k] {
            let pad = &self.input.pads[i];
            let at = self.pad_at(i, poses);
            let mask = pad.polys.keys().filter_map(|l| l.parse::<usize>().ok()).fold(0u32, |m, l| m | (1 << l));
            for (zm, poly, owner) in keepouts {
                if *owner == Some(k) || zm & mask == 0 {
                    continue;
                }
                if crate::geom::inside_distance(at, std::slice::from_ref(poly)) > -KEEP {
                    return false;
                }
            }
        }
        true
    }

    /// An IC's escape lanes (a U part of five pads or more): from each pin
    /// whose net reaches beyond the IC (ground aside: the pour takes it), a box
    /// 2 mm straight out from the pin, the way its track will leave. A part on
    /// that net may stand in it (a decap at its power pin); no other may (a ring
    /// of support parts round the TMC2209 blocked its motor phases, 2026-11-29).
    fn lanes_of(&self, k: usize, poses: &[Pose]) -> Vec<(usize, [f64; 4], usize)> {
        const LANE: f64 = 2.0;
        let r = self.reference(k);
        let ic = (r.starts_with('U') || r.starts_with("IC")) && self.pads_of[k].len() >= 5;
        if !ic {
            return Vec::new();
        }
        let c = centre(&self.court_box(k, poses[k]));
        let f = &self.input.footprints[k];
        let mut out = Vec::new();
        for &i in &self.pads_of[k] {
            let pad = &self.input.pads[i];
            let Some(net) = pad.net else { continue };
            if crate::review::is_ground(&self.input.nets[net].name) || !self.input.pads.iter().any(|q| q.net == Some(net) && q.reference != pad.reference) {
                continue;
            }
            let pts: Vec<P> = pad.polys.values().flatten().map(|&q| add(poses[k].at, turn(turn([q[0] - f.at[0], q[1] - f.at[1]], -f.rot), poses[k].rot))).collect();
            if pts.is_empty() {
                continue;
            }
            let b = bbox(&pts);
            let pc = centre(&b);
            let (dx, dy) = (pc[0] - c[0], pc[1] - c[1]);
            // an inner pad (an exposed pad) has no way straight out
            if dx.abs() < 1e-6 && dy.abs() < 1e-6 {
                continue;
            }
            let lane = if dx.abs() >= dy.abs() {
                if dx > 0.0 { [b[2], b[1], b[2] + LANE, b[3]] } else { [b[0] - LANE, b[1], b[0], b[3]] }
            } else if dy > 0.0 {
                [b[0], b[3], b[2], b[3] + LANE]
            } else {
                [b[0], b[1] - LANE, b[2], b[1]]
            };
            out.push((net, lane, self.input.footprints[k].side));
        }
        out
    }

    /// Could part `d` stand within `within` of this pad, with the parts
    /// placed so far (`placed`, `poses`) where they are? Looked for all round
    /// the pad, in every rotation `d` may take; lanes are not asked (a part
    /// held near a pin may stand in them).
    #[allow(clippy::too_many_arguments)]
    fn room_near(&self, d: usize, pad: usize, within: f64, poses: &[Pose], placed: &[(usize, Pose, [f64; 4])], f: &[f64; 4], off: [f64; 2]) -> bool {
        let centre = self.pad_at(pad, poses);
        let b0 = self.court_box(d, Pose { at: [0.0, 0.0], rot: 0.0 });
        let size = (b0[2] - b0[0]).max(b0[3] - b0[1]);
        // Only the parts that can matter are asked at each spot: those within reach of where the
        // part can stand at all, and any it is kept apart from or whose label room (or its own)
        // may reach further. The same answer, a tenth of the work: a controller with seventeen
        // parts held to it asked this 8,681 times, 6 s of a check (2026-12-08).
        let far = within + size + b0[0].abs().max(b0[2].abs()).hypot(b0[1].abs().max(b0[3].abs())) + 1e-6;
        let wide = !self.label_room[d].is_empty();
        let mut by: Vec<&(usize, Pose, [f64; 4])> = placed.iter().filter(|(o, _, ob)| wide || !self.label_room[*o].is_empty() || (self.apart_any[d] && self.apart_any[*o]) || box_gap(ob, &[centre[0], centre[1], centre[0], centre[1]]) <= far).collect();
        // (the nearest to the pad first: the pad's own part is in the way of half the spots)
        by.sort_by(|a, b| box_gap(&a.2, &[centre[0], centre[1], centre[0], centre[1]]).total_cmp(&box_gap(&b.2, &[centre[0], centre[1], centre[0], centre[1]])));
        // (held as well to a part not yet down, it is not asked to be near where that part is
        // only wanted: a resistor held to a socket's pin and to a chip's had no room at the
        // socket, the chip still to come, and a board that places was refused; 2026-12-08)
        let down = |pad: usize| self.by_ref.get(&self.input.pads[pad].reference).is_some_and(|o| placed.iter().any(|x| x.0 == *o));
        let asked: Vec<(usize, f64)> = self.near.iter().enumerate().filter(|(_, n)| n.0 == d && down(n.1)).map(|(j, n)| (j, n.2)).collect();
        // What does not change from spot to spot is worked out once: where the pads it is held
        // to stand, and its own pads and courtyard at each turn it may take, from its own place
        // (as `near_gap` and `court_box` work them out, to the same figures; they were worked out
        // again at each of thirteen million spots in one controller's search).
        let fd = &self.input.footprints[d];
        let own = |i: usize| -> P {
            let q = &self.input.pads[i];
            let at = q.at.unwrap_or_else(|| self::centre(&bbox(&q.polys.values().flatten().copied().collect::<Vec<P>>())));
            turn([at[0] - fd.at[0], at[1] - fd.at[1]], -fd.rot)
        };
        let targets: Vec<Vec<P>> = asked.iter().map(|&(j, _)| self.near_pads[j].iter().map(|&t| self.pad_at(t, poses)).collect()).collect();
        let turns: Vec<(f64, Vec<Vec<P>>, Vec<P>)> = self.rotations[d]
            .iter()
            .map(|&rot| (rot, asked.iter().map(|&(j, _)| self.near_from[j].iter().map(|&i| turn(own(i), rot)).collect()).collect(), self.court[d].iter().map(|&q| turn(q, rot)).collect()))
            .collect();
        let fits = |at: P, (rot, pads, court): &(f64, Vec<Vec<P>>, Vec<P>)| -> bool {
            let near = asked.iter().enumerate().all(|(n, &(_, within))| {
                let gap = targets[n].iter().flat_map(|&t| pads[n].iter().map(move |&o| dist(add(at, o), t))).fold(f64::MAX, f64::min);
                gap <= within + 1e-9
            });
            if !near {
                return false;
            }
            let p = Pose { at, rot: *rot };
            let b = court.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, &q| {
                let q = add(at, q);
                [b[0].min(q[0]), b[1].min(q[1]), b[2].max(q[0]), b[3].max(q[1])]
            });
            if by.iter().any(|(o, po, ob)| (overlap(&b, ob) && !self.allowed.contains(&(d.min(*o), d.max(*o))) && self.collide(d, p, *o, *po)) || self.too_near(d, p, &b, *o, *po, ob)) {
                return false;
            }
            self.inside(d, p, f, off)
        };
        let mut r = 0.0;
        while r <= within + size {
            let steps = if r == 0.0 { 1 } else { 36 };
            for t in 0..steps {
                let a = (t as f64 * 10.0).to_radians();
                let at = [centre[0] + r * a.cos(), centre[1] + r * a.sin()];
                if turns.iter().any(|turn| fits(at, turn)) {
                    return true;
                }
            }
            r += 0.2;
        }
        // (and flush against the part it is held to, where the rings found nothing: `flush_spots`)
        asked.iter().any(|&(j, _)| self.flush_spots(j, poses).iter().any(|spot| turns.iter().any(|turn| (turn.0 - spot.rot).abs() < 1e-9 && fits(spot.at, turn))))
    }

    /// Spots for the part of the j-th `near` with its courtyard against the courtyard of the part
    /// it is held to (the gap courtyards keep, no more) and its own pad level with the pad it is
    /// held near: the nearest the two can stand, nothing else in the way. The rings of spots the
    /// search looks over lie 0.2 mm apart and miss this one by up to that: a capacitor held within
    /// 2 mm of a SOIC's pin, which fits at 1.9, was "no nearer than 2.02 mm", and the board
    /// illegal after six minutes of every other way of starting (2026-12-09). Asked only where
    /// the rings found nothing, so a board that placed before places the same. The nearest first.
    fn flush_spots(&self, j: usize, poses: &[Pose]) -> Vec<Pose> {
        let d = self.near[j].0;
        let fd = &self.input.footprints[d];
        let own = |i: usize| -> P {
            let q = &self.input.pads[i];
            let at = q.at.unwrap_or_else(|| self::centre(&bbox(&q.polys.values().flatten().copied().collect::<Vec<P>>())));
            turn([at[0] - fd.at[0], at[1] - fd.at[1]], -fd.rot)
        };
        let gap = COURT_GAP + 1e-6;
        let mut spots: Vec<(f64, Pose)> = Vec::new();
        for &t in &self.near_pads[j] {
            let Some(&o) = self.by_ref.get(&self.input.pads[t].reference) else { continue };
            if o == d {
                continue;
            }
            let ob = self.court_box(o, poses[o]);
            let target = self.pad_at(t, poses);
            for &rot in &self.rotations[d] {
                let cb = self.court_box(d, Pose { at: [0.0, 0.0], rot });
                for &i in &self.near_from[j] {
                    let q = turn(own(i), rot);
                    let (x, y) = (target[0] - q[0], target[1] - q[1]);
                    for at in [[ob[0] - gap - cb[2], y], [ob[2] + gap - cb[0], y], [x, ob[1] - gap - cb[3]], [x, ob[3] + gap - cb[1]]] {
                        spots.push((dist(add(at, q), target), Pose { at, rot }));
                    }
                }
            }
        }
        spots.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.rot.total_cmp(&b.1.rot)).then(a.1.at[0].total_cmp(&b.1.at[0])).then(a.1.at[1].total_cmp(&b.1.at[1])));
        spots.into_iter().map(|x| x.1).collect()
    }

    /// A `near` to a pad far longer than the reach asked: its middle is what is measured to, and a
    /// part at its end is 33 mm "away" (a probe's 55 mm pad, two rounds running, 2026-12-09).
    /// Empty for any other pad.
    fn long_pad_note(&self, pad: usize, within: f64) -> String {
        let p = &self.input.pads[pad];
        let long = p.polys.values().map(|poly| { let b = bbox(poly); (b[2] - b[0]).max(b[3] - b[1]) }).fold(0.0, f64::max);
        // (a pad of a size to have ends: a header's 1.7 mm pad was "2 mm long" beside a 0.5 mm reach)
        if long > 2.0 * within + 1e-9 && long >= 5.0 {
            format!(" ({}.{} is a pad {long:.0} mm long, and a `near` measures to its middle, which is further off than the reach asked from most of it: a part meant for one end of it is better given its place, [[at]], or held near another pad on that net)", p.reference, p.num)
        } else {
            String::new()
        }
    }

    /// The nearest the part of the j-th `near` can stand to the pad it is held near with nothing
    /// else on the board and no edge near: the two parts alone, the held-to part at each turn it
    /// may take. A `within` below this is met nowhere, in any order of placing, and is said at
    /// once (a capacitor held 2.0 mm from a pin it can come no nearer than 2.02 to: every way of
    /// starting was tried, 458 s, before the answer; 2026-12-09). None where it is not a part free
    /// on the board held to another part.
    fn near_floor(&self, j: usize) -> Option<f64> {
        let (d, pad, _) = self.near[j];
        let o = *self.by_ref.get(&self.input.pads[pad].reference)?;
        if o == d || self.kind[d] != Kind::Free || self.groups.iter().any(|g| g.contains(&d)) {
            return None;
        }
        let open = [-1e4, -1e4, 1e4, 1e4];
        let mut poses = self.input_poses();
        // (a part that keeps its place keeps its turn; any other may take each it is allowed)
        let turns: Vec<f64> = if self.pinned(o) { vec![self.placed_pose(o, &self.frame(self.input_size().0, self.input_size().1), [0.0, 0.0]).rot] } else { self.rotations[o].clone() };
        let mut best: Option<f64> = None;
        for rot in turns {
            poses[o] = Pose { at: [0.0, 0.0], rot };
            let alone = [(o, poses[o], self.court_box(o, poses[o]))];
            match self.least_near(j, &poses, &alone, &open, [0.0, 0.0], 10.0) {
                Some(least) if best.map_or(true, |b| least < b) => best = Some(least),
                _ => {}
            }
        }
        best
    }

    /// The nearest the part of the j-th `near` could stand to the pad it is held near, with the
    /// parts placed so far where they are: for saying what `within` has room, where the one asked
    /// has none. Looked for out to `reach` beyond the `within` asked.
    fn least_near(&self, j: usize, poses: &[Pose], placed: &[(usize, Pose, [f64; 4])], f: &[f64; 4], off: [f64; 2], reach: f64) -> Option<f64> {
        let (d, pad, within) = self.near[j];
        let centre = self.pad_at(pad, poses);
        let size = {
            let b = self.court_box(d, Pose { at: [0.0, 0.0], rot: 0.0 });
            (b[2] - b[0]).max(b[3] - b[1])
        };
        let mut probe = poses.to_vec();
        let mut best: Option<f64> = None;
        let mut r = 0.0;
        // (a spot further out than the best distance so far plus the part's size cannot be nearer)
        while r <= within + size + reach && best.map_or(true, |b| r <= b + size) {
            let steps = if r == 0.0 { 1 } else { 36 };
            for t in 0..steps {
                let a = (t as f64 * 10.0).to_radians();
                for &rot in &self.rotations[d] {
                    let p = Pose { at: [centre[0] + r * a.cos(), centre[1] + r * a.sin()], rot };
                    if !self.inside(d, p, f, off) {
                        continue;
                    }
                    let b = self.court_box(d, p);
                    if placed.iter().any(|(o, po, ob)| (overlap(&b, ob) && !self.allowed.contains(&(d.min(*o), d.max(*o))) && self.collide(d, p, *o, *po)) || self.too_near(d, p, &b, *o, *po, ob)) {
                        continue;
                    }
                    probe[d] = p;
                    let gap = self.near_gap(j, &probe);
                    if best.map_or(true, |b| gap < b) {
                        best = Some(gap);
                    }
                }
            }
            r += 0.2;
        }
        // (and flush against the part it is held to, which the rings miss by up to their step)
        for p in self.flush_spots(j, poses) {
            if !self.inside(d, p, f, off) {
                continue;
            }
            let b = self.court_box(d, p);
            if placed.iter().any(|(o, po, ob)| (overlap(&b, ob) && !self.allowed.contains(&(d.min(*o), d.max(*o))) && self.collide(d, p, *o, *po)) || self.too_near(d, p, &b, *o, *po, ob)) {
                continue;
            }
            probe[d] = p;
            let gap = self.near_gap(j, &probe);
            if best.map_or(true, |b| gap < b) {
                best = Some(gap);
            }
        }
        best
    }

    fn near_ok(&self, k: usize, poses: &[Pose]) -> bool {
        self.near.iter().enumerate().filter(|(_, n)| n.0 == k).all(|(j, n)| self.near_gap(j, poses) <= n.2 + 1e-9)
    }

    /// How far the part of the j-th `near` is from the pad it is held near: its pad on that
    /// pad's net (else its nearest pad) to the nearest pad of that number, centre to centre.
    fn near_gap(&self, j: usize, poses: &[Pose]) -> f64 {
        self.near_pads[j].iter().flat_map(|&t| self.near_from[j].iter().map(move |&i| (i, t))).map(|(i, t)| dist(self.pad_at(i, poses), self.pad_at(t, poses))).fold(f64::MAX, f64::min)
    }

    /// Is a placement legal at this size?
    pub fn legal(&self, poses: &[Pose], w: f64, h: f64) -> bool {
        let f = self.frame(w, h);
        let off = self.slide(poses, &f);
        if !self.slide_ok(off, &f) {
            return false;
        }
        let n = poses.len();
        let boxes: Vec<[f64; 4]> = (0..n).map(|k| self.court_box(k, poses[k])).collect();
        let keepouts = self.track_keepouts(poses);
        for k in 0..n {
            if !self.pinned(k) && !self.inside(k, poses[k], &f, off) {
                return false;
            }
            if !self.held_on(k, poses[k], &f, off) {
                return false;
            }
            if !self.near_ok(k, poses) {
                return false;
            }
            if !self.pinned(k) && !self.pads_clear(k, poses, &keepouts) {
                return false;
            }
        }
        for a in 0..n {
            for b in a + 1..n {
                if (overlap(&boxes[a], &boxes[b]) && !self.allowed.contains(&(a, b)) && self.collide(a, poses[a], b, poses[b])) || self.too_near(a, poses[a], &boxes[a], b, poses[b], &boxes[b]) {
                    return false;
                }
            }
        }
        true
    }

    /// The input's problems, as `--check` reports them: parts the input left
    /// off the board (a board built from a circuit) in one line, not one each
    /// (54 lines for the agent's macro pad, 2026-12-01).
    pub fn problems_as_placed(&self, w: f64, h: f64) -> Vec<String> {
        let off = self.fresh.iter().filter(|&&f| f).count();
        let mut out = Vec::new();
        if off > 0 {
            out.push(format!("{off} parts are off the board, as built from a circuit (placing puts them on it)"));
        }
        out.extend(self.problems_but(&self.input_poses(), w, h, &self.fresh));
        out
    }

    /// What makes a placement illegal, one line each (empty: legal).
    pub fn problems(&self, poses: &[Pose], w: f64, h: f64) -> Vec<String> {
        self.problems_but(poses, w, h, &vec![false; poses.len()])
    }

    /// The same, saying nothing about the parts `skip` marks.
    fn problems_but(&self, poses: &[Pose], w: f64, h: f64, skip: &[bool]) -> Vec<String> {
        let f = self.frame(w, h);
        let off = self.slide(poses, &f);
        let n = poses.len();
        let mut out = Vec::new();
        let boxes: Vec<[f64; 4]> = (0..n).map(|k| self.court_box(k, poses[k])).collect();
        for k in 0..n {
            if !skip[k] && !self.held_on(k, poses[k], &f, off) {
                out.push(format!("{} is held where it is (fixed, or put there by [[at]], [[grid]] or [[keyboard]]) and would not be on a {w:.1} x {h:.1} mm board", self.reference(k)));
            }
            if !skip[k] && !self.pinned(k) && !self.inside(k, poses[k], &f, off) {
                let b = boxes[k];
                let pb = self.pad_box(k, poses[k]);
                out.push(format!(
                    "{} is not on the {:.1} x {:.1} mm board with its pads {:.2} mm from the edge (courtyard {:.2}..{:.2} x {:.2}..{:.2}, pads {:.2}..{:.2} x {:.2}..{:.2})",
                    self.reference(k), w, h, self.input.edge_clearance, b[0], b[2], b[1], b[3], pb[0], pb[2], pb[1], pb[3]
                ));
            }
        }
        let keepouts = self.track_keepouts(poses);
        for k in 0..n {
            if !skip[k] && !self.pinned(k) && !self.pads_clear(k, poses, &keepouts) {
                out.push(format!("{} has a pad in or against a keep-out that forbids tracks", self.reference(k)));
            }
        }
        for (j, &(k, pad, within)) in self.near.iter().enumerate() {
            if skip[k] || self.by_ref.get(&self.input.pads[pad].reference).map(|&o| skip[o]).unwrap_or(false) {
                continue;
            }
            let d = self.near_gap(j, poses);
            if d > within + 1e-9 {
                let p = &self.input.pads[pad];
                out.push(format!("{} is {:.2} mm from {}.{}, more than {}", self.reference(k), d, p.reference, p.num, within));
            }
        }
        for a in 0..n {
            for b in a + 1..n {
                if !skip[a] && !skip[b] && overlap(&boxes[a], &boxes[b]) && !self.allowed.contains(&(a, b)) && self.collide(a, poses[a], b, poses[b]) {
                    out.push(format!("{} and {} overlap", self.reference(a), self.reference(b)));
                }
            }
        }
        for &(a, b, least) in &self.apart {
            let gap = box_gap(&boxes[a], &boxes[b]);
            if !skip[a] && !skip[b] && gap < least - 1e-9 {
                out.push(format!("{} and {} are {gap:.2} mm apart, less than the {least} asked", self.reference(a), self.reference(b)));
            }
        }
        // the room a connector keeps for its pin labels
        for a in 0..n {
            if skip[a] || self.label_room[a].is_empty() {
                continue;
            }
            if !self.pinned(a) && self.part_inside(a, poses[a], &f, off) && !self.inside(a, poses[a], &f, off) {
                out.push(format!("{}'s labels would be off the board (its pins' names: [board] labels = false leaves them out; a [[label]] word: a place with room beside the part)", self.reference(a)));
            }
            for b in 0..n {
                if b != a && !skip[b] && self.in_label_room(a, poses[a], &boxes[a], b, poses[b], &boxes[b]) && (self.label_room[b].is_empty() || a < b) {
                    out.push(format!("{} stands where {}'s labels go (its pins' names: [board] labels = false leaves them out; a [[label]] word is written beside its part)", self.reference(b), self.reference(a)));
                }
            }
        }
        out
    }

    /// The units placement moves: a group, or one part. Fixed parts are not units.
    fn unit_of(&self, k: usize) -> Vec<usize> {
        match self.kind[k] {
            Kind::Group(g) => self.groups[g].clone(),
            Kind::Follow if self.slide_axis[k].is_some() => (0..self.kind.len()).filter(|&m| self.slide_axis[m] == self.slide_axis[k]).collect(),
            _ => vec![k],
        }
    }

    /// Build a legal placement up from wanted poses: fixed parts as on the
    /// input, then edge parts, groups, parts held near a pad, and the rest
    /// largest first, each at the free spot nearest where it is wanted.
    pub fn legalise(&self, want: &[Pose], w: f64, h: f64) -> Result<Vec<Pose>, String> {
        self.build_up(want, w, h, false)
    }

    /// As `legalise`; with `seed`, a part the input left off the board starts
    /// where it connects: a decoupling cap at its IC pin, any other part at the
    /// middle of its nets' pads already placed (the largest go first).
    /// The first placement: each unit put down in turn where it is wanted or
    /// as near as there is room. The order is a guess (edge parts, groups, the
    /// parts others are held near, then by size), and a part that finds no
    /// room may only be the victim of it: it is then put down first and the
    /// rest fitted round it, a few times over, before "no room" is the answer
    /// (the edge connectors stood where they were first wanted and left a
    /// CH340C no gap, at a size the shrink had reached, 2026-12-02).
    fn build_up(&self, want: &[Pose], w: f64, h: f64, seed: bool) -> Result<Vec<Pose>, String> {
        self.build_up_from(want, w, h, seed, &[], false)
    }

    /// The same, with some parts started from given spots (`from`: the part, and where its
    /// middle is first wanted) and not from where their nets would put them.
    ///
    /// `every`: where a part finds no spot within what holds it near a pin, but has a free spot
    /// further off, the first pass puts it there and goes on, so that the reason names every
    /// such part and not the first alone (three parts each held a little too near were three
    /// refusals, one loosened at a time, 2026-12-06). For the pass whose reason is reported.
    fn build_up_from(&self, want: &[Pose], w: f64, h: f64, seed: bool, from: &[(usize, P)], every: bool) -> Result<Vec<Pose>, String> {
        self.build_up_passes(want, w, h, seed, from, every, false)
    }

    /// A start for the search from wanted poses, as `legalise` makes one, where nobody reads
    /// why there was none: what was in a part's way is not looked into, and no further order is
    /// tried once the time budget has run out (a controller's twenty-odd starts a size were
    /// made outside the budget, each failed order explained to no one: 209 s of one size's
    /// 214 s, a job of 668 s on a budget of 300; 2026-12-08).
    fn legalise_start(&self, want: &[Pose], w: f64, h: f64) -> Option<Vec<Pose>> {
        self.build_up_passes(want, w, h, false, &[], false, true).ok()
    }

    #[allow(clippy::too_many_arguments)]
    fn build_up_passes(&self, want: &[Pose], w: f64, h: f64, seed: bool, from: &[(usize, P)], every: bool, quiet: bool) -> Result<Vec<Pose>, String> {
        let mut first: Vec<usize> = Vec::new();
        let mut said: Option<String> = None;
        loop {
            if quiet && self.deadline.is_some_and(|d| std::time::Instant::now() >= d) {
                return Err("the time budget ran out".into());
            }
            // (the first order's reason is the one said: the later ones need not find theirs)
            let r = self.build_up_in_order(want, w, h, seed, &first, from, every && first.is_empty(), None, !quiet && said.is_none());
            match r {
                Ok(p) => return Ok(p),
                Err((why, k)) => {
                    let why = said.get_or_insert(why).clone();
                    if k == usize::MAX || first.contains(&k) || first.len() >= 8 {
                        return Err(why);
                    }
                    first.insert(0, k);
                }
            }
        }
    }

    /// The same in one order: the units of the parts in `first` before the
    /// others (a part held near another's pad after that other). Err: why,
    /// and the part that found no room (usize::MAX: none in particular).
    ///
    /// `only`: that part's unit alone, with the parts that keep their places (the test that a
    /// part has a spot at all; the placement returned is no whole one).
    ///
    /// `tell`: whether the reason will be read (what stood in the way is looked for only then).
    #[allow(clippy::too_many_arguments)]
    fn build_up_in_order(&self, want: &[Pose], w: f64, h: f64, seed: bool, first: &[usize], from: &[(usize, P)], every: bool, only: Option<usize>, tell: bool) -> Result<Vec<Pose>, (String, usize)> {
        let f = self.frame(w, h);
        // (with `every`: the parts that found no room so far, each put at its nearest free spot)
        let mut missed: Vec<(String, usize)> = Vec::new();
        let all_said = |missed: &[(String, usize)]| -> (String, usize) {
            let more: Vec<&str> = missed[1..].iter().map(|m| m.0.as_str()).collect();
            let also = if more.is_empty() { String::new() } else { format!(". AND, going on with each such part at the nearest free spot found for it, {} more found no room (held as said above): {}", more.len(), more.join(" AND: ")) };
            (format!("{}{also}", missed[0].0), missed[0].1)
        };
        let n = want.len();
        let mut poses = want.to_vec();
        let mut placed: Vec<(usize, Pose, [f64; 4])> = Vec::new();
        // a tab slides as far as it is wanted to, within its edge
        let mut off = [0.0, 0.0];
        for axis in 0..2 {
            if let Some(k) = self.slide_lead[axis] {
                let r = self.slide_range(axis, &f);
                off[axis] = (want[k].at[axis] - self.pinned_pose(k, &f).at[axis]).clamp(r[0].min(0.0), r[1].max(0.0));
            }
        }
        for k in 0..n {
            if self.pinned(k) {
                poses[k] = self.placed_pose(k, &f, off);
                placed.push((k, poses[k], self.court_box(k, poses[k])));
            }
        }
        let mut order: Vec<Vec<usize>> = Vec::new();
        for k in 0..n {
            if matches!(self.kind[k], Kind::Edge(_) | Kind::Facing(_)) {
                order.push(vec![k]);
            }
        }
        order.extend(self.groups.iter().cloned());
        let mut near_parts: Vec<usize> = self.near.iter().map(|n| n.0).collect();
        near_parts.sort();
        near_parts.dedup();
        // the parts a near constraint holds others to go first, so those can be reached
        for &(_, pad, _) in &self.near {
            if let Some(&k) = self.by_ref.get(&self.input.pads[pad].reference) {
                if self.kind[k] == Kind::Free && !near_parts.contains(&k) && !order.iter().any(|u| u.contains(&k)) {
                    order.push(vec![k]);
                }
            }
        }
        // Each held part after the part it is held to, and straight after it: a part held to a
        // part that is itself held (a flash chip's capacitor, the flash held to its controller)
        // went down in the netlist's order, before its own chip, and then its chip's place left it
        // no room; and put down after all of a controller's capacitors, the room kept for it at
        // its chip's pin was theirs by then. A board that had placed was called illegal with three
        // capacitors more (2026-12-06).
        let owners = |k: usize| -> Vec<usize> { self.near.iter().filter(|n| n.0 == k).filter_map(|n| self.by_ref.get(&self.input.pads[n.1].reference).copied()).collect() };
        let held_to = |k: usize| -> Vec<usize> { self.near.iter().filter(|n| self.by_ref.get(&self.input.pads[n.1].reference) == Some(&k)).map(|n| n.0).collect() };
        let mut chain: Vec<usize> = Vec::new();
        let mut stack: Vec<usize> = near_parts.iter().rev().copied().collect();
        let mut waited: Vec<usize> = Vec::new();
        while let Some(k) = stack.pop() {
            if chain.contains(&k) {
                continue;
            }
            // (its owner first, where that is a held part not yet down; once round only, so that
            // two parts held to each other do not wait on each other for ever)
            let before: Vec<usize> = owners(k).into_iter().filter(|o| near_parts.contains(o) && !chain.contains(o) && *o != k).collect();
            if !before.is_empty() && !waited.contains(&k) {
                waited.push(k);
                stack.push(k);
                stack.extend(before);
                continue;
            }
            chain.push(k);
            // (and what is held to it next, in the netlist's order)
            let mut next: Vec<usize> = held_to(k).into_iter().filter(|d| !chain.contains(d)).collect();
            next.sort();
            next.dedup();
            stack.extend(next.into_iter().rev());
        }
        // And the parts held to a part that goes down early (a module on its edge, a chip others
        // are held to) straight after it, before the next such part: a regulator put down where
        // its nets met, beside a module's supply pin, stood where that pin's capacitors had to
        // go, and a board that placed without `overhang` was refused with it (2026-12-06).
        let early = std::mem::take(&mut order);
        for unit in early {
            let mut next: Vec<usize> = unit.iter().flat_map(|&k| held_to(k)).collect();
            order.push(unit);
            next.sort_by_key(|d| chain.iter().position(|c| c == d));
            next.dedup();
            let mut stack: Vec<usize> = next.into_iter().rev().collect();
            while let Some(d) = stack.pop() {
                // (once every part it is held to is down: one held to two parts follows the later)
                let down = |o: usize| self.pinned(o) || order.iter().any(|u| u.contains(&o));
                if order.iter().any(|u| u.contains(&d)) || !owners(d).into_iter().all(down) {
                    continue;
                }
                order.push(vec![d]);
                let mut more: Vec<usize> = held_to(d);
                more.sort_by_key(|x| chain.iter().position(|c| c == x));
                more.dedup();
                stack.extend(more.into_iter().rev());
            }
        }
        for &k in &chain {
            if !order.iter().any(|u| u.contains(&k)) {
                order.push(vec![k]);
            }
        }
        let area = |k: usize| {
            let b = self.court_box(k, want[k]);
            (b[2] - b[0]) * (b[3] - b[1])
        };
        let mut rest: Vec<usize> = (0..n).filter(|&k| self.kind[k] == Kind::Free && !near_parts.contains(&k) && !order.iter().any(|u| u.contains(&k))).collect();
        rest.sort_by(|&a, &b| area(b).total_cmp(&area(a)).then(a.cmp(&b)));
        order.extend(rest.into_iter().map(|k| vec![k]));
        // the parts to put down first (the last named goes first of all), each after what it is held near
        for &p in first.iter().rev() {
            let mut front: Vec<usize> = self.near.iter().filter(|n| n.0 == p).filter_map(|n| self.by_ref.get(&self.input.pads[n.1].reference).copied()).collect();
            front.push(p);
            for (at, k) in front.into_iter().enumerate() {
                if let Some(i) = order.iter().position(|u| u.contains(&k)) {
                    let u = order.remove(i);
                    order.insert(at.min(order.len()), u);
                }
            }
        }

        if let Some(k) = only {
            order.retain(|u| u.contains(&k));
        }
        let reach = (w.max(h)) * 1.5;
        // seeding: a lane straight out from each IC pin whose net leaves the IC,
        // which parts not on that net keep out of (`lanes_of`)
        let mut lanes: Vec<(usize, [f64; 4], usize)> = Vec::new(); // net, box, the IC's side
        for unit in order {
            let first = unit[0];
            let edge = if let Kind::Edge(s) = self.kind[first] { Some(s) } else { None };
            // a single free part may take any rotation it is allowed, the wanted one first
            let turns: Vec<f64> = if unit.len() == 1 && self.kind[first] == Kind::Free {
                let allowed = &self.rotations[first];
                let mut t: Vec<f64> = allowed.iter().copied().filter(|r| (r - want[first].rot).abs() < 1e-9).collect();
                t.extend(allowed.iter().copied().filter(|r| (r - want[first].rot).abs() >= 1e-9));
                t
            } else {
                vec![want[first].rot]
            };
            // an edge part sits as far from its edge as on the input
            let mut base = want.to_vec();
            if seed && unit.len() == 1 && self.kind[first] == Kind::Free && self.fresh[first] {
                let placed_refs: Vec<usize> = placed.iter().map(|x| x.0).collect();
                let target = match self.decap_pin[first] {
                    Some(pin) if self.by_ref.get(&self.input.pads[pin].reference).map(|o| placed_refs.contains(o)).unwrap_or(false) => Some(self.pad_at(pin, &poses)),
                    _ => {
                        let nets: Vec<usize> = self.pads_of[first].iter().filter_map(|&i| self.input.pads[i].net).filter(|&x| !crate::review::is_ground(&self.input.nets[x].name)).collect();
                        let pts: Vec<P> = self
                            .input
                            .pads
                            .iter()
                            .enumerate()
                            .filter(|(_, p)| p.net.map(|x| nets.contains(&x)).unwrap_or(false))
                            .filter(|(_, p)| self.by_ref.get(&p.reference).map(|o| placed_refs.contains(o)).unwrap_or(false))
                            .map(|(i, _)| self.pad_at(i, &poses))
                            .collect();
                        if pts.is_empty() {
                            None
                        } else {
                            Some([pts.iter().map(|q| q[0]).sum::<f64>() / pts.len() as f64, pts.iter().map(|q| q[1]).sum::<f64>() / pts.len() as f64])
                        }
                    }
                };
                if let Some(t) = target {
                    base[first].at = t;
                }
            }
            if let Some(&(_, at)) = from.iter().find(|x| x.0 == first).filter(|_| unit.len() == 1) {
                base[first].at = at;
            }
            // (where along its edge: as wanted, or from the start it is given. A start was not
            // read for a part on an edge, so a large one was tried nowhere but where it was wanted)
            let along = base[first].at;
            if let Some(s) = edge {
                let d = self.edge_dist[first];
                let b = self.body(&f);
                base[first].at = match s {
                    Side::Top => [along[0], b[1] + d],
                    Side::Bottom => [along[0], b[3] - d],
                    Side::Left => [b[0] + d, along[1]],
                    Side::Right => [b[2] - d, along[1]],
                };
            }
            // the ways to try: one; or, a facing part, each edge, the nearest to where it is wanted first
            let mut options: Vec<(Option<Side>, Vec<f64>, Vec<Pose>)> = Vec::new();
            if let (Kind::Facing(_), 1) = (self.kind[first], unit.len()) {
                let b = self.body(&f);
                let c = centre(&self.court_box(first, want[first]));
                let mut edges = vec![(Side::Top, c[1] - b[1]), (Side::Bottom, b[3] - c[1]), (Side::Left, c[0] - b[0]), (Side::Right, b[2] - c[0])];
                edges.sort_by(|x, y| x.1.total_cmp(&y.1));
                edges.retain(|(e, _)| self.facing_on[first].map_or(true, |want| want == *e));
                for (e, _) in edges {
                    let mut bp = base.clone();
                    bp[first] = self.facing_pose(first, e, along, &f);
                    options.push((Some(e), vec![bp[first].rot], bp));
                }
            } else {
                options.push((edge, turns.clone(), base.clone()));
            }
            let mut found = None;
            // (the near rule, how far, the within asked) at the free spot nearest what the unit is held near
            let mut nearest: Option<(usize, f64, f64)> = None;
            let mut nearest_at: Option<(Vec<(usize, Pose)>, Vec<(usize, Pose, [f64; 4])>)> = None;
            let mut starved_at: Option<Vec<(usize, Pose, [f64; 4])>> = None;
            let tried = options.clone();
            let held_unit = unit.iter().any(|&k| self.near.iter().any(|n| n.0 == k));
            let mut last_short: Option<usize> = None;
            for (edge, turns, base) in options {
            // Along an edge the spots are looked through a second time, finely, where the first
            // pass finds none: a gap narrower than its 0.2 mm step is a spot all the same (a module
            // with 0.1 mm to spare between a hole and the distance it was kept from a socket had
            // a place, and whether it was found hung on where the search happened to start from;
            // 2026-12-08).
            // And a part held near a pin, free on the board, is asked last at the spots flush
            // against the part it is held to (`flush_spots`: a pass marked by a step below zero).
            let flush_pass = held_unit && unit.len() == 1 && edge.is_none() && self.kind[first] == Kind::Free;
            let passes: &[f64] = if edge.is_some() { &[0.2, 0.01] } else if flush_pass { &[0.2, -1.0] } else { &[0.2] };
            // (a spot clear of the parts down and refused for something else is no narrow gap
            // missed: the fine pass is for where the first found every spot taken)
            let mut any_clear = false;
            for &step in passes {
            if step > 0.0 && step < 0.2 && any_clear {
                break;
            }
            // (the flush spots, as moves from where the part is wanted, each with its turn)
            let flush: Vec<(f64, f64, Option<f64>)> = if step < 0.0 {
                let down = |pad: usize| self.by_ref.get(&self.input.pads[pad].reference).is_some_and(|o| placed.iter().any(|x| x.0 == *o));
                (0..self.near.len()).filter(|&j| self.near[j].0 == first && down(self.near[j].1)).flat_map(|j| self.flush_spots(j, &poses)).map(|p| (p.at[0] - base[first].at[0], p.at[1] - base[first].at[1], Some(p.rot))).collect()
            } else {
                Vec::new()
            };
            let mut r = 0.0;
            'search: while r <= reach {
                let moves: Vec<(f64, f64, Option<f64>)> = if step < 0.0 {
                    flush.clone()
                } else {
                    let steps: Vec<f64> = if r == 0.0 {
                        vec![0.0]
                    } else if edge.is_some() {
                        vec![0.0, 180.0]
                    } else {
                        (0..36).map(|i| i as f64 * 10.0).collect()
                    };
                    steps.into_iter().map(|t| {
                        let (s, c) = t.to_radians().sin_cos();
                        match edge {
                            Some(Side::Top) | Some(Side::Bottom) => (r * c, 0.0, None),
                            Some(Side::Left) | Some(Side::Right) => (0.0, r * c, None),
                            None => (r * c, r * s, None),
                        }
                    }).collect()
                };
                for (dx, dy, at_turn) in moves {
                    for &rot in turns.iter().filter(|rot| at_turn.map_or(true, |t| (t - **rot).abs() < 1e-9)) {
                        let trial: Vec<(usize, Pose)> = unit.iter().map(|&k| (k, Pose { at: [base[k].at[0] + dx, base[k].at[1] + dy], rot: if unit.len() == 1 { rot } else { base[k].rot } })).collect();
                        if trial.iter().any(|&(k, p)| !self.inside(k, p, &f, off)) {
                            continue;
                        }
                        // (a spot further from what the unit is held near than the nearest free one
                        // kept so far is no use: not asked further, which is most of a held part's spots)
                        if held_unit {
                            let mut probe = poses.clone();
                            for &(k, p) in &trial {
                                probe[k] = p;
                            }
                            let miss = self.near.iter().enumerate().filter(|(_, n)| unit.contains(&n.0)).map(|(j, n)| self.near_gap(j, &probe) - n.2).fold(f64::MIN, f64::max);
                            if miss > 1e-9 && nearest.is_some_and(|(_, best, w)| miss >= best - w - 1e-9) {
                                continue;
                            }
                        }
                        let boxes: Vec<(usize, Pose, [f64; 4])> = trial.iter().map(|&(k, p)| (k, p, self.court_box(k, p))).collect();
                        // a part the intent holds near a pin goes to that pin, across its neighbours' lanes:
                        // the lanes are the placement's own caution, the near rule is asked for (a cap held
                        // within 2.5 mm of a CH340C pin made a roomy board "no room", 2026-12-02)
                        let held_near = unit.iter().any(|&k| self.near.iter().any(|n| n.0 == k));
                        if seed && !lanes.is_empty() && !held_near {
                            let nets: Vec<usize> = unit.iter().flat_map(|&k| self.pads_of[k].iter().filter_map(|&i| self.input.pads[i].net)).collect();
                            // a lane is on its IC's side: a part on the other side does not stand in it
                            if boxes.iter().any(|(k, _, b)| lanes.iter().any(|(net, l, side)| !nets.contains(net) && *side == self.input.footprints[*k].side && overlap(b, l))) {
                                continue;
                            }
                        }
                        if boxes.iter().any(|(k, pk, b)| placed.iter().any(|(o, po, ob)| (overlap(b, ob) && !self.allowed.contains(&((*k).min(*o), (*k).max(*o))) && self.collide(*k, *pk, *o, *po)) || self.too_near(*k, *pk, b, *o, *po, ob))) {
                            continue;
                        }
                        any_clear = true;
                        let mut probe = poses.clone();
                        for &(k, p) in &trial {
                            probe[k] = p;
                        }
                        // keep-outs of the board and of the parts placed so far (and this unit's)
                        let clear_of_keepouts = |probe: &[Pose]| {
                            let placed_now: Vec<usize> = placed.iter().map(|x| x.0).chain(unit.iter().copied()).collect();
                            let kos: Vec<(u32, Vec<P>, Option<usize>)> = self.track_keepouts(probe).into_iter().filter(|z| z.2.map(|o| placed_now.contains(&o)).unwrap_or(true)).collect();
                            unit.iter().all(|&k| self.pads_clear(k, probe, &kos)).then_some(kos)
                        };
                        if !unit.iter().all(|&k| self.near_ok(k, &probe)) {
                            // a free spot too far from what the part is held near: the nearest such is
                            // kept, to say how far a `within` would have to reach if no spot is found
                            let miss = self.near.iter().enumerate().filter(|(_, n)| unit.contains(&n.0)).map(|(j, n)| (j, self.near_gap(j, &probe), n.2)).filter(|x| x.1 > x.2 + 1e-9).max_by(|a, b| (a.1 - a.2).total_cmp(&(b.1 - b.2)));
                            if let Some((j, d, within)) = miss {
                                if nearest.map_or(true, |(_, best, w)| d - within < best - w - 1e-9) && clear_of_keepouts(&probe).is_some() {
                                    nearest = Some((j, d, within));
                                    nearest_at = Some((trial.clone(), boxes.clone()));
                                }
                            }
                            continue;
                        }
                        let Some(kos) = clear_of_keepouts(&probe) else { continue };
                        // and the parts already placed clear of this unit's own keep-outs
                        let mine: Vec<(u32, Vec<P>, Option<usize>)> = kos.iter().filter(|z| z.2.map(|o| unit.contains(&o)).unwrap_or(false)).cloned().collect();
                        if !mine.is_empty() && !placed.iter().all(|x| self.pinned(x.0) || self.pads_clear(x.0, &probe, &mine)) {
                            continue;
                        }
                        // parts held near this unit's pads, not yet placed: there must be room at each
                        // pad once the unit stands here, or it stands somewhere (or some way) else
                        let all: Vec<(usize, Pose, [f64; 4])> = placed.iter().cloned().chain(boxes.iter().cloned()).collect();
                        let done: Vec<usize> = all.iter().map(|x| x.0).collect();
                        // (and the same at the pads of parts already down, where this unit comes close
                        // enough to take the room: two capacitors held to one pin of a module, the
                        // first put where the second then had none, though both fit; 2026-12-06)
                        let close = |d: usize, pad: usize, within: f64| -> bool {
                            let at = self.pad_at(pad, &probe);
                            let size = {
                                let b = self.court_box(d, Pose { at: [0.0, 0.0], rot: 0.0 });
                                (b[2] - b[0]).max(b[3] - b[1])
                            };
                            boxes.iter().any(|(_, _, b)| box_gap(b, &[at[0], at[1], at[0], at[1]]) <= within + size)
                        };
                        // (asked of a part alone, this is left out: whether it has a spot at all)
                        // (the rule that found no room at the last spot is asked first: at the next
                        // spot along it is most often the same one, and the others need not be asked.
                        // The same answer; a controller with seventeen parts held to it took 6 s a pass)
                        let starving = |j: usize| -> bool {
                            let (d, pad, within) = self.near[j];
                            let owner = self.by_ref.get(&self.input.pads[pad].reference).copied();
                            let mine = owner.is_some_and(|o| unit.contains(&o));
                            let theirs = owner.is_some_and(|o| self.pinned(o) || placed.iter().any(|x| x.0 == o));
                            (mine || (theirs && close(d, pad, within))) && !done.contains(&d) && !self.room_near(d, pad, within, &probe, &all, &f, off)
                        };
                        let short = if only.is_some() { None } else { last_short.filter(|&j| starving(j)).or_else(|| (0..self.near.len()).find(|&j| Some(j) != last_short && starving(j))) };
                        if short.is_some() {
                            last_short = short;
                            // (the first spot the unit could take but for that: kept for the message)
                            if starved_at.is_none() {
                                starved_at = Some(boxes.clone());
                            }
                            continue;
                        }
                        found = Some((trial, boxes));
                        break 'search;
                    }
                }
                if step < 0.0 {
                    break;
                }
                r += step;
            }
            if found.is_some() {
                break;
            }
            }
            if found.is_some() {
                break;
            }
            }
            let (trial, boxes) = if let Some(found) = found { found } else {
                // What was in the way, over the spots the unit may take (a coarser pass, made only
                // now): the parts standing where it was first wanted are often not the ones that
                // matter (a module on the top edge, its hole in the far corner and the 19 mm it was
                // kept from a socket left it no spot, and the message named the socket and the hole
                // by it; three checks and a wider board, 2026-12-08).
                let mut way: Vec<(usize, u8, usize, usize)> = Vec::new(); // part, how, spots, spots it alone takes
                let mut hows: Vec<(usize, [usize; 3])> = Vec::new(); // part, spots by each how
                let mut starves: Vec<(usize, usize)> = Vec::new(); // near rule, spots
                let mut asked = 0;
                // (spots the unit fits on the board at, and those of them its labels' room runs off it)
                let (mut on_board, mut labels_off) = (0, 0);
                for (edge, turns, base) in tried.iter().filter(|_| tell) {
                    let mut r = 0.0;
                    while r <= reach {
                        let steps: Vec<f64> = if r == 0.0 { vec![0.0] } else if edge.is_some() { vec![0.0, 180.0] } else if held_unit { (0..36).map(|i| i as f64 * 10.0).collect() } else { (0..12).map(|i| i as f64 * 30.0).collect() };
                        for t in steps {
                            let (sn, cs) = t.to_radians().sin_cos();
                            let (mut dx, mut dy) = (r * cs, r * sn);
                            match edge {
                                Some(Side::Top) | Some(Side::Bottom) => dy = 0.0,
                                Some(Side::Left) | Some(Side::Right) => {
                                    dy = dx;
                                    dx = 0.0;
                                }
                                None => {}
                            }
                            for &rot in turns {
                                let trial: Vec<(usize, Pose)> = unit.iter().map(|&k| (k, Pose { at: [base[k].at[0] + dx, base[k].at[1] + dy], rot: if unit.len() == 1 { rot } else { base[k].rot } })).collect();
                                if trial.iter().any(|&(k, p)| !self.part_inside(k, p, &f, off)) {
                                    continue;
                                }
                                on_board += 1;
                                if trial.iter().any(|&(k, p)| !self.inside(k, p, &f, off)) {
                                    labels_off += 1;
                                    continue;
                                }
                                // (a part held near a pin: only the spots within its reach of it count,
                                // or the largest parts anywhere on the board are what gets named)
                                let mut probe = poses.clone();
                                for &(k, p) in &trial {
                                    probe[k] = p;
                                }
                                if held_unit && !unit.iter().all(|&k| self.near_ok(k, &probe)) {
                                    continue;
                                }
                                let boxes: Vec<(usize, Pose, [f64; 4])> = trial.iter().map(|&(k, p)| (k, p, self.court_box(k, p))).collect();
                                let mut by: Vec<(usize, u8)> = Vec::new();
                                for (k, pk, b) in &boxes {
                                    for (o, po, ob) in &placed {
                                        if let Some(how) = self.in_way(*k, *pk, b, *o, *po, ob).filter(|_| !by.iter().any(|x| x.0 == *o)) {
                                            by.push((*o, how));
                                        }
                                    }
                                }
                                if !by.is_empty() {
                                    for &(o, how) in &by {
                                        match hows.iter_mut().find(|x| x.0 == o) {
                                            Some(x) => x.1[how as usize] += 1,
                                            None => {
                                                let mut c = [0; 3];
                                                c[how as usize] = 1;
                                                hows.push((o, c));
                                            }
                                        }
                                        let alone = (by.len() == 1) as usize;
                                        match way.iter_mut().find(|x| x.0 == o) {
                                            Some(x) => {
                                                x.2 += 1;
                                                x.3 += alone;
                                            }
                                            None => way.push((o, how, 1, alone)),
                                        }
                                    }
                                    continue;
                                }
                                if asked >= 200 {
                                    continue;
                                }
                                asked += 1;
                                let all: Vec<(usize, Pose, [f64; 4])> = placed.iter().cloned().chain(boxes.iter().cloned()).collect();
                                let short = self.near.iter().position(|&(d, pad, within)| {
                                    let mine = self.by_ref.get(&self.input.pads[pad].reference).is_some_and(|o| unit.contains(o));
                                    mine && !all.iter().any(|x| x.0 == d) && !self.room_near(d, pad, within, &probe, &all, &f, off)
                                });
                                if let Some(j) = short {
                                    match starves.iter_mut().find(|x| x.0 == j) {
                                        Some(x) => x.1 += 1,
                                        None => starves.push((j, 1)),
                                    }
                                }
                            }
                        }
                        r += if edge.is_some() { 0.05 } else if held_unit { 0.2 } else { 1.0 };
                    }
                }
                // (each by what reaches furthest: the distance it is kept at, then its labels' room,
                // then its own courtyard)
                for x in way.iter_mut() {
                    if let Some(h) = hows.iter().find(|h| h.0 == x.0) {
                        x.1 = if h.1[1] > 0 { 1 } else if h.1[2] > 0 { 2 } else { 0 };
                    }
                }
                // (the parts that alone take a spot say more than those that only share one)
                if way.iter().any(|x| x.3 > 0) {
                    way.retain(|x| x.3 > 0);
                }
                way.sort_by(|a, b| b.3.cmp(&a.3).then(b.2.cmp(&a.2)).then(a.0.cmp(&b.0)));
                way.truncate(4);
                starves.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
                starves.truncate(2);
                let mut why = self.why_no_room(&unit, &turns, w, h, &way, &starves, only.is_some(), on_board > 0 && labels_off == on_board);
                // (for a part after the first that found no room: what was in its way and how far
                // off it stands, without the holds and the advice over again; six parts round one
                // chip gave 8,000 letters, the chip's seventeen holds six times; 2026-12-09)
                let said_once = [": with what holds it", ": nothing holds", ": the parts placed before it", ". What holds"].iter().filter_map(|m| why.find(m)).min().unwrap_or(why.len());
                let head = why.len();
                let brief_head = why[..said_once].to_string();
                // parts held near this unit's pads that are not yet placed: how near each could
                // stand, with the unit at the first spot it could have taken but for them
                if let Some(at) = &starved_at {
                    let mut probe = poses.clone();
                    for &(k, p, _) in at {
                        probe[k] = p;
                    }
                    let all: Vec<(usize, Pose, [f64; 4])> = placed.iter().cloned().chain(at.iter().cloned()).collect();
                    for (j, &(d, pad, within)) in self.near.iter().enumerate() {
                        let owned = self.by_ref.get(&self.input.pads[pad].reference).is_some_and(|o| unit.contains(o));
                        if !owned || all.iter().any(|x| x.0 == d) {
                            continue;
                        }
                        if let Some(least) = self.least_near(j, &probe, &all, &f, off, 10.0).filter(|l| *l > within + 1e-9) {
                            let p = &self.input.pads[pad];
                            why += &format!(". {} can stand no nearer than {} mm to {}.{} (its `within` is {within}; measured pad middle to pad middle, from its pad on that pin's net where it has one): a `within` of {:.1} or more has room", self.reference(d), shown_against(least, within), p.reference, p.num, (least * 10.0).ceil() / 10.0 + 0.1);
                        }
                    }
                }
                if let Some((j, d, within)) = nearest {
                    let (k, pad) = (self.near[j].0, &self.input.pads[self.near[j].1]);
                    why += &format!(". The nearest free spot found leaves {} {} mm from {}.{} (its `within` is {within}): a `within` of {:.1} or more has room as the other parts stand", self.reference(k), shown_against(d, within), pad.reference, pad.num, (d * 10.0).ceil() / 10.0 + 0.1);
                    // (a `near` to a pad far longer than the reach asked: its middle is what is
                    // measured to, and a part at its end is 33 mm "away"; a probe's 55 mm pad, two
                    // rounds running, 2026-12-09)
                    why += &self.long_pad_note(self.near[j].1, within);
                }
                if !missed.is_empty() {
                    why = format!("{brief_head}{}", &why[head..]);
                }
                missed.push((why, first));
                match nearest_at {
                    Some(at) if every && missed.len() < 6 => at,
                    _ => return Err(all_said(&missed)),
                }
            };
            for (k, p) in trial {
                poses[k] = p;
            }
            if seed {
                for &k in &unit {
                    lanes.extend(self.lanes_of(k, &poses));
                }
            }
            placed.extend(boxes);
        }
        if !missed.is_empty() {
            return Err(all_said(&missed));
        }
        if only.is_some() || self.legal(&poses, w, h) {
            Ok(poses)
        } else {
            let p = self.problems(&poses, w, h);
            Err((format!("the parts fit one by one but not all together: {}{}", p.join("; "), self.holds_involved(&poses)), usize::MAX))
        }
    }

    /// For a placement whose `near` constraints are not all met: everything that holds the parts
    /// involved, in words. The constraint that ends up broken is often not the one at fault: a
    /// regulator held within reach of a connector stood in a crowded corner, and what was
    /// reported was only its capacitors being too far from it; loosening those changed nothing
    /// (an agent's sensor board, three checks spent, 2026-12-05).
    pub fn holds_involved(&self, poses: &[Pose]) -> String {
        let owner = |pad: usize| self.by_ref.get(&self.input.pads[pad].reference).copied();
        // the parts of every broken `near`, then what those are themselves held near, and so on
        let mut parts: Vec<usize> = Vec::new();
        for (j, &(k, pad, within)) in self.near.iter().enumerate() {
            if self.near_gap(j, poses) > within + 1e-9 {
                parts.push(k);
                parts.extend(owner(pad));
            }
        }
        let mut at = 0;
        while at < parts.len() {
            let k = parts[at];
            at += 1;
            for &(d, pad, _) in &self.near {
                let o = owner(pad);
                for other in [(d == k).then_some(o).flatten(), (o == Some(k)).then_some(d)].into_iter().flatten() {
                    if !parts.contains(&other) {
                        parts.push(other);
                    }
                }
            }
        }
        parts.sort();
        parts.dedup();
        let held: Vec<String> = parts.iter().filter_map(|&k| {
            let how = self.held_how(k);
            (!how.is_empty()).then(|| format!("{}: {}", self.reference(k), how.join(", ")))
        }).collect();
        if held.is_empty() {
            String::new()
        } else {
            format!(". Everything that holds the parts involved (any of these may be the one to loosen, not only what is named above): {}", held.join("; "))
        }
    }

    /// What holds a part, in words: how it is placed, and every `near` it is in, either way.
    fn held_how(&self, k: usize) -> Vec<String> {
        let side = |s: Side| format!("{s:?}").to_lowercase();
        let mut out: Vec<String> = match self.kind[k] {
            Kind::Fixed => vec!["fixed where it is".to_string()],
            Kind::Corner => vec![match self.corner_off[k] {
                Some((right, _, bottom, _)) => format!("held to the {}-{} corner by [[corner]] (`corners` there says which corner each part takes)", if bottom { "bottom" } else { "top" }, if right { "right" } else { "left" }),
                None => "held to a corner".to_string(),
            }],
            Kind::Follow => vec!["on a tab of the outline".to_string()],
            Kind::Facing(s) => {
                // (said as the intent names it: a back part's top and bottom are kept changed over)
                let s = if self.input.footprints[k].side != 0 { across(s) } else { s };
                vec![match self.facing_on[k] {
                    Some(e) => format!("its {} side faces out on the {} edge", side(s), side(e)),
                    None => format!("its {} side faces out on an edge", side(s)),
                }]
            }
            Kind::Edge(s) => vec![format!("on the {} edge", side(s))],
            Kind::Group(_) => vec!["in a group".to_string()],
            Kind::Free => Vec::new(),
        };
        for &(d, pad, within) in &self.near {
            let p = &self.input.pads[pad];
            if d == k {
                out.push(format!("within {within} mm of {}.{}", p.reference, p.num));
            } else if self.by_ref.get(&p.reference) == Some(&k) {
                out.push(format!("{} is held within {within} mm of its pad {}", self.reference(d), p.num));
            }
        }
        for &(a, b, least) in &self.apart {
            if a == k || b == k {
                out.push(format!("at least {least} mm from {}", self.reference(if a == k { b } else { a })));
            }
        }
        out
    }

    /// Why a unit found no spot: bigger than the board in every rotation it
    /// may take, or the board full where it would go.
    fn why_no_room(&self, unit: &[usize], turns: &[f64], w: f64, h: f64, way: &[(usize, u8, usize, usize)], starves: &[(usize, usize)], alone: bool, labels_off: bool) -> String {
        let names: Vec<&str> = unit.iter().map(|&k| self.reference(k)).collect();
        let name = if names.len() == 1 { names[0].to_string() } else { format!("the group {}", names.join(", ")) };
        let size = |rot: Option<f64>| {
            let pts: Vec<P> = unit.iter().flat_map(|&k| {
                let p = Pose { at: [0.0, 0.0], rot: rot.unwrap_or(self.input.footprints[k].rot) };
                self.court_at(k, p).into_iter().flatten()
            }).collect();
            let b = bbox(&pts);
            (b[2] - b[0], b[3] - b[1])
        };
        let edge = matches!(self.kind[unit[0]], Kind::Edge(_));
        let fits = turns.iter().any(|&r| { let (a, b) = size(Some(r)); a <= w + 1e-9 && b <= h + 1e-9 });
        if !fits && !edge {
            let (a, b) = size(turns.first().copied());
            return format!("{name}'s courtyard is {a:.1} x {b:.1} mm in every rotation it may take, and the board is {w:.1} x {h:.1}");
        }
        let me = unit[0];
        let in_way: Vec<String> = way.iter().map(|&(o, how, _, _)| {
            let r = self.reference(o);
            match how {
                1 => match self.apart.iter().find(|p| (p.0, p.1) == (o.min(me), o.max(me))) {
                    Some(p) => format!("{r} (the {} mm they are kept apart)", p.2),
                    None => format!("{r} (kept apart from it)"),
                },
                // (whose room and for what: a word asked beside a sensor was called "the room kept
                // for pin labels beside one of the two", 2026-12-09)
                2 => {
                    let whose = if self.label_room[o].is_empty() { me } else { o };
                    let what = if self.word_rooms[whose].is_some() && self.label_room[whose].len() == 1 { "the word a [[label]] asks there" } else if self.word_rooms[whose].is_some() { "its pins' names and the word a [[label]] asks there" } else { "its pins' names" };
                    format!("{r} (the room kept beside {} for {what})", if whose == o { "it".to_string() } else { self.reference(me).to_string() })
                }
                _ => match self.kind[o] {
                    Kind::Corner => format!("{r} (in its corner)"),
                    Kind::Fixed | Kind::Follow => format!("{r} (fixed where it is)"),
                    _ => r.to_string(),
                },
            }
        }).collect();
        let short: Vec<String> = starves.iter().map(|&(j, _)| {
            let (d, pad, within) = self.near[j];
            let p = &self.input.pads[pad];
            format!("{} then has no room within {within} mm of {}.{}", self.reference(d), p.reference, p.num)
        }).collect();
        if labels_off {
            let what = if self.word_rooms[me].is_some() { "the word a [[label]] asks beside it" } else { "its pins' names" };
            return format!("{name} fits on the {w:.1} x {h:.1} mm board, but nowhere with the room kept beside it for {what}: wherever it may stand, that room runs off the board. What holds it: {}. A hold that lets it stand further in (or turned another way) keeps the room; without the room it is placed, and labelled only where space is left", { let how = self.held_how(me); if how.is_empty() { "nothing in the intent".to_string() } else { how.join(", ") } });
        }
        let before = if alone { "" } else { ", placed before it" };
        let taken = match (in_way.is_empty(), short.is_empty()) {
            (true, true) => String::new(),
            (false, true) => format!(" (in the way over the spots it could take{before}: {})", in_way.join(", ")),
            (true, false) => format!(" (where it could stand, {})", short.join(" and ")),
            (false, false) => format!(" (in the way over the spots it could take{before}: {}; and where it clears those, {})", in_way.join(", "), short.join(" and ")),
        };
        // What holds it, and what holds the parts it is held near: where a part is held to a spot
        // others are held to as well, a larger board does not help and loosening one of them
        // does (three capacitors each held within reach of one module's pins: the message named
        // the parts in the way and a larger board, and it was a `within` that had to grow; an
        // agent's clock, seven checks, 2026-12-05).
        let owner = |pad: usize| self.by_ref.get(&self.input.pads[pad].reference).copied();
        let mut about: Vec<usize> = unit.to_vec();
        for &(d, pad, _) in &self.near {
            if unit.contains(&d) {
                about.extend(owner(pad).filter(|o| !about.contains(o)));
            }
        }
        // (and what holds the parts in the way: a hole in its corner is a thing to move too)
        for &(o, _, _, _) in way {
            if !about.contains(&o) {
                about.push(o);
            }
        }
        let held: Vec<String> = about.iter().filter_map(|&k| {
            let how = self.held_how(k);
            (!how.is_empty()).then(|| format!("{}: {}", self.reference(k), how.join(", ")))
        }).collect();
        if alone {
            return format!("no spot for {name} with nothing else on the board but the parts that keep their places{taken}. What holds it and them: {}. One of these has to give (another corner or edge, a smaller `at_least`, a larger `within`), or the {w:.1} x {h:.1} mm board be larger that way", held.join("; "));
        }
        if held.is_empty() {
            return format!("no free spot for {name}{taken}: the parts placed before it leave no gap it fits on the {w:.1} x {h:.1} mm board (a larger board, or fewer parts held where they are)");
        }
        // (a part nothing holds, squeezed out by parts that are held: no rule of its own to loosen)
        if unit.iter().all(|&k| self.held_how(k).is_empty()) {
            return format!("no free spot for {name}{taken}: nothing holds {name} itself; the parts placed before it, held as they are, leave no gap it fits on the {w:.1} x {h:.1} mm board. What holds them: {}. A larger board, one of these loosened, or {name} given its place ([[at]], [[edge]]) so the others are fitted round it", held.join("; "));
        }
        // Which of them: the review asks a small capacitor near each IC power pin and nothing of
        // the other parts held there. Told only to loosen "one of these", an agent loosened a
        // controller's capacitors, and the review then failed the board on them (four checks and
        // a placement, 2026-12-09).
        let limit = self.intent.review.decap_within;
        let mut caps: Vec<String> = Vec::new();
        let mut others: Vec<String> = Vec::new();
        // The parts in its way that are held near a pin themselves and went down first: a larger
        // `within` for one of those moves nothing, since it is put at the free spot nearest its
        // pin whatever its reach. Six checks were spent loosening a crystal that stood where two
        // capacitors had to go, each answer naming it first among the parts to loosen, until it
        // was given a place by hand (2026-12-09).
        let ahead: Vec<usize> = way.iter().map(|x| x.0).filter(|&o| !self.pinned(o) && !unit.contains(&o) && self.near.iter().any(|n| n.0 == o)).collect();
        for &(d, pad, _) in &self.near {
            if ahead.contains(&d) {
                continue;
            }
            if about.contains(&d) || owner(pad).is_some_and(|o| about.contains(&o)) {
                let r = self.reference(d).to_string();
                let list = if self.decap_pin[d].is_some() { &mut caps } else { &mut others };
                if !list.contains(&r) {
                    list.push(r);
                }
            }
        }
        let which = match (caps.is_empty(), others.is_empty()) {
            (false, false) => format!(". Which to loosen: the review asks a small capacitor within {limit} mm of each IC power pin and nothing of the other parts held here, so those first ({}); a power pin's capacitor ({}) held further than {limit} mm is warned of by the decoupling check, whatever its `within`", others.join(", "), caps.join(", ")),
            (false, true) => format!(". All of these are power pins' capacitors ({}), and the review's decoupling check warns of one further than {limit} mm from its pin whatever its `within`: where they cannot all stand that near, a larger `within` places the board and that check says which pins are short", caps.join(", ")),
            _ => String::new(),
        };
        let moved = if ahead.is_empty() {
            String::new()
        } else {
            let names: Vec<&str> = ahead.iter().map(|&o| self.reference(o)).collect();
            format!(". Not {}: {} in its way, held near a pin {} and put down first at the free spot nearest that pin, which a larger `within` does not change. What moves {} is a place of {} own ([[at]]), clear of the pins {name} and the parts like it are held to; the parts held to {} then follow", names.join(" or "), if names.len() == 1 { "it stands" } else { "they stand" }, if names.len() == 1 { "itself" } else { "themselves" }, if names.len() == 1 { "it" } else { "one of them" }, if names.len() == 1 { "its" } else { "its" }, if names.len() == 1 { "it" } else { "that one" })
        };
        format!("no free spot for {name}{taken}: with what holds it, the parts placed before it leave it nowhere on the {w:.1} x {h:.1} mm board. What holds it and what it is held to: {}. Loosening one of these (a larger `within`, a smaller `at_least`) is more likely to free it than a larger board{which}{moved}", held.join("; "))
    }

    /// Wanted poses for a new size, from a placement at another: what moves
    /// keeps its place in proportion; a group moves by its first part.
    pub fn squeeze(&self, from: &[Pose], wf: f64, hf: f64, w: f64, h: f64) -> Vec<Pose> {
        let o = self.origin();
        let scale = |p: P| [o[0] + (p[0] - o[0]) * w / wf, o[1] + (p[1] - o[1]) * h / hf];
        let mut out = from.to_vec();
        let f = self.frame(w, h);
        let off = self.slide(from, &self.frame(wf, hf));
        for k in 0..from.len() {
            match self.kind[k] {
                Kind::Fixed | Kind::Corner | Kind::Follow => out[k] = self.placed_pose(k, &f, off),
                Kind::Group(g) if self.groups[g][0] != k => {}
                Kind::Group(g) => {
                    let a = scale(from[k].at);
                    let (dx, dy) = (a[0] - from[k].at[0], a[1] - from[k].at[1]);
                    for &m in &self.groups[g] {
                        out[m].at = [from[m].at[0] + dx, from[m].at[1] + dy];
                    }
                }
                _ => out[k].at = scale(from[k].at),
            }
        }
        out
    }

    /// Parts the input left off the board (KiCad's "update from schematic"
    /// piles them beside it): wanted at the middle of what they connect to.
    pub fn gather(&self, poses: &[Pose]) -> Vec<Pose> {
        let f = self.outline;
        let mut out = poses.to_vec();
        let on = |k: usize| {
            let c = centre(&self.court_box(k, poses[k]));
            c[0] >= f[0] && c[0] <= f[2] && c[1] >= f[1] && c[1] <= f[3]
        };
        for k in 0..poses.len() {
            if self.pinned(k) || on(k) {
                continue;
            }
            let nets: Vec<usize> = self.pads_of[k].iter().filter_map(|&i| self.input.pads[i].net).collect();
            let mut sum = [0.0, 0.0];
            let mut count = 0.0;
            for (i, p) in self.input.pads.iter().enumerate() {
                let Some(j) = self.by_ref.get(&p.reference).copied() else { continue };
                if j == k || !on(j) || !p.net.map(|nn| nets.contains(&nn)).unwrap_or(false) {
                    continue;
                }
                let q = self.pad_at(i, poses);
                sum = [sum[0] + q[0], sum[1] + q[1]];
                count += 1.0;
            }
            out[k].at = if count > 0.0 { [sum[0] / count, sum[1] / count] } else { centre(&f) };
        }
        out
    }

    /// The board with the parts at these poses and the outline at this size.
    pub fn board_at(&self, poses: &[Pose], w: f64, h: f64) -> Board {
        let mut b = self.base.clone();
        let input = self.input;
        for (k, f) in input.footprints.iter().enumerate() {
            let p = poses[k];
            if p == (Pose { at: f.at, rot: norm(f.rot) }) {
                continue;
            }
            // judged where it will be written: the router is chaotic at this
            // scale (gen0006: 4 missing, 1 with every pad 30 nm over), and the
            // search kept a lucky candidate the rounded board then lost
            let p = Pose { at: [snap(p.at[0]), snap(p.at[1])], rot: snap(p.rot) };
            // to KiCad's nanometre, as its export of the written board will say
            // (the router is chaotic at the last bit: a board read back from its
            // own JSON once routed 7 missing against 1, 2026-11-29)
            let mv = |q: P| {
                let r = add(p.at, turn(turn([q[0] - f.at[0], q[1] - f.at[1]], -f.rot), p.rot));
                [nm(r[0]), nm(r[1])]
            };
            for &i in &self.pads_of[k] {
                let pad = &mut b.pads[i];
                for poly in pad.polys.values_mut() {
                    for q in poly.iter_mut() {
                        *q = mv(*q);
                    }
                }
                pad.at = pad.at.map(mv);
                // the hole moves too: [x, y, diameter] (left behind, the router saw
                // no holes where the through-hole pads were: 2026-11-29)
                pad.drill = pad.drill.map(|[x, y, d]| {
                    let q = mv([x, y]);
                    [q[0], q[1], d]
                });
                pad.slot = pad.slot.map(|[a, b]| [mv(a), mv(b)]);
                pad.spoke_angle += p.rot - f.rot;
            }
            let owner = Some(f.reference.clone());
            for g in b.graphics.iter_mut().filter(|g| g.owner == owner) {
                g.polys.iter_mut().flatten().for_each(|q| *q = mv(*q));
            }
            for g in b.via_graphics.iter_mut().filter(|g| g.owner == owner) {
                g.polys.iter_mut().flatten().for_each(|q| *q = mv(*q));
            }
            for m in b.mask_openings.iter_mut().filter(|m| m.owner == owner) {
                m.polys.iter_mut().flatten().for_each(|q| *q = mv(*q));
            }
            for z in b.keepouts.iter_mut().filter(|z| z.owner == owner) {
                z.poly.iter_mut().for_each(|q| *q = mv(*q));
            }
            let fp = &mut b.footprints[k];
            fp.courtyard.iter_mut().chain(fp.courtyard_other.iter_mut()).flatten().for_each(|q| *q = mv(*q));
            fp.at = p.at;
            fp.rot = p.rot;
        }
        // the outline, and what is drawn to its right or bottom edge
        let fr = self.frame(w, h);
        let off = self.slide(poses, &fr);
        b.outline = if self.shaped { self.rings_at(&fr, off) } else { vec![vec![[fr[0], fr[1]], [fr[2], fr[1]], [fr[2], fr[3]], [fr[0], fr[3]]]] };
        for z in b.zones.iter_mut() {
            self.follow_area(&mut z.outline, &fr, off);
            for r in z.rings.iter_mut() {
                self.follow_area(r, &fr, off);
            }
        }
        for k in b.keepouts.iter_mut().filter(|k| k.owner.is_none()) {
            self.follow_area(&mut k.poly, &fr, off);
        }
        b
    }

    /// Rank a routed placement, and the review behind it.
    fn rank(&self, poses: &[Pose], w: f64, h: f64, out: &Output) -> (Rank, Vec<crate::review::Check>) {
        let (m, b, f, i, cost) = crate::tries::score(out);
        if m > 0 {
            return ((m, b, f, i, f64::MAX, cost), Vec::new());
        }
        let checks = crate::review::review(&self.board_at(poses, w, h), out, &self.intent);
        ((m, b, f, i, crate::review::penalty(&checks), cost), checks)
    }

    /// Route a placement once; the score orders results as `--tries` does.
    pub fn judge(&self, poses: &[Pose], w: f64, h: f64) -> Output {
        self.spent.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let b = self.board_at(poses, w, h);
        let out = run::route(&b, setup::options(&self.router_args, &b));
        // PLUMB_DOUBT_DIR: each candidate with a thermal spoke in doubt, as the plan the writer takes
        // (tools/kicad_place.py unplaced.kicad_pcb plan.json), to set the doubt against KiCad's DRC
        if !out.doubtful.is_empty() {
            if let Some(dir) = std::env::var_os("PLUMB_DOUBT_DIR") {
                let n = std::fs::read_dir(&dir).map(|d| d.count()).unwrap_or(0);
                let v = serde_json::json!({ "plan": self.plan(poses, w, h), "doubtful": out.doubtful, "missing": out.missing });
                let _ = std::fs::write(std::path::Path::new(&dir).join(format!("doubt{n:03}.json")), serde_json::to_string_pretty(&v).unwrap());
            }
        }
        out
    }

    /// Each part where it stands, as `[[at]]` says a place: the middle of its courtyard in mm
    /// from the board's top-left corner, and its rotation. (The report's `parts` are footprint
    /// origins in KiCad's own sheet coordinates, some 100 mm off: an agent could not carry a
    /// part's place from one into the other.)
    pub fn places(&self, poses: &[Pose]) -> serde_json::Value {
        let o = self.origin();
        let at: serde_json::Map<String, serde_json::Value> = poses
            .iter()
            .enumerate()
            .map(|(k, p)| {
                let c = centre(&self.court_box(k, *p));
                (self.reference(k).to_string(), serde_json::json!({ "x": snap(c[0] - o[0]), "y": snap(c[1] - o[1]), "rotation": snap(p.rot) }))
            })
            .collect();
        serde_json::Value::Object(at)
    }

    /// The placement as tools/kicad_place.py writes it: each part's place,
    /// the outline and how a resize moved it, slid tabs, adopted keep-outs.
    pub fn plan(&self, poses: &[Pose], w: f64, h: f64) -> serde_json::Value {
        use serde_json::json;
        let o = self.origin();
        let (wi, hi) = self.input_size();
        let parts: serde_json::Map<String, serde_json::Value> = poses.iter().enumerate().map(|(k, p)| (self.reference(k).to_string(), json!([snap(p.at[0]), snap(p.at[1]), snap(p.rot)]))).collect();
        // an outline that is not a plain rectangle stays as drawn (null: left alone)
        let outline = if self.keeps_outline() { serde_json::Value::Null } else { json!([o[0], o[1], o[0] + w, o[1] + h]) };
        let (cut, shift) = self.resize(w, h);
        let adopted: Vec<serde_json::Value> = self.adopted().into_iter().map(|(b, r)| json!({ "box": b, "part": r })).collect();
        json!({ "parts": parts, "outline": outline, "old_outline": [o[0], o[1], o[0] + wi, o[1] + hi], "cut": cut, "shift": shift, "slide": self.slide_of(poses, w, h), "keepouts_with_parts": adopted })
    }

    /// A time budget for the search, seconds (0: none).
    pub fn with_time(mut self, seconds: f64) -> Self {
        self.deadline = (seconds > 0.0).then(|| std::time::Instant::now() + std::time::Duration::from_secs_f64(seconds));
        self
    }

    /// A budget for the search in routed candidates (None: none): the same
    /// board, intent, seed, width and budget give the same answer anywhere.
    pub fn with_budget(mut self, candidates: Option<usize>) -> Self {
        self.budget = candidates;
        self
    }

    /// How many candidates are routed at once (the search's width is not this).
    pub fn with_workers(mut self, n: usize) -> Self {
        self.workers = n.max(1);
        self
    }

    /// Candidates routed so far.
    pub fn spent(&self) -> usize {
        self.spent.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn out_of_time(&self) -> bool {
        self.out_of().is_some()
    }

    /// Which budget has run out, if either: "the budget of 40 routed candidates", "the time budget".
    fn out_of(&self) -> Option<String> {
        if let Some(b) = self.budget.filter(|&b| self.spent() >= b) {
            return Some(format!("the budget of {b} routed candidates"));
        }
        self.deadline.filter(|&d| std::time::Instant::now() >= d).map(|_| "the time budget".to_string())
    }

    pub fn with_on_complete(mut self, f: impl Fn(&Placer, &[Pose], f64, f64) + Send + Sync + 'a) -> Self {
        self.on_complete = Some(Box::new(f));
        self
    }

    pub fn with_anneal(mut self, moves: usize) -> Self {
        self.anneal_moves = moves;
        self
    }

    /// The fast stage at one size: one annealing chain a thread (the first
    /// from `start`, the rest from random scatters of it), each chain's best
    /// routed, the best routed returned. None if annealing is off.
    /// Returns the placement, what it left missing, and how many were routed.
    fn shortlist(&self, start: &[Pose], w: f64, h: f64, threads: usize, rng: &mut Rng) -> Option<(Vec<Pose>, usize, usize)> {
        if self.anneal_moves == 0 {
            return None;
        }
        let t0 = std::time::Instant::now();
        let scorer = anneal::Scorer::new(self, w, h, start);
        let f = self.frame(w, h);
        let chains = threads.max(1);
        // the scatters' wanted poses drawn in order (the same seed, the same
        // search), then made legal in parallel; a few spare in case some fail
        let mut wants: Vec<(Vec<Pose>, u64)> = Vec::new();
        for _ in 0..(chains - 1) * 2 {
            let t = rng.range(0.3, 1.0);
            let mut want = start.to_vec();
            for k in 0..want.len() {
                if self.kind[k] == Kind::Free && rng.unit() < t {
                    want[k].at = [rng.range(f[0], f[2]), rng.range(f[1], f[3])];
                    let r = &self.rotations[k];
                    want[k].rot = r[rng.pick(r.len())];
                }
            }
            wants.push((want, rng.next()));
        }
        let first_seed = rng.next();
        let legal: Mutex<Vec<Option<Vec<Pose>>>> = Mutex::new(vec![None; wants.len()]);
        let next = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..threads.min(self.workers).clamp(1, wants.len().max(1)) {
                s.spawn(|| loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if i >= wants.len() {
                        break;
                    }
                    let p = self.legalise_start(&wants[i].0, w, h);
                    legal.lock().unwrap()[i] = p;
                });
            }
        });
        let mut froms: Vec<(Vec<Pose>, u64)> = vec![(start.to_vec(), first_seed)];
        for (p, (_, seed)) in legal.into_inner().unwrap().into_iter().zip(wants.iter()) {
            if let Some(p) = p {
                if froms.len() < chains {
                    froms.push((p, *seed));
                }
            }
        }
        let scattered = t0.elapsed().as_secs_f64();
        // (kept by chain, not by which finished first: equal scores must sort the same on any machine)
        let found: Mutex<Vec<Option<(Vec<Pose>, f64)>>> = Mutex::new(vec![None; froms.len()]);
        std::thread::scope(|s| {
            for (i, (from, seed)) in froms.iter().enumerate() {
                let (scorer, found) = (&scorer, &found);
                s.spawn(move || {
                    let r = self.anneal(scorer, from, w, h, self.anneal_moves, *seed);
                    found.lock().unwrap()[i] = Some(r);
                });
            }
        });
        let mut found: Vec<(Vec<Pose>, f64)> = found.into_inner().unwrap().into_iter().flatten().collect();
        found.sort_by(|a, b| a.1.total_cmp(&b.1));
        found.dedup_by(|a, b| a.0 == b.0);
        let annealed = t0.elapsed().as_secs_f64();
        let outs: Mutex<Vec<Option<Output>>> = Mutex::new((0..found.len()).map(|_| None).collect());
        let next = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..threads.min(self.workers).clamp(1, found.len()) {
                s.spawn(|| {
                    crate::prof::set_quiet(true);
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        if i >= found.len() {
                            break;
                        }
                        let o = self.judge(&found[i].0, w, h);
                        outs.lock().unwrap()[i] = Some(o);
                    }
                });
            }
        });
        let outs: Vec<Output> = outs.into_inner().unwrap().into_iter().map(|o| o.expect("routed")).collect();
        let ranked: Vec<Rank> = (0..found.len()).map(|i| self.rank(&found[i].0, w, h, &outs[i]).0).collect();
        let best = (0..found.len()).min_by(|&a, &b| ranked[a].partial_cmp(&ranked[b]).unwrap().then(a.cmp(&b))).unwrap();
        let t = scorer.terms(&found[best].0);
        eprintln!(
            "place: {w:.1} x {h:.1} anneal: {} chains x {} moves in {annealed:.1} s ({scattered:.1} s making the starts); routed missing {:?}; best: score {:.1} ({} trapped, {:.0} mm wire, {} crossings), {} missing ({:.1} s in all)",
            found.len(),
            self.anneal_moves,
            outs.iter().map(|o| o.missing).collect::<Vec<_>>(),
            found[best].1,
            t.trapped,
            t.hpwl,
            t.cross,
            outs[best].missing,
            t0.elapsed().as_secs_f64()
        );
        let routed = found.len();
        Some((found.swap_remove(best).0, outs[best].missing, routed))
    }

    /// The connectors that keep room for their pin labels.
    pub fn label_parts(&self) -> Vec<String> {
        (0..self.label_room.len()).filter(|&k| !self.label_room[k].is_empty()).map(|k| self.reference(k).to_string()).collect()
    }

    /// The same placer keeping no label room beside these parts: the others keep theirs. For a
    /// board that has no room for the parts and that room both: what the intent asks stands, and
    /// the labels take what room is left (a 16 x 19 mm board with a header on one edge and a USB
    /// socket on the other was refused once the header kept room for its labels, 2026-12-06).
    /// The same placer with every part held near a pin free to stand in the room that pin's part
    /// keeps for its pin labels, and which those are (the held part, the pin, its `within`): for
    /// a board where one has a spot clear of that room with the two alone, and none as the
    /// board is (its connector on an edge, the open side off the board).
    pub fn with_held_parts_in_label_rooms(mut self) -> (Self, Vec<(String, String, f64)>) {
        let loosed: Vec<(String, String, f64)> = (0..self.near.len())
            .filter(|&j| !self.near_tight[j])
            .map(|j| {
                let (d, pad, within) = self.near[j];
                let p = &self.input.pads[pad];
                (self.reference(d).to_string(), format!("{}.{}", p.reference, p.num), within)
            })
            .collect();
        self.near_tight = vec![true; self.near.len()];
        if let Ok(mut m) = self.first_memo.lock() {
            m.clear();
        }
        (self, loosed)
    }

    /// Which ways the first placement is looked for. The last, the parts drawn together on a
    /// larger board and squeezed down, takes ten seconds and more to fail, and over 231 recorded
    /// checks it found a placement on one board, at the first asking. Where room kept for labels
    /// is given up step by step, each step is asked the quick ways first and the last way only
    /// if none has room: a check took 36 s to reach a placement the third step finds in one
    /// (2026-12-09). The work is the same where no step has room.
    pub fn ways(mut self, ways: Ways) -> Self {
        self.ways = ways;
        self
    }

    pub fn without_label_room_of(mut self, parts: &[String]) -> Self {
        for k in 0..self.label_room.len() {
            if parts.iter().any(|p| p == self.reference(k)) {
                self.label_room[k].clear();
                self.word_rooms[k] = None;
            }
        }
        self.first_memo = std::sync::Mutex::new(Vec::new());
        self
    }

    pub fn with_router_args(mut self, args: Vec<String>) -> Self {
        self.router_args = args;
        self
    }

    /// The placement a search starts from at the intent's size, or why none.
    pub fn start(&self, c: &Constraints) -> Result<Vec<Pose>, String> {
        let (w_in, h_in) = self.input_size();
        let (w, h) = (c.board.width.unwrap_or(w_in), c.board.height.unwrap_or(h_in));
        self.first_placement(w, h).map_err(|why| format!("no room for the parts at {w:.1} x {h:.1} mm: {why}"))
    }

    /// The first placement at a size: built up part by part; where that finds
    /// no room, built up on a larger board and squeezed down to the size in
    /// steps, the parts drawn together between them (the annealer, unrouted).
    /// A tight board is packed staggered in ways one pass of nearest-free-spot
    /// does not find, and the shrink reaches by exactly this squeezing (a
    /// trial run: 16 x 19 came complete by shrinking and was "no room" asked
    /// for directly, 2026-12-02). Err: the first build-up's reason.
    pub fn first_placement(&self, w: f64, h: f64) -> Result<Vec<Pose>, String> {
        // (the same question is asked up to three times in one run: whether the labels' room
        // fits, the check, the search's start; a refusal took its minutes each time)
        if let Some(known) = self.first_memo.lock().ok().and_then(|m| m.iter().find(|x| x.0 == (w, h)).map(|x| x.1.clone())) {
            return known;
        }
        let r = self.first_placement_at(w, h);
        if let Ok(mut m) = self.first_memo.lock() {
            m.push(((w, h), r.clone()));
        }
        r
    }

    fn first_placement_at(&self, w: f64, h: f64) -> Result<Vec<Pose>, String> {
        let (w_in, h_in) = self.input_size();
        let seed = self.fresh.iter().any(|&x| x);
        let gathered = self.gather(&self.input_poses());
        let want = self.squeeze(&gathered, w_in, h_in, w, h);
        // Each part alone first, with only the parts that keep their places (fixed, in corners):
        // one with no spot even so has none in any order, and saying it at once names what is in
        // its way and spares the minutes the orders and the squeezing take to give up (a module
        // between two corner holes: "illegal" after 160 s, blaming a capacitor's `within`;
        // 2026-12-08). A part held near one that may still move is not asked this way.
        let stays = |pad: usize| self.by_ref.get(&self.input.pads[pad].reference).is_some_and(|o| self.pinned(*o));
        // (asked whichever ways follow: it costs little, and where a part has no spot alone the
        // last way, the squeeze, has none to find either. Left out of the last way, an "illegal"
        // known in a second was said after two minutes: each step of giving up label room ran
        // the whole squeeze to learn it again; 2026-12-09)
        let quick_ways = self.ways != Ways::Last;
        // (and a part held nearer a pin than the two can stand at all: `near_floor`)
        // (every such part in the one answer: told of one, the next check told of the next)
        // (what the distance is, and a long pad's note, said once for all of them: ten
        // capacitors at a QFN's pins were ten copies of one sentence)
        let mut below: Vec<String> = Vec::new();
        let mut long_pads: Vec<String> = Vec::new();
        for (j, &(d, pad, within)) in self.near.iter().enumerate() {
            if let Some(least) = self.near_floor(j).filter(|l| *l > within + 1e-6) {
                let p = &self.input.pads[pad];
                below.push(format!(
                    "{} is held within {within} mm of {}.{}, and the two can stand no nearer than {} mm with nothing else on the board: a `within` of {:.1} or more can be met",
                    self.reference(d),
                    p.reference,
                    p.num,
                    shown_against(least, within),
                    (least * 10.0).ceil() / 10.0
                ));
                let note = self.long_pad_note(pad, within);
                if !note.is_empty() && !long_pads.contains(&note) {
                    long_pads.push(note);
                }
            }
        }
        if !below.is_empty() {
            return Err(format!("{}. The distances are courtyard against courtyard, measured pad middle to pad middle, from the part's pad on that pin's net where it has one, and that much has room where nothing else takes the spot{}", below.join("; "), long_pads.concat()));
        }
        for k in 0..self.kind.len() {
            let led = self.groups.iter().any(|g| g.contains(&k) && g[0] != k);
            // (asked of the parts that slide along an edge, whose every spot is looked at; a part
            // free on the board is looked for on a net of spots, and is left to the whole search)
            if !matches!(self.kind[k], Kind::Edge(_) | Kind::Facing(_)) || led || self.near.iter().any(|n| n.0 == k && !stays(n.1)) {
                continue;
            }
            let r = self.build_up_in_order(&want, w, h, seed, &[], &[], false, Some(k), true);
            if let Err((why, _)) = r {
                return Err(why);
            }
        }
        let why = if !quick_ways {
            "no room".to_string()
        } else {
            match self.build_up_from(&want, w, h, seed, &[], true) {
                Ok(p) => return Ok(p),
                Err(why) => why,
            }
        };
        // A part many others are held near (a controller with its capacitors and crystal) is first
        // wanted where its nets meet, which may be against a connector that has parts held near it
        // too; then each part put down first in turn leaves another with no room, and a board with
        // room to spare is called full, a different part named each time (a keypad at 80 x 46 mm,
        // four refusals, until its controller was given a place by hand; 2026-12-06). So: the
        // part with the most held near it started from open board instead, a few spots tried.
        // (tried before the squeezing below, which takes ten times as long to say the same no: a
        // keypad whose controller needed this start spent 50 s on a check that now takes 12;
        // 2026-12-08)
        if seed && quick_ways {
            let held_to = |k: usize| self.near.iter().filter(|n| self.by_ref.get(&self.input.pads[n.1].reference) == Some(&k)).count();
            let hub = (0..self.kind.len()).filter(|&k| self.kind[k] == Kind::Free && self.fresh[k] && held_to(k) >= 3).max_by_key(|&k| (held_to(k), std::cmp::Reverse(k)));
            if let Some(hub) = hub {
                let f = self.frame(w, h);
                let stand: Vec<[f64; 4]> = (0..self.kind.len()).filter(|&k| self.pinned(k)).map(|k| self.court_box(k, self.placed_pose(k, &f, [0.0, 0.0]))).collect();
                // spots across the board, the most open first: furthest from what is held and from the edges
                let mut spots: Vec<(f64, P)> = Vec::new();
                for i in 1..8 {
                    for j in 1..6 {
                        let at = [f[0] + (f[2] - f[0]) * i as f64 / 8.0, f[1] + (f[3] - f[1]) * j as f64 / 6.0];
                        let to_held = stand.iter().map(|b| box_gap(b, &[at[0], at[1], at[0], at[1]])).fold(f64::MAX, f64::min);
                        let to_edge = (at[0] - f[0]).min(f[2] - at[0]).min(at[1] - f[1]).min(f[3] - at[1]);
                        spots.push((to_held.min(to_edge), at));
                    }
                }
                spots.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1[0].total_cmp(&b.1[0])).then(a.1[1].total_cmp(&b.1[1])));
                let want = self.squeeze(&gathered, w_in, h_in, w, h);
                for (_, at) in spots.into_iter().take(8) {
                    if let Ok(p) = self.build_up_from(&want, w, h, seed, &[(hub, at)], false) {
                        return Ok(p);
                    }
                }
            }
        }
        // A part that takes a good share of the board (a coin cell's holder on a board little
        // larger) goes down last, largest of the free parts, after the edge parts and the held
        // ones have taken the middle; put first where its nets want it, it leaves them none. It
        // has to go to a side: started from each corner and each edge's middle in turn (a 31 x 17
        // mm holder on a 38 x 32 board was "illegal", with advice to loosen a `within`; given a
        // place by hand it fitted; 2026-12-09).
        if seed && quick_ways {
            let f = self.frame(w, h);
            let area = |k: usize| {
                let b = self.court_box(k, Pose { at: [0.0, 0.0], rot: 0.0 });
                (b[2] - b[0]) * (b[3] - b[1])
            };
            let big = (0..self.kind.len()).filter(|&k| matches!(self.kind[k], Kind::Free | Kind::Edge(_) | Kind::Facing(_)) && self.fresh[k] && !self.groups.iter().any(|g| g.contains(&k)) && area(k) >= 0.15 * w * h).max_by(|&a, &b| area(a).total_cmp(&area(b)).then(b.cmp(&a)));
            if let Some(big) = big {
                let (mx, my) = ((f[0] + f[2]) / 2.0, (f[1] + f[3]) / 2.0);
                for at in [[f[0], f[1]], [f[2], f[1]], [f[0], f[3]], [f[2], f[3]], [mx, f[1]], [mx, f[3]], [f[0], my], [f[2], my]] {
                    if let Ok(p) = self.build_up_from(&want, w, h, seed, &[(big, at)], false) {
                        return Ok(p);
                    }
                }
            }
        }
        if self.shaped || self.ways == Ways::Quick {
            return Err(why);
        }
        const STEPS: usize = 10;
        'scale: for scale in [1.4, 1.8, 2.4] {
            let (bw, bh) = (w * scale, h * scale);
            let Ok(mut cur) = self.build_up(&self.squeeze(&gathered, w_in, h_in, bw, bh), bw, bh, seed) else { continue };
            let (mut pw, mut ph) = (bw, bh);
            for k in 1..=STEPS {
                let t = k as f64 / STEPS as f64;
                let (nw, nh) = (snap(bw + (w - bw) * t), snap(bh + (h - bh) * t));
                // drawn together at the size it has, then squeezed to the next
                let scorer = anneal::Scorer::new(self, pw, ph, &cur);
                cur = self.anneal(&scorer, &cur, pw, ph, 20000, k as u64).0;
                match self.build_up(&self.squeeze(&cur, pw, ph, nw, nh), nw, nh, false) {
                    Ok(p) => cur = p,
                    Err(_) => continue 'scale,
                }
                (pw, ph) = (nw, nh);
            }
            if self.legal(&cur, w, h) {
                return Ok(cur);
            }
        }
        Err(why)
    }

    /// A move from the current placement, steered by why connections are
    /// missing where there are any; else a part jiggled or turned.
    fn propose(&self, cur: &[Pose], gaps: &[Gap], checks: &[crate::review::Check], rng: &mut Rng) -> (Vec<Pose>, String) {
        let n = cur.len();
        let movable: Vec<usize> = (0..n).filter(|&k| !self.pinned(k)).collect();
        if movable.is_empty() {
            return (cur.to_vec(), "nothing may move".into());
        }
        let shift = |poses: &mut Vec<Pose>, k: usize, mut dx: f64, mut dy: f64| {
            match self.edge_side(k, poses[k]) {
                Some(Side::Top) | Some(Side::Bottom) => dy = 0.0,
                Some(Side::Left) | Some(Side::Right) => dx = 0.0,
                None => {}
            }
            for m in self.unit_of(k) {
                poses[m].at = [poses[m].at[0] + dx, poses[m].at[1] + dy];
            }
        };
        let mut next = cur.to_vec();
        if !gaps.is_empty() && rng.unit() < 0.75 {
            let g = &gaps[rng.pick(gaps.len())];
            if let Some((k, m)) = g.moves.iter().find_map(|m| self.by_ref.get(&m.part).copied().filter(|&k| !self.pinned(k)).map(|k| (k, m))) {
                shift(&mut next, k, m.by[0] * 1.2, m.by[1] * 1.2);
                return (next, format!("{} moved as {} asks", m.part, g.net));
            }
            // congestion. The two ends of the missing connection: the smaller part
            // at one end, and where the nearest pad at the other end is
            let pad_of = |name: &String| name.rsplit_once('.').and_then(|(r, n)| self.input.pads.iter().position(|p| p.reference == r && p.num == n));
            let ends: Option<(usize, P, P)> = {
                let from: Vec<usize> = g.from.iter().filter_map(pad_of).collect();
                let to: Vec<usize> = g.to.iter().filter_map(pad_of).collect();
                let part = |i: usize| self.by_ref.get(&self.input.pads[i].reference).copied();
                let small = |k: usize| { let b = self.court_box(k, cur[k]); (b[2] - b[0]) * (b[3] - b[1]) };
                // the end to move: whichever side's part is smaller (and may move)
                let pick = |side: &[usize], other: &[usize]| -> Option<(usize, P, P, f64)> {
                    let i = *side.first()?;
                    let k = part(i).filter(|&k| !self.pinned(k))?;
                    let at = self.pad_at(i, cur);
                    let target = other.iter().map(|&j| self.pad_at(j, cur)).min_by(|a, b| dist(*a, at).total_cmp(&dist(*b, at)))?;
                    Some((k, at, target, small(k)))
                };
                match (pick(&from, &to), pick(&to, &from)) {
                    (Some(a), Some(b)) => Some(if a.3 <= b.3 { (a.0, a.1, a.2) } else { (b.0, b.1, b.2) }),
                    (Some(a), None) | (None, Some(a)) => Some((a.0, a.1, a.2)),
                    (None, None) => None,
                }
            };
            let roll = rng.unit();
            if let Some((k, at, target)) = ends {
                let d = dist(at, target);
                if roll < 0.3 && d > 0.5 {
                    // pull the smaller end toward the other: a shorter way, fewer nets to cross
                    let step = rng.range(0.5, 2.0).min(d * 0.7);
                    shift(&mut next, k, (target[0] - at[0]) / d * step, (target[1] - at[1]) / d * step);
                    return (next, format!("{} pulled toward its {} connection", self.reference(k), g.net));
                }
                if roll < 0.45 && self.kind[k] == Kind::Free && self.rotations[k].len() > 1 {
                    // turn the smaller end so the pad faces the other
                    next[k].rot = norm(self.rotations[k][rng.pick(self.rotations[k].len())]);
                    return (next, format!("{} turned for its {} connection", self.reference(k), g.net));
                }
            }
            if roll < 0.7 {
                // spread: every small movable part within 3 mm of the spot pushed outward
                let mut moved = 0;
                let step = rng.range(0.4, 1.2);
                for &k in &movable {
                    let c = centre(&self.court_box(k, cur[k]));
                    let d = dist(c, g.at);
                    let b = self.court_box(k, cur[k]);
                    if d > 3.0 || d < 1e-6 || (b[2] - b[0]) * (b[3] - b[1]) > 25.0 || !matches!(self.kind[k], Kind::Free) {
                        continue;
                    }
                    for m in self.unit_of(k) {
                        next[m].at = [next[m].at[0] + (c[0] - g.at[0]) / d * step, next[m].at[1] + (c[1] - g.at[1]) / d * step];
                    }
                    moved += 1;
                }
                if moved > 0 {
                    return (next, format!("{moved} parts spread from {} at ({:.1}, {:.1})", g.net, g.at[0], g.at[1]));
                }
            }
            // push one of the movable parts nearest the spot away from it
            let mut near: Vec<usize> = movable.clone();
            near.sort_by(|&a, &b| dist(centre(&self.court_box(a, cur[a])), g.at).total_cmp(&dist(centre(&self.court_box(b, cur[b])), g.at)).then(a.cmp(&b)));
            let k = near[rng.pick(near.len().min(3))];
            let c = centre(&self.court_box(k, cur[k]));
            let d = dist(c, g.at).max(1e-6);
            let step = rng.range(0.3, 1.2);
            shift(&mut next, k, (c[0] - g.at[0]) / d * step, (c[1] - g.at[1]) / d * step);
            return (next, format!("{} pushed from {} at ({:.1}, {:.1})", self.reference(k), g.net, g.at[0], g.at[1]));
        }
        // complete, and the review has a decoupling cap far from its pin: pull it in
        let far: Vec<(usize, P)> = checks
            .iter()
            .filter(|c| c.check == "decoupling")
            .flat_map(|c| c.items.iter())
            .filter(|i| i.get("ok") == Some(&serde_json::Value::Bool(false)))
            .filter_map(|i| {
                let cap = self.by_ref.get(i.get("nearest_cap")?.as_str()?).copied().filter(|&k| !self.pinned(k))?;
                let (r, num) = i.get("pin")?.as_str()?.rsplit_once('.')?;
                let pad = self.input.pads.iter().position(|p| p.reference == r && p.num == num)?;
                Some((cap, self.pad_at(pad, cur)))
            })
            .collect();
        if !far.is_empty() && rng.unit() < 0.6 {
            let (k, pin) = far[rng.pick(far.len())];
            let c = centre(&self.court_box(k, cur[k]));
            let d = dist(c, pin).max(1e-6);
            let step = (d - self.intent.review.decap_within * 0.6).clamp(0.3, 3.0);
            shift(&mut next, k, (pin[0] - c[0]) / d * step, (pin[1] - c[1]) / d * step);
            return (next, format!("{} pulled toward its pin", self.reference(k)));
        }
        let k = movable[rng.pick(movable.len())];
        if self.kind[k] == Kind::Free && self.rotations[k].len() > 1 && rng.unit() < 0.25 {
            next[k].rot = norm(self.rotations[k][rng.pick(self.rotations[k].len())]);
            let why = format!("{} turned to {}", self.reference(k), next[k].rot);
            return (next, why);
        }
        let reach = if self.near.iter().any(|nr| nr.0 == k) { 0.5 } else { 1.5 };
        shift(&mut next, k, rng.range(-reach, reach), rng.range(-reach, reach));
        (next, format!("{} jiggled", self.reference(k)))
    }

    /// Search: at the starting size until the board routes complete (or the
    /// rounds run out), then smaller while asked and while it still does.
    pub fn search(&self, c: &Constraints, threads: usize, rounds: usize, seed: u64) -> Result<Placed, String> {
        let (w_in, h_in) = self.input_size();
        let (mut w, mut h) = (c.board.width.unwrap_or(w_in), c.board.height.unwrap_or(h_in));
        let mut cur = self.first_placement(w, h).map_err(|why| format!("no room for the parts at {w:.1} x {h:.1} mm: {why}"))?;
        let mut tried = Vec::new();
        let mut rng = Rng(seed);
        let mut best_ok: Option<(Vec<Pose>, f64, f64, Output)> = None;
        let mut shrink_w = c.board.shrink;
        let mut shrink_h = c.board.shrink;
        let mut last_ok_size = (w, h);
        // (which side the next smaller size is taken off, where both still may be)
        let mut width_next = true;
        let mut stopped: Option<String> = None;
        loop {
            // a size after a complete one: given up at once if the short list shows it will not route
            let shrinking = best_ok.is_some();
            if shrinking && self.out_of_time() {
                let which = self.out_of().unwrap_or_default();
                // (said so that it does not read as a failure: the board is complete, and only the
                // search for a smaller one ended)
                stopped = Some(format!("the board is complete; {which} ran out while smaller sizes were being tried, so the smallest complete size found is the result. A smaller one may exist: a call made again starts over, so to go on from here give this size as the intent's width and height, with more `time`"));
                eprintln!("place: {w:.1} x {h:.1} mm: not tried, {which} ran out");
                break;
            }
            let mut gave_up: Option<(usize, usize)> = None;
            if let Some((p, missing, routed)) = self.shortlist(&cur, w, h, threads, &mut rng) {
                cur = p;
                if shrinking && missing >= GIVE_UP {
                    gave_up = Some((missing, routed));
                }
            }
            let ok = if let Some((missing, routed)) = gave_up {
                eprintln!("place: {w:.1} x {h:.1} mm: given up: the best annealed placement left {missing} missing (a smaller size that does has not come complete)");
                tried.push((w, h, false, missing, routed));
                false
            } else {
                // while shrinking, a size is only proven complete: the one kept is polished at the end
                let polish = if c.board.shrink { 0 } else { POLISH };
                let (poses, out, evals) = self.settle(cur.clone(), w, h, threads, rounds, polish, c.board.whole_pours, shrinking, &mut rng);
                let ok = done(&out, c.board.whole_pours);
                eprintln!("place: {w:.1} x {h:.1} mm: {} after {evals} candidates", if ok { "complete".to_string() } else { short(&out) });
                tried.push((w, h, ok, out.missing, evals));
                if ok {
                    last_ok_size = (w, h);
                    if let Some(keep) = &self.on_complete {
                        keep(self, &poses, w, h);
                    }
                    best_ok = Some((poses.clone(), w, h, out));
                } else if best_ok.is_none() {
                    if let Some(which) = self.out_of() {
                        stopped = Some(format!("{which} ran out before the board routed complete; this is the best found"));
                    }
                    return Ok(Placed { poses, w, h, out, complete: false, tried, stopped });
                }
                ok
            };
            if !c.board.shrink {
                break;
            }
            // Next: a step off the width, then a step off the height, turn about, each while it
            // still works; when one is done (its floor, or a size that failed) the other goes on
            // alone. (It was the width all the way to its floor first and only then the height: a
            // search whose time ran out had a board at its least width and its full height, 30 x
            // 51 mm for an agent's sensor, 2026-12-05.)
            let (lw, lh) = last_ok_size;
            if !ok {
                if (w - lw).abs() > 1e-9 {
                    shrink_w = false;
                } else {
                    shrink_h = false;
                }
            }
            let can_w = shrink_w && lw - c.board.step >= c.board.min_width.max(1.0);
            let can_h = shrink_h && lh - c.board.step >= c.board.min_height.max(1.0);
            let next = match (can_w, can_h) {
                (true, true) if width_next => (lw - c.board.step, lh),
                (true, true) | (false, true) => (lw, lh - c.board.step),
                (true, false) => (lw - c.board.step, lh),
                (false, false) => break,
            };
            width_next = (next.0 - lw).abs() < 1e-9;
            let from = best_ok.as_ref().map(|b| b.0.clone()).expect("a complete size before shrinking");
            let want = self.squeeze(&from, lw, lh, next.0, next.1);
            (w, h) = next;
            match self.legalise(&want, w, h) {
                Ok(p) => cur = p,
                Err(why) => {
                    eprintln!("place: {w:.1} x {h:.1} mm: no room: {why}");
                    tried.push((w, h, false, usize::MAX, 0));
                    if (w - lw).abs() > 1e-9 {
                        shrink_w = false;
                    } else {
                        shrink_h = false;
                    }
                    if !shrink_w && !shrink_h {
                        break;
                    }
                    (w, h) = (lw, lh);
                    cur = from;
                    continue;
                }
            }
        }
        let (mut poses, w, h, mut out) = best_ok.expect("a complete size");
        // the size kept: its review polished now, unless out of time
        if c.board.shrink && !self.out_of_time() {
            let (p, o, evals) = self.settle(poses.clone(), w, h, threads, 0, POLISH, c.board.whole_pours, false, &mut rng);
            eprintln!("place: {w:.1} x {h:.1} mm: polished, {evals} candidates");
            if done(&o, c.board.whole_pours) {
                poses = p;
                out = o;
            }
        }
        Ok(Placed { poses, w, h, out, complete: true, tried, stopped })
    }

    /// Rounds of candidates at one size, routed several at once; the best of
    /// each round kept if no worse. Returns the placement, its routing and
    /// how many candidates were routed.
    /// With `stall` (a size smaller than one that came complete), the rounds
    /// stop after STALL without a strictly better candidate; and at the time
    /// budget, always.
    /// `polish`: rounds after it comes complete, to improve the review.
    fn settle(&self, start: Vec<Pose>, w: f64, h: f64, threads: usize, rounds: usize, polish: usize, whole: bool, stall: bool, rng: &mut Rng) -> (Vec<Pose>, Output, usize) {
        let mut cur = start;
        let mut out = quiet(|| self.judge(&cur, w, h));
        let (mut rank, mut checks) = self.rank(&cur, w, h, &out);
        let mut evals = 1;
        let mut polished = 0;
        let mut flat = 0;
        for round in 0..rounds + polish {
            if let Some(which) = self.out_of() {
                eprintln!("place: {w:.1} x {h:.1}: {which} ran out");
                break;
            }
            if stall && flat >= STALL && !done(&out, whole) {
                eprintln!("place: {w:.1} x {h:.1}: no better in {STALL} rounds, given up");
                break;
            }
            // complete: a few rounds to improve the review, then on
            if done(&out, whole) {
                if polished >= polish {
                    break;
                }
                polished += 1;
            } else if round >= rounds {
                break;
            }
            // candidates made up front, so the same seed gives the same search
            let mut cands: Vec<(Vec<Pose>, String)> = Vec::new();
            for _ in 0..threads.max(1) * 3 {
                if cands.len() >= threads.max(1) {
                    break;
                }
                let (want, why) = self.propose(&cur, &out.gaps, &checks, rng);
                if let Ok(p) = self.legalise(&want, w, h) {
                    if p != cur {
                        cands.push((p, why));
                    }
                }
            }
            if cands.is_empty() {
                continue;
            }
            let results: Mutex<Vec<Option<Output>>> = Mutex::new((0..cands.len()).map(|_| None).collect());
            let next = std::sync::atomic::AtomicUsize::new(0);
            std::thread::scope(|s| {
                for _ in 0..threads.min(self.workers).clamp(1, cands.len()) {
                    s.spawn(|| {
                        crate::prof::set_quiet(true);
                        loop {
                            let i = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            if i >= cands.len() {
                                break;
                            }
                            let o = self.judge(&cands[i].0, w, h);
                            results.lock().unwrap()[i] = Some(o);
                        }
                    });
                }
            });
            let results: Vec<Output> = results.into_inner().unwrap().into_iter().map(|o| o.expect("routed")).collect();
            evals += results.len();
            let ranked: Vec<(Rank, Vec<crate::review::Check>)> = (0..results.len()).map(|i| self.rank(&cands[i].0, w, h, &results[i])).collect();
            let best = (0..results.len()).min_by(|&a, &b| ranked[a].0.partial_cmp(&ranked[b].0).unwrap().then(a.cmp(&b))).unwrap();
            // polishing keeps only a strictly better review; before that, no worse will do
            let kept = if polished > 0 { ranked[best].0 < rank } else { ranked[best].0 <= rank };
            eprintln!(
                "place: {w:.1} x {h:.1} round {}{}: best of {} {}, review {:.1} ({}){}",
                round + 1,
                if polished > 0 { " (polish)" } else { "" },
                results.len(),
                short(&results[best]),
                if ranked[best].0 .4 == f64::MAX { 0.0 } else { ranked[best].0 .4 },
                cands[best].1,
                if kept { ", kept" } else { "" }
            );
            // progress toward complete only (missing, rules, unrouted, islands): less copper is not
            // (the stepper's 30 x 40 sat at 0 missing, a spoke in doubt, for 97 candidates)
            let toward = |r: &Rank| (r.0, r.1, r.2, r.3);
            flat = if toward(&ranked[best].0) < toward(&rank) { 0 } else { flat + 1 };
            if kept {
                cur = cands.swap_remove(best).0;
                let (r, c) = ranked.into_iter().nth(best).unwrap();
                rank = r;
                checks = c;
                out = results.into_iter().nth(best).unwrap();
            }
        }
        (cur, out, evals)
    }

    /// The placement study (`place --study n`): `n` legal placements at the
    /// intent's size, from the search's start, short random walks from it, and
    /// scatters (a random share of the free parts thrown anywhere); each scored
    /// as the annealer scores it and routed twice, the second time with every
    /// moved part 0.1 um over (the router's own noise). For checking the score
    /// against the router (2026-11-30); `--proxies n` scores only.
    pub fn study(&self, c: &Constraints, n: usize, threads: usize, seed: u64, route: bool) -> Result<Vec<StudyRow>, String> {
        let (w_in, h_in) = self.input_size();
        let (w, h) = (c.board.width.unwrap_or(w_in), c.board.height.unwrap_or(h_in));
        let base = self.start(c)?;
        let f = self.frame(w, h);
        let mut rng = Rng(seed);
        let mut cands: Vec<(String, Vec<Pose>)> = vec![("start".into(), base.clone())];
        let mut attempts = 0;
        while cands.len() < n && attempts < n * 20 {
            attempts += 1;
            let (label, want) = if cands.len() % 2 == 1 {
                let steps = 1 + rng.pick(24);
                let mut cur = base.clone();
                for _ in 0..steps {
                    let (want, _) = self.propose(&cur, &[], &[], &mut rng);
                    if let Ok(p) = self.legalise(&want, w, h) {
                        cur = p;
                    }
                }
                (format!("walk{steps}"), cur)
            } else {
                let t = rng.unit();
                let mut want = base.clone();
                for k in 0..want.len() {
                    if self.kind[k] == Kind::Free && rng.unit() < t {
                        want[k].at = [rng.range(f[0], f[2]), rng.range(f[1], f[3])];
                        let r = &self.rotations[k];
                        want[k].rot = r[rng.pick(r.len())];
                    }
                }
                (format!("scatter{t:.2}"), want)
            };
            if let Ok(p) = self.legalise(&want, w, h) {
                if !cands.iter().any(|c| c.1 == p) {
                    cands.push((label, p));
                }
            }
        }
        let jobs: Vec<(usize, bool)> = if route { (0..cands.len()).flat_map(|i| [(i, false), (i, true)]).collect() } else { Vec::new() };
        let results: Mutex<Vec<Option<StudyRun>>> = Mutex::new(vec![None; jobs.len()]);
        let next = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..threads.min(self.workers).clamp(1, jobs.len().max(1)) {
                s.spawn(|| {
                    crate::prof::set_quiet(true);
                    loop {
                        let j = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        if j >= jobs.len() {
                            break;
                        }
                        let (i, nudge) = jobs[j];
                        let mut poses = cands[i].1.clone();
                        if nudge {
                            for k in 0..poses.len() {
                                if !self.pinned(k) {
                                    poses[k].at = [poses[k].at[0] + 1e-4, poses[k].at[1] + 1e-4];
                                }
                            }
                        }
                        let t = std::time::Instant::now();
                        let o = self.judge(&poses, w, h);
                        let count = |c: &str| o.gaps.iter().filter(|g| g.cause == c).count();
                        let r = StudyRun { missing: o.missing, broken: o.broken.len() + o.doubtful.len(), vias: o.vias.len(), track_mm: o.track_mm, secs: t.elapsed().as_secs_f64(), causes: [count("placement"), count("congestion"), count("missed")] };
                        results.lock().unwrap()[j] = Some(r);
                    }
                });
            }
        });
        let none = StudyRun { missing: 0, broken: 0, vias: 0, track_mm: 0.0, secs: 0.0, causes: [0; 3] };
        let results: Vec<StudyRun> = if route { results.into_inner().unwrap().into_iter().map(|r| r.expect("routed")).collect() } else { vec![none; 2 * cands.len()] };
        let scorer = anneal::Scorer::new(self, w, h, &base);
        Ok(cands
            .iter()
            .enumerate()
            .map(|(i, (label, poses))| {
                let terms = scorer.terms(poses);
                StudyRow { label: label.clone(), cost: scorer.cost(&terms), terms, runs: [results[2 * i], results[2 * i + 1]] }
            })
            .collect())
    }

    /// Near constraints as placed: part, pad, distance, limit.
    pub fn near_report(&self, poses: &[Pose]) -> Vec<(String, String, f64, f64)> {
        self.near
            .iter()
            .enumerate()
            .map(|(j, &(k, pad, within))| {
                let d = self.near_gap(j, poses);
                let p = &self.input.pads[pad];
                (self.reference(k).to_string(), format!("{}.{}", p.reference, p.num), d, within)
            })
            .collect()
    }
}

/// How a routed candidate ranks: what is missing and broken first (as
/// `--tries` ranks runs), then, between complete ones, the review's penalty,
/// then the copper.
type Rank = (usize, usize, usize, usize, f64, f64);

/// Rounds spent improving the review once a size routes complete (when
/// shrinking, only the size kept).
const POLISH: usize = 2;

/// Complete: nothing missing, no rule broken, no thermal spoke in doubt;
/// with `whole`, no pour in pieces and no fill island left without a via.
pub fn done(out: &Output, whole: bool) -> bool {
    // a thermal pad whose spokes the router cannot confirm is not done: KiCad
    // calls most of them starved (the agent test's run 5, 2026-11-29)
    out.missing == 0 && out.broken.is_empty() && out.doubtful.is_empty() && (!whole || (out.split_pours.is_empty() && out.unstitched_islands == 0))
}

/// What keeps a routed candidate from complete, in a few words: "0 missing"
/// alone hid a thermal spoke in doubt, which stopped the agent's search
/// (2026-12-01).
fn short(out: &Output) -> String {
    let plural = |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    if out.missing > 0 {
        return format!("{} missing", out.missing);
    }
    let mut why = vec!["0 missing".to_string()];
    if !out.broken.is_empty() {
        why.push(plural(out.broken.len(), "rule broken", "rules broken"));
    }
    if !out.doubtful.is_empty() {
        why.push(format!("{} in doubt (KiCad's DRC would decide; not counted complete)", plural(out.doubtful.len(), "thermal spoke rule", "thermal spoke rules")));
    }
    why.join(", ")
}

fn quiet<T>(f: impl FnOnce() -> T) -> T {
    let was = crate::prof::quiet();
    crate::prof::set_quiet(true);
    let r = f();
    crate::prof::set_quiet(was);
    r
}

fn add(a: P, b: P) -> P {
    [a[0] + b[0], a[1] + b[1]]
}

fn dist(a: P, b: P) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

fn centre(b: &[f64; 4]) -> P {
    [(b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0]
}

fn bbox(pts: &[P]) -> [f64; 4] {
    pts.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])])
}

/// Do two sets of polygons come within `COURT_GAP` of each other (KiCad
/// calls touching courtyards overlapping)? Any point inside both, or within
/// the gap of both, found by sampling the region their boxes share every
/// 0.05 mm (and every vertex): edge-crossing tests miss rectangles meeting
/// along the same lines.
fn polys_overlap(a: &[Vec<P>], b: &[Vec<P>]) -> bool {
    let inside = |p: P, set: &[Vec<P>]| crate::geom::inside_distance(p, set) > -COURT_GAP / 2.0;
    for pa in a {
        for pb in b {
            let (ba, bb) = (bbox(pa), bbox(pb));
            let r = [ba[0].max(bb[0]) - COURT_GAP, ba[1].max(bb[1]) - COURT_GAP, ba[2].min(bb[2]) + COURT_GAP, ba[3].min(bb[3]) + COURT_GAP];
            if r[2] - r[0] <= 0.0 || r[3] - r[1] <= 0.0 {
                continue;
            }
            let (one, two) = (std::slice::from_ref(pa), std::slice::from_ref(pb));
            if pa.iter().any(|&q| inside(q, two)) || pb.iter().any(|&q| inside(q, one)) {
                return true;
            }
            let step = 0.05;
            let nx = ((r[2] - r[0]) / step).ceil().max(1.0) as usize;
            let ny = ((r[3] - r[1]) / step).ceil().max(1.0) as usize;
            for ix in 0..=nx {
                for iy in 0..=ny {
                    let q = [r[0] + (r[2] - r[0]) * ix as f64 / nx as f64, r[1] + (r[3] - r[1]) * iy as f64 / ny as f64];
                    if inside(q, one) && inside(q, two) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// The part of a polygon on the board's side of an edge line.
fn clip(poly: &[P], side: Side, line: f64) -> Vec<P> {
    let keep = |p: P| match side {
        Side::Top => p[1] >= line,
        Side::Bottom => p[1] <= line,
        Side::Left => p[0] >= line,
        Side::Right => p[0] <= line,
    };
    let cut = |a: P, b: P| match side {
        Side::Top | Side::Bottom => {
            let t = (line - a[1]) / (b[1] - a[1]);
            [a[0] + t * (b[0] - a[0]), line]
        }
        Side::Left | Side::Right => {
            let t = (line - a[0]) / (b[0] - a[0]);
            [line, a[1] + t * (b[1] - a[1])]
        }
    };
    let mut out = Vec::new();
    for i in 0..poly.len() {
        let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
        match (keep(a), keep(b)) {
            (true, true) => out.push(b),
            (true, false) => out.push(cut(a, b)),
            (false, true) => {
                out.push(cut(a, b));
                out.push(b);
            }
            (false, false) => {}
        }
    }
    out
}

#[cfg(test)]
mod overlap_tests {
    use super::polys_overlap;
    use crate::geom::P;

    fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<Vec<P>> {
        vec![vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]]]
    }

    #[test]
    fn courtyards_overlap_as_shapes() {
        // a T: a wide bar over a narrow stem (a module and its antenna zone)
        let tee = vec![vec![[-24.0, -28.0], [24.0, -28.0], [24.0, -7.0], [9.0, -7.0], [9.0, 13.0], [-9.0, 13.0], [-9.0, -7.0], [-24.0, -7.0]]];
        let rows: Vec<(&str, Vec<Vec<P>>, Vec<Vec<P>>, bool)> = vec![
            ("overlapping along the same lines", rect(0.0, 0.0, 2.0, 1.0), rect(1.0, 0.0, 3.0, 1.0), true),
            ("touching along an edge (KiCad calls it an overlap)", rect(0.0, 0.0, 2.0, 1.0), rect(2.0, 0.0, 3.0, 1.0), true),
            ("0.01 mm apart", rect(0.0, 0.0, 2.0, 1.0), rect(2.01, 0.0, 3.0, 1.0), false),
            ("one inside the other", rect(0.0, 0.0, 4.0, 4.0), rect(1.0, 1.0, 2.0, 2.0), true),
            ("apart", rect(0.0, 0.0, 1.0, 1.0), rect(2.0, 2.0, 3.0, 3.0), false),
            ("beside the T's stem", tee.clone(), rect(10.0, 0.0, 14.0, 4.0), false),
            ("under the T's bar", tee.clone(), rect(10.0, -10.0, 14.0, -6.0), true),
        ];
        for (name, a, b, want) in rows {
            assert_eq!(polys_overlap(&a, &b), want, "{name}");
            assert_eq!(polys_overlap(&b, &a), want, "{name}, the other way round");
        }
    }
}

/// A coordinate on KiCad's nanometre grid, as its exporter writes it
/// (integer nanometres over 1e6).
/// How far apart two boxes are, edge to edge (0 where they touch or overlap).
fn box_gap(a: &[f64; 4], b: &[f64; 4]) -> f64 {
    let dx = (a[0] - b[2]).max(b[0] - a[2]).max(0.0);
    let dy = (a[1] - b[3]).max(b[1] - a[3]).max(0.0);
    dx.hypot(dy)
}

/// The outward direction of a side (KiCad's y points down).
fn side_dir(s: Side) -> P {
    match s {
        Side::Top => [0.0, -1.0],
        Side::Bottom => [0.0, 1.0],
        Side::Left => [-1.0, 0.0],
        Side::Right => [1.0, 0.0],
    }
}

/// The board edge a part's own side faces with the part turned `rot`, if
/// that is a quarter turn.
fn facing_edge(local: Side, rot: f64) -> Option<Side> {
    let d = turn(side_dir(local), rot);
    [Side::Top, Side::Bottom, Side::Left, Side::Right].into_iter().find(|&s| {
        let e = side_dir(s);
        (d[0] - e[0]).abs() < 1e-6 && (d[1] - e[1]).abs() < 1e-6
    })
}

/// A part's top for its bottom and the other way (left and right stay): the side of a part on
/// the back as KiCad keeps it, for the side its footprint's library drawing names.
fn across(s: Side) -> Side {
    match s {
        Side::Top => Side::Bottom,
        Side::Bottom => Side::Top,
        other => other,
    }
}

/// The rotation that turns a part's own side to face this edge.
fn facing_rot(local: Side, edge: Side) -> f64 {
    [0.0, 90.0, 180.0, 270.0].into_iter().find(|&r| facing_edge(local, r) == Some(edge)).expect("a quarter turn faces every edge")
}

/// The body's right and bottom edges of an outline that is not a plain
/// rectangle: the rightmost x where vertical runs of the outline add up to
/// half the board's height, the lowest y where horizontal runs add up to
/// half its width (a breakaway tab hanging below leaves the body's bottom
/// edge where the board's long edge is). None if either is missing.
fn body_edges(rings: &[Vec<P>], b: &[f64; 4]) -> Option<P> {
    let mut xs: Vec<(f64, f64)> = Vec::new();
    let mut ys: Vec<(f64, f64)> = Vec::new();
    let add_run = |list: &mut Vec<(f64, f64)>, at: f64, len: f64| match list.iter_mut().find(|e| (e.0 - at).abs() < 1e-3) {
        Some(e) => e.1 += len,
        None => list.push((at, len)),
    };
    for r in rings {
        for i in 0..r.len() {
            let (p, q) = (r[i], r[(i + 1) % r.len()]);
            if (p[0] - q[0]).abs() < 1e-6 {
                add_run(&mut xs, p[0], (p[1] - q[1]).abs());
            } else if (p[1] - q[1]).abs() < 1e-6 {
                add_run(&mut ys, p[1], (p[0] - q[0]).abs());
            }
        }
    }
    let x = xs.iter().filter(|e| e.1 >= (b[3] - b[1]) * 0.5 - 1e-6).map(|e| e.0).fold(f64::MIN, f64::max);
    let y = ys.iter().filter(|e| e.1 >= (b[2] - b[0]) * 0.5 - 1e-6).map(|e| e.0).fold(f64::MIN, f64::max);
    (x > f64::MIN && y > f64::MIN).then_some([x, y])
}

pub fn nm(v: f64) -> f64 {
    (v * 1e6).round() / 1e6
}

/// A placement coordinate as written to the board (0.1 um): the search
/// judges candidates at exactly these numbers.
pub fn snap(v: f64) -> f64 {
    (v * 1e4).round() / 1e4
}
