//! Length rules: a net that must be at least so long gets a meander.
//!
//! The meander is drawn on the grid along one of the net's own straight
//! tracks, on whichever side has room, and every cell of it must be a legal
//! place for the net's track on the routed board. So it clears everything by
//! the same construction as any other track.

use crate::geom::P;
use crate::job::*;
use crate::length::{kicad_length, PadGeom, ViaGeom};
use crate::model::{Length, Pair};
use crate::raster::*;

fn mm(a: P, b: P) -> f64 {
    ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt()
}

impl<'a> Job<'a> {
    /// The length of a net as KiCad's design rule check measures it: the
    /// routed and the fixed copper together (see `length.rs`).
    pub fn net_length(&self, i: usize, r: &NetRoute) -> f64 {
        let b = self.board;
        let last = b.layers - 1;
        let mut lines: Vec<(usize, P, P)> = b.tracks.iter().filter(|t| t.net == Some(i)).map(|t| (t.layer, t.a, t.b)).collect();
        lines.extend(r.lines().iter().map(|t| (t.0, t.1, t.2)));
        let mut vias: Vec<ViaGeom> = b.vias.iter().filter(|v| v.net == Some(i)).map(|v| ViaGeom { at: v.p, radius: v.d / 2.0, span: v.layers.map(|s| (s[0], s[1])).unwrap_or((0, last)) }).collect();
        vias.extend(r.vias.iter().map(|v| ViaGeom { at: v.0, radius: v.1 / 2.0, span: (v.3, v.4) }));
        let pads: Vec<PadGeom> = b
            .pads
            .iter()
            .filter(|p| p.net == Some(i) && p.at.is_some())
            .map(|p| PadGeom { at: p.at.unwrap(), polys: p.polys.iter().map(|(l, poly)| (l.parse().unwrap(), poly.clone())).collect(), side: if p.drill.is_some() { p.side } else { p.polys.keys().next().and_then(|l| l.parse().ok()).unwrap_or(0) }, pad_to_die: p.pad_to_die })
            .collect();
        let flat = vec![vec![0.0; b.layers]; b.layers];
        kicad_length(&lines, &vias, &pads, if b.layer_distance.is_empty() { &flat } else { &b.layer_distance })
    }

