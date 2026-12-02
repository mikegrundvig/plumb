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
        out.extend(self.pitch_blocks());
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
    fn pitch_blocks(&self) -> Vec<String> {
        let b = self.input;
        let min_w = if b.min_track > 0.0 { b.min_track } else { 0.2 };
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
