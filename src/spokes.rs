//! Thermal spokes: a pad joined to its pour through a thermal relief must
//! keep enough spokes (KiCad's "minimum spoke count", a board setting that
//! a `min_resolved_spokes` rule can change pad by pad).
//!
//! KiCad counts the fill's bridges across the middle of the pad's thermal
//! gap; where that falls short it also counts tracks that start in the pad
//! and end in the fill. So a pad that routing has left short gets such a
//! track, in a direction that is clear.

use crate::geom::{Shape, P};
use crate::job::*;
use crate::raster::*;
use std::collections::HashMap;

/// A pad that meets its pour through a thermal relief, on one layer.
#[derive(Clone)]
pub struct Thermal {
    pub net: usize,
    pub layer: usize,
    pub at: P,
    pub shape: Shape,
    pub gap: f64,
    pub spoke_width: f64,
    /// Direction of the first spoke, degrees; the others are 90° on.
    pub angle: f64,
    /// Spokes it must keep.
    pub need: usize,
}

impl<'a> Job<'a> {
    /// The point along a direction from the pad's centre that is `beyond`
    /// mm past the pad's edge.
    fn out_from(&self, t: &Thermal, degrees: f64, beyond: f64) -> P {
        let (dx, dy) = (degrees.to_radians().cos(), -degrees.to_radians().sin());
        let step = self.router.grid.g / 4.0;
        let mut s = 0.0;
        loop {
            let p = [t.at[0] + dx * s, t.at[1] + dy * s];
            if t.shape.dist(p) >= beyond || s > 50.0 {
                return p;
            }
            s += step;
        }
    }

