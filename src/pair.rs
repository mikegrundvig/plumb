//! Differential pairs routed as one.
//!
//! Following a partner that is already down leaves the second track to find
//! room beside the first, and often there is none (44 pairs over the demo
//! boards, 2026-11-28: half ran side by side for under 44 % of their length).
//! So a pair whose pads sit side by side at both ends gets its middle as one
//! route: a centreline searched in a raster as wide as both tracks and the
//! gap, turning 45° at most, then split into the two tracks at the exact
//! pitch the rules ask. The short ways from each pad to its track are left
//! to the ordinary router.
//!
//! Not done yet: a coupled section stays on one layer (no via pairs), and a
//! pair that arrives crossed (the two pads at one end the other way round
//! from the other end) is left to the ordinary router.

use crate::geom::{Shape, P};
use crate::job::*;
use crate::model::*;
use crate::raster::*;
use crate::rules::Rulebook;
use crate::search::*;
use std::collections::HashMap;

/// Pads of the two nets this close are taken as one end of the pair.
const COUPLE_MAX: f64 = 3.0;
/// How far from an end's middle the centreline may start.
const REACH: f64 = 4.0;
/// A mm of the way from a pad to its coupled track costs this many mm of
/// coupled track: the section starts as near its pads as there is room, so
/// the two short ways in do not wind round each other's ends (StickHub's /D
/// pair: one fan-out wrapped round the other's end and cut it off).
const FAN_COST: f32 = 3.0;
/// A pad at an end of a coupled pair joins its own track within this
/// distance of the track's end.
const END_REACH: f64 = 0.6;
/// The most cells one centreline search may take.
const POP_MAX: u64 = 4_000_000;

/// For the nets i and j of a pair, on a layer in a kind of place: the width
/// of each track, and how far each runs from the centreline (half the
/// centre-to-centre pitch). The gap is the rule's, or the clearance (and the
/// grid's margin, so the tracks' own cells stay usable) where that is more.
#[allow(clippy::too_many_arguments)]
pub fn geometry(board: &Board, router: &Router, book: &Rulebook, class_id: &[usize], i: usize, j: usize, l: usize, s: usize) -> (f64, f64, f64) {
    let slot = l.min(router.rule_layers - 1) * router.rule_places + s;
    let width = |k: usize| {
        let name = &board.nets[k].class;
        let c = &board.classes[name];
        match board.sizes.get(name) {
            Some(sz) if !sz.track.is_empty() => sized_width(Some(sz), c.track, c.track, slot),
            _ => c.pair_width.unwrap_or(c.track),
        }
    };
    let (wi, wj) = (width(i), width(j));
    let name = &board.nets[i].class;
    let rule_gap = match board.sizes.get(name) {
        Some(sz) if !sz.pair_gap.is_empty() => Some(sz.pair_gap[l.min(sz.pair_gap.len() - 1)]),
        _ => board.classes[name].pair_gap,
    };
    let clr = router.rule(&book.track[class_id[j]].clr.track, class_id[i], l, s);
    let gap = rule_gap.unwrap_or(0.0).max(clr + router.par.margin);
    (wi, wj, (wi / 2.0 + gap + wj / 2.0) / 2.0)
}

fn dist(a: P, b: P) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

/// The point where two offset lines meet: through `a` along `u`, through `b`
/// along `v` (not parallel).
fn meet(a: P, u: P, b: P, v: P) -> P {
    let den = u[0] * v[1] - u[1] * v[0];
    if den.abs() < 1e-12 {
        return b;
    }
    let t = ((b[0] - a[0]) * v[1] - (b[1] - a[1]) * v[0]) / den;
    [a[0] + t * u[0], a[1] + t * u[1]]
}

impl<'a> Job<'a> {
    /// Count why a pair was or was not coupled; with PLUMB_PAIRS set,
    /// say it with the pair's name.
    fn pair_note(&self, i: usize, what: &'static str) {
        crate::prof::count(what, 1);
        if std::env::var_os("PLUMB_PAIRS").is_some() {
            eprintln!("    {} / {}: {}", self.board.nets[i].name, self.mate[i].map(|j| self.board.nets[j].name.as_str()).unwrap_or("-"), what);
        }
    }

