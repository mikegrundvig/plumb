//! Routing the signal nets: turning paths into tracks and vias, finding who
//! is in the way, and negotiating until nothing overlaps.

use crate::geom::{Shape, P};
use crate::model::*;
use crate::raster::*;
use crate::rules::Rulebook;
use crate::search::*;
use std::collections::HashMap;

/// How far past its pads' boxes a current-carrying net may neck: a pad's way
/// in the review allows is 1.5 mm along the track, from inside the pad.
const CARRY_NECK: f64 = 1.0;

/// A track width a net may use, with the rasters that go with it. A net's
/// first profile is its class width; the rest are the widths it may neck to.
#[derive(Clone)]
pub struct Profile {
    pub width: f64,
    pub track_raster: usize,
    /// Its via rasters, one per kind of via (`Router::spans`).
    pub via_rasters: Vec<usize>,
}

/// An exact way into a pad: a straight track from the pad's centre to the
/// first grid cell where a class-width track may run, checked against the
/// fixed copper with exact geometry, not the grid. It is what lets a track
/// leave a fine-pitch pad centred, at the widest width that truly fits.
#[derive(Clone)]
pub struct Stub {
    pub layer: usize,
    /// The pad's centre.
    pub from: P,
    /// The grid node it reaches, and the node at the pad's centre.
    pub node: u32,
    pub pad_node: u32,
    pub len: f64,
    /// How much of it lies outside the pad: all a search is charged for,
    /// since a path that starts anywhere in the pad pays nothing there.
    pub outside: f64,
    pub width: f64,
}

/// What the router has drawn for one net.
#[derive(Clone, Default)]
pub struct NetRoute {
    pub tracks: Vec<(usize, P, P, f64)>, // layer, a, b, width
    pub vias: Vec<(P, f64, f64, usize, usize)>, // at, diameter, drill, first and last layer
    /// Narrow track was needed away from the net's own copper.
    pub narrowed: bool,
    /// Its pair's coupled section is in it (drawn with its partner's, and
    /// taken out and put back with it).
    pub coupled: bool,
    /// The coupled track's two ends: layer, the end, and the pad it is for.
    pub ends: Vec<(usize, P, P)>,
    /// Rounded corners.
    pub arcs: Vec<ArcTrack>,
}

/// An arc of track: where it starts, a point half way round, where it ends,
/// and the same arc as a run of points for everything that works in lines.
#[derive(Clone)]
pub struct ArcTrack {
    pub layer: usize,
    pub start: P,
    pub mid: P,
    pub end: P,
    pub width: f64,
    pub pts: Vec<P>,
}

impl NetRoute {
    /// Every straight piece of track: the tracks, and each arc as short ones.
    pub fn lines(&self) -> Vec<(usize, P, P, f64)> {
        let mut out = self.tracks.clone();
        for a in &self.arcs {
            out.extend(a.pts.windows(2).map(|w| (a.layer, w[0], w[1], a.width)));
        }
        out
    }
}

/// The whole job: the board, the fixed state and the routes so far.
#[derive(Clone)]
pub struct Job<'a> {
    pub board: &'a Board,
    pub router: Router,
    /// The bare board (fixed copper only) as the cells where `fixed` differs
    /// from it: a whole copy cost 4 GB on the jetson board.
    pub base_undo: Vec<Undo>,
    pub profiles: Vec<Vec<Profile>>,
    /// Boxes around each net's fixed copper, to find its cells quickly.
    pub net_boxes: Vec<Vec<[f64; 4]>>,
    /// The copper layers of each of `net_boxes`.
    pub net_box_layers: Vec<Vec<u32>>,
    /// The base plus what the pour nets have been given: what signals must
    /// respect whatever else moves.
    pub fixed: State,
    /// The signal nets in routing order.
    pub order: Vec<usize>,
    /// Nets the command line named as priority.
    pub favoured: Vec<bool>,
    /// Per net, the exact ways into its pads.
    pub stubs: Vec<Vec<Stub>>,
    /// Each net's differential partner, if it has one.
    pub mate: Vec<Option<usize>>,
    /// For each net of a differential pair, the raster its pair's centreline
    /// is searched in (as wide as both tracks and the gap between).
    pub pair_raster: Vec<Option<usize>>,
    /// The design rules, and each net's class index into them.
    pub book: Rulebook,
    pub class_id: Vec<usize>,
    /// Per pour net and layer: cells the fill stays out of around its own
    /// pads (the thermal-relief gap, less the spokes; or the whole clearance
    /// of a pad that does not connect).
    pub no_fill: HashMap<usize, FillMask>,
    /// Pour vias on the board that ended up cut off from their pour and
    /// are to be removed (net, position, diameter).
    pub dropped: Vec<(usize, P, f64)>,
    /// Every fixed obstacle, for exact geometry checks.
    pub objs: Vec<Obj>,
    /// Pads on thermal reliefs, for the spoke count.
    pub thermals: Vec<crate::spokes::Thermal>,
    pub iterations: usize,
    /// Soft routes run so far: the unit a step's work is budgeted in (not seconds: a run
    /// does the same on a busy machine as on an idle one).
    pub soft_routes: usize,
    /// Boxes the regional repair has tried (`repair.rs`).
    pub repair_boxes: usize,
    /// What the setup has to say for the report (`Output::notes`).
    pub notes: Vec<String>,
}

impl<'a> Job<'a> {
    /// Mark where net i may neck: within `--neck-len` of its fixed copper.
    /// A net that carries a current necks only close by (the review allows a
    /// pad's way in 1.5 mm along the track) and only at copper narrower than
    /// its current's width (a fine-pitch pin): a wide pad takes the full
    /// width, and a box round it let a 0.1 mm track run 2.65 mm beside a
    /// capacitor's pad (2026-11-29).
    pub fn mark_neck(&mut self, i: usize) {
        let par = self.router.par.neck_len;
        let all = self.net_boxes[i].iter().copied().zip(self.net_box_layers[i].iter().copied());
        let (len, boxes): (f64, Vec<([f64; 4], u32)>) = match self.board.nets[i].carry {
            Some(w) => (CARRY_NECK.min(par), all.filter(|(b, _)| (b[2] - b[0]).min(b[3] - b[1]) < w - 1e-9).collect()),
            None => (par, all.collect()),
        };
        self.router.mark_neck(&boxes, len);
    }

    pub fn class(&self, i: usize) -> Class {
        self.board.classes[&self.board.nets[i].class]
    }

    /// The width this net's track takes on a layer in a kind of place, for a
    /// nominal width (its class width or a narrower fallback).
    pub fn width_here(&self, i: usize, nominal: f64, layer: usize, place: usize) -> f64 {
        let idx = layer.min(self.router.rule_layers - 1) * self.router.rule_places + place;
        sized_width(self.board.sizes.get(&self.board.nets[i].class), self.class(i).track, nominal, idx)
    }

    /// The same at a point.
    pub fn width_at(&self, i: usize, nominal: f64, layer: usize, p: P) -> f64 {
        self.width_here(i, nominal, layer, self.router.place[layer][self.router.grid.cell_at(p)] as usize)
    }

    /// The gap this net keeps from its differential partner on a layer.
    pub fn pair_gap_on(&self, i: usize, layer: usize) -> Option<f64> {
        match self.board.sizes.get(&self.board.nets[i].class) {
            Some(s) if !s.pair_gap.is_empty() => Some(s.pair_gap[layer.min(s.pair_gap.len() - 1)]),
            _ => self.class(i).pair_gap,
        }
    }