    /// The fill pieces of a pour net on one layer, and which of them a spoke
    /// may count: KiCad (10.0.8) does not count a spoke that runs into an
    /// "isolated island", a piece of fill that nothing else of the net
    /// reaches. So a piece counts if it is the biggest, or if at least two
    /// things of the net reach it (pads, by the fill just past their thermal
    /// gap; tracks and vias, by the fill under them). Returns the piece of
    /// each cell on the layer (0 = no fill) and whether each piece counts.
    ///
    /// The pad whose spokes are being counted (`own`, its centre) is taken out
    /// first: a piece it alone joins to the rest is an isolated island to KiCad.
    /// Left in, a through-hole pad's barrel joined every piece round it on the
    /// top to the pour on the other layers, and spokes into islands counted (J1's
    /// shield pad on the agent's board: 2 counted, KiCad 1 and starved; 2026-11-30).
    ///
    /// Round that pad, on its layer, no fill within `ring` of it: its thermal gap plus half
    /// the zone's minimum thickness, where KiCad's fill cannot be (the gap is cut out but for
    /// the spokes, and what is left thinner than the minimum goes). Left in, a sliver beside
    /// a switch pin counted as a second spoke KiCad never had (2026-12-02).
    #[allow(clippy::too_many_arguments)]
    fn fill_pieces(&mut self, st: &State, net_index: usize, ri: usize, zone_layers: &[usize], layer: usize, routes: &[NetRoute], own: P, ring: (&Shape, f64)) -> (Vec<u32>, Vec<bool>, Vec<bool>) {
        let n = self.router.grid.n;
        let net = net_index as u16 + 1;
        let g = &self.router.grid;
        let whole = [[g.x0, g.y0, g.x0 + g.w as f64 * g.g, g.y0 + g.h as f64 * g.g]];
        let mut view = self.pour_view(st, net, ri, zone_layers, false);
        if let Some(pad) = self.board.pads.iter().find(|p| p.net == Some(net_index) && p.at.is_some_and(|a| (a[0] - own[0]).abs() < 1e-9 && (a[1] - own[1]).abs() < 1e-9)) {
            for (l, poly) in &pad.polys {
                let Some(l) = l.parse::<usize>().ok().filter(|&l| l < view.core.len()) else { continue };
                let shape = Shape::Poly(poly.clone());
                let b = shape.bbox();
                let (xa, ya, xb, yb) = self.router.grid.span(b, 0.0);
                for y in ya..=yb {
                    for x in xa..=xb {
                        let c = y * self.router.grid.w + x;
                        if view.core[l][c] == net && shape.dist(self.router.grid.center(c)) <= 0.0 {
                            view.core[l][c] = 0;
                        }
                    }
                }
            }
        }
        {
            let (shape, clear) = ring;
            let b = shape.bbox();
            let (xa, ya, xb, yb) = self.router.grid.span(b, clear);
            for y in ya..=yb {
                for x in xa..=xb {
                    let c = y * self.router.grid.w + x;
                    if view.core[layer][c] == net && shape.dist(self.router.grid.center(c)) < clear {
                        view.core[layer][c] = 0;
                    }
                }
            }
        }
        let pieces = self.router.components(&view, net, &whole);
        let mut piece = vec![0u32; n];
        let mut size: Vec<usize> = vec![0; pieces.len() + 1];
        for (k, p) in pieces.iter().enumerate() {
            for &node in p {
                if node as usize / n == layer {
                    piece[node as usize % n] = k as u32 + 1;
                    size[k + 1] += 1;
                }
            }
        }
        let mut touched: Vec<usize> = vec![0; pieces.len() + 1];
        let mark = |found: &mut Vec<u32>, p: P| {
            let k = piece[self.router.grid.cell_at(p)];
            if k != 0 && !found.contains(&k) {
                found.push(k);
            }
        };
        // pads: the fill just past their thermal gap, all round
        for pad in self.board.pads.iter().filter(|p| p.net == Some(net_index)) {
            let (Some(poly), Some(at)) = (pad.polys.get(&layer.to_string()), pad.at) else { continue };
            let shape = Shape::Poly(poly.clone());
            let gap = self.thermals.iter().find(|t| t.layer == layer && (t.at[0] - at[0]).abs() < 1e-9 && (t.at[1] - at[1]).abs() < 1e-9).map(|t| t.gap).unwrap_or(0.0);
            let probe = Thermal { net: net_index, layer, at, shape, gap, spoke_width: 0.0, angle: 0.0, need: 0 };
            let mut found = Vec::new();
            for k in 0..16 {
                mark(&mut found, self.out_from(&probe, 22.5 * k as f64, gap + 2.0 * self.router.grid.g));
            }
            for k in found {
                touched[k as usize] += 1;
            }
        }
        // tracks and vias: the fill under them
        let mut lines: Vec<(P, P)> = routes[net_index].tracks.iter().filter(|t| t.0 == layer).map(|t| (t.1, t.2)).collect();
        lines.extend(self.board.tracks.iter().filter(|t| t.net == Some(net_index) && t.layer == layer).map(|t| (t.a, t.b)));
        for (a, b) in lines {
            let mut found = Vec::new();
            let len = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt();
            let steps = (len / self.router.grid.g).ceil().max(1.0) as usize;
            for q in 0..=steps {
                let f = q as f64 / steps as f64;
                mark(&mut found, [a[0] + f * (b[0] - a[0]), a[1] + f * (b[1] - a[1])]);
            }
            for k in found {
                touched[k as usize] += 1;
            }
        }
        let vias: Vec<P> = routes[net_index].vias.iter().filter(|v| v.3 <= layer && layer <= v.4).map(|v| v.0).chain(self.board.vias.iter().filter(|v| v.net == Some(net_index)).map(|v| v.p)).collect();
        for p in vias {
            let mut found = Vec::new();
            mark(&mut found, p);
            for k in found {
                touched[k as usize] += 1;
            }
        }
        let biggest = (1..size.len()).max_by_key(|&k| size[k]).unwrap_or(0);
        // KiCad counts a small piece reached by two things of the net too
        // (`loose`), but its fill and ours differ in the details: inside a pin
        // grid on interf_u it called isolated pieces we saw two pads reach. Only
        // the main body of the pour is sure to count (`strict`).
        let strict = (0..size.len()).map(|k| k != 0 && k == biggest).collect();
        let loose = (0..size.len()).map(|k| k != 0 && (k == biggest || touched[k] >= 2)).collect();
        (piece, strict, loose)
    }