    /// The ends of a pair: a pad of each net, nearer each other than to any
    /// other pad of the pair, on a layer they share; farthest apart first.
    fn pair_ends(&self, i: usize, j: usize) -> Vec<(usize, usize)> {
        let pads = |k: usize| -> Vec<usize> { self.board.pads.iter().enumerate().filter(|(_, p)| p.net == Some(k) && p.at.is_some()).map(|(x, _)| x).collect() };
        let (pi, pj) = (pads(i), pads(j));
        let at = |x: usize| self.board.pads[x].at.unwrap();
        let shares = |a: usize, b: usize| self.board.pads[a].polys.keys().any(|k| self.board.pads[b].polys.contains_key(k));
        let nearest = |x: usize, among: &[usize]| among.iter().copied().filter(|&y| shares(x, y)).min_by(|&a, &b| dist(at(x), at(a)).partial_cmp(&dist(at(x), at(b))).unwrap());
        let mut ends = Vec::new();
        for &a in &pi {
            if let Some(b) = nearest(a, &pj) {
                if nearest(b, &pi) == Some(a) && dist(at(a), at(b)) <= COUPLE_MAX {
                    ends.push((a, b));
                }
            }
        }
        ends
    }

    /// Route the middle of net i's pair as one, if neither net has copper
    /// down yet. `soft`: through other nets' tracks at a price (negotiation),
    /// else only where nothing is. Returns None when no coupled section was
    /// drawn (the ordinary router then routes both nets), else the nets its
    /// tracks run into, the pair among them if anything.
    pub fn couple(&mut self, st: &mut State, soft: bool, i: usize, routes: &mut [NetRoute]) -> Option<Vec<usize>> {
        let j = self.mate[i]?;
        self.pair_note(i, "couple: called");
        let Some(ri) = self.pair_raster[i] else {
            crate::prof::count("couple: no pair raster", 1);
            return None;
        };
        if !routes[i].tracks.is_empty() || !routes[i].vias.is_empty() || !routes[j].tracks.is_empty() || !routes[j].vias.is_empty() {
            if std::env::var_os("PLUMB_PAIRS").is_some() {
                eprintln!("    (tracks {} + {}, vias {} + {})", routes[i].tracks.len(), routes[j].tracks.len(), routes[i].vias.len(), routes[j].vias.len());
            }
            self.pair_note(i, "couple: copper already down");
            return None;
        }
        // the two ends farthest apart
        let ends = self.pair_ends(i, j);
        let at = |x: usize| self.board.pads[x].at.unwrap();
        let mid = |e: (usize, usize)| [(at(e.0)[0] + at(e.1)[0]) / 2.0, (at(e.0)[1] + at(e.1)[1]) / 2.0];
        let mut best: Option<((usize, usize), (usize, usize))> = None;
        for (x, &a) in ends.iter().enumerate() {
            for &b in &ends[x + 1..] {
                if best.map(|(p, q)| dist(mid(a), mid(b)) > dist(mid(p), mid(q))).unwrap_or(true) {
                    best = Some((a, b));
                }
            }
        }
        let Some((ea, eb)) = best else {
            self.pair_note(i, "couple: fewer than two ends");
            return None;
        };
        let (ma, mb) = (mid(ea), mid(eb));
        // a section shorter than the fan-out it saves is not worth a search
        if dist(ma, mb) < 2.0 {
            self.pair_note(i, "couple: ends too close");
            return None;
        }
        // any layer: an end whose pads are not on it pays for the two vias its
        // fan-out then takes
        let via_cells = (self.router.par.via_cost / self.router.grid.g) as f32 * self.router.via_scale;
        let on = |e: (usize, usize), l: usize| [e.0, e.1].iter().all(|&x| self.board.pads[x].polys.contains_key(&l.to_string()));
        let cost_a: Vec<f32> = (0..self.router.layers).map(|l| if on(ea, l) { 0.0 } else { 2.0 * via_cells }).collect();
        let cost_b: Vec<f32> = (0..self.router.layers).map(|l| if on(eb, l) { 0.0 } else { 2.0 * via_cells }).collect();
        let layers: Vec<usize> = (0..self.router.layers).filter(|&l| !self.router.no_vias || (on(ea, l) && on(eb, l))).collect();
        if layers.is_empty() {
            self.pair_note(i, "couple: no shared layer");
            return None;
        }
        let Some(path) = self.centreline(st, soft, ri, &layers, (ma, &cost_a), (mb, &cost_b)) else {
            self.pair_note(i, "couple: no centreline");
            return None;
        };
        let n = self.router.grid.n;
        let l = path[0] as usize / n;
        let Some((line_i, line_j, _)) = self.offset_tracks(i, j, l, &path, (ea, ma), (eb, mb)) else {
            self.pair_note(i, "couple: crossed pairs");
            return None;
        };
        let g = &self.router.grid;
        // what the section runs into
        let mut hits: Vec<usize> = Vec::new();
        if soft {
            let blocked: Vec<P> = path.iter().filter(|&&node| { st.track[ri].cells[l][node as usize % n] != 0 }).map(|&node| g.center(node as usize % n)).collect();
            if !blocked.is_empty() {
                let reach = st.track[ri].hw + self.reach();
                for (k, r) in routes.iter().enumerate() {
                    if k == i || k == j || self.board.nets[k].pour {
                        continue;
                    }
                    let near = blocked.iter().any(|&p| {
                        r.tracks.iter().any(|t| t.0 == l && Shape::Seg(t.1, t.2, t.3 / 2.0).dist(p) < reach) || r.vias.iter().any(|v| v.3 <= l && l <= v.4 && Shape::Circle(v.0, v.1 / 2.0).dist(p) < reach)
                    });
                    if near {
                        hits.push(k);
                    }
                }
                hits.push(i);
                hits.push(j);
            }
        }
        // which pad each end of each track is for
        let start = g.center(path[0] as usize % n);
        let (first, last) = if dist(ma, start) <= dist(mb, start) { (ea, eb) } else { (eb, ea) };
        routes[i].ends = vec![(l, line_i[0].1, at(first.0)), (l, line_i.last().unwrap().2, at(last.0))];
        routes[j].ends = vec![(l, line_j[0].1, at(first.1)), (l, line_j.last().unwrap().2, at(last.1))];
        for (k, line) in [(i, line_i), (j, line_j)] {
            for t in line {
                self.router.apply(st, &self.track_obj(k, &t));
                routes[k].tracks.push(t);
            }
            routes[k].coupled = true;
        }
        self.pair_note(i, "couple: sections drawn");
        Some(hits)
    }