    /// The via (diameter, drill) this net takes in a kind of place.
    pub fn via_here(&self, i: usize, place: usize) -> (f64, f64) {
        let c = self.class(i);
        match self.board.sizes.get(&self.board.nets[i].class) {
            Some(s) if !s.via_d.is_empty() => (s.via_d[place], s.via_drill[place]),
            // (drilled larger where its current needs more barrel)
            _ => crate::review::via_for(&self.board.nets[i], c.via_d, c.via_drill),
        }
    }

    /// The via net i takes at cell `c` across the layers of span `sp`, the board routed as
    /// `st`: its raster, diameter and drill. Its class's where that fits or it may not
    /// shrink; else the smaller size the search chose there (`Router::via_choice`).
    pub fn via_at(&self, st: &State, i: usize, sp: usize, c: usize, layer: usize) -> (usize, f64, f64) {
        let r0 = self.profiles[i][0].via_rasters[sp];
        let (d, drill) = self.via_here(i, self.router.place[layer][c] as usize);
        match self.router.via_choice(&self.fixed, Some(st), i as u16 + 1, r0, c) {
            Some((down, raster, _)) if down > 0 => (raster, self.fixed.via[raster].r * 2.0, drill),
            _ => (r0, d, drill),
        }
    }

    /// Which of the net's widths a track of this width at this point is.
    pub fn profile_of(&self, i: usize, width: f64, layer: usize, p: P) -> Option<&Profile> {
        self.profiles[i].iter().find(|pr| (self.width_at(i, pr.width, layer, p) - width).abs() < 1e-9)
    }

    /// The most a track of this net may turn at once, in 45° steps: 8 where
    /// no rule says, else what its track_angle rule leaves (90° allows two).
    pub fn turn_max(&self, i: usize) -> u8 {
        match self.board.nets[i].angle_min {
            Some(a) => (((180.0 - a) / 45.0 + 1e-9).floor().max(0.0) as u8).min(8),
            None => 8,
        }
    }

    /// How many more vias a rule lets this net take.
    pub fn via_budget(&self, i: usize, route: &NetRoute) -> Option<usize> {
        let max = self.board.nets[i].via_max?;
        let have = self.board.vias.iter().filter(|v| v.net == Some(i)).count() + route.vias.len();
        Some(max.saturating_sub(have))
    }

    pub fn track_obj(&self, i: usize, t: &(usize, P, P, f64)) -> Obj {
        Obj { shape: Shape::Seg(t.1, t.2, t.3 / 2.0), layers: 1 << t.0, owner: i as u16 + 1, rules: self.book.track[self.class_id[i]].clone(), kind: Kind::Copper, joins: 0 }
    }

    pub fn via_objs(&self, i: usize, v: &(P, f64, f64, usize, usize)) -> [Obj; 2] {
        let mask = layer_mask(v.3, v.4);
        let rules = &self.book.via[self.class_id[i]];
        [
            Obj { shape: Shape::Circle(v.0, v.1 / 2.0), layers: mask, owner: i as u16 + 1, rules: rules.clone(), kind: Kind::Copper, joins: mask },
            Obj { shape: Shape::Circle(v.0, v.2 / 2.0), layers: mask, owner: i as u16 + 1, rules: rules.clone(), kind: Kind::Hole, joins: 0 },
        ]
    }

    /// The fixed board plus every route.
    pub fn rebuild(&self, routes: &[NetRoute]) -> State {
        let mut st = self.fixed.clone();
        self.fill_from_base(&mut st, routes);
        st
    }

    /// The same into a state that exists, reusing its memory (no third copy
    /// of the board while the old one is still held).
    pub fn rebuild_into(&self, st: &mut State, routes: &[NetRoute]) {
        st.clone_from(&self.fixed);
        self.fill_from_base(st, routes);
    }

    /// Put back the bare board's cells where the fixed state differs from it,
    /// in a region (x0, y0, x1, y1) or everywhere.
    pub fn unfix(&self, st: &mut State, region: Option<[usize; 4]>) {
        let w = self.router.grid.w;
        for u in &self.base_undo {
            let c = u.cell as usize;
            if let Some([xa, ya, xb, yb]) = region {
                let (x, y) = (c % w, c / w);
                if x < xa || x > xb || y < ya || y > yb {
                    continue;
                }
            }
            match u.what {
                0 => st.track[u.raster as usize].cells[u.layer as usize][c] = u.value,
                1 => st.via[u.raster as usize].cells[c] = u.value,
                2 => st.core[u.layer as usize][c] = u.value,
                _ => st.link[u.layer as usize][c] = u.value,
            }
        }
    }

    /// The fixed state turned back into the bare board, then every route.
    fn fill_from_base(&self, st: &mut State, routes: &[NetRoute]) {
        self.unfix(st, None);
        for (i, r) in routes.iter().enumerate() {
            for t in &r.lines() {
                self.router.apply(st, &self.track_obj(i, t));
            }
            for v in &r.vias {
                for o in self.via_objs(i, v) {
                    self.router.apply(st, &o);
                }
            }
        }
    }

    /// How far from a route's copper its stamps reach, at most: the widest
    /// track or via, plus the largest value any rule list holds, plus the
    /// grid's margin and the pour's allowance.
    pub fn reach(&self) -> f64 {
        let mut size: f64 = 0.0;
        for tr in &self.fixed.track {
            size = size.max(tr.hw + tr.zone_clr + tr.extra).max(tr.hw_by.iter().copied().fold(0.0, f64::max) + tr.zone_clr + tr.extra);
        }
        for vr in &self.fixed.via {
            size = size.max(vr.r).max(vr.drill / 2.0).max(vr.size_by.iter().map(|s| s.0.max(s.1 / 2.0)).fold(0.0, f64::max));
        }
        let mut rule: f64 = 0.0;
        for r in self.book.track.iter().chain(self.book.via.iter()) {
            for list in [&r.clr.track, &r.clr.via, &r.clr.zone, &r.hole.track, &r.hole.via, &r.hole.zone, &r.h2h] {
                rule = list.iter().copied().fold(rule, f64::max);
            }
            rule = rule.max(r.own_via).max(r.own_hole_via);
        }
        size + rule + self.router.par.margin + 2.0 * self.router.grid.g
    }

    /// The cells a route's stamps can touch: its copper's box grown by
    /// `reach`, as (x0, y0, x1, y1). None for an empty route.
    pub fn region_of(&self, r: &NetRoute, reach: f64) -> Option<[usize; 4]> {
        let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
        let mut grow = |p: P, half: f64| {
            b = [b[0].min(p[0] - half), b[1].min(p[1] - half), b[2].max(p[0] + half), b[3].max(p[1] + half)];
        };
        for t in r.lines() {
            grow(t.1, t.3 / 2.0);
            grow(t.2, t.3 / 2.0);
        }
        for v in &r.vias {
            grow(v.0, v.1.max(v.2) / 2.0);
        }
        if b[0] == f64::MAX {
            return None;
        }
        let (xa, ya, xb, yb) = self.router.grid.span(b, reach);
        Some([xa, ya, xb, yb])
    }

