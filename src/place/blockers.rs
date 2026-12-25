//! What is wrong before any placement is tried: it would fail every
//! candidate, so `place` refuses at once and says why, instead of searching
//! for minutes and handing KiCad a board it fails (the agent's macro pad,
//! 2026-12-01: an RP2040 whose pins no track of the class could leave, and
//! two fixed parts whose courtyards overlapped by 0.1 mm).

use super::{bbox, Placer};
use crate::geom::{in_poly, seg_dist, P};
use crate::model::Pad;

/// What the router needs beside a track leaving a pad, beyond the rules.
/// Measured on the RP2040's 0.4 mm pitch (2026-12-01): 0.01 mm to spare left
/// every pin with no way out, 0.03 mm let all of them leave. Its cells keep
/// 0.01 mm (`--margin`); twice that.
pub const PITCH_SPARE: f64 = 0.02;

impl Placer<'_> {
    /// One line per thing that stops every placement. `courtyards`: KiCad's
    /// DRC fails an overlap of courtyards (its severity is error).
    pub fn blockers(&self, courtyards: bool) -> Vec<String> {
        let mut out = Vec::new();
        if courtyards {
            out.extend(self.held_overlaps());
        }
        out.extend(self.pads_too_close());
        out.extend(pads_near_own_holes(self.input).iter().map(HoleFault::text));
        out.extend(holes_out_of_pads(self.input));
        out.extend(holes_under_minimum(self.input));
        out.extend(self.pitch_blocks());
        out
    }

    /// Parts whose own pads stand closer to each other than the clearance their nets ask: KiCad's
    /// DRC fails them wherever the part is put, so no placement helps; only the clearance can
    /// (a VSSOP-8 at 0.5 mm pitch, its pads 0.15 mm apart, under a default clearance of 0.2 mm:
    /// `place --check` said legal, the search ran, and KiCad failed the board on four pairs; an
    /// agent's night light, 2026-12-05).
    ///
    /// As KiCad tests them: two pads of one net are not tested, nor two that share a pad number
    /// (one logical pad); every other pair is, a pad on no net included. The clearance is the
    /// larger of what the two ask (their classes', or a rule's, as the export worked it out).
    fn pads_too_close(&self) -> Vec<String> {
        let b = self.input;
        let mut out = Vec::new();
        let class_of = |pad: &Pad| -> (Option<usize>, f64) {
            let name = pad.net.map(|n| b.nets[n].class.as_str()).unwrap_or("Default");
            (b.class_order.iter().position(|c| c == name), b.classes.get(name).map(|c| c.clearance).unwrap_or(0.0))
        };
        for (k, pads) in self.pads_of.iter().enumerate() {
            // (pad, pad, how far apart, the clearance asked)
            let mut close: Vec<(String, String, f64, f64)> = Vec::new();
            for (x, &i) in pads.iter().enumerate() {
                for &j in &pads[x + 1..] {
                    let (p, q) = (&b.pads[i], &b.pads[j]);
                    if (p.net.is_some() && p.net == q.net) || p.num == q.num {
                        continue;
                    }
                    let ((ci, clr_p), (cj, clr_q)) = (class_of(p), class_of(q));
                    let need = clearance_to(q, ci, b.class_order.len(), clr_p).max(clearance_to(p, cj, b.class_order.len(), clr_q));
                    let gap = p.polys.iter().filter_map(|(layer, a)| q.polys.get(layer).map(|c| poly_poly_dist(a, c))).fold(f64::MAX, f64::min);
                    // (KiCad lets a clearance be met to within its epsilon, and a round pad is
                    // drawn here a little larger than it is: only what is surely under)
                    if gap < need - SURELY {
                        close.push((p.num.clone(), q.num.clone(), gap, need));
                    }
                }
            }
            if close.is_empty() {
                continue;
            }
            let (a, c, gap, need) = close.iter().min_by(|x, y| (x.2 - x.3).total_cmp(&(y.2 - y.3))).cloned().unwrap();
            let pairs: Vec<String> = close.iter().take(6).map(|x| format!("{} and {}", x.0, x.1)).collect();
            let passes = close.iter().map(|x| x.2).fold(f64::MAX, f64::min);
            out.push(format!(
                "{}: its own pads stand closer than their nets' clearance ({}: {}{}): pads {a} and {c} are {gap:.3} mm apart and the clearance asked is {need:.2} mm, which KiCad's DRC fails wherever the part is put; moving it cannot help. A clearance of {:.2} mm or less for those nets passes (a [[netclass]] in the intent file for a board built from a circuit, name = \"Default\" for nets in no other class; else the board's net classes), or a part with wider pitch",
                self.reference(k),
                if close.len() == 1 { "1 pair".to_string() } else { format!("{} pairs", close.len()) },
                pairs.join(", "),
                if close.len() > pairs.len() { ", ..." } else { "" },
                (passes * 100.0).floor() / 100.0
            ));
        }
        out
    }

    /// Parts that keep their places together (fixed, on a tab, in one
    /// group) with their courtyards overlapping on the same side: placement
    /// cannot part them, and KiCad's DRC fails them.
    fn held_overlaps(&self) -> Vec<String> {
        self.allowed
            .iter()
            .filter(|&&(a, b)| self.input.footprints[a].side == self.input.footprints[b].side)
            .map(|&(a, b)| {
                format!(
                    "{} and {} keep their places together (fixed, on a tab or in one group), and their courtyards overlap, which KiCad's DRC fails (courtyards_overlap): move them apart on the input",
                    self.reference(a),
                    self.reference(b)
                )
            })
            .collect()
    }

    /// Pads no track of their net's class can leave: every straight way out
    /// (eight directions, every copper layer the pad is on) passes closer to
    /// another pad of the same part than half the narrowest track the net may
    /// take there plus the clearance, plus PITCH_SPARE. Moving the part
    /// cannot help; only the sizes can.
    ///
    /// Not a thermal pad on a board with another layer to go to: ringed by
    /// its part's own pins it has no way out along its layer and needs none,
    /// since the router lets a via stand in it (`setup::thermal_pads`). A QFN's
    /// middle pad was refused on a board that routes clean (PCBWorld's 0425,
    /// 2026-12-05).
    fn pitch_blocks(&self) -> Vec<String> {
        let b = self.input;
        let min_w = if b.min_track > 0.0 { b.min_track } else { 0.2 };
        let through_a_via: Vec<usize> = if b.layers > 1 { crate::setup::thermal_pads(b) } else { Vec::new() };
        let mut out = Vec::new();
        for (k, pads) in self.pads_of.iter().enumerate() {
            let pts: Vec<P> = pads.iter().flat_map(|&i| b.pads[i].polys.values().flatten().copied()).collect();
            if pts.is_empty() {
                continue;
            }
            let fb = bbox(&pts);
            let reach = (fb[2] - fb[0]).hypot(fb[3] - fb[1]) + 0.3;
            // (pad, its space, track width, clearance)
            let mut stuck: Vec<(String, f64, f64, f64)> = Vec::new();
            for &i in pads {
                let pad = &b.pads[i];
                let (Some(net), Some(at)) = (pad.net, pad.at) else { continue };
                if through_a_via.contains(&i) {
                    continue;
                }
                let nt = &b.nets[net];
                if nt.pour || !b.pads.iter().any(|q| q.net == Some(net) && q.reference != pad.reference) {
                    continue;
                }
                let Some(cls) = b.classes.get(&nt.class) else { continue };
                let ci = b.class_order.iter().position(|c| c == &nt.class);
                let w = min_w.max(cls.min_track.unwrap_or(0.0));
                // the best way out: the most to spare, and what it measured
                let mut best: Option<(f64, f64, f64)> = None;
                for (layer, own) in &pad.polys {
                    for d in 0..8 {
                        let a = (d as f64 * 45.0).to_radians();
                        let dir = [a.cos(), a.sin()];
                        // a track may end anywhere in the pad: it starts where the pad ends that way
                        let out = own.iter().map(|q| (q[0] - at[0]) * dir[0] + (q[1] - at[1]) * dir[1]).fold(0.0, f64::max);
                        let start = [at[0] + dir[0] * (out - 0.01).max(0.0), at[1] + dir[1] * (out - 0.01).max(0.0)];
                        let end = [start[0] + reach * dir[0], start[1] + reach * dir[1]];
                        let mut way: Option<(f64, f64, f64)> = None; // spare, space, clearance
                        for &j in pads {
                            let q = &b.pads[j];
                            if j == i || (q.net.is_some() && q.net == pad.net) {
                                continue;
                            }
                            let Some(poly) = q.polys.get(layer) else { continue };
                            let clr = clearance_to(q, ci, b.class_order.len(), cls.clearance);
                            let space = seg_poly_dist(start, end, poly);
                            let spare = space - (w / 2.0 + clr);
                            if way.map(|x| spare < x.0).unwrap_or(true) {
                                way = Some((spare, space, clr));
                            }
                        }
                        let way = way.unwrap_or((f64::MAX, f64::MAX, 0.0));
                        if best.map(|x| way.0 > x.0).unwrap_or(true) {
                            best = Some(way);
                        }
                    }
                }
                if let Some((spare, space, clr)) = best {
                    if spare < PITCH_SPARE {
                        stuck.push((format!("{}.{}", pad.reference, pad.num), space, w, clr));
                    }
                }
            }
            if stuck.is_empty() {
                continue;
            }
            let (name, space, w, clr) = stuck.iter().min_by(|x, y| x.1.total_cmp(&y.1)).cloned().unwrap();
            let need = w / 2.0 + clr;
            let f = ((space - PITCH_SPARE) / need).max(0.0);
            let down = |v: f64| (v * f * 100.0).floor() / 100.0;
            let names: Vec<&str> = stuck.iter().take(6).map(|s| s.0.as_str()).collect();
            out.push(format!(
                "{}: no track of its nets' classes can leave {} of its pads ({}{}): the best way out of {name} passes {space:.3} mm from the next pad, and a {w:.2} mm track at {clr:.2} mm clearance needs {need:.3} plus {PITCH_SPARE} to spare; moving the part cannot help. Narrower tracks or clearance for those nets let them out (about {:.2} mm tracks at {:.2} mm clearance: a [[netclass]] in the intent file for a board built from a circuit, else the board's net classes and minimum track width)",
                self.reference(k),
                stuck.len(),
                names.join(", "),
                if stuck.len() > names.len() { ", ..." } else { "" },
                down(w),
                down(clr)
            ));
        }
        out
    }
}

