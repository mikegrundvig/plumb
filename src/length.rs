//! A net's length, measured the way KiCad's design rule check measures it.
//!
//! KiCad does not simply add up track lengths (its
//! length_delay_calculation.cpp, read 2026-11-27):
//!   1. Each via counts the height of the stack between the outermost
//!      layers of the tracks that end in it (plus the layer of a pad it
//!      sits in). A via with tracks on fewer than two layers counts nothing.
//!   2. Tracks that meet end to end on one layer, exactly two at a point,
//!      are joined into one line.
//!   3. Where a line's end lies inside a via, the part inside is replaced by
//!      a straight run from the via's centre to where the line leaves it.
//!   4. Where a line ends exactly at a pad's anchor, the part inside the pad
//!      is replaced by a straight run from the anchor to the pad's edge.
//!   5. The total is the lines, the via heights and each pad's pad-to-die
//!      length.
//! Points count as the same when they agree to a nanometre, as KiCad's
//! integer coordinates would. `tools/length_check.py` compares the result
//! with KiCad's own figure for every net of a routed board.

use crate::geom::{in_poly, Shape, P};
use std::collections::HashMap;

pub struct ViaGeom {
    pub at: P,
    pub radius: f64,
    /// First and last layer it reaches.
    pub span: (usize, usize),
}

pub struct PadGeom {
    pub at: P,
    /// Its copper outline on each layer it has copper on.
    pub polys: Vec<(usize, Vec<P>)>,
    /// The layer KiCad files it under when a via sits in it: its own layer
    /// for a surface pad, its footprint's side for a through-hole one.
    pub side: usize,
    pub pad_to_die: f64,
}

fn key(p: P) -> (i64, i64) {
    ((p[0] * 1e6).round() as i64, (p[1] * 1e6).round() as i64)
}

fn dist(a: P, b: P) -> f64 {
    ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt()
}

fn chain_length(pts: &[P]) -> f64 {
    pts.windows(2).map(|w| dist(w[0], w[1])).sum()
}

/// Where the segment from `inside` to `outside` leaves a circle.
fn leaves_circle(inside: P, outside: P, c: P, r: f64) -> Option<P> {
    let d = [outside[0] - inside[0], outside[1] - inside[1]];
    let f = [inside[0] - c[0], inside[1] - c[1]];
    let (a, b, cc) = (d[0] * d[0] + d[1] * d[1], 2.0 * (f[0] * d[0] + f[1] * d[1]), f[0] * f[0] + f[1] * f[1] - r * r);
    let disc = b * b - 4.0 * a * cc;
    if a == 0.0 || disc < 0.0 {
        return None;
    }
    let t = (-b + disc.sqrt()) / (2.0 * a);
    (0.0..=1.0).contains(&t).then(|| [inside[0] + d[0] * t, inside[1] + d[1] * t])
}

/// Where the segment from `inside` to `outside` first crosses a polygon's edge.
fn leaves_poly(inside: P, outside: P, poly: &[P]) -> Option<P> {
    let d = [outside[0] - inside[0], outside[1] - inside[1]];
    let mut best: Option<f64> = None;
    let mut j = poly.len() - 1;
    for i in 0..poly.len() {
        let (p, q) = (poly[j], poly[i]);
        let e = [q[0] - p[0], q[1] - p[1]];
        let den = d[0] * e[1] - d[1] * e[0];
        if den.abs() > 1e-15 {
            let t = ((p[0] - inside[0]) * e[1] - (p[1] - inside[1]) * e[0]) / den;
            let u = ((p[0] - inside[0]) * d[1] - (p[1] - inside[1]) * d[0]) / den;
            if (0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u) && best.map(|b| t < b).unwrap_or(true) {
                best = Some(t);
            }
        }
        j = i;
    }
    best.map(|t| [inside[0] + d[0] * t, inside[1] + d[1] * t])
}

/// Replace the part of a line inside a shape, counted from its first point,
/// by a straight run from `centre` to where the line leaves the shape.
/// `inside` tests a point; `leaves` finds the crossing of one segment.
fn clip_start(pts: &mut Vec<P>, centre: P, inside: impl Fn(P) -> bool, leaves: impl Fn(P, P) -> Option<P>) {
    let Some(first_out) = pts.iter().position(|&p| !inside(p)) else { return };
    if first_out == 0 {
        return;
    }
    let mut new = vec![centre];
    if let Some(x) = leaves(pts[first_out - 1], pts[first_out]) {
        new.push(x);
    }
    new.extend_from_slice(&pts[first_out..]);
    *pts = new;
}