    /// Make the cells in `region` what `rebuild(routes)` would make them:
    /// the fixed board there, and every route stamped again over it. The
    /// rest of the state is left alone. Stamping does not depend on order
    /// (a cell ends free, one net's, or blocked), so this is exact.
    pub fn restamp(&mut self, st: &mut State, region: [usize; 4], routes: &[NetRoute]) {
        let [xa, ya, xb, yb] = region;
        let w = self.router.grid.w;
        for (to, from) in st.track.iter_mut().zip(&self.fixed.track) {
            for (tl, fl) in to.cells.iter_mut().zip(&from.cells) {
                for y in ya..=yb {
                    tl[y * w + xa..=y * w + xb].copy_from_slice(&fl[y * w + xa..=y * w + xb]);
                }
            }
        }
        for (to, from) in st.via.iter_mut().zip(&self.fixed.via) {
            for y in ya..=yb {
                to.cells[y * w + xa..=y * w + xb].copy_from_slice(&from.cells[y * w + xa..=y * w + xb]);
            }
        }
        for (to, from) in st.core.iter_mut().zip(&self.fixed.core).chain(st.link.iter_mut().zip(&self.fixed.link)) {
            for y in ya..=yb {
                to[y * w + xa..=y * w + xb].copy_from_slice(&from[y * w + xa..=y * w + xb]);
            }
        }
        self.unfix(st, Some(region));
        let reach = self.reach();
        self.router.grid.clip = region;
        for (i, r) in routes.iter().enumerate() {
            match self.region_of(r, reach) {
                Some(b) if b[0] <= xb && xa <= b[2] && b[1] <= yb && ya <= b[3] => {}
                _ => continue,
            }
            for t in &r.lines() {
                self.router.apply(st, &self.track_obj(i, t));
            }
            for v in &r.vias {
                for o in self.via_objs(i, v) {
                    self.router.apply(st, &o);
                }
            }
        }
        let g = &self.router.grid;
        self.router.grid.clip = [0, 0, g.w - 1, g.h - 1];
        // PLUMB_CHECK_RESTAMP: compare with a whole rebuild every time (slow; for tests)
        if std::env::var_os("PLUMB_CHECK_RESTAMP").is_some() {
            let whole = self.rebuild(routes);
            let same = st.track.iter().zip(&whole.track).all(|(a, b)| a.cells == b.cells)
                && st.via.iter().zip(&whole.via).all(|(a, b)| a.cells == b.cells)
                && st.core == whole.core
                && st.link == whole.link;
            assert!(same, "a local restamp differs from a whole rebuild in {:?}", region);
        }
    }

    /// Take a net's route off the state and the list: `rebuild` without
    /// it, but only around where it was.
    pub fn take_out(&mut self, st: &mut State, i: usize, routes: &mut [NetRoute]) -> NetRoute {
        let old = std::mem::take(&mut routes[i]);
        if let Some(region) = self.region_of(&old, self.reach()) {
            self.restamp(st, region, routes);
        }
        old
    }

    pub fn boxes(&self, i: usize, r: &NetRoute) -> Vec<[f64; 4]> {
        let mut b = self.net_boxes[i].clone();
        b.extend(r.lines().iter().map(|t| Shape::Seg(t.1, t.2, t.3 / 2.0).bbox()));
        b.extend(r.vias.iter().map(|v| Shape::Circle(v.0, v.1 / 2.0).bbox()));
        b
    }

    /// The stubs this search may use, after `components` has flooded the
    /// net: those of the piece it leaves from and those of the others. A stub
    /// that copper routed for another net has since crossed is left out.
    pub fn stub_set(&self, i: usize, src_id: u32, routes: &[NetRoute]) -> StubSet {
        let mut set = StubSet::default();
        let g = self.router.grid.g;
        let n = self.router.grid.n;
        for (k, s) in self.stubs[i].iter().enumerate() {
            let piece = self.router.comp[s.pad_node as usize];
            if self.router.comp_seen[s.pad_node as usize] != self.router.comp_epoch || piece == NOT_A_TARGET {
                continue;
            }
            let to = self.router.grid.center(s.node as usize % n);
            let steps = (s.len / 0.02).ceil().max(1.0) as usize;
            // the points along the stub that are tested, and the box they lie in: copper whose own
            // box is further from it than the distance asked cannot be near any of them, and is
            // not measured (every track of every other net was, against every point: a fifth of a
            // run's time on a board of a thousand tracks, 2026-12-05)
            let pts: Vec<P> = (0..=steps)
                .map(|q| {
                    let f = q as f64 / steps as f64;
                    [s.from[0] + f * (to[0] - s.from[0]), s.from[1] + f * (to[1] - s.from[1])]
                })
                .collect();
            let (x0, y0, x1, y1) = (s.from[0].min(to[0]), s.from[1].min(to[1]), s.from[0].max(to[0]), s.from[1].max(to[1]));
            let near = |a: P, b: P, reach: f64| {
                let reach = reach + 1e-6;
                a[0].min(b[0]) - reach <= x1 && a[0].max(b[0]) + reach >= x0 && a[1].min(b[1]) - reach <= y1 && a[1].max(b[1]) + reach >= y0
            };
            let crossed = routes.iter().enumerate().any(|(j, r)| {
                if j == i {
                    return false;
                }
                let (ci, cj) = (self.class_id[i], self.class_id[j]);
                let most = |list: &[f64]| self.router.rule_max(list, ci);
                let need = s.width / 2.0 + most(&self.book.track[cj].clr.track) + 0.005;
                let need_via = s.width / 2.0 + most(&self.book.via[cj].clr.track) + 0.005;
                let need_hole = s.width / 2.0 + most(&self.book.via[cj].hole.track) + 0.005;
                r.tracks.iter().any(|t| t.0 == s.layer && near(t.1, t.2, t.3 / 2.0 + need) && pts.iter().any(|&p| Shape::Seg(t.1, t.2, t.3 / 2.0).dist(p) < need))
                    || r.vias.iter().any(|v| {
                        v.3 <= s.layer
                            && s.layer <= v.4
                            && near(v.0, v.0, (v.1 / 2.0 + need_via).max(v.2 / 2.0 + need_hole))
                            && pts.iter().any(|&p| Shape::Circle(v.0, v.1 / 2.0).dist(p) < need_via || Shape::Circle(v.0, v.2 / 2.0).dist(p) < need_hole)
                    })
            });
            if crossed {
                continue;
            }
            let entry = (s.node, (s.outside / g) as f32, k);
            if piece == src_id {
                set.starts.push(entry);
            } else {
                set.goals.push(entry);
            }
        }
        set
    }

    /// Before routing net i: if it has a differential partner with copper
    /// down, mark where a track of i would run beside it.
    pub fn mark_mate(&mut self, i: usize, routes: &[NetRoute]) {
        self.router.favoured = self.favoured.get(i).copied().unwrap_or(false);
        let mut beside: Vec<(usize, P, P)> = Vec::new();
        let mut pitch = vec![0.0; self.router.layers];
        if let Some(j) = self.mate[i] {
            beside.extend(routes[j].tracks.iter().map(|t| (t.0, t.1, t.2)));
            beside.extend(self.board.tracks.iter().filter(|t| t.net == Some(j)).map(|t| (t.layer, t.a, t.b)));
            // per layer (an impedance rule sets width and gap by layer): the gap
            // asked for, but never closer than a track may legally run; the first
            // grid line that clears the partner with the grid's margin
            let clr = self.router.rule_max(&self.book.track[self.class_id[j]].clr.track, self.class_id[i]);
            let g = self.router.grid.g;
            for (l, p) in pitch.iter_mut().enumerate() {
                let (wi, wj) = (self.width_here(i, self.class(i).track, l, 0), self.width_here(j, self.class(j).track, l, 0));
                let gap = self.pair_gap_on(i, l).unwrap_or(0.0).max(clr) + self.router.par.margin;
                *p = ((wi / 2.0 + wj / 2.0 + gap) / g - 1e-9).ceil() * g;
            }
        }
        self.router.mark_pair(&beside, &pitch);
    }

    /// The narrowest net i's track may be along its run, away from its pads:
    /// half its class width unless a rule allows less, and never below what
    /// its current needs.
    pub fn run_floor(&self, i: usize) -> f64 {
        let c = self.class(i);
        let floor = if c.min_track.is_some() { 0.0 } else { c.track * 0.5 };
        floor.max(self.board.nets[i].carry.unwrap_or(0.0))
    }