/// The clearance between pad `q` and a track of class `ci`: what the export
/// worked out for the pad (the larger of the two classes, custom rules
/// included; the Default class for a pad on no net), its largest over layers
/// and places; else the track's class's own.
fn clearance_to(q: &Pad, ci: Option<usize>, classes: usize, track_clr: f64) -> f64 {
    match (&q.rules, ci) {
        (Some(r), Some(ci)) if classes > 0 && !r.clr.track.is_empty() => {
            let l = &r.clr.track;
            let per = (l.len() / classes).max(1);
            l[ci * per..((ci + 1) * per).min(l.len())].iter().copied().fold(0.0, f64::max)
        }
        _ => track_clr,
    }
}

/// How far under a clearance two pads must be before the part is refused for it.
const SURELY: f64 = 0.015;

/// How far under the hole clearance a pad must be from a hole. A hole is a circle and is measured
/// as one; only the pad's rounded corners are drawn a little large (KiCad's 0.005 mm), so a gap
/// measured more than that under the clearance is under it. (It was 0.008, and a socket whose
/// pads KiCad measures 0.1944 mm from its own holes against 0.2 passed the check and failed
/// KiCad's DRC after a five-minute placement; 2026-12-09.)
const HOLE_SURELY: f64 = 0.005;

/// A part whose own pad stands closer to one of its own holes than the board's hole clearance.
pub struct HoleFault {
    pub part: String,
    /// The pad nearest a hole, and the hole's pad ("" for a hole with no number: a locating peg's).
    pub pad: String,
    pub hole: String,
    pub mm: f64,
    pub needs: f64,
    /// How many of the part's pads are too near a hole.
    pub pads: Vec<String>,
}