/// The length of a net, KiCad's way. `lines` are its tracks as (layer, from,
/// to); `height[a][b]` is the stack height between two copper layers.
pub fn kicad_length(lines: &[(usize, P, P)], vias: &[ViaGeom], pads: &[PadGeom], height: &[Vec<f64>]) -> f64 {
    // 1. each via's height: the outermost layers of what ends in it
    let mut via_height = 0.0;
    for v in vias {
        let mut layers: Vec<usize> = Vec::new();
        for &(l, a, b) in lines {
            if l < v.span.0 || l > v.span.1 {
                continue;
            }
            // touching counts, edge included (KiCad works in whole nanometres: allow half of one)
            if [a, b].iter().any(|&p| key(p) == key(v.at) || dist(p, v.at) <= v.radius + 5e-7) {
                layers.push(l);
            }
        }
        // a pad the via touches (KiCad asks its connectivity for a connected
        // pad: copper overlapping copper, the via need not be centred in it)
        if let Some(pad) = pads.iter().find(|pad| pad.polys.iter().any(|(l, poly)| *l >= v.span.0 && *l <= v.span.1 && Shape::Poly(poly.clone()).dist(v.at) <= v.radius + 5e-7)) {
            layers.push(pad.side);
        }
        if let (Some(&lo), Some(&hi)) = (layers.iter().min(), layers.iter().max()) {
            if hi > lo {
                via_height += height[lo][hi];
            }
        }
    }

    // 2. join tracks that meet end to end, two at a point on a layer
    let mut ends: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    for (k, &(_, a, b)) in lines.iter().enumerate() {
        ends.entry(key(a)).or_default().push(k);
        ends.entry(key(b)).or_default().push(k);
    }
    let mut used = vec![false; lines.len()];
    let mut chains: Vec<(usize, Vec<P>)> = Vec::new();
    for k in 0..lines.len() {
        if used[k] {
            continue;
        }
        used[k] = true;
        let layer = lines[k].0;
        let mut pts = vec![lines[k].1, lines[k].2];
        for at_start in [true, false] {
            loop {
                let tip = if at_start { pts[0] } else { *pts.last().unwrap() };
                let here: Vec<usize> = ends.get(&key(tip)).map(|v| v.iter().copied().filter(|&j| lines[j].0 == layer).collect()).unwrap_or_default();
                // exactly two line ends of this layer meet here: this chain's and one other
                let Some(&next) = here.iter().find(|&&j| !used[j]) else { break };
                if here.len() != 2 {
                    break;
                }
                used[next] = true;
                let far = if key(lines[next].1) == key(tip) { lines[next].2 } else { lines[next].1 };
                if at_start {
                    pts.insert(0, far);
                } else {
                    pts.push(far);
                }
            }
        }
        chains.push((layer, pts));
    }

    // 3. inside a via: centre to where the line leaves it
    for v in vias {
        for (layer, pts) in chains.iter_mut() {
            if *layer < v.span.0 || *layer > v.span.1 {
                continue;
            }
            // strictly inside: a line that ends on the via's edge keeps all of its
            // length (KiCad 10.0.8; a 1.2 mm via met by a track ending 0.6 mm from
            // its centre, carrier +5V, 2026-11-27)
            let inside = |p: P| dist(p, v.at) < v.radius - 5e-7;
            if inside(pts[0]) {
                clip_start(pts, v.at, inside, |a, b| leaves_circle(a, b, v.at, v.radius));
            } else if inside(*pts.last().unwrap()) {
                pts.reverse();
                clip_start(pts, v.at, inside, |a, b| leaves_circle(a, b, v.at, v.radius));
                pts.reverse();
            }
        }
    }

    // 4. ending at a pad's anchor: anchor to the pad's edge
    for pad in pads {
        for (layer, pts) in chains.iter_mut() {
            let Some((_, poly)) = pad.polys.iter().find(|(l, _)| l == layer) else { continue };
            let inside = |p: P| in_poly(p, poly);
            if key(pts[0]) == key(pad.at) && inside(pts[0]) {
                clip_start(pts, pad.at, inside, |a, b| leaves_poly(a, b, poly));
            } else if key(*pts.last().unwrap()) == key(pad.at) && inside(*pts.last().unwrap()) {
                pts.reverse();
                clip_start(pts, pad.at, inside, |a, b| leaves_poly(a, b, poly));
                pts.reverse();
            }
        }
    }

    // 5. lines, via heights, pad-to-die
    chains.iter().map(|(_, pts)| chain_length(pts)).sum::<f64>() + via_height + pads.iter().map(|p| p.pad_to_die).sum::<f64>()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(c: P, half: f64) -> Vec<P> {
        vec![[c[0] - half, c[1] - half], [c[0] + half, c[1] - half], [c[0] + half, c[1] + half], [c[0] - half, c[1] + half]]
    }

    #[test]
    fn the_cases_kicad_treats_specially() {
        let height = vec![vec![0.0, 1.58], vec![1.58, 0.0]];
        let pad = |at: P| PadGeom { at, polys: vec![(0, square(at, 0.5))], side: 0, pad_to_die: 0.0 };
        let via = |at: P| ViaGeom { at, radius: 0.4, span: (0, 1) };
        // name, tracks, vias, pads, expected mm
        #[allow(clippy::type_complexity)]
        let rows: Vec<(&str, Vec<(usize, P, P)>, Vec<ViaGeom>, Vec<PadGeom>, f64)> = vec![
            ("a plain track", vec![(0, [0.0, 0.0], [10.0, 0.0])], vec![], vec![], 10.0),
            ("two tracks end to end are one line", vec![(0, [0.0, 0.0], [4.0, 0.0]), (0, [4.0, 0.0], [10.0, 0.0])], vec![], vec![], 10.0),
            ("straight out of a pad from its anchor: unchanged", vec![(0, [0.0, 0.0], [5.0, 0.0])], vec![], vec![pad([0.0, 0.0])], 5.0),
            // from the anchor 0.3 up, then right: inside the pad that dog-leg becomes a straight run to the edge at (0.5, 0.3)
            ("a bend inside a pad is cut straight", vec![(0, [0.0, 0.0], [0.0, 0.3]), (0, [0.0, 0.3], [5.0, 0.3])], vec![], vec![pad([0.0, 0.0])], (0.5f64.powi(2) + 0.3f64.powi(2)).sqrt() + 4.5),
            ("a track that starts off the anchor is left alone", vec![(0, [0.2, 0.0], [0.2, 0.3]), (0, [0.2, 0.3], [5.0, 0.3])], vec![], vec![pad([0.0, 0.0])], 0.3 + 4.8),
            ("a via joining two layers adds the stack height", vec![(0, [0.0, 0.0], [5.0, 0.0]), (1, [5.0, 0.0], [9.0, 0.0])], vec![via([5.0, 0.0])], vec![], 9.0 + 1.58),
            ("a via with a track on one layer only adds nothing", vec![(0, [0.0, 0.0], [5.0, 0.0])], vec![via([5.0, 0.0])], vec![], 5.0),
            // the track stops 0.3 short of the via's centre, inside it: the last 0.1 becomes centre-to-edge, 0.4
            ("a track ending inside a via is run to its centre", vec![(0, [0.0, 0.0], [4.7, 0.0]), (1, [5.0, 0.0], [9.0, 0.0])], vec![via([5.0, 0.0])], vec![], 4.6 + 0.4 + 4.0 + 1.58),
            // ending exactly on the via's edge (0.4 from its centre) is not inside it: nothing is added
            ("a track ending on a via's edge keeps its own length", vec![(0, [0.0, 0.0], [4.6, 0.0]), (1, [5.0, 0.0], [9.0, 0.0])], vec![via([5.0, 0.0])], vec![], 4.6 + 4.0 + 1.58),
            ("a via in a pad counts the pad's layer", vec![(1, [0.0, 0.0], [5.0, 0.0])], vec![via([0.0, 0.0])], vec![pad([0.0, 0.0])], 5.0 + 1.58),
            // the via's centre is 0.2 outside the pad's edge, its copper (radius 0.4) overlaps the pad
            ("a via that only touches a pad's edge still counts it", vec![(1, [0.7, 0.0], [5.0, 0.0])], vec![via([0.7, 0.0])], vec![pad([0.0, 0.0])], 4.3 + 1.58),
            ("a via clear of the pad does not", vec![(1, [1.0, 0.0], [5.0, 0.0])], vec![via([1.0, 0.0])], vec![pad([0.0, 0.0])], 4.0),
            ("pad-to-die length is added", vec![(0, [0.0, 0.0], [5.0, 0.0])], vec![], vec![PadGeom { pad_to_die: 2.5, ..pad([0.0, 0.0]) }], 7.5),
            ("three tracks meeting at a point are not joined (and all count)", vec![(0, [0.0, 0.0], [4.0, 0.0]), (0, [4.0, 0.0], [8.0, 0.0]), (0, [4.0, 0.0], [4.0, 3.0])], vec![], vec![], 11.0),
        ];
        for (name, lines, vias, pads, want) in rows {
            let got = kicad_length(&lines, &vias, &pads, &height);
            assert!((got - want).abs() < 1e-9, "{name}: got {got}, want {want}");
        }
    }
}