    /// The ways to try a connection, best first: class width only, then a
    /// neck near the net's own copper at each narrower width, then narrow
    /// track wherever it is needed.
    pub fn attempts(&self, i: usize) -> Vec<(Option<Narrow>, f64)> {
        let p = &self.profiles[i];
        let mut out = vec![(None, p[0].width)];
        // narrow away from its pads: no narrower than half its class width,
        // unless a rule allows it (a 1.35 A motor phase at 0.1 mm along its run,
        // the agent test, 2026-11-29); by its pads, as narrow as the board allows,
        // or a 0.6 mm phase cannot leave a 0.5 mm-pitch QFN pin
        let run_floor = self.run_floor(i);
        for anywhere in [false, true] {
            for q in &p[1..] {
                if anywhere && q.width < run_floor - 1e-9 {
                    continue;
                }
                out.push((Some(Narrow { raster: q.track_raster, anywhere }), q.width));
            }
        }
        out
    }

    /// Turn a path of grid nodes into straight tracks and vias, and draw
    /// them: the class width where it is legal, `narrow_w` where it is not.
    pub fn emit(&self, st: &mut State, i: usize, found: &Found, narrow_w: f64, route: &mut NetRoute) {
        let path = &found.path[..];
        let n = self.router.grid.n;
        let net = i as u16 + 1;
        let wide = &self.profiles[i][0];
        let at = |node: u32| (node as usize / n, self.router.grid.center(node as usize % n));
        // the exact stubs at either end, pad centre to grid
        for (k, node) in [(found.start, path[0]), (found.goal, *path.last().unwrap())] {
            let Some(k) = k else { continue };
            let s = &self.stubs[i][k];
            let t = (s.layer, s.from, at(node).1, s.width);
            if (t.1[0] - t.2[0]).abs() + (t.1[1] - t.2[1]).abs() > 1e-9 {
                self.router.apply(st, &self.track_obj(i, &t));
                route.tracks.push(t);
            }
        }
        // before anything is drawn: which nodes take the full width
        let full: Vec<bool> = path
            .iter()
            .map(|&node| {
                let v = st.track[wide.track_raster].cells[node as usize / n][node as usize % n];
                v == 0 || v == net
            })
            .collect();
        let width_of = |k: usize| self.width_here(i, if full[k] && full[k + 1] { wide.width } else { narrow_w }, path[k] as usize / n, self.router.place[path[k] as usize / n][path[k] as usize % n] as usize);
        let mut k = 0;
        while k + 1 < path.len() {
            let (la, pa) = at(path[k]);
            let (lb, pb) = at(path[k + 1]);
            if la != lb {
                if !st.linked(net, la, lb, path[k] as usize % n) {
                    let sp = self.router.span_for[la][lb];
                    let span = self.router.spans[sp];
                    let (_, d, drill) = self.via_at(st, i, sp, path[k] as usize % n, la);
                    let v = (pa, d, drill, span.0, span.1);
                    for o in self.via_objs(i, &v) {
                        self.router.apply(st, &o);
                    }
                    route.vias.push(v);
                }
                k += 1;
                continue;
            }
            // extend while the direction, the layer and the width hold
            let step = [pb[0] - pa[0], pb[1] - pa[1]];
            let width = width_of(k);
            let mut j = k + 1;
            while j + 1 < path.len() {
                let (lc, pc) = at(path[j + 1]);
                let (_, pj) = at(path[j]);
                let place_of = |node: u32| self.router.place[la][node as usize % n];
                if lc != la || (pc[0] - pj[0] - step[0]).abs() > 1e-9 || (pc[1] - pj[1] - step[1]).abs() > 1e-9 || width_of(j) != width || place_of(path[j + 1]) != place_of(path[j]) {
                    break;
                }
                j += 1;
            }
            let t = (la, pa, at(path[j]).1, width);
            self.router.apply(st, &self.track_obj(i, &t));
            route.tracks.push(t);
            k = j;
        }
    }

    /// The signal nets whose routed copper a would-be path runs into.
    pub fn in_the_way(&self, st: &State, i: usize, path: &[u32], narrow: Option<Narrow>, narrow_w: f64, routes: &[NetRoute]) -> Vec<usize> {
        let n = self.router.grid.n;
        let net = i as u16 + 1;
        let class = self.class(i);
        let (via_d, via_drill) = crate::review::via_for(&self.board.nets[i], class.via_d, class.via_drill);
        let m = self.router.par.margin;
        let wide = &self.profiles[i][0];
        let mut hit: Vec<usize> = Vec::new();
        for (k, &node) in path.iter().enumerate() {
            let (l, c) = (node as usize / n, node as usize % n);
            let p = self.router.grid.center(c);
            // a via here, if the path changes layer with no barrel of its own to use
            let next = if k + 1 < path.len() { path[k + 1] as usize / n } else { l };
            let span = if next != l && !st.linked(net, l, next, c) { Some(self.router.span_for[l][next]) } else { None };
            let track_blocked = !self.router.cell_ok(st, net, l, c, wide.track_raster, narrow);
            // (the via it would be here: a smaller one than its class's where it has shrunk to fit)
            let via = span.map(|sp| self.via_at(st, i, sp, c, l));
            let (via_d, via_drill) = via.map(|v| (v.1, v.2)).unwrap_or((via_d, via_drill));
            let via_blocked = via.map(|(r, _, _)| { let v = st.via[r].cells[c]; !(v == 0 || v == net) }).unwrap_or(false);
            let (lo, hi) = span.map(|sp| self.router.spans[sp]).unwrap_or((l, l));
            if !track_blocked && !via_blocked {
                continue;
            }
            // the width this cell would carry on the empty board
            let v = self.fixed.track[wide.track_raster].cells[l][c];
            let width = if v == 0 || v == net { wide.width } else { narrow_w };
            for (j, r) in routes.iter().enumerate() {
                // a pour net's vias and links stay: signals go around them
                if j == i || hit.contains(&j) || self.board.nets[j].pour {
                    continue;
                }
                // the largest clearance any pairing of their tracks and vias asks:
                // taking a net out that was not quite in the way costs little
                let (ci, cj) = (self.class_id[i], self.class_id[j]);
                let (theirs, their_via) = (&self.book.track[cj], &self.book.via[cj]);
                let most = |list: &[f64]| self.router.rule_max(list, ci);
                let clr = most(&theirs.clr.track).max(most(&theirs.clr.via)).max(most(&their_via.clr.track)).max(most(&their_via.clr.via));
                let need_track = width / 2.0 + clr + m;
                let need_via = via_d / 2.0 + clr + m;
                let mut blocks = false;
                for t in &r.tracks {
                    let d = Shape::Seg(t.1, t.2, t.3 / 2.0).dist(p);
                    if (track_blocked && t.0 == l && d < need_track) || (via_blocked && lo <= t.0 && t.0 <= hi && d < need_via) {
                        blocks = true;
                        break;
                    }
                }
                for v in &r.vias {
                    let d = Shape::Circle(v.0, v.1 / 2.0).dist(p);
                    let hole = Shape::Circle(v.0, v.2 / 2.0).dist(p);
                    if (track_blocked && v.3 <= l && l <= v.4 && (d < need_track || hole < width / 2.0 + most(&their_via.hole.track) + m))
                        || (via_blocked && v.3 <= hi && lo <= v.4 && (d < need_via || hole < via_drill / 2.0 + most(&their_via.h2h) + m))
                    {
                        blocks = true;
                        break;
                    }
                }
                if blocks {
                    hit.push(j);
                }
            }
        }
        hit
    }