    /// Which piece of net i to route from, and which to aim for. For a net
    /// whose pair is coupled, a pad at a pair end that has not yet reached its
    /// end of the coupled track goes first, and only that end is a goal: a pad
    /// that may join any piece joins the far pad round the section if its own
    /// end is crowded, and leaves the coupled track hanging (CM5's HDMI D2:
    /// one net's way in took its via beside the other's end). `free`, or no
    /// such pad: the smallest piece, aiming at all the others.
    pub fn aim(&mut self, i: usize, routes: &[NetRoute], mut pieces: Vec<Vec<u32>>, free: bool) -> (Vec<u32>, Vec<Vec<u32>>, bool) {
        pieces.sort_by_key(|p| p.len());
        if !free {
            let n = self.router.grid.n;
            let g = &self.router.grid;
            let near = |piece: &[u32], p: P, r: f64| piece.iter().any(|&node| dist(g.center(node as usize % n), p) <= r);
            for &(l, end, pad) in &routes[i].ends {
                let Some(s) = pieces.iter().position(|p| near(p, pad, g.g)) else { continue };
                if near(&pieces[s], end, g.g) {
                    continue;
                }
                let goals: Vec<u32> = pieces.iter().enumerate().filter(|(k, _)| *k != s).flat_map(|(_, p)| p.iter().copied()).filter(|&node| node as usize / n == l && dist(g.center(node as usize % n), end) <= END_REACH).collect();
                if goals.is_empty() {
                    continue;
                }
                let src = pieces.remove(s);
                for p in &pieces {
                    for &node in p {
                        if !(node as usize / n == l && dist(self.router.grid.center(node as usize % n), end) <= END_REACH) {
                            self.router.comp[node as usize] = NOT_A_TARGET;
                        }
                    }
                }
                return (src, vec![goals], true);
            }
        }
        let src = pieces.remove(0);
        (src, pieces, false)
    }