    /// Count each thermal pad's spokes as the fill model has them, and give
    /// a pad with too few tracks into the fill until it has enough. A spoke
    /// into the main body of the pour is sure to count; one into a small piece
    /// that something else of the net reaches counts by KiCad's rule but may
    /// not by its fill. So tracks go to the main pour first (short ones, then
    /// long straight ones: KiCad counts any one track with an end in the pad
    /// and the other in the fill); failing that, short ones into small pieces.
    /// Returns, for every pad still short, a line, and whether it is short by
    /// both counts (the rule not met) or only by the sure one (KiCad may or
    /// may not count it).
    pub fn keep_spokes(&mut self, st: &mut State, routes: &mut [NetRoute], pour_raster: &HashMap<usize, (usize, Vec<usize>)>) -> Vec<(String, bool)> {
        let mut short = Vec::new();
        let mut added = 0;
        let thermals = std::mem::take(&mut self.thermals);
        for t in &thermals {
            let Some((ri, zone_layers)) = pour_raster.get(&t.net) else { continue };
            if t.need == 0 || !zone_layers.contains(&t.layer) {
                continue;
            }
            let net = t.net as u16 + 1;
            let view = self.pour_view(st, net, *ri, zone_layers, false);
            let reach = self.board.zones.iter().find(|z| z.net == t.net && z.layer == t.layer).map(|z| z.min_thickness / 2.0).unwrap_or(0.0);
            let (piece, strict, loose) = self.fill_pieces(st, t.net, *ri, zone_layers, t.layer, routes, t.at, (&t.shape, t.gap + reach));
            let fill = view.core[t.layer].clone();
            // (the grid's numbers copied out, so the closure holds no borrow of self)
            let (gx0, gy0, gg, gw, gh) = (self.router.grid.x0, self.router.grid.y0, self.router.grid.g, self.router.grid.w, self.router.grid.h);
            let cell_at = move |p: P| {
                let x = (((p[0] - gx0) / gg).round().max(0.0) as usize).min(gw - 1);
                let y = (((p[1] - gy0) / gg).round().max(0.0) as usize).min(gh - 1);
                y * gw + x
            };
            let counts = |which: &Vec<bool>, p: P| fill[cell_at(p)] == net && which[piece[cell_at(p)] as usize];
            // KiCad's fill reaches half the zone's minimum thickness past the cells (each cell is
            // where a disc that thick fits): the piece of the fill at a point, if any. Judging by
            // the cells alone missed a spoke into a thin strip by a track's clearance (the
            // macro pad's switch pins, 2026-12-02: 12 of 16 doubted pads KiCad passed).
            let near_piece = |p: P| -> Option<u32> {
                let r = (reach / gg).ceil() as i64;
                let (cx, cy) = (((p[0] - gx0) / gg).round() as i64, ((p[1] - gy0) / gg).round() as i64);
                let mut best: Option<(f64, u32)> = None;
                for y in (cy - r).max(0)..=(cy + r).min(gh as i64 - 1) {
                    for x in (cx - r).max(0)..=(cx + r).min(gw as i64 - 1) {
                        let c = y as usize * gw + x as usize;
                        if piece[c] == 0 {
                            continue;
                        }
                        let d = ((gx0 + x as f64 * gg - p[0]).powi(2) + (gy0 + y as f64 * gg - p[1]).powi(2)).sqrt();
                        if d <= reach + 1e-9 && best.map(|b| d < b.0).unwrap_or(true) {
                            best = Some((d, piece[c]));
                        }
                    }
                }
                best.map(|b| b.1)
            };
            // spokes and tracks the pad has, by one count or the other, as KiCad counts
            // (drc_test_provider_zone_connections.cpp): spokes whose fill reaches past the gap,
            // into a piece that counts; then tracks from inside the pad (grown by half the gap)
            // to any fill at all
            let tally = |job: &Self, which: &Vec<bool>, routes: &[NetRoute]| {
                let spokes = (0..4)
                    .filter(|k| {
                        let end = job.out_from(t, t.angle + 90.0 * *k as f64, t.gap + job.router.grid.g);
                        let len = ((end[0] - t.at[0]).powi(2) + (end[1] - t.at[1]).powi(2)).sqrt();
                        let steps = (len / (gg / 2.0)).ceil().max(1.0) as usize;
                        let along = (0..=steps).all(|q| {
                            let f = q as f64 / steps as f64;
                            let p = [t.at[0] + f * (end[0] - t.at[0]), t.at[1] + f * (end[1] - t.at[1])];
                            // across the gap and the ring round it with no fill cells: room (clear of other nets); past it: fill
                            let d = t.shape.dist(p);
                            d <= 0.0 || (d <= t.gap + reach && fill[cell_at(p)] == net) || near_piece(p).is_some()
                        });
                        along && near_piece(end).map(|k| which[k as usize]).unwrap_or(false)
                    })
                    .count();
                // any layer's track: KiCad checks no layer (a top track from a pin into where the
                // bottom fill lies counted for the bottom, and so its island spokes did not:
                // interf_u's U9 C10, "4 spokes connected to isolated island", 2026-12-02)
                let ends = |a: P, b: P| t.shape.dist(a) <= t.gap / 2.0 && t.shape.dist(b) > t.gap && near_piece(b).is_some();
                spokes
                    + routes[t.net].tracks.iter().filter(|tr| ends(tr.1, tr.2) || ends(tr.2, tr.1)).count()
                    + job.board.tracks.iter().filter(|tr| tr.net == Some(t.net) && (ends(tr.a, tr.b) || ends(tr.b, tr.a))).count()
            };
            let narrow = self.profiles[t.net].last().map(|p| p.width).unwrap_or(t.spoke_width);
            let mut add = |job: &mut Self, st: &mut State, routes: &mut [NetRoute], from: P, to: P, width: f64| {
                let tr = (t.layer, from, to, width);
                job.router.apply(st, &job.track_obj(t.net, &tr));
                routes[t.net].tracks.push(tr);
                added += 1;
            };
            // 1. short tracks into the main pour: between the spokes, then along them
            for k in [1, 3, 5, 7, 0, 2, 4, 6] {
                if tally(self, &strict, routes) >= t.need {
                    break;
                }
                let to = self.out_from(t, t.angle + 45.0 * k as f64, t.gap + 0.3);
                if !counts(&strict, to) {
                    continue;
                }
                // the widest width clear all the way; off the grid, so by exact geometry
                if let Some(w) = self.profiles[t.net].iter().map(|p| p.width).find(|&w| self.line_ok(routes, t.net, t.layer, t.at, to, w)) {
                    add(self, st, routes, t.at, to, w.min(t.spoke_width.max(narrow)));
                }
            }
            // 2. long straight tracks into the main pour: 16 directions, from the
            // centre and from along a long pad's axis (an edge finger), each to the
            // first point well inside the main pour
            if tally(self, &strict, routes) < t.need {
                let bb = t.shape.bbox();
                let (pw, ph) = (bb[2] - bb[0], bb[3] - bb[1]);
                let mut starts = vec![t.at];
                for f in [-0.35, 0.35, -0.2, 0.2] {
                    if pw > 1.5 * ph {
                        starts.push([t.at[0] + f * pw, t.at[1]]);
                    } else if ph > 1.5 * pw {
                        starts.push([t.at[0], t.at[1] + f * ph]);
                    }
                }
                let width = narrow.max(t.spoke_width.min(self.profiles[t.net][0].width));
                let step = self.router.grid.g;
                let deep = |p: P| (0..8).all(|k| {
                    let a = (45.0 * k as f64).to_radians();
                    counts(&strict, [p[0] + 0.15 * a.cos(), p[1] + 0.15 * a.sin()])
                });
                'directions: for k in 0..16 {
                    if tally(self, &strict, routes) >= t.need {
                        break;
                    }
                    let a = (22.5 * k as f64).to_radians();
                    let (dx, dy) = (a.cos(), -a.sin());
                    for &from in &starts {
                        let mut d = 0.0;
                        let mut to = None;
                        while d < 20.0 {
                            d += step;
                            let p = [from[0] + dx * d, from[1] + dy * d];
                            if t.shape.dist(p) > t.gap && deep(p) {
                                to = Some(p);
                                break;
                            }
                        }
                        let Some(to) = to else { continue };
                        if self.line_ok(routes, t.net, t.layer, from, to, width) {
                            add(self, st, routes, from, to, width);
                            continue 'directions;
                        }
                    }
                }
            }
            // 3. failing that, short tracks into small pieces KiCad should count
            if tally(self, &strict, routes) < t.need {
                for k in [1, 3, 5, 7, 0, 2, 4, 6] {
                    if tally(self, &loose, routes) >= t.need {
                        break;
                    }
                    let to = self.out_from(t, t.angle + 45.0 * k as f64, t.gap + 0.3);
                    if !counts(&loose, to) || counts(&strict, to) {
                        continue;
                    }
                    if let Some(w) = self.profiles[t.net].iter().map(|p| p.width).find(|&w| self.line_ok(routes, t.net, t.layer, t.at, to, w)) {
                        add(self, st, routes, t.at, to, w.min(t.spoke_width.max(narrow)));
                    }
                }
            }
            // What KiCad will count, as far as the model can be sure: the spokes into pieces something
            // else of the net reaches, and the tracks. With none of those, KiCad counts the spokes
            // into islands after all; but the model cannot be sure a piece is an island (KiCad's exact
            // fill passes necks the grid does not, and may find something else of the net in it), and
            // were one of them not, KiCad would count that piece's spokes alone. So then the count
            // that is sure is the fewest into any one piece.
            let counted = |job: &Self, routes: &[NetRoute]| {
                let n = tally(job, &loose, routes);
                if n > 0 {
                    return n;
                }
                (1..strict.len() as u32)
                    .filter_map(|k| {
                        let only: Vec<bool> = (0..strict.len() as u32).map(|j| j == k).collect();
                        Some(tally(job, &only, routes)).filter(|&n| n > 0)
                    })
                    .min()
                    .unwrap_or(0)
            };
            // 4. still short: short tracks into whatever fill the pad has round it. KiCad counts a
            // track from inside the pad to over the zone's fill as a spoke whatever piece that is
            // (the island rule is for the fill's own spokes), and the copper does join the pad to it.
            // A header pin between two pieces of fill got 1 of 2 until it had these (2026-12-02).
            if counted(self, routes) < t.need {
                for k in [0, 2, 4, 6, 1, 3, 5, 7] {
                    if tally(self, &loose, routes) >= t.need {
                        break;
                    }
                    let to = self.out_from(t, t.angle + 45.0 * k as f64, t.gap + 0.3);
                    if near_piece(to).is_none() {
                        continue;
                    }
                    // not a second track along one already there
                    let dup = |a: P, b: P| (a[0] - t.at[0]).abs() < 1e-9 && (a[1] - t.at[1]).abs() < 1e-9 && (b[0] - to[0]).abs() < 1e-6 && (b[1] - to[1]).abs() < 1e-6;
                    if routes[t.net].tracks.iter().any(|tr| tr.0 == t.layer && (dup(tr.1, tr.2) || dup(tr.2, tr.1))) {
                        continue;
                    }
                    if let Some(w) = self.profiles[t.net].iter().map(|p| p.width).find(|&w| self.line_ok(routes, t.net, t.layer, t.at, to, w)) {
                        add(self, st, routes, t.at, to, w.min(t.spoke_width.max(narrow)));
                    }
                }
            }
            // 5. still short: the fill has one narrow way to the pad (a switch pin boxed in by a USB
            // pair but for a channel to one side), and the eight ways above miss it. A track every
            // 11.25°, a few lengths, each to a cell the fill surely covers; the ones furthest from the
            // tracks the pad already has go first, and none goes within 11° of another (that would be
            // one track drawn twice). The macro pad stalled at 80 mm on this: one track in, and a
            // spoke KiCad had by the way it chamfers the fill's corners, which no grid can confirm.
            if counted(self, routes) < t.need {
                let bearing = |p: P| (-(p[1] - t.at[1])).atan2(p[0] - t.at[0]).to_degrees();
                let apart = |a: f64, b: f64| ((a - b + 540.0).rem_euclid(360.0) - 180.0).abs();
                let had = |routes: &[NetRoute]| -> Vec<f64> {
                    let from_pad = |a: P, b: P| (t.shape.dist(a) <= 0.0 && t.shape.dist(b) > 0.0).then(|| bearing(b));
                    routes[t.net].tracks.iter().filter(|tr| tr.0 == t.layer).filter_map(|tr| from_pad(tr.1, tr.2).or(from_pad(tr.2, tr.1))).collect()
                };
                let before = had(routes);
                let mut ways: Vec<(f64, f64, P)> = Vec::new();
                for k in 0..32 {
                    let degrees = t.angle + 11.25 * k as f64;
                    for beyond in [0.3, 0.2, 0.45, 0.6] {
                        let to = self.out_from(t, degrees, t.gap + beyond);
                        if fill[cell_at(to)] == net && piece[cell_at(to)] != 0 {
                            let room = before.iter().map(|&b| apart(b, bearing(to))).fold(180.0, f64::min);
                            ways.push((room, beyond, to));
                            break;
                        }
                    }
                }
                ways.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.total_cmp(&b.1)));
                for (_, _, to) in ways {
                    if tally(self, &loose, routes) >= t.need {
                        break;
                    }
                    if had(routes).iter().any(|&b| apart(b, bearing(to)) < 11.0) {
                        continue;
                    }
                    if let Some(w) = self.profiles[t.net].iter().map(|p| p.width).find(|&w| self.line_ok(routes, t.net, t.layer, t.at, to, w)) {
                        add(self, st, routes, t.at, to, w.min(t.spoke_width.max(narrow)));
                    }
                }
            }
            let (sure, maybe) = (tally(self, &strict, routes), counted(self, routes));
            if maybe < t.need {
                // Where no spoke could cross the gap at all (foreign copper shuts
                // every way, by exact geometry, every 22.5°), no fill reaches the
                // pad and KiCad does not count its spokes: the pad joins by its
                // tracks (CM5's 0.2 mm connector pads on GND, 2026-11-28: no fill
                // within 0.8 mm, no starved thermal). Elsewhere the fill model, kept
                // short of KiCad's fill, may miss a spoke KiCad has (pic_programmer:
                // one thin spoke up from U2 10), so a shortfall is never sure:
                // KiCad's DRC decides.
                let open = (0..16)
                    .filter(|k| {
                        let end = self.out_from(t, t.angle + 22.5 * *k as f64, t.gap + self.router.grid.g);
                        self.line_ok(routes, t.net, t.layer, t.at, end, 0.02)
                    })
                    .count();
                // (nor where pours are kept off the pad's place: a pad inside a no-pour area has
                // no fill round it for a spoke to come from, and KiCad counts none to find short;
                // a probe's six pads inside the intent's own [[no_pour]] were each "0 of 2
                // spokes", and a board KiCad passed was "never counted complete"; 2026-12-09)
                let no_fill_here = self.board.keepouts.iter().any(|k| k.no_fills && k.layers.contains(&t.layer) && crate::geom::in_poly(t.at, &k.poly));
                if open > 0 && !no_fill_here {
                    let line = format!("min_resolved_spokes: {} pad at ({:.3}, {:.3}) on layer {}: {} of {} spokes into the main pour{}, {} spoke ways open", self.board.nets[t.net].name, t.at[0], t.at[1], t.layer, sure, t.need, if maybe > sure { format!(", {} counting small pieces", maybe) } else { String::new() }, open);
                    short.push((line, false));
                }
            }
        }
        self.thermals = thermals;
        if added > 0 || !short.is_empty() {
            crate::say!(
                "thermal spokes: {} tracks added from pads into their pour; {} pads short of the rule, {} more that KiCad may not count",
                added,
                short.iter().filter(|s| s.1).count(),
                short.iter().filter(|s| !s.1).count()
            );
        }
        short
    }
}