    /// Join one piece of a net to another and draw the path. `seen_from` is
    /// the state the pieces were flooded in (the copper, or the copper plus
    /// the pour).
    #[allow(clippy::too_many_arguments)]
    pub fn connect(&mut self, st: &mut State, seen_from: Option<&State>, i: usize, src: &[u32], src_id: u32, pieces: &[Vec<u32>], routes: &mut [NetRoute]) -> bool {
        let net = i as u16 + 1;
        let (ti, vis) = (self.profiles[i][0].track_raster, self.profiles[i][0].via_rasters.clone());
        let stubs = self.stub_set(i, src_id, routes);
        self.router.via_left = self.via_budget(i, &routes[i]);
        self.router.turn_max = self.turn_max(i);
        for (narrow, narrow_w) in self.attempts(i) {
            let found = {
                let now: &State = st;
                self.router.search(now, seen_from.unwrap_or(now), None, net, ti, narrow, &vis, src, src_id, pieces, &stubs)
            };
            if let Some(found) = found {
                let mut route = std::mem::take(&mut routes[i]);
                route.narrowed |= narrow.map(|nr| nr.anywhere).unwrap_or(false);
                self.emit(st, i, &found, narrow_w, &mut route);
                routes[i] = route;
                return true;
            }
        }
        false
    }

    /// Join every piece of a net where the routed board allows it, no
    /// overlaps. False when it cannot.
    pub fn route_hard(&mut self, st: &mut State, i: usize, routes: &mut [NetRoute]) -> bool {
        let net = i as u16 + 1;
        if self.router.par.couple {
            crate::prof::time("couple", || self.couple(st, false, i, routes));
        }
        self.mark_mate(i, routes);
        self.mark_neck(i);
        let mut free_aim = false;
        loop {
            let boxes = self.boxes(i, &routes[i]);
            let pieces = self.router.components(st, net, &boxes);
            if pieces.len() <= 1 {
                return true;
            }
            let (src, pieces, aimed) = self.aim(i, routes, pieces, free_aim);
            let src_id = self.router.comp[src[0] as usize];
            if !self.connect(st, None, i, &src, src_id, &pieces, routes) {
                if aimed {
                    free_aim = true;
                    continue;
                }
                return false;
            }
        }
    }

    /// Route a net over the board as if no other signal were on it, paying
    /// for every cell another net holds. Returns the nets it overlaps
    /// (itself among them; none when it overlaps nothing), and whether every
    /// piece had a way: false when even the empty board has none for some
    /// piece. That piece is left and the others are still joined, and what
    /// they overlap is still said: a net that cannot be whole gives way like
    /// any other. (It used to stop at the stuck piece and say nothing of the
    /// track it had just laid beside another net's: the two were written
    /// nearer than their clearance, gen0023 cut and finished, 2026-12-03.)
    pub fn route_soft(&mut self, st: &mut State, i: usize, routes: &mut [NetRoute]) -> (Vec<usize>, bool) {
        self.soft_routes += 1;
        let net = i as u16 + 1;
        self.mark_mate(i, routes);
        let n = self.router.grid.n;
        self.mark_neck(i);
        let (ti, vis) = (self.profiles[i][0].track_raster, self.profiles[i][0].via_rasters.clone());
        // Necking near its pads is on the table from the start, at the widest
        // narrow width the fixed copper allows: a net that may only overlap or
        // go full width never learns to duck past a neighbour. (Full width
        // first was tried 2026-11-27 and stopped the carrier settling.)
        let mut tries = self.attempts(i);
        if tries.len() > 1 {
            tries.remove(0);
        }
        let hist_inc = self.router.par.hist_inc as f32;
        // a pair's middle first, as one; what it runs into is in the way too
        let mut hits: Vec<usize> = if self.router.par.couple { crate::prof::time("couple", || self.couple(st, true, i, routes)).unwrap_or_default() } else { Vec::new() };
        // (the partner's coupled track is down now: its ways in run beside it too)
        self.mark_mate(i, routes);
        let mut before = usize::MAX;
        let mut free_aim = false;
        // a node of each piece that has no way out of its copper
        let mut stuck: Vec<u32> = Vec::new();
        loop {
            let boxes = self.boxes(i, &routes[i]);
            let pieces = crate::prof::time("soft: components", || self.router.components(st, net, &boxes));
            let is_stuck = |p: &Vec<u32>| stuck.iter().any(|s| p.contains(s));
            if pieces.len() <= 1 || pieces.iter().all(is_stuck) {
                break;
            }
            if pieces.len() >= before {
                // the last path joined nothing: another net's copper cuts it
                if !hits.contains(&i) {
                    hits.push(i);
                }
                break;
            }
            before = pieces.len();
            let (mut src, mut pieces, aimed) = self.aim(i, routes, pieces, free_aim);
            // (from a piece not yet found stuck: a stuck one may still be reached from another)
            if !aimed && stuck.iter().any(|s| src.contains(s)) {
                if let Some(k) = pieces.iter().position(|p| !stuck.iter().any(|s| p.contains(s))) {
                    std::mem::swap(&mut src, &mut pieces[k]);
                }
            }
            let src_id = self.router.comp[src[0] as usize];
            let mut drawn = false;
            let stubs = crate::prof::time("soft: stub_set", || self.stub_set(i, src_id, routes));
            self.router.via_left = self.via_budget(i, &routes[i]);
            self.router.turn_max = self.turn_max(i);
            for &(narrow, narrow_w) in &tries {
                let found = {
                    let now: &State = st;
                    crate::prof::time("soft: search", || self.router.search(&self.fixed, now, Some(now), net, ti, narrow, &vis, &src, src_id, &pieces, &stubs))
                };
                let Some(found) = found else { continue };
                let path = &found.path;
                // where it overlaps: the ground around those cells gets dearer for
                // everyone from now on. Around, not only the cells themselves: the
                // net that holds the corridor runs beside them, and it has to feel
                // the price too or it never moves.
                let mut overlaps = false;
                self.router.smear_epoch += 1;
                for (k, &node) in path.iter().enumerate() {
                    let (l, c) = (node as usize / n, node as usize % n);
                    let next = if k + 1 < path.len() { path[k + 1] as usize / n } else { l };
                    let via_blocked = next != l && !st.linked(net, l, next, c) && {
                        let v = st.via[self.via_at(st, i, self.router.span_for[l][next], c, l).0].cells[c];
                        !(v == 0 || v == net)
                    };
                    if via_blocked || !self.router.cell_ok(st, net, l, c, ti, narrow) {
                        overlaps = true;
                        self.router.smear(l, c, via_blocked, hist_inc);
                    }
                }
                if overlaps {
                    for j in crate::prof::time("soft: in_the_way", || self.in_the_way(st, i, path, narrow, narrow_w, routes)) {
                        if !hits.contains(&j) {
                            hits.push(j);
                        }
                    }
                    if !hits.contains(&i) {
                        hits.push(i);
                    }
                }
                let mut route = std::mem::take(&mut routes[i]);
                route.narrowed |= narrow.map(|nr| nr.anywhere).unwrap_or(false);
                crate::prof::time("soft: emit", || self.emit(st, i, &found, narrow_w, &mut route));
                routes[i] = route;
                drawn = true;
                break;
            }
            if !drawn && aimed {
                // its own end of the coupled track is out of reach: any piece will do
                free_aim = true;
                before = usize::MAX;
                continue;
            }
            if !drawn {
                // say where it is stuck: this is fixed copper's doing, not another net's
                let g = &self.router.grid;
                let at = g.center(src[0] as usize % n);
                let ti0 = self.profiles[i][0].track_raster;
                let narrowest = self.profiles[i].last().map(|p| p.track_raster).unwrap_or(ti0);
                let free = |raster: usize| src.iter().filter(|&&node| { let v = self.fixed.track[raster].cells[node as usize / n][node as usize % n]; v == 0 || v == net }).count();
                crate::say!(
                    "  {}: no way out of its copper around ({:.1}, {:.1}) even with no other net routed: {} of its {} cells take a full-width track, {} the narrowest; {} exact entries",
                    self.board.nets[i].name,
                    at[0],
                    at[1],
                    free(ti0),
                    src.len(),
                    free(narrowest),
                    stubs.starts.len()
                );
                if std::env::var_os("PLUMB_WHY").is_some() {
                    let hw = self.fixed.track[narrowest].hw;
                    for &node in src.iter().take(400) {
                        let (l, c) = (node as usize / n, node as usize % n);
                        let p = g.center(c);
                        let v = self.fixed.track[narrowest].cells[l][c];
                        if v == 0 || v == net {
                            continue;
                        }
                        let near: Vec<String> = self.objs.iter().filter(|o| o.layers & (1 << l) != 0 && o.owner != net && o.shape.dist(p) < hw + 0.4).map(|o| format!("{:?} owner {} at {:.3}", o.kind, o.owner, o.shape.dist(p))).collect();
                        eprintln!("    cell ({:.3}, {:.3}) l{} = {} hw {:.3}: {}", p[0], p[1], l, v, hw, near.join("; "));
                    }
                }
                // left where it is; the other pieces go on (and count from here)
                stuck.push(src[0]);
                before = usize::MAX;
            }
        }
        (hits, stuck.is_empty())
    }