    /// The two tracks along a centreline (grid nodes on one layer): each run
    /// offset by the pair's offset there, corners where the offset runs meet,
    /// and which net takes which side by where its pads are at the two ends.
    /// Returns the tracks of i and of j run by run, and each run's first and
    /// last node (indices into `path`); None for a pair crossed between its ends.
    #[allow(clippy::type_complexity)]
    fn offset_tracks(&self, i: usize, j: usize, l: usize, path: &[u32], (ea, ma): ((usize, usize), P), (eb, mb): ((usize, usize), P)) -> Option<(Vec<(usize, P, P, f64)>, Vec<(usize, P, P, f64)>, Vec<(usize, usize)>)> {
        let n = self.router.grid.n;
        let g = &self.router.grid;
        let at = |x: usize| self.board.pads[x].at.unwrap();
        let pts: Vec<P> = path.iter().map(|&node| g.center(node as usize % n)).collect();
        let mut corners: Vec<usize> = vec![0];
        for k in 1..pts.len() - 1 {
            let (a, b, c) = (pts[k - 1], pts[k], pts[k + 1]);
            if (b[0] - a[0] - (c[0] - b[0])).abs() > 1e-9 || (b[1] - a[1] - (c[1] - b[1])).abs() > 1e-9 {
                corners.push(k);
            }
        }
        corners.push(pts.len() - 1);
        // each run: its direction, its normal (to the left), the two widths and the offset
        let runs: Vec<(P, P, f64, f64, f64)> = corners
            .windows(2)
            .map(|w| {
                let (a, b) = (pts[w[0]], pts[w[1]]);
                let len = dist(a, b);
                let u = [(b[0] - a[0]) / len, (b[1] - a[1]) / len];
                let s = self.router.place[l][path[w[0]] as usize % n] as usize;
                let (wi, wj, d) = geometry(self.board, &self.router, &self.book, &self.class_id, i, j, l, s);
                (u, [-u[1], u[0]], wi, wj, d)
            })
            .collect();
        let side = |sign: f64| -> Vec<P> {
            let off = |k: usize, p: P| [p[0] + sign * runs[k].4 * runs[k].1[0], p[1] + sign * runs[k].4 * runs[k].1[1]];
            let mut line = vec![off(0, pts[0])];
            for k in 1..runs.len() {
                line.push(meet(off(k - 1, pts[corners[k]]), runs[k - 1].0, off(k, pts[corners[k]]), runs[k].0));
            }
            line.push(off(runs.len() - 1, *pts.last().unwrap()));
            line
        };
        let (left, right) = (side(1.0), side(-1.0));
        let (first, last) = if dist(ma, pts[0]) <= dist(mb, pts[0]) { (ea, eb) } else { (eb, ea) };
        let i_left_at = |e: (usize, usize), lp: P, rp: P| dist(at(e.0), lp) + dist(at(e.1), rp) <= dist(at(e.0), rp) + dist(at(e.1), lp);
        let at_start = i_left_at(first, left[0], right[0]);
        if at_start != i_left_at(last, *left.last().unwrap(), *right.last().unwrap()) {
            return None;
        }
        let (li, lj) = if at_start { (left, right) } else { (right, left) };
        let tracks = |line: &[P], wi: bool| -> Vec<(usize, P, P, f64)> { line.windows(2).enumerate().map(|(r, w)| (l, w[0], w[1], if wi { runs[r].2 } else { runs[r].3 })).collect() };
        Some((tracks(&li, true), tracks(&lj, false), corners.windows(2).map(|w| (w[0], w[1])).collect()))
    }