    /// One meander on one track of net i, adding up to `need` mm. Returns the
    /// track's index and the tracks that replace it.
    fn meander(&self, st: &State, i: usize, route: &NetRoute, need: f64) -> Option<(usize, Vec<(usize, P, P, f64)>)> {
        let g = &self.router.grid;
        let net = i as u16 + 1;
        let wide = &self.profiles[i][0];
        let class = self.class(i);
        let on_grid = |p: P| mm(g.center(g.cell_at(p)), p) < 1e-6;
        // the net's straight full-width tracks, longest first
        let mut order: Vec<usize> = (0..route.tracks.len()).filter(|&k| (route.tracks[k].3 - self.width_at(i, wide.width, route.tracks[k].0, route.tracks[k].1)).abs() < 1e-9 && on_grid(route.tracks[k].1) && on_grid(route.tracks[k].2)).collect();
        order.sort_by(|&x, &y| mm(route.tracks[y].1, route.tracks[y].2).partial_cmp(&mm(route.tracks[x].1, route.tracks[x].2)).unwrap());
        for k in order {
            let (layer, a, b, width) = route.tracks[k];
            // one grid step along the track and one across it
            // (f64::signum gives 1 for 0, which would turn a level track diagonal)
            let sign = |d: f64| if d.abs() < g.g / 2.0 { 0.0 } else { d.signum() };
            let e = [sign(b[0] - a[0]) * g.g, sign(b[1] - a[1]) * g.g];
            let step = mm([0.0, 0.0], e);
            let steps = (mm(a, b) / step).round() as i64;
            // legs this far apart: a track and a clearance between them
            let gap = (((width + class.clearance) / step).ceil() as i64).max(2);
            let most_bumps = (steps - gap) / (2 * gap);
            if most_bumps < 1 {
                continue;
            }
            let at = |along: i64, across: i64, side: f64| [a[0] + e[0] * along as f64 - e[1] * across as f64 * side, a[1] + e[1] * along as f64 + e[0] * across as f64 * side];
            let home = self.router.place[layer][g.cell_at(a)];
            let legal = |p: P| self.router.cell_ok(st, net, layer, g.cell_at(p), wide.track_raster, None) && self.router.place[layer][g.cell_at(p)] == home;
            // about 1 mm tall first, then shorter, then taller
            let tall = (1.0 / step).round() as i64;
            let heights: Vec<i64> = (gap..=tall).rev().chain(tall + 1..=(4.0 / step) as i64).collect();
            // first a height that gets the whole of `need` out of this track;
            // failing that, as much as the track can give
            let whole = heights.iter().map(|&h| (h, true));
            let part = heights.iter().rev().map(|&h| (h, false));
            for (height, in_one) in whole.chain(part) {
                let per_bump = 2.0 * height as f64 * step;
                if in_one && (need / per_bump).ceil() as i64 > most_bumps {
                    continue;
                }
                let bumps = ((need / per_bump).ceil() as i64).min(most_bumps);
                // the last bump is cut to size so the total lands just over `need`
                let rest = need - (bumps - 1) as f64 * per_bump;
                let last = if rest < per_bump { (((rest / (2.0 * step)).ceil() as i64).max(1)).min(height) } else { height };
                let along = bumps * 2 * gap - gap;
                for side in [1.0, -1.0] {
                    for start in gap..=(steps - gap - along) {
                        // the corner points, then every cell between them
                        let mut pts = vec![at(0, 0, side), at(start, 0, side)];
                        for bump in 0..bumps {
                            let s = start + bump * 2 * gap;
                            let hgt = if bump == bumps - 1 { last } else { height };
                            pts.extend([at(s, hgt, side), at(s + gap, hgt, side), at(s + gap, 0, side)]);
                        }
                        pts.push(at(steps, 0, side));
                        let clear = pts.windows(2).all(|w| {
                            let n = (mm(w[0], w[1]) / step).round() as i64;
                            (0..=n).all(|q| legal([w[0][0] + (w[1][0] - w[0][0]) * q as f64 / n.max(1) as f64, w[0][1] + (w[1][1] - w[0][1]) * q as f64 / n.max(1) as f64]))
                        });
                        if clear {
                            let tracks = pts.windows(2).filter(|w| mm(w[0], w[1]) > 1e-9).map(|w| (layer, w[0], w[1], width)).collect();
                            return Some((k, tracks));
                        }
                    }
                }
            }
        }
        None
    }

    /// Lengthen every net that a rule says is too short, as far as there is
    /// room. Returns each ruled net with its length and its bounds.
    pub fn tune_lengths(&mut self, routes: &mut [NetRoute]) -> Vec<Length> {
        let mut report = Vec::new();
        for i in 0..self.board.nets.len() {
            let net = &self.board.nets[i];
            if net.length_min.is_none() && net.length_max.is_none() && net.length_opt.is_none() {
                continue;
            }
            // aim for the length the rule would like, if it names one
            if let Some(want) = net.length_opt.or(net.length_min) {
                self.lengthen(i, want, routes);
            }
            report.push(Length { net: net.name.clone(), mm: self.net_length(i, &routes[i]), min: net.length_min, max: net.length_max });
        }
        report
    }

    /// Bring each differential pair within its skew rule by lengthening the
    /// shorter net, and say how each pair came out.
    pub fn match_pairs(&mut self, routes: &mut [NetRoute]) -> Vec<Pair> {
        for p in self.board.pairs.clone() {
            let (a, b) = (p[0], p[1]);
            if let Some(most) = self.skew_max(a, b) {
                let (la, lb) = (self.net_length(a, &routes[a]), self.net_length(b, &routes[b]));
                let (short, long) = if la < lb { (a, lb) } else { (b, la) };
                // aim for the middle of what the rule allows
                self.lengthen(short, long - most / 2.0, routes);
            }
        }
        // nets a skew rule ties together otherwise: each up to the longest
        for group in &self.board.skew_groups {
            let longest = group.nets.iter().map(|&i| self.net_length(i, &routes[i])).fold(0.0, f64::max);
            for &i in &group.nets {
                self.lengthen(i, longest - group.max / 2.0, routes);
            }
        }
        self.pairs_report(routes)
    }