impl HoleFault {
    pub fn text(&self) -> String {
        let hole = if self.hole.is_empty() { "a hole of its own with no number (a locating peg's)".to_string() } else { format!("its own pad {}'s hole", self.hole) };
        format!(
            "{}: inside this one footprint {} pad{} ({}) stand{} closer to a hole of the footprint than the board's hole clearance: pad {} is {:.3} mm from {hole} and the hole clearance is {:.2} mm (the board maker's limit, where one is named), which KiCad's DRC fails wherever the part is put. Change the footprint, not the placement: a copy of this footprint with those pads drawn {:.2} mm shorter (the guide's topic on a footprint of your own), another footprint for the part whose pads lie as this one's, or another part",
            self.part,
            self.pads.len(),
            if self.pads.len() == 1 { "" } else { "s" },
            self.pads.join(", "),
            if self.pads.len() == 1 { "s" } else { "" },
            self.pad,
            self.mm,
            self.needs,
            ((self.needs - self.mm) * 100.0).ceil() / 100.0
        )
    }
}

/// Every part with a pad too near a hole of its own footprint: KiCad's DRC fails it (hole
/// clearance) wherever the part stands, so no placement helps. KiCad's own footprint for a USB-C
/// socket (HCTL HC-TYPE-C-16P-01A) has four pads 0.185 mm from its locating holes and JLCPCB asks
/// 0.2: `place --check` said legal, the maker's check said every hole within limits, and three
/// agents each lost a whole placement to it (2026-12-06).
///
/// As KiCad tests them: a pad's copper against another pad's hole, unless the two are one net or
/// one pad number; an unplated hole is tested against every pad. The clearance is the board's,
/// or less where a rule asks less of that hole.
pub fn pads_near_own_holes(b: &crate::model::Board) -> Vec<HoleFault> {
    let mut parts: Vec<(&str, Vec<usize>)> = Vec::new();
    for (i, p) in b.pads.iter().enumerate() {
        match parts.iter_mut().find(|x| x.0 == p.reference) {
            Some(x) => x.1.push(i),
            None => parts.push((&p.reference, vec![i])),
        }
    }
    let mut out = Vec::new();
    for (part, pads) in parts {
        // (pad, hole's pad, how far, the clearance asked)
        let mut close: Vec<(String, String, f64, f64)> = Vec::new();
        for &i in &pads {
            let p = &b.pads[i];
            if p.polys.is_empty() {
                continue;
            }
            let ci = b.class_order.iter().position(|c| c == p.net.map(|n| b.nets[n].class.as_str()).unwrap_or("Default"));
            // the nearest of the part's other holes to this pad
            let mut nearest: Option<(String, f64, f64)> = None;
            for &j in &pads {
                let q = &b.pads[j];
                let Some(hole) = q.drill else { continue };
                if j == i || (p.net.is_some() && p.net == q.net) || (!p.num.is_empty() && p.num == q.num) {
                    continue;
                }
                let need = match (&q.rules, ci) {
                    (Some(r), Some(ci)) if !b.class_order.is_empty() && !r.hole.track.is_empty() => {
                        let per = (r.hole.track.len() / b.class_order.len()).max(1);
                        b.hole_clearance.min(r.hole.track[ci * per..((ci + 1) * per).min(r.hole.track.len())].iter().copied().fold(0.0, f64::max))
                    }
                    _ => b.hole_clearance,
                };
                let ends = q.slot.unwrap_or([[hole[0], hole[1]]; 2]);
                let gap = p.polys.values().map(|poly| seg_poly_dist(ends[0], ends[1], poly)).fold(f64::MAX, f64::min) - hole[2] / 2.0;
                if gap < need - HOLE_SURELY && nearest.as_ref().map(|n| gap - need < n.1 - n.2).unwrap_or(true) {
                    nearest = Some((q.num.clone(), gap, need));
                }
            }
            if let Some((hole, gap, need)) = nearest {
                close.push((p.num.clone(), hole, gap.max(0.0), need));
            }
        }
        if let Some(worst) = close.iter().min_by(|x, y| (x.2 - x.3).total_cmp(&(y.2 - y.3))).cloned() {
            let mut names: Vec<String> = close.iter().map(|x| x.0.clone()).collect();
            names.sort_by(|a, c| crate::library::natural(a, c));
            names.dedup();
            out.push(HoleFault { part: part.to_string(), pad: worst.0, hole: worst.1, mm: worst.2, needs: worst.3, pads: names });
        }
    }
    out
}