    /// The cheapest centreline from near `from` to near `to` on one of these
    /// layers, in the pair raster: 45° turns at most, no layer change. Its
    /// grid nodes, start first.
    fn centreline(&mut self, st: &State, soft: bool, ri: usize, layers: &[usize], from: (P, &[f32]), to: (P, &[f32])) -> Option<Vec<u32>> {
        let n = self.router.grid.n;
        let g = self.router.grid.g;
        let around = |job: &Self, (p, layer_cost): (P, &[f32])| -> Vec<(u32, f32)> {
            let gr = &job.router.grid;
            let (xa, ya, xb, yb) = gr.span([p[0], p[1], p[0], p[1]], REACH);
            let mut out = Vec::new();
            for &l in layers {
                for y in ya..=yb {
                    for x in xa..=xb {
                        let c = y * gr.w + x;
                        let d = dist(gr.center(c), p);
                        if d <= REACH && job.fixed.track[ri].cells[l][c] == 0 && (soft || st.track[ri].cells[l][c] == 0) {
                            out.push(((l * n + c) as u32, FAN_COST * (d / g) as f32 + layer_cost[l]));
                        }
                    }
                }
            }
            out
        };
        let starts = around(self, from);
        let goals: HashMap<u32, f32> = around(self, to).into_iter().collect();
        if starts.is_empty() || goals.is_empty() {
            crate::prof::count("couple: no room at an end", 1);
            return None;
        }
        let r = &mut self.router;
        r.epoch += 1;
        let ep = r.epoch;
        let gw = r.grid.w as i32;
        let gh = r.grid.h as i32;
        let cheapest = layers.iter().map(|&l| r.layer_cost[l] * r.dir_cost[l].iter().cloned().fold(f32::MAX, f32::min)).fold(f32::MAX, f32::min).max(0.0);
        let (gx0, gy0) = (r.grid.x0, r.grid.y0);
        let heur = |c: usize| -> f32 {
            let p = [gx0 + (c % gw as usize) as f64 * g, gy0 + (c / gw as usize) as f64 * g];
            ((dist(p, to.0) - REACH) / g).max(0.0) as f32 * cheapest
        };
        let mut heap = crate::heap::MinHeap::new();
        for &(node, cost) in &starts {
            r.node[node as usize].seen = ep;
            r.node[node as usize].dist = cost;
            r.node[node as usize].prev = u32::MAX;
            r.node[node as usize].dir = NO_DIR;
            heap.push(cost + heur(node as usize % n), node);
        }
        let turn = r.par.turn_cost as f32;
        let pres = r.pres;
        let mut best: Option<(f32, u32)> = None;
        let mut popped = 0u64;
        while let Some((f, node)) = heap.pop() {
            popped += 1;
            if best.map(|b| f >= b.0).unwrap_or(false) || popped > POP_MAX {
                break;
            }
            let u = node as usize;
            let (l, c) = (u / n, u % n);
            let d = r.node[u].dist;
            if f > d + heur(c) + 1e-3 {
                continue;
            }
            if let Some(&gc) = goals.get(&node) {
                if best.map(|b| d + gc < b.0).unwrap_or(true) {
                    best = Some((d + gc, node));
                }
            }
            let (cx, cy) = ((c % gw as usize) as i32, (c / gw as usize) as i32);
            for (k, (dx, dy)) in DIRS.iter().enumerate() {
                let (nx, ny) = (cx + dx, cy + dy);
                if nx < 0 || ny < 0 || nx >= gw || ny >= gh {
                    continue;
                }
                if r.node[u].dir != NO_DIR {
                    let t = (r.node[u].dir as i32 - k as i32).abs();
                    if t.min(8 - t) > 1 {
                        continue;
                    }
                }
                let nc = (ny * gw + nx) as usize;
                let (fv, sv) = (self.fixed.track[ri].cells[l][nc], st.track[ri].cells[l][nc]);
                if fv != 0 || (!soft && sv != 0) {
                    continue;
                }
                let v = l * n + nc;
                let step = if dx * dy != 0 { 1.4142 } else { 1.0 };
                let bend = if r.node[u].dir != NO_DIR && r.node[u].dir != k as u8 { turn } else { 0.0 };
                let extra = if soft { r.hist[v] + if sv != 0 { pres } else { 0.0 } } else { 0.0 };
                let nd = d + step * r.layer_cost[l] * r.dir_cost[l][k] + bend + extra;
                if r.node[v].seen != ep || nd < r.node[v].dist {
                    r.node[v].seen = ep;
                    r.node[v].dist = nd;
                    r.node[v].prev = node;
                    r.node[v].dir = k as u8;
                    heap.push(nd + heur(nc), v as u32);
                }
            }
        }
        crate::prof::count("couple: nodes popped", popped);
        r.work += popped;
        let (_, goal) = best?;
        let mut path = vec![goal];
        while r.node[*path.last().unwrap() as usize].prev != u32::MAX {
            path.push(r.node[*path.last().unwrap() as usize].prev);
        }
        path.reverse();
        Some(path)
    }
}