    /// After negotiation: for each net still unconnected, find the nets in
    /// the way of its best path, take them out, route it, and route them
    /// again around it; any that will not go back are negotiated again among
    /// themselves (and may move it). Kept only if fewer nets end unconnected
    /// and no more pour copper is cut off; else the board goes back exactly
    /// as it was. Rounds while that saves a net. Returns the nets still
    /// unconnected. (A negotiation that does not settle routes its last few
    /// nets without overlaps in a fixed order, and the last of a contested
    /// pair loses: the carrier at a 0.02 mm margin, 2026-11-27.)
    pub fn rescue(&mut self, routes: &mut [NetRoute], mut failed: Vec<usize>, pour_raster: &HashMap<usize, (usize, Vec<usize>)>) -> Vec<usize> {
        let talk = std::env::var_os("PLUMB_PROFILE").is_some();
        let mut st = self.rebuild(routes);
        let mut stranded = self.stranded_pour_copper(&st, pour_raster);
        let mut saved = 0;
        for _ in 0..3 {
            let mut changed = false;
            for i in failed.clone() {
                if !failed.contains(&i) {
                    continue;
                }
                let snapshot: Vec<NetRoute> = routes.to_vec();
                let iterations = self.iterations;
                // what it still lacks, over the board with overlaps priced but
                // allowed: who is in the way of the connections it is missing (what
                // it has stays: a many-pad net is short of a piece or two, not all)
                let partial = routes[i].clone();
                self.router.pres = self.router.par.pres_cap as f32;
                let (hits, whole) = self.route_soft(&mut st, i, routes);
                self.take_out(&mut st, i, routes);
                routes[i] = partial;
                if let Some(region) = self.region_of(&routes[i], self.reach()) {
                    self.restamp(&mut st, region, routes);
                }
                // (a net with a piece no move can free is not rescued: it cannot end whole)
                let blockers: Vec<usize> = if whole { hits.into_iter().filter(|&j| j != i && !self.board.nets[j].pour).collect() } else { Vec::new() };
                let mut now_failed: Vec<usize> = failed.iter().copied().filter(|&k| k != i).collect();
                let mut ok = !blockers.is_empty();
                if ok {
                    for &j in &blockers {
                        self.take_out(&mut st, j, routes);
                    }
                    let mut again: Vec<usize> = Vec::new();
                    // on from what it has
                    if !self.route_hard(&mut st, i, routes) {
                        again.push(i);
                    }
                    for &j in &blockers {
                        if !self.route_hard(&mut st, j, routes) {
                            again.push(j);
                        }
                    }
                    if !again.is_empty() {
                        // the ones that would not go back, negotiated again (the others stay)
                        for &k in &again {
                            self.take_out(&mut st, k, routes);
                        }
                        let (st2, f, _) = self.negotiate(Some(std::mem::take(&mut st)), routes, again.clone(), 15);
                        st = st2;
                        for k in f {
                            if !now_failed.contains(&k) {
                                now_failed.push(k);
                            }
                        }
                    }
                    // pour copper the moves cut off: joined again the usual way
                    let mut stranded_now = self.stranded_pour_copper(&st, pour_raster);
                    if stranded_now > stranded && now_failed.len() < failed.len() {
                        self.join_pours(&mut st, routes, pour_raster);
                        stranded_now = self.stranded_pour_copper(&st, pour_raster);
                    }
                    ok = now_failed.len() < failed.len() && stranded_now <= stranded;
                    if talk {
                        crate::say!("  rescue {}: moved {:?}, {} negotiated again, unconnected {} -> {}, pour copper cut off {} -> {}", self.board.nets[i].name, blockers.iter().map(|&j| self.board.nets[j].name.as_str()).collect::<Vec<_>>(), again.len(), failed.len(), now_failed.len(), stranded, stranded_now);
                    }
                    if ok {
                        stranded = stranded_now;
                    }
                }
                if ok {
                    crate::say!("  rescued {}: {} moved", self.board.nets[i].name, blockers.iter().map(|&j| self.board.nets[j].name.as_str()).collect::<Vec<_>>().join(", "));
                    saved += failed.len() - now_failed.len();
                    failed = now_failed;
                    changed = true;
                } else {
                    routes.clone_from_slice(&snapshot);
                    self.rebuild_into(&mut st, routes);
                    self.iterations = iterations;
                }
            }
            if !changed || failed.is_empty() {
                break;
            }
        }
        // pour pads that signals box in: the signals out, the pad given its own
        // way to the pour, the signals back (what a new round of negotiation
        // used to do, without negotiating everything again)
        for _ in 0..3 {
            let before = self.stranded_pour_copper(&st, pour_raster);
            if before == 0 {
                break;
            }
            let snapshot: Vec<NetRoute> = routes.to_vec();
            let iterations = self.iterations;
            let pours = self.join_pours(&mut st, routes, pour_raster);
            if pours.blockers.is_empty() {
                break;
            }
            for &j in &pours.blockers {
                self.take_out(&mut st, j, routes);
            }
            self.anchor(&mut st, routes, pour_raster, &pours.boxed_at);
            self.join_pours(&mut st, routes, pour_raster);
            let mut again: Vec<usize> = Vec::new();
            for &j in &pours.blockers {
                if !self.route_hard(&mut st, j, routes) {
                    again.push(j);
                }
            }
            let mut now_failed = failed.clone();
            if !again.is_empty() {
                for &k in &again {
                    self.take_out(&mut st, k, routes);
                }
                let (st2, f, _) = self.negotiate(Some(std::mem::take(&mut st)), routes, again, 15);
                st = st2;
                for k in f {
                    if !now_failed.contains(&k) {
                        now_failed.push(k);
                    }
                }
            }
            let after = self.stranded_pour_copper(&st, pour_raster);
            if talk {
                crate::say!("  rescue pours: moved {:?}, pour copper cut off {} -> {}, unconnected {} -> {}", pours.blockers.iter().map(|&j| self.board.nets[j].name.as_str()).collect::<Vec<_>>(), before, after, failed.len(), now_failed.len());
            }
            if after < before && now_failed.len() <= failed.len() {
                crate::say!("  rescued a pour: {} moved", pours.blockers.iter().map(|&j| self.board.nets[j].name.as_str()).collect::<Vec<_>>().join(", "));
                failed = now_failed;
            } else {
                routes.clone_from_slice(&snapshot);
                self.iterations = iterations;
                break;
            }
        }
        if saved > 0 || !failed.is_empty() {
            crate::say!("rescue: {} nets saved by moving others, {} still unconnected", saved, failed.len());
        }
        failed
    }