/// How far a hole may be drawn past its pad's copper before it is a fault of the footprint: pads
/// are polygons here, drawn a little off what they are.
const HOLE_OUT: f64 = 0.1;

/// Every part with a plated, numbered pad whose own hole runs out of the pad's copper: a slot
/// drawn across its pad, or in a pad too small for it. No placement mends it. KiCad's DRC says
/// nothing of the hole and finds the pad short of spokes into its pour at every size, which read
/// as a size that did not pass: a maker's barrel jack with a 1.0 x 3.3 mm slot across a 4.0 x
/// 1.8 mm pad was placed at two sizes, failed both, and its pour was then made solid to hide it
/// (2026-12-09).
/// Every part with a hole of its own footprint smaller than the board's least hole: KiCad's
/// DRC fails it (drill out of range) wherever the part stands. A module whose pads carry 0.2 mm
/// holes, on a board for a maker that drills no smaller than 0.3: the check said legal, and a
/// whole placement of 340 s ended in 12 violations (2026-12-10). As KiCad tests it: every hole
/// of a pad, plated or not, by its width (a slot's lesser size).
pub fn holes_under_minimum(b: &crate::model::Board) -> Vec<String> {
    if b.min_hole <= 0.0 {
        return Vec::new();
    }
    // part: its holes that are too small (the pad's number, empty for a hole with none; the width)
    let mut parts: Vec<(&str, Vec<(&str, f64)>)> = Vec::new();
    for p in &b.pads {
        let Some(hole) = p.drill else { continue };
        if hole[2] <= 0.0 || hole[2] >= b.min_hole - 1e-6 {
            continue;
        }
        match parts.iter_mut().find(|x| x.0 == p.reference) {
            Some(x) => x.1.push((&p.num, hole[2])),
            None => parts.push((&p.reference, vec![(&p.num, hole[2])])),
        }
    }
    if parts.is_empty() {
        return Vec::new();
    }
    // (one line for them all, the mend said once)
    let each: Vec<String> = parts
        .iter()
        .map(|(part, holes)| {
            let least = holes.iter().map(|h| h.1).fold(f64::MAX, f64::min);
            let mut named: Vec<&str> = Vec::new();
            for (n, _) in holes.iter().filter(|h| !h.0.is_empty()) {
                if !named.contains(n) {
                    named.push(n);
                }
            }
            let bare = holes.iter().filter(|h| h.0.is_empty()).count();
            let pads = match (named.len(), bare) {
                (0, _) => "with no pad number".to_string(),
                (n, 0) if n > 6 => format!("pads {} and {} more", named[..6].join(", "), n - 6),
                (n, 0) => format!("pad{} {}", if n == 1 { "" } else { "s" }, named.join(", ")),
                (n, k) => format!("pad{} {}, and {k} with no pad number", if n == 1 { "" } else { "s" }, named[..n.min(6)].join(", ")),
            };
            format!("{part} has {} hole{} of {least:.2} mm ({pads})", holes.len(), if holes.len() == 1 { "" } else { "s" })
        })
        .collect();
    vec![format!(
        "holes smaller than the least hole the board allows, {:.2} mm (the board maker's limit, where one is named): {}. KiCad's DRC fails each wherever its part is put (drill out of range). Change the footprint or the limit, not the placement: a maker, or a service of this maker's, that drills that small; another part; or a copy of the footprint with those holes drawn {:.2} mm, or left out where the part does not need them (the guide's topic on a footprint of your own)",
        b.min_hole,
        each.join("; "),
        b.min_hole
    )]
}

