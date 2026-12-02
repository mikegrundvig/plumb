//! Arcs: rounding the corners of what has been routed.
//!
//! A corner is where exactly two of a net's tracks meet end to end on one
//! layer, same width, at a point with nothing else of the net on it (no via,
//! pad or branch). Each is replaced by an arc tangent to both tracks. The
//! arc cuts the corner, so its copper lies inside the bend where the two
//! tracks never were: every point along it is checked to be a legal place
//! for the net's track, as any track cell would be. A corner whose arc does
//! not fit keeps a smaller arc if one fits within half of each track, else
//! stays a corner.

use crate::geom::{in_poly, P};
use crate::job::*;
use crate::raster::*;
use std::collections::HashMap;

fn sub(a: P, b: P) -> P {
    [a[0] - b[0], a[1] - b[1]]
}
fn len(a: P) -> f64 {
    (a[0] * a[0] + a[1] * a[1]).sqrt()
}
fn key(p: P, layer: usize) -> (usize, i64, i64) {
    (layer, (p[0] * 1e6).round() as i64, (p[1] * 1e6).round() as i64)
}

impl<'a> Job<'a> {
    /// Round every corner that can be rounded, to `radius` where it fits.
    /// `st` is the routed board. Returns how many arcs were drawn.
    pub fn round_corners(&mut self, st: &State, routes: &mut [NetRoute], radius: f64) -> usize {
        let g = &self.router.grid;
        let mut drawn = 0;
        for i in 0..routes.len() {
            let net = i as u16 + 1;
            // the ends of this net's routed tracks, by point and layer: (track, is it the track's start)
            let mut ends: HashMap<(usize, i64, i64), Vec<(usize, bool)>> = HashMap::new();
            for (k, t) in routes[i].tracks.iter().enumerate() {
                ends.entry(key(t.1, t.0)).or_default().push((k, true));
                ends.entry(key(t.2, t.0)).or_default().push((k, false));
            }
            // where something else of the net sits, an arc would leave it hanging
            let mut busy: Vec<(i64, i64)> = Vec::new();
            let flat = |p: P| ((p[0] * 1e6).round() as i64, (p[1] * 1e6).round() as i64);
            busy.extend(routes[i].vias.iter().map(|v| flat(v.0)));
            busy.extend(self.board.vias.iter().filter(|v| v.net == Some(i)).map(|v| flat(v.p)));
            busy.extend(self.board.tracks.iter().filter(|t| t.net == Some(i)).flat_map(|t| [flat(t.a), flat(t.b)]));
            busy.extend(routes[i].arcs.iter().flat_map(|a| [flat(a.start), flat(a.end)]));
            let mut corners: Vec<(usize, bool, usize, bool, P, usize)> = ends.iter().filter(|(_, v)| v.len() == 2 && v[0].0 != v[1].0).map(|(_, v)| {
                let t = routes[i].tracks[v[0].0];
                (v[0].0, v[0].1, v[1].0, v[1].1, if v[0].1 { t.1 } else { t.2 }, t.0)
            }).collect();
            corners.sort_by(|x, y| (x.0, x.2).cmp(&(y.0, y.2)));      // the same order every run
            for (ka, a_start, kb, b_start, p, layer) in corners {
                let (ta, tb) = (routes[i].tracks[ka], routes[i].tracks[kb]);
                if (ta.3 - tb.3).abs() > 1e-9 || busy.contains(&flat(p)) {
                    continue;
                }
                let inside_pad = self.board.pads.iter().any(|pad| pad.net == Some(i) && pad.polys.get(&layer.to_string()).map(|poly| in_poly(p, poly)).unwrap_or(false));
                let Some(raster) = self.profile_of(i, ta.3, layer, p).map(|pr| pr.track_raster) else { continue };
                if inside_pad {
                    continue;
                }
                // travelling a -> p -> b
                let (a, b) = (if a_start { ta.2 } else { ta.1 }, if b_start { tb.2 } else { tb.1 });
                let (la, lb) = (len(sub(p, a)), len(sub(b, p)));
                if la < 1e-9 || lb < 1e-9 {
                    continue;
                }
                let (d1, d2) = ([(p[0] - a[0]) / la, (p[1] - a[1]) / la], [(b[0] - p[0]) / lb, (b[1] - p[1]) / lb]);
                let cross = d1[0] * d2[1] - d1[1] * d2[0];
                let turn = cross.abs().atan2(d1[0] * d2[0] + d1[1] * d2[1]);
                if !(0.02..=2.4).contains(&turn) {
                    continue;       // straight on, or doubling back
                }
                // tangent length: as asked, but within half of each track (its other end may round too)
                let tan = (turn / 2.0).tan();
                let t = (radius * tan).min(la / 2.0).min(lb / 2.0);
                let r = t / tan;
                if r < 0.05 {
                    continue;
                }
                let (t1, t2) = ([p[0] - d1[0] * t, p[1] - d1[1] * t], [p[0] + d2[0] * t, p[1] + d2[1] * t]);
                let side = cross.signum();
                let c = [t1[0] - d1[1] * side * r, t1[1] + d1[0] * side * r];
                let to_corner = sub(p, c);
                let mid = [c[0] + to_corner[0] / len(to_corner) * r, c[1] + to_corner[1] / len(to_corner) * r];
                let a0 = (t1[1] - c[1]).atan2(t1[0] - c[0]);
                let mut sweep = (t2[1] - c[1]).atan2(t2[0] - c[0]) - a0;
                while sweep > std::f64::consts::PI {
                    sweep -= 2.0 * std::f64::consts::PI;
                }
                while sweep < -std::f64::consts::PI {
                    sweep += 2.0 * std::f64::consts::PI;
                }
                let steps = ((sweep.abs() * r / (g.g / 2.0)).ceil() as usize).max(2);
                let pts: Vec<P> = (0..=steps).map(|q| { let ang = a0 + sweep * q as f64 / steps as f64; [c[0] + r * ang.cos(), c[1] + r * ang.sin()] }).collect();
                // every point of the arc a legal place for this track, in one kind of place
                let home = self.router.place[layer][g.cell_at(p)];
                let legal = pts.iter().all(|&q| {
                    let cell = g.cell_at(q);
                    let v = st.track[raster].cells[layer][cell];
                    (v == 0 || v == net) && self.router.place[layer][cell] == home
                });
                // the arc lies off the grid: its chords by exact geometry too
                if !legal || !pts.windows(2).all(|w| self.line_ok(routes, i, layer, w[0], w[1], ta.3)) {
                    continue;
                }
                let route = &mut routes[i];
                if a_start { route.tracks[ka].1 = t1 } else { route.tracks[ka].2 = t1 }
                if b_start { route.tracks[kb].1 = t2 } else { route.tracks[kb].2 = t2 }
                route.arcs.push(ArcTrack { layer, start: t1, mid, end: t2, width: ta.3, pts });
                drawn += 1;
            }
            // a track rounded away to nothing at both ends
            routes[i].tracks.retain(|t| len(sub(t.2, t.1)) > 1e-9);
        }
        drawn
    }
}
