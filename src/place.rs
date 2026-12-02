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
mod blockers;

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

/// Where the outline's anchored sides are, and what lies within this of
/// one follows it.
const ANCHOR: f64 = 1.0;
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
    rotations: Vec<Vec<f64>>,
    /// Points of each footprint's courtyard, relative to its origin, unturned.
    court: Vec<Vec<P>>,
    /// The same as polygons, for the real overlap test.
    court_polys: Vec<Vec<Vec<P>>>,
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
    /// The outline is not a plain rectangle (a tab, a notch, a cut-out): it is
    /// kept as drawn, parts are held inside its real shape, and the board is
    /// not resized.
    shaped: bool,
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
    /// Each part's holes (a pin's pad, or a bare hole drawn round), relative
    /// to its origin, unturned: what a part on the other side must keep clear
    /// of, the leads and pegs that pass through the board.
    holes: Vec<Vec<Vec<P>>>,
    /// An edge part's rotation when [[rotations]] gives it one, instead of
    /// the input's (a part from a circuit comes in at 0).
    start_rot: Vec<Option<f64>>,
    /// What setup changed from what the intent file asked, one line each
    /// (an overhang that would put pads within the edge clearance).
    pub notes: Vec<String>,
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
        let find = |r: &str| by_ref.get(r).copied().ok_or_else(|| format!("constraints name {r}, which is not on the board"));
        let mut kind = vec![Kind::Free; n];
        let set = |k: usize, v: Kind, kind: &mut Vec<Kind>| -> Result<(), String> {
            if kind[k] != Kind::Free && kind[k] != v {
                return Err(format!("{} is named by two constraints that cannot both hold (fixed, an edge, a group)", input.footprints[k].reference));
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
        for fc in &c.facing {
            for r in &fc.parts {
                set(find(r)?, Kind::Facing(fc.side), &mut kind)?;
            }
        }
        for r in c.back.iter().flat_map(|p| p.parts.iter()) {
            if input.footprints[find(r)?].side == 0 {
                return Err(format!("[[back]] names {r}, which is on the front of this board: placing never turns a part over (flip it in KiCad, or build the board again from the circuit, where [[back]] puts it there)"));
            }
        }
        let corner_parts: Vec<usize> = c.corner.iter().flat_map(|p| p.parts.iter()).map(|r| find(r)).collect::<Result<_, _>>()?;
        for &k in &corner_parts {
            set(k, Kind::Corner, &mut kind)?;
        }
        let mut near = Vec::new();
        for nr in &c.near {
            let k = find(&nr.part)?;
            if kind[k] != Kind::Free {
                return Err(format!("{} is held near {}, so it cannot also be fixed, on an edge or in a group", nr.part, nr.to));
            }
            let (r, num) = nr.to.rsplit_once('.').ok_or_else(|| format!("near: {} is not a pad (write it as U2.5)", nr.to))?;
            let pad = input.pads.iter().position(|p| p.reference == r && p.num == num).ok_or_else(|| format!("near: there is no pad {}", nr.to))?;
            near.push((k, pad, nr.within));
        }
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
                (true, Some([x, y, d])) => vec![[x - d / 2.0, y - d / 2.0], [x + d / 2.0, y - d / 2.0], [x + d / 2.0, y + d / 2.0], [x - d / 2.0, y + d / 2.0]],
                _ => pts,
            }
        };
        let pad_pts: Vec<Vec<P>> = (0..n).map(|k| pads_of[k].iter().flat_map(|&i| pad_corners(i)).map(|q| rel(k, q)).collect()).collect();
        // each drilled pad's largest copper, else its hole as an octagon round it
        let holes: Vec<Vec<Vec<P>>> = (0..n)
            .map(|k| {
                pads_of[k]
                    .iter()
                    .filter_map(|&i| {
                        let p = &input.pads[i];
                        let [x, y, d] = p.drill?;
                        let area = |poly: &Vec<P>| {
                            let b = bbox(poly);
                            (b[2] - b[0]) * (b[3] - b[1])
                        };
                        let shape: Vec<P> = match p.polys.values().max_by(|a, b| area(a).total_cmp(&area(b))) {
                            Some(poly) if !poly.is_empty() => poly.clone(),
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
                let pts: Vec<P> = input.footprints[k].courtyard.iter().flatten().map(|&q| rel(k, q)).collect();
                if !pts.is_empty() {
                    return pts;
                }
                // none: the pads' box and a margin
                let b = bbox(&pad_pts[k]);
                vec![[b[0] - NO_COURTYARD, b[1] - NO_COURTYARD], [b[2] + NO_COURTYARD, b[3] + NO_COURTYARD]]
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
                if !digit_after(r, "C") || pads_of[k].len() != 2 || area(k) > 7.5 {
                    continue;
                }
                let nets: Vec<Option<usize>> = pads_of[k].iter().map(|&i| input.pads[i].net).collect();
                let name = |x: Option<usize>| x.map(|i| input.nets[i].name.as_str()).unwrap_or("");
                for (a, b) in [(0, 1), (1, 0)] {
                    if crate::review::is_ground(name(nets[b])) && !crate::review::is_ground(name(nets[a])) && crate::review::is_rail(name(nets[a]), rails) {
                        caps.push((k, nets[a].unwrap()));
                    }
                }
            }
            let mut ics: Vec<usize> = (0..n).filter(|&k| { let r = &input.footprints[k].reference; (digit_after(r, "U") || digit_after(r, "IC")) && pads_of[k].len() >= 5 }).collect();
            ics.sort_by_key(|&k| std::cmp::Reverse(pads_of[k].len()));
            let pins: Vec<usize> = ics.iter().flat_map(|&k| pads_of[k].iter().copied()).filter(|&i| input.pads[i].net.map(|x| caps.iter().any(|c| c.1 == x)).unwrap_or(false)).collect();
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
        for (i, &k) in corner_parts.iter().enumerate() {
            let f = &input.footprints[k];
            let rel = bbox(&court[k].iter().map(|&q| turn(q, norm(f.rot))).collect::<Vec<P>>());
            let a = f.at;
            let on = a[0] >= outline[0] && a[0] <= cut[0] && a[1] >= outline[1] && a[1] <= cut[1];
            corner_off[k] = Some(if on {
                let right = cut[0] - a[0] < a[0] - outline[0];
                let bottom = cut[1] - a[1] < a[1] - outline[1];
                (right, if right { cut[0] - a[0] } else { a[0] - outline[0] }, bottom, if bottom { cut[1] - a[1] } else { a[1] - outline[1] })
            } else {
                if i >= 4 {
                    return Err(format!("{} is a corner part off the board, and the four corners are taken", f.reference));
                }
                let (right, bottom) = (i % 2 == 1, i >= 2);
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
        let mut placer = Placer { input, intent: c.clone(), router_args: Vec::new(), anneal_moves: 0, deadline: None, shaped, cut, corner_off, adopted, slide_lead: [None, None], slide_axis: vec![None; n], slide_span: [[0.0; 2]; 2], facing_gap: vec![0.0; n], start_rot, notes: Vec::new(), holes, base, kind, groups, near, rotations, court, court_polys, overhang, fresh, decap_pin, pads_of, pad_pts, outline, edge_dist, allowed: Vec::new(), by_ref };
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
            if !pads.iter().any(|v| v.is_nan()) && least > want + 1e-6 {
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
                placer.facing_gap[k] = fc.overhang.map(|o| -o).unwrap_or(gap);
                // its pads the edge clearance in, the same on every edge (its own side faces out)
                if placer.fresh[k] || fc.overhang.is_some() {
                    let at0 = Pose { at: [0.0, 0.0], rot: facing_rot(fc.side, Side::Right) };
                    let (rel, pads) = (placer.court_box(k, at0), placer.pad_box(k, at0));
                    let least = edge_clear - (rel[2] - pads[2]);
                    if least > placer.facing_gap[k] + 1e-6 {
                        placer.notes.push(format!(
                            "{} stands {:.2} mm further in than {}: its pads keep the board's {:.2} mm edge clearance",
                            r,
                            least - placer.facing_gap[k],
                            if fc.overhang.is_some() { "its overhang asks" } else { "flush" },
                            placer.input.edge_clearance
                        ));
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
        Ok(placer)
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
    /// their pins, 2026-12-02).
    fn collide(&self, a: usize, pa: Pose, b: usize, pb: Pose) -> bool {
        if !overlap(&self.court_box(a, pa), &self.court_box(b, pb)) {
            return false;
        }
        if !self.same_side(a, b) {
            return self.over_holes(a, pa, b, pb) || self.over_holes(b, pb, a, pa);
        }
        polys_overlap(&self.court_at(a, pa), &self.court_at(b, pb))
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
        let side = self.edge_side(k, p);
        let body = self.body(f);
        if let Kind::Facing(_) = self.kind[k] {
            // turned to face an edge, and standing on it
            let Some(e) = side else { return false };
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

    fn near_ok(&self, k: usize, poses: &[Pose]) -> bool {
        self.near.iter().filter(|n| n.0 == k).all(|&(k, pad, within)| {
            let target = self.pad_at(pad, poses);
            self.pads_of[k].iter().any(|&i| dist(self.pad_at(i, poses), target) <= within + 1e-9)
        })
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
            if !self.near_ok(k, poses) {
                return false;
            }
            if !self.pinned(k) && !self.pads_clear(k, poses, &keepouts) {
                return false;
            }
        }
        for a in 0..n {
            for b in a + 1..n {
                if overlap(&boxes[a], &boxes[b]) && !self.allowed.contains(&(a, b)) && self.collide(a, poses[a], b, poses[b]) {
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
        for &(k, pad, within) in &self.near {
            if skip[k] || self.by_ref.get(&self.input.pads[pad].reference).map(|&o| skip[o]).unwrap_or(false) {
                continue;
            }
            let target = self.pad_at(pad, poses);
            let d = self.pads_of[k].iter().map(|&i| dist(self.pad_at(i, poses), target)).fold(f64::MAX, f64::min);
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
    fn build_up(&self, want: &[Pose], w: f64, h: f64, seed: bool) -> Result<Vec<Pose>, String> {
        let f = self.frame(w, h);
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
        for &k in &near_parts {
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
            if let Some(s) = edge {
                let d = self.edge_dist[first];
                let b = self.body(&f);
                base[first].at = match s {
                    Side::Top => [want[first].at[0], b[1] + d],
                    Side::Bottom => [want[first].at[0], b[3] - d],
                    Side::Left => [b[0] + d, want[first].at[1]],
                    Side::Right => [b[2] - d, want[first].at[1]],
                };
            }
            // the ways to try: one; or, a facing part, each edge, the nearest to where it is wanted first
            let mut options: Vec<(Option<Side>, Vec<f64>, Vec<Pose>)> = Vec::new();
            if let (Kind::Facing(_), 1) = (self.kind[first], unit.len()) {
                let b = self.body(&f);
                let c = centre(&self.court_box(first, want[first]));
                let mut edges = vec![(Side::Top, c[1] - b[1]), (Side::Bottom, b[3] - c[1]), (Side::Left, c[0] - b[0]), (Side::Right, b[2] - c[0])];
                edges.sort_by(|x, y| x.1.total_cmp(&y.1));
                for (e, _) in edges {
                    let mut bp = base.clone();
                    bp[first] = self.facing_pose(first, e, want[first].at, &f);
                    options.push((Some(e), vec![bp[first].rot], bp));
                }
            } else {
                options.push((edge, turns.clone(), base.clone()));
            }
            let mut found = None;
            for (edge, turns, base) in options {
            let mut r = 0.0;
            'search: while r <= reach {
                let steps: Vec<f64> = if r == 0.0 {
                    vec![0.0]
                } else if edge.is_some() {
                    vec![0.0, 180.0]
                } else {
                    (0..36).map(|i| i as f64 * 10.0).collect()
                };
                for t in steps {
                    let (s, c) = (t as f64).to_radians().sin_cos();
                    let (mut dx, mut dy) = (r * c, r * s);
                    match edge {
                        Some(Side::Top) | Some(Side::Bottom) => dy = 0.0,
                        Some(Side::Left) | Some(Side::Right) => {
                            dy = dx;
                            dx = 0.0;
                        }
                        None => {}
                    }
                    for &rot in &turns {
                        let trial: Vec<(usize, Pose)> = unit.iter().map(|&k| (k, Pose { at: [base[k].at[0] + dx, base[k].at[1] + dy], rot: if unit.len() == 1 { rot } else { base[k].rot } })).collect();
                        if trial.iter().any(|&(k, p)| !self.inside(k, p, &f, off)) {
                            continue;
                        }
                        let boxes: Vec<(usize, Pose, [f64; 4])> = trial.iter().map(|&(k, p)| (k, p, self.court_box(k, p))).collect();
                        if seed && !lanes.is_empty() {
                            let nets: Vec<usize> = unit.iter().flat_map(|&k| self.pads_of[k].iter().filter_map(|&i| self.input.pads[i].net)).collect();
                            // a lane is on its IC's side: a part on the other side does not stand in it
                            if boxes.iter().any(|(k, _, b)| lanes.iter().any(|(net, l, side)| !nets.contains(net) && *side == self.input.footprints[*k].side && overlap(b, l))) {
                                continue;
                            }
                        }
                        if boxes.iter().any(|(k, pk, b)| placed.iter().any(|(o, po, ob)| overlap(b, ob) && !self.allowed.contains(&((*k).min(*o), (*k).max(*o))) && self.collide(*k, *pk, *o, *po))) {
                            continue;
                        }
                        let mut probe = poses.clone();
                        for &(k, p) in &trial {
                            probe[k] = p;
                        }
                        if !unit.iter().all(|&k| self.near_ok(k, &probe)) {
                            continue;
                        }
                        // keep-outs of the board and of the parts placed so far (and this unit's)
                        let placed_now: Vec<usize> = placed.iter().map(|x| x.0).chain(unit.iter().copied()).collect();
                        let kos: Vec<(u32, Vec<P>, Option<usize>)> = self.track_keepouts(&probe).into_iter().filter(|z| z.2.map(|o| placed_now.contains(&o)).unwrap_or(true)).collect();
                        if !unit.iter().all(|&k| self.pads_clear(k, &probe, &kos)) {
                            continue;
                        }
                        // and the parts already placed clear of this unit's own keep-outs
                        let mine: Vec<(u32, Vec<P>, Option<usize>)> = kos.iter().filter(|z| z.2.map(|o| unit.contains(&o)).unwrap_or(false)).cloned().collect();
                        if !mine.is_empty() && !placed.iter().all(|x| self.pinned(x.0) || self.pads_clear(x.0, &probe, &mine)) {
                            continue;
                        }
                        found = Some((trial, boxes));
                        break 'search;
                    }
                }
                r += 0.2;
            }
            if found.is_some() {
                break;
            }
            }
            let Some((trial, boxes)) = found else {
                // the parts already standing where it was wanted
                let mut hits: Vec<&str> = Vec::new();
                for &k in &unit {
                    let p = base[k];
                    for (o, po, ob) in &placed {
                        if overlap(&self.court_box(k, p), ob) && self.collide(k, p, *o, *po) && !hits.contains(&self.reference(*o)) {
                            hits.push(self.reference(*o));
                        }
                    }
                }
                return Err(self.why_no_room(&unit, &turns, w, h, &hits));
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
        if self.legal(&poses, w, h) {
            Ok(poses)
        } else {
            let p = self.problems(&poses, w, h);
            Err(format!("the parts fit one by one but not all together: {}", p.join("; ")))
        }
    }

    /// Why a unit found no spot: bigger than the board in every rotation it
    /// may take, or the board full where it would go.
    fn why_no_room(&self, unit: &[usize], turns: &[f64], w: f64, h: f64, hits: &[&str]) -> String {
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
        let taken = if hits.is_empty() { String::new() } else { format!(" (where it was wanted stand {}, placed before it)", hits.join(", ")) };
        format!("no free spot for {name}{taken}: the parts placed before it leave no gap it fits on the {w:.1} x {h:.1} mm board (a larger board, or fewer parts held where they are)")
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
            fp.courtyard.iter_mut().flatten().for_each(|q| *q = mv(*q));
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

    fn out_of_time(&self) -> bool {
        self.deadline.is_some_and(|d| std::time::Instant::now() >= d)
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
            for _ in 0..threads.clamp(1, wants.len().max(1)) {
                s.spawn(|| loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if i >= wants.len() {
                        break;
                    }
                    let p = self.legalise(&wants[i].0, w, h).ok();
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
        let found: Mutex<Vec<(Vec<Pose>, f64)>> = Mutex::new(Vec::new());
        std::thread::scope(|s| {
            for (from, seed) in &froms {
                let (scorer, found) = (&scorer, &found);
                s.spawn(move || {
                    let r = self.anneal(scorer, from, w, h, self.anneal_moves, *seed);
                    found.lock().unwrap().push(r);
                });
            }
        });
        let mut found = found.into_inner().unwrap();
        found.sort_by(|a, b| a.1.total_cmp(&b.1));
        found.dedup_by(|a, b| a.0 == b.0);
        let annealed = t0.elapsed().as_secs_f64();
        let outs: Mutex<Vec<Option<Output>>> = Mutex::new((0..found.len()).map(|_| None).collect());
        let next = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..threads.clamp(1, found.len()) {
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

    pub fn with_router_args(mut self, args: Vec<String>) -> Self {
        self.router_args = args;
        self
    }

    /// The placement a search starts from at the intent's size, or why none.
    pub fn start(&self, c: &Constraints) -> Result<Vec<Pose>, String> {
        let (w_in, h_in) = self.input_size();
        let (w, h) = (c.board.width.unwrap_or(w_in), c.board.height.unwrap_or(h_in));
        let want = self.squeeze(&self.gather(&self.input_poses()), w_in, h_in, w, h);
        self.build_up(&want, w, h, self.fresh.iter().any(|&x| x)).map_err(|why| format!("no room for the parts at {w:.1} x {h:.1} mm: {why}"))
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
        let start = self.gather(&self.input_poses());
        let want = self.squeeze(&start, w_in, h_in, w, h);
        let from_scratch = self.fresh.iter().any(|&x| x);
        let mut cur = self.build_up(&want, w, h, from_scratch).map_err(|why| format!("no room for the parts at {w:.1} x {h:.1} mm: {why}"))?;
        let mut tried = Vec::new();
        let mut rng = Rng(seed);
        let mut best_ok: Option<(Vec<Pose>, f64, f64, Output)> = None;
        let mut shrink_w = c.board.shrink;
        let mut shrink_h = c.board.shrink;
        let mut last_ok_size = (w, h);
        let mut stopped: Option<String> = None;
        loop {
            // a size after a complete one: given up at once if the short list shows it will not route
            let shrinking = best_ok.is_some();
            if shrinking && self.out_of_time() {
                stopped = Some("the time budget ran out; the smallest complete size so far is the result".into());
                eprintln!("place: {w:.1} x {h:.1} mm: not tried, out of time");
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
                    best_ok = Some((poses.clone(), w, h, out));
                } else if best_ok.is_none() {
                    if self.out_of_time() {
                        stopped = Some("the time budget ran out before the board routed complete; this is the best found".into());
                    }
                    return Ok(Placed { poses, w, h, out, complete: false, tried, stopped });
                }
                ok
            };
            if !c.board.shrink {
                break;
            }
            // next: narrower while that works, then lower
            let (lw, lh) = last_ok_size;
            if !ok {
                if (w - lw).abs() > 1e-9 {
                    shrink_w = false;
                } else {
                    shrink_h = false;
                }
            }
            let next = if shrink_w && lw - c.board.step >= c.board.min_width.max(1.0) {
                (lw - c.board.step, lh)
            } else if shrink_h && lh - c.board.step >= c.board.min_height.max(1.0) {
                shrink_w = false;
                (lw, lh - c.board.step)
            } else {
                break;
            };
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
            if self.out_of_time() {
                eprintln!("place: {w:.1} x {h:.1}: out of time");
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
                for _ in 0..threads.clamp(1, cands.len()) {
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
            for _ in 0..threads.clamp(1, jobs.len().max(1)) {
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
            .map(|&(k, pad, within)| {
                let target = self.pad_at(pad, poses);
                let d = self.pads_of[k].iter().map(|&i| dist(self.pad_at(i, poses), target)).fold(f64::MAX, f64::min);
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