pub fn holes_out_of_pads(b: &crate::model::Board) -> Vec<String> {
    let mut faults: Vec<(String, Vec<(String, f64, f64, f64)>)> = Vec::new(); // part: (pad, how far out, the hole's width, its length)
    // (the parts whose every such slot lies inside its pad when turned a quarter turn about its
    // middle: its two sizes the wrong way round in the file, the one fault seen so far)
    let mut turned_fits: std::collections::BTreeMap<String, bool> = Default::default();
    for p in b.pads.iter().filter(|p| p.plated && !p.num.is_empty() && !p.polys.is_empty()) {
        let Some(hole) = p.drill else { continue };
        let ends = p.slot.unwrap_or([[hole[0], hole[1]]; 2]);
        let r = hole[2] / 2.0;
        let rim: Vec<P> = ends.iter().flat_map(|e| (0..16).map(move |k| (k as f64 * 22.5).to_radians()).map(move |a| [e[0] + r * a.cos(), e[1] + r * a.sin()])).collect();
        // (on the copper layer where it is out the least: a pad larger on one side is judged by that side)
        let out = p.polys.values().map(|poly| rim.iter().map(|&q| seg_poly_dist(q, q, poly)).fold(0.0, f64::max)).fold(f64::MAX, f64::min);
        if out > HOLE_OUT && out < f64::MAX {
            let mid = [(ends[0][0] + ends[1][0]) / 2.0, (ends[0][1] + ends[1][1]) / 2.0];
            let across: Vec<P> = rim.iter().map(|q| [mid[0] - (q[1] - mid[1]), mid[1] + (q[0] - mid[0])]).collect();
            let out_turned = p.polys.values().map(|poly| across.iter().map(|&q| seg_poly_dist(q, q, poly)).fold(0.0, f64::max)).fold(f64::MAX, f64::min);
            let fits = p.slot.is_some() && out_turned <= HOLE_OUT;
            turned_fits.entry(p.reference.clone()).and_modify(|all| *all = *all && fits).or_insert(fits);
            let long = ((ends[0][0] - ends[1][0]).hypot(ends[0][1] - ends[1][1])) + hole[2];
            match faults.iter_mut().find(|f| f.0 == p.reference) {
                Some(f) => {
                    if !f.1.iter().any(|x| x.0 == p.num) {
                        f.1.push((p.num.clone(), out, hole[2], long));
                    }
                }
                None => faults.push((p.reference.clone(), vec![(p.num.clone(), out, hole[2], long)])),
            }
        }
    }
    faults
        .into_iter()
        .map(|(part, mut pads)| {
            pads.sort_by(|a, c| crate::library::natural(&a.0, &c.0));
            let said: Vec<String> = pads.iter().map(|(n, out, w, l)| format!("pad {n}'s hole ({}) runs {out:.2} mm out of the pad's copper", if (l - w).abs() < 1e-6 { format!("{w:.2} mm") } else { format!("a slot {w:.2} x {l:.2} mm") })).collect();
            format!(
                "{part}: inside this one footprint {}: the hole is drawn across its pad, or the pad is too small for it. As drawn the hole cuts through the pad's edge, KiCad's DRC then finds the pad short of spokes into its pour wherever the part stands and whatever the board's size, and the part's pin may not go into a slot that lies the wrong way. A fault of the footprint, not of the placement: {}",
                said.join("; "),
                // (the mend first where it is the plain one: "use KiCad's own" sent an agent to a
                // footprint whose pins stood 0.65 mm from the part's, and nothing said so; 2026-12-09)
                if turned_fits.get(&part).copied().unwrap_or(false) {
                    "turned a quarter turn each such slot lies inside its pad, so most likely the hole's two sizes are the wrong way round in the footprint file: in a copy of the footprint in the project's own library, swap them in each such pad's `(drill oval a b)`, and set the result against the part's drawing (which way its tabs lie). Another footprint for the part (KiCad's own) only after its pads' places are set against this one's: lookup_part gives both, and pins a few tenths of a millimetre off do not go in"
                } else {
                    "mend the hole or the pad in a copy of the footprint in the project's own library, set against the part's drawing. Another footprint for the part (KiCad's own) only after its pads' places are set against this one's: lookup_part gives both, and pins a few tenths of a millimetre off do not go in"
                }
            )
        })
        .collect()
}