    /// Each unconnected net routed on the finished board where it is free to
    /// go, no overlaps; kept if fewer connections are then missing, pour
    /// copper cut off counted as KiCad counts it. Returns the nets still unconnected.
    pub fn last_look(&mut self, routes: &mut [NetRoute], failed: Vec<usize>, pour_raster: &HashMap<usize, (usize, Vec<usize>)>) -> Vec<usize> {
        let mut st = self.rebuild(routes);
        let mut stranded = self.stranded_pour_copper(&st, pour_raster);
        let mut left = Vec::new();
        for i in failed {
            let snapshot: Vec<NetRoute> = routes.to_vec();
            let net = i as u16 + 1;
            let pieces = |job: &mut Self, st: &State, r: &NetRoute| { let b = job.boxes(i, r); job.router.components(st, net, &b).len() };
            let was = pieces(self, &st, &routes[i]);
            let joined = self.join_what_is_free(&mut st, i, routes);
            let is = pieces(self, &st, &routes[i]);
            let mut now = if is < was { self.stranded_pour_copper(&st, pour_raster) } else { usize::MAX };
            if is < was && now > stranded {
                // pour copper the new tracks cut off: joined again the usual way
                self.join_pours(&mut st, routes, pour_raster);
                now = self.stranded_pour_copper(&st, pour_raster);
            }
            // judged as KiCad counts what is missing: a net's pieces less one,
            // and each piece of pour copper with no way to its pour
            if is < was && is + now < was + stranded {
                crate::say!("  last look: {} from {} pieces to {}, pour copper cut off {} -> {}", self.board.nets[i].name, was, is, stranded, now);
                stranded = now;
                if !joined {
                    left.push(i);
                }
            } else {
                if is < was {
                    crate::say!("  last look: {} from {} pieces to {} would cut as much pour copper off ({} -> {}): not kept", self.board.nets[i].name, was, is, stranded, now);
                }
                routes.clone_from_slice(&snapshot);
                self.rebuild_into(&mut st, routes);
                left.push(i);
            }
        }
        left
    }

    /// Like `route_hard`, but a piece that cannot be joined does not stop
    /// the others being tried. True when the net ends in one piece.
    pub fn join_what_is_free(&mut self, st: &mut State, i: usize, routes: &mut [NetRoute]) -> bool {
        let net = i as u16 + 1;
        self.mark_mate(i, routes);
        self.mark_neck(i);
        // a node of each piece already tried and not joined
        let mut stuck: Vec<u32> = Vec::new();
        loop {
            let boxes = self.boxes(i, &routes[i]);
            let mut pieces = self.router.components(st, net, &boxes);
            if pieces.len() <= 1 {
                return true;
            }
            pieces.sort_by_key(|p| p.len());
            let Some(k) = pieces.iter().position(|p| !stuck.iter().any(|s| p.contains(s))) else { return false };
            let src = pieces.remove(k);
            let src_id = self.router.comp[src[0] as usize];
            if !self.connect(st, None, i, &src, src_id, &pieces, routes) {
                stuck.push(src[0]);
            }
        }
    }

    /// What a net's route costs, in mm of front-layer track: its length on
    /// each layer, its vias, its bends and its narrow track. The same
    /// weights the search uses.
    pub fn cost(&self, i: usize, r: &NetRoute) -> f64 {
        let class_w = self.profiles[i][0].width;
        let par = &self.router.par;
        let mut c = r.vias.len() as f64 * par.via_cost + r.tracks.len() as f64 * par.turn_cost * self.router.grid.g;
        for t in &r.tracks {
            let len = ((t.2[0] - t.1[0]).powi(2) + (t.2[1] - t.1[1]).powi(2)).sqrt();
            c += len * self.router.layer_cost[t.0] as f64;
            if t.3 < class_w - 1e-9 {
                c += len * par.neck_cost;
            }
        }
        c
    }

