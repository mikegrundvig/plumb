//! The router's own look at its result, for the rules about the shape of
//! tracks. Each check is KiCad's, reproduced (tools/shape_check.py compares
//! them with KiCad's DRC), so a rule the result does not meet is named here
//! and not first found by the DRC.

use crate::geom::{in_poly, P};
use crate::model::Board;

/// A straight track as the checks see it.
#[derive(Clone, Copy)]
pub struct Line {
    pub net: usize,
    pub layer: usize,
    pub a: P,
    pub b: P,
    /// Drawn by the router (not copper that was on the board).
    pub ours: bool,
}

const SAME: f64 = 2e-6; // two points this close are one point (KiCad works in nm)

fn near(p: P, q: P) -> bool {
    (p[0] - q[0]).abs() < SAME && (p[1] - q[1]).abs() < SAME
}

/// Where two tracks' centre lines meet: a shared end, the end of one on
/// the other, or a crossing.
fn meet(x: &Line, y: &Line) -> Option<P> {
    for p in [x.a, x.b] {
        for q in [y.a, y.b] {
            if near(p, q) {
                return Some(p);
            }
        }
    }
    let on = |p: P, l: &Line| crate::geom::seg_dist(p, l.a, l.b) < SAME;
    for (p, l) in [(x.a, y), (x.b, y), (y.a, x), (y.b, x)] {
        if on(p, l) {
            return Some(p);
        }
    }
    let (r, s) = ([x.b[0] - x.a[0], x.b[1] - x.a[1]], [y.b[0] - y.a[0], y.b[1] - y.a[1]]);
    let cross = r[0] * s[1] - r[1] * s[0];
    if cross.abs() < 1e-12 {
        return None;
    }
    let d = [y.a[0] - x.a[0], y.a[1] - x.a[1]];
    let (t, u) = ((d[0] * s[1] - d[1] * s[0]) / cross, (d[0] * r[1] - d[1] * r[0]) / cross);
    ((0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u)).then(|| [x.a[0] + t * r[0], x.a[1] + t * r[1]])
}

/// An angle between two tracks of one net that meet.
pub struct Angle {
    pub net: usize,
    pub layer: usize,
    pub at: P,
    pub degrees: f64,
    /// At least one of the two is the router's.
    pub ours: bool,
}

/// KiCad's track_angle test, as 10.0.8 judges (drc_test_provider_track_angle.cpp,
/// and what its DRC reports on our boards: tools/shape_check.py): for every
/// two straight tracks of a net on one layer whose centre lines meet, away
/// from any pad, the angle between them seen from the meeting point: 180°
/// for a straight run, 90° for a square corner. Where one ends in the
/// middle of the other (a T), an angle over 90° counts 90° less. Tracks on
/// different layers joined by a via are not measured against each other.
pub fn track_angles(board: &Board, lines: &[Line]) -> Vec<Angle> {
    let mut out = Vec::new();
    let in_pad = |p: P, layer: usize| board.pads.iter().any(|pad| pad.polys.get(&layer.to_string()).map(|poly| in_poly(p, poly)).unwrap_or(false));
    let mut order: Vec<usize> = (0..lines.len()).collect();
    order.sort_by_key(|&k| (lines[k].net, lines[k].layer));
    let mut i = 0;
    while i < order.len() {
        let mut j = i;
        while j < order.len() && (lines[order[j]].net, lines[order[j]].layer) == (lines[order[i]].net, lines[order[i]].layer) {
            j += 1;
        }
        for a in i..j {
            for b in a + 1..j {
                let (x, y) = (&lines[order[a]], &lines[order[b]]);
                let Some(p) = meet(x, y) else { continue };
                if in_pad(p, x.layer) {
                    continue;
                }
                // each track's direction away from the meeting point
                let away = |l: &Line| if near(p, l.a) { [l.b[0] - l.a[0], l.b[1] - l.a[1]] } else { [l.a[0] - l.b[0], l.a[1] - l.b[1]] };
                let (u, v) = (away(x), away(y));
                let (lu, lv) = ((u[0] * u[0] + u[1] * u[1]).sqrt(), (v[0] * v[0] + v[1] * v[1]).sqrt());
                if lu < SAME || lv < SAME {
                    continue;
                }
                let mut degrees = ((u[0] * v[0] + u[1] * v[1]) / (lu * lv)).clamp(-1.0, 1.0).acos().to_degrees();
                let at_end = |l: &Line| near(p, l.a) || near(p, l.b);
                if !(at_end(x) && at_end(y)) && degrees > 90.0 {
                    degrees -= 90.0;
                }
                out.push(Angle { net: x.net, layer: x.layer, at: p, degrees, ours: x.ours || y.ours });
            }
        }
        i = j;
    }
    out
}