/// The distance between two polygons (0 if they touch or overlap).
fn poly_poly_dist(a: &[P], b: &[P]) -> f64 {
    if a.is_empty() || b.is_empty() {
        return f64::MAX;
    }
    if in_poly(a[0], b) || in_poly(b[0], a) {
        return 0.0;
    }
    (0..a.len()).map(|e| seg_poly_dist(a[e], a[(e + 1) % a.len()], b)).fold(f64::MAX, f64::min)
}

/// The distance from segment a-b to a polygon (0 if they touch or cross).
fn seg_poly_dist(a: P, b: P, poly: &[P]) -> f64 {
    if poly.is_empty() {
        return f64::MAX;
    }
    if in_poly(a, poly) || in_poly(b, poly) {
        return 0.0;
    }
    let mut d = f64::MAX;
    for e in 0..poly.len() {
        let (p, q) = (poly[e], poly[(e + 1) % poly.len()]);
        if crosses(a, b, p, q) {
            return 0.0;
        }
        d = d.min(seg_dist(p, a, b)).min(seg_dist(a, p, q)).min(seg_dist(b, p, q));
    }
    d
}

fn crosses(a: P, b: P, c: P, d: P) -> bool {
    let side = |p: P, q: P, r: P| (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0]);
    let (d1, d2) = (side(c, d, a), side(c, d, b));
    let (d3, d4) = (side(a, b, c), side(a, b, d));
    ((d1 > 0.0 && d2 < 0.0) || (d1 < 0.0 && d2 > 0.0)) && ((d3 > 0.0 && d4 < 0.0) || (d3 < 0.0 && d4 > 0.0))
}