    /// Tidy up after negotiation. A negotiated path carries the detours and
    /// bends of every argument it went through. Take each net out in turn
    /// and route it again with all the others in place and no memory of the
    /// arguments; keep the new route if it costs less and cuts no pour
    /// copper off from its pour. Repeat while anything improves. `nets` are the ones to tidy. Returns (tracks, mm, vias) of
    /// the whole board before and after.
    pub fn tidy(&mut self, routes: &mut [NetRoute], nets: &[usize], max_passes: usize, pour_raster: &HashMap<usize, (usize, Vec<usize>)>) -> [(usize, f64, usize); 2] {
        let tally = |routes: &[NetRoute]| {
            let mut t = (0, 0.0, 0);
            for r in routes {
                t.0 += r.tracks.len();
                t.1 += r.tracks.iter().map(|k| ((k.2[0] - k.1[0]).powi(2) + (k.2[1] - k.1[1]).powi(2)).sqrt()).sum::<f64>();
                t.2 += r.vias.len();
            }
            t
        };
        let before = tally(routes);
        // one state, kept equal to rebuild(routes) by local restamps
        let mut st = self.rebuild(routes);
        let stranded = self.stranded_pour_copper(&st, pour_raster);
        let reach = self.reach();
        for _ in 0..max_passes {
            let mut improved = false;
            for &i in nets {
                // (a coupled pair's tracks are drawn as one: rerouting one alone undoes that)
                if (routes[i].tracks.is_empty() && routes[i].vias.is_empty()) || routes[i].coupled {
                    continue;
                }
                let old = crate::prof::time("tidy: take out", || self.take_out(&mut st, i, routes));
                if crate::prof::time("tidy: route_hard", || self.route_hard(&mut st, i, routes)) && self.cost(i, &routes[i]) < self.cost(i, &old) - 1e-6 && crate::prof::time("tidy: stranded", || self.stranded_pour_copper(&st, pour_raster)) <= stranded {
                    improved = true;
                } else {
                    // put the old route back where the new one was
                    let tried = std::mem::replace(&mut routes[i], old);
                    let mut region = self.region_of(&routes[i], reach);
                    if let Some(b) = self.region_of(&tried, reach) {
                        region = Some(match region {
                            Some(a) => [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])],
                            None => b,
                        });
                    }
                    if let Some(region) = region {
                        crate::prof::time("tidy: put back", || self.restamp(&mut st, region, routes));
                    }
                }
            }
            if !improved {
                break;
            }
        }
        [before, tally(routes)]
    }

    /// The board that no signal can move: the fixed copper plus what the
    /// pour nets have been given.
    pub fn refix(&mut self, routes: &[NetRoute]) {
        // In place: the fixed state turned back into the bare board, then each
        // pour object stamped on it, the cells it changes noted first (a box
        // around the object, as far as any stamp reaches). No second copy of
        // the board: on jetson a copy is 4 GB, and the pour stage ran the
        // machine out of memory holding three (2026-11-28).
        let reach = self.reach();
        let mut st = std::mem::take(&mut self.fixed);
        self.unfix(&mut st, None);
        let check = std::env::var_os("PLUMB_CHECK_RESTAMP").is_some();
        let bare = if check { Some(st.clone()) } else { None };
        let (w, layers) = (self.router.grid.w, self.router.layers);
        let mut undo: Vec<Undo> = Vec::new();
        let mut before: Vec<u16> = Vec::new();
        // every array a stamp can write, as (what, raster, layer)
        let mut arrays: Vec<(u8, usize, usize)> = Vec::new();
        for r in 0..st.track.len() {
            for l in 0..layers {
                arrays.push((0, r, l));
            }
        }
        for r in 0..st.via.len() {
            arrays.push((1, r, 0));
        }
        for l in 0..st.core.len() {
            arrays.push((2, 0, l));
        }
        for l in 0..st.link.len() {
            arrays.push((3, 0, l));
        }
        fn cells(st: &mut State, (what, r, l): (u8, usize, usize)) -> &mut [u16] {
            match what {
                0 => &mut st.track[r].cells[l],
                1 => &mut st.via[r].cells,
                2 => &mut st.core[l],
                _ => &mut st.link[l],
            }
        }
        for (i, r) in routes.iter().enumerate() {
            if !self.board.nets[i].pour {
                continue;
            }
            let mut objs: Vec<Obj> = r.lines().iter().map(|t| self.track_obj(i, t)).collect();
            for v in &r.vias {
                objs.extend(self.via_objs(i, v));
            }
            for o in &objs {
                let (xa, ya, xb, yb) = self.router.grid.span(o.shape.bbox(), reach);
                before.clear();
                for &a in &arrays {
                    let c = cells(&mut st, a);
                    for y in ya..=yb {
                        before.extend_from_slice(&c[y * w + xa..=y * w + xb]);
                    }
                }
                self.router.apply(&mut st, o);
                let mut k = 0;
                for &a in &arrays {
                    let c = cells(&mut st, a);
                    for y in ya..=yb {
                        for x in xa..=xb {
                            let cell = y * w + x;
                            if c[cell] != before[k] {
                                undo.push(Undo { what: a.0, raster: a.1 as u16, layer: a.2 as u8, cell: cell as u32, value: before[k] });
                            }
                            k += 1;
                        }
                    }
                }
            }
        }
        // a cell two objects changed: the first note holds the bare value
        undo.sort_by_key(|u| (u.what, u.raster, u.layer, u.cell));
        undo.dedup_by_key(|u| (u.what, u.raster, u.layer, u.cell));
        self.base_undo = undo;
        self.fixed = st;
        // PLUMB_CHECK_RESTAMP: the fixed state undone must be the bare
        // board exactly, and the fixed state must be the bare board stamped
        // with every pour object (nothing outside the boxes changed)
        if let Some(bare) = bare {
            let mut back = self.fixed.clone();
            self.unfix(&mut back, None);
            let same = |a: &State, b: &State| a.track.iter().zip(&b.track).all(|(a, b)| a.cells == b.cells) && a.via.iter().zip(&b.via).all(|(a, b)| a.cells == b.cells) && a.core == b.core && a.link == b.link;
            assert!(same(&back, &bare), "the fixed state undone is not the bare board");
            let mut full = bare;
            for (i, r) in routes.iter().enumerate() {
                if !self.board.nets[i].pour {
                    continue;
                }
                for t in &r.lines() {
                    self.router.apply(&mut full, &self.track_obj(i, t));
                }
                for v in &r.vias {
                    for o in self.via_objs(i, v) {
                        self.router.apply(&mut full, &o);
                    }
                }
            }
            assert!(same(&full, &self.fixed), "a pour object stamped outside its box");
        }
    }

    /// Route these nets by negotiation. Every net takes its best path over
    /// the board, paying for cells other nets hold. Nets that overlap are
    /// taken out and go again; each time the price of an occupied cell rises
    /// and the cells that were fought over get dearer for good, until
    /// nothing overlaps. Returns the routed board, the nets left
    /// unconnected, and whether it settled (false: it ran out of passes, or
    /// stalled, and the rest were routed without overlaps as they could).
    ///
    /// Stalled: the price has stopped rising and the count of overlapping
    /// nets has not reached a new low for `STALL` passes. (interf_u, a
    /// stripped KiCad demo: from pass 10 on it wandered between 17 and 32
    /// overlapping nets until the 60-pass limit, 2026-11-27.)
    pub fn negotiate(&mut self, reuse: Option<State>, routes: &mut [NetRoute], mut queue: Vec<usize>, max_iters: usize) -> (State, Vec<usize>, bool) {
        let stall = self.router.par.stall;
        self.router.pres = self.router.par.pres0 as f32;
        let (mut best, mut best_at) = (usize::MAX, 0);
        // how many passes each net has ended overlapping: the ones that keep
        // losing go first next time (with a fixed order the same net always
        // took the contested spot first and the other overlapped it again)
        let mut lost = vec![0usize; self.board.nets.len()];
        let losers_first = self.router.par.losers_first;
        let mut failed: Vec<usize> = Vec::new();
        // a state the caller is done with is filled again rather than a new
        // one made beside it (on jetson each copy is 4 GB)
        let mut st = match reuse {
            Some(mut st) => {
                crate::prof::time("negotiate: rebuild", || self.rebuild_into(&mut st, routes));
                st
            }
            None => crate::prof::time("negotiate: rebuild", || self.rebuild(routes)),
        };
        for pass in 0..max_iters {
            // (past its allowance of work: the run is thrown away, so no more passes)
            if self.router.stopped {
                break;
            }
            self.iterations += 1;
            let mut bad: Vec<usize> = Vec::new();
            for &i in &queue {
                let (hits, whole) = crate::prof::time("negotiate: route_soft", || self.route_soft(&mut st, i, routes));
                for j in hits {
                    if !bad.contains(&j) {
                        bad.push(j);
                    }
                }
                if !whole && !failed.contains(&i) {
                    failed.push(i);
                }
            }
            // a coupled pair goes out and comes back together
            for k in 0..bad.len() {
                if let (true, Some(m)) = (routes[bad[k]].coupled, self.mate[bad[k]]) {
                    if !bad.contains(&m) {
                        bad.push(m);
                    }
                }
            }
            if std::env::var_os("PLUMB_PROFILE").is_some() {
                crate::say!("  pass {}: {} nets overlap, price {:.1}", self.iterations, bad.len(), self.router.pres);
            }
            if bad.is_empty() {
                return (st, failed, true);
            }
            if bad.len() < best {
                (best, best_at) = (bad.len(), pass);
            }
            let capped = self.router.pres >= self.router.par.pres_cap as f32;
            if capped && pass - best_at >= stall {
                crate::say!("negotiation stalled: {} nets still overlap, the fewest was {} at pass {}; routing the rest without overlaps", bad.len(), best, best_at + 1);
                for &j in &bad {
                    routes[j] = NetRoute::default();
                }
                queue = self.order.iter().copied().filter(|i| bad.contains(i)).collect();
                break;
            }
            // take the overlapping nets out: locally while that is the cheaper way
            let reach = self.reach();
            let area: usize = bad.iter().filter_map(|&j| self.region_of(&routes[j], reach)).map(|b| (b[2] - b[0] + 1) * (b[3] - b[1] + 1)).sum();
            if area < self.router.grid.n / 2 {
                for &j in &bad {
                    crate::prof::time("negotiate: take out", || self.take_out(&mut st, j, routes));
                }
            } else {
                for &j in &bad {
                    routes[j] = NetRoute::default();
                }
                crate::prof::time("negotiate: rebuild", || self.rebuild_into(&mut st, routes));
            }
            failed.retain(|i| !bad.contains(i));
            for &j in &bad {
                lost[j] += 1;
            }
            queue = self.order.iter().copied().filter(|i| bad.contains(i)).collect();
            if losers_first {
                queue.sort_by_key(|&i| std::cmp::Reverse(lost[i]));        // stable: ties keep the usual order
            }
            self.router.pres = (self.router.pres * self.router.par.pres_growth as f32).min(self.router.par.pres_cap as f32);
        }
        // no agreement in time: keep what is legal and route the rest without overlaps
        self.rebuild_into(&mut st, routes);
        for &i in &queue {
            if !self.route_hard(&mut st, i, routes) && !failed.contains(&i) {
                failed.push(i);
            }
        }
        (st, failed, false)
    }
}