    fn skew_max(&self, a: usize, b: usize) -> Option<f64> {
        match (self.board.nets[a].skew_max, self.board.nets[b].skew_max) {
            (Some(x), Some(y)) => Some(x.min(y)),
            (x, y) => x.or(y),
        }
    }

    /// How each differential pair came out: how much of it runs side by
    /// side and how far apart the two lengths are.
    fn pairs_report(&self, routes: &[NetRoute]) -> Vec<Pair> {
        let mut report = Vec::new();
        for p in &self.board.pairs {
            let (a, b) = (p[0], p[1]);
            let skew_max = self.skew_max(a, b);
            let (la, lb) = (self.net_length(a, &routes[a]), self.net_length(b, &routes[b]));
            // side by side: the shorter net's track midpoints one pitch from the other's tracks
            let (ca, cb) = (self.class(a), self.class(b));
            // the pitch on each layer (an impedance rule may set width and gap by layer)
            let pitch_on = |l: usize| self.width_here(a, ca.track, l, 0) / 2.0 + self.width_here(b, cb.track, l, 0) / 2.0 + self.pair_gap_on(a, l).unwrap_or(ca.clearance.max(cb.clearance));
            let (s, o) = if la < lb { (a, b) } else { (b, a) };
            let other: Vec<(usize, P, P)> = routes[o].tracks.iter().map(|t| (t.0, t.1, t.2)).chain(self.board.tracks.iter().filter(|t| t.net == Some(o)).map(|t| (t.layer, t.a, t.b))).collect();
            let (mut together, mut total) = (0.0, 0.0);
            // (the copper already on the board counts with what was routed now: a routed board read 0 %)
            let own: Vec<(usize, P, P)> = routes[s].tracks.iter().map(|t| (t.0, t.1, t.2)).chain(self.board.tracks.iter().filter(|t| t.net == Some(s)).map(|t| (t.layer, t.a, t.b))).collect();
            for t in &own {
                // sampled every 0.25 mm or so along each track
                let pieces = (mm(t.1, t.2) / 0.25).ceil().max(1.0) as usize;
                let each = mm(t.1, t.2) / pieces as f64;
                for q in 0..pieces {
                    let f = (q as f64 + 0.5) / pieces as f64;
                    let at = [t.1[0] + (t.2[0] - t.1[0]) * f, t.1[1] + (t.2[1] - t.1[1]) * f];
                    let near = other.iter().filter(|k| k.0 == t.0).map(|k| crate::geom::seg_dist(at, k.1, k.2)).fold(f64::MAX, f64::min);
                    total += each;
                    if (near - pitch_on(t.0)).abs() <= 0.1 {
                        together += each;
                    }
                }
            }
            report.push(Pair { nets: [self.board.nets[a].name.clone(), self.board.nets[b].name.clone()], side_by_side: if total > 0.0 { together / total } else { 0.0 }, skew_mm: (la - lb).abs(), skew_max });
        }
        report
    }

    /// Add meanders to net i until it is `want` mm long or nothing more fits.
    pub fn lengthen(&mut self, i: usize, want: f64, routes: &mut [NetRoute]) {
        for _ in 0..50 {
            let need = want - self.net_length(i, &routes[i]);
            if need <= 1e-6 {
                break;
            }
            let st = self.rebuild(routes);
            let Some((k, tracks)) = self.meander(&st, i, &routes[i], need) else { break };
            routes[i].tracks.splice(k..=k, tracks);
        }
    }
}
