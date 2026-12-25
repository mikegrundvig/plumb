//! The grid search: stamping obstacles into the rasters, flooding a net's
//! copper into connected pieces, and the A* that joins two pieces.

use crate::geom::Shape;
use crate::raster::*;
use std::collections::HashMap;

/// Exact, off-grid ways into pads that one search may use. Each entry is the
/// grid node the stub meets the grid at, what the stub costs (in cells) and
/// which stub it is. `starts` belong to the piece the search leaves from,
/// `goals` to the pieces it may arrive at.
#[derive(Default)]
pub struct StubSet {
    pub starts: Vec<(u32, f32, usize)>,
    pub goals: Vec<(u32, f32, usize)>,
}

/// A path the search found: its grid nodes, source first, and the stubs (if
/// any) that carry it off the grid into a pad at either end.
pub struct Found {
    pub path: Vec<u32>,
    pub start: Option<usize>,
    pub goal: Option<usize>,
}

/// A fit with exactly the margin to spare is a fit. The distance a cell must keep from other
/// copper is taken this much short, mm (a nanometre, KiCad's own unit), so that a cell at exactly
/// that distance is not a tie for rounding to settle: a 0.15 mm track at 0.15 mm clearance between
/// BGA balls 0.47 mm apart has the 0.01 mm margin each side and no more, and was shut out.
const TIE: f64 = 1e-6;

/// Heap entries with this bit are "finish through a stub", not grid nodes.
const VIA_STUB: u32 = 1 << 31;

#[derive(Clone)]
pub struct Params {
    pub margin: f64,
    pub via_cost: f64,
    /// What each size a via is shrunk by costs on top (in mm of track, as `via_cost`): the
    /// class's size wherever there is a way that has room for it.
    pub shrink_cost: f64,
    pub turn_cost: f64,
    /// What a cell held by another net costs at the start (in cells of
    /// track), how fast that grows per pass, and where it stops.
    pub pres0: f64,
    pub pres_growth: f64,
    pub pres_cap: f64,
    /// What a cell gains, for good, each time a net overlaps another near
    /// it, and how near counts (mm).
    pub hist_inc: f64,
    pub hist_radius: f64,
    /// How far from a net's own copper a track may run narrow.
    pub neck_len: f64,
    /// Extra cost per cell of narrow track, so necks stay short.
    pub neck_cost: f64,
    /// What a cell beside a differential partner costs, as a share of 1.
    pub pair_gain: f64,
    /// Pour islands smaller than this (mm2) are not worth a stitch via.
    pub stitch_min_area: f64,
    /// How much the search trusts its estimate of the way still to go: 1 =
    /// always the cheapest path, more = fewer cells looked at for a path at
    /// most that many times dearer.
    pub astar: f64,
    /// Search long connections coarse first (0 = never).
    pub corridor: f64,
    /// In negotiation, nets that have overlapped more often route first.
    pub losers_first: bool,
    /// Passes without a new low, once the price is at its cap, before
    /// negotiation gives up.
    pub stall: usize,
    /// Route each differential pair as one: a centreline wide enough for
    /// both tracks and the gap, split into the two (`--couple 1`).
    pub couple: bool,
}

/// The grid, the costs and the search's scratch memory.
#[derive(Clone)]
pub struct Router {
    pub grid: Grid,
    /// The work this run has done: steps of its searches (cells and blocks taken off the heap).
    /// Not seconds: the same on a busy machine as on an idle one, so what is decided by it
    /// (`tries.rs`: which settings are stopped early) is decided the same everywhere.
    pub work: u64,
    /// The most work this run may do, set by the settings run beside it as they complete the
    /// board; none: no limit.
    pub allow: Option<std::sync::Arc<std::sync::atomic::AtomicU64>>,
    /// Past its allowance: every search from here says no way, and the run's result is thrown away.
    pub stopped: bool,
    pub layers: usize,
    pub par: Params,
    /// Each node's search state, together so a step reads one cache line.
    pub node: Vec<NodeState>,
    /// The search's estimate for each cell, worked out once a search
    /// (`hseen` = the search's epoch when it was).
    pub hval: Vec<f32>,
    pub hseen: Vec<u32>,
    pub comp: Vec<u32>,
    pub comp_seen: Vec<u32>,
    /// Cells where the net being routed may neck down (stamped per net).
    pub neck: Vec<u32>,
    /// How rule lists are laid out (see `Board::rule_layers`), and the kind
    /// of place each cell is, per layer, with which kinds occur at all.
    pub classes: usize,
    pub rule_layers: usize,
    pub rule_places: usize,
    pub place: Vec<Vec<u8>>,
    pub place_used: Vec<Vec<bool>>,
    /// What a step costs in each of the eight directions on each layer
    /// (a layer may prefer tracks to run one way).
    pub dir_cost: Vec<[f32; 8]>,
    /// Whether the net being routed is one the others should make way for:
    /// it pays a quarter of the price for an occupied cell.
    pub favoured: bool,
    /// How many more vias the net being searched may take (a via_count
    /// rule); None = as many as it likes.
    pub via_left: Option<usize>,
    pub no_vias: bool,
    pub via_scale: f32,
    /// The most a track may turn at once, in steps of 45° (a track_angle
    /// rule); 8 = any turn.
    pub turn_max: u8,
    /// Nodes the search may not use this time (see `search`).
    pub banned: Vec<u32>,
    /// The coarse search, and whether the fine one keeps to its corridor.
    pub coarse: crate::coarse::Coarse,
    pub corridor_on: bool,
    /// The kinds of via there are, as (first layer, last layer): the ones
    /// asked for, shortest first, then the through via. `span_for[a][b]` is
    /// the kind used to join layers a and b: the first that reaches both.
    pub spans: Vec<(usize, usize)>,
    pub span_for: Vec<Vec<usize>>,
    /// By via raster: how near (centre to centre, mm) two vias of one net
    /// may stand, by the hole-to-hole rule. A path's own vias are not on the
    /// board while it is searched, so the search keeps them apart itself.
    pub via_gap: Vec<f64>,
    /// By via raster (a class's own size): the rasters of the smaller sizes a via of that
    /// kind may shrink to where it does not fit, largest first. Empty: it may not shrink.
    pub smaller: Vec<Vec<usize>>,
    /// What a track costs per cell on each layer: 1 on the front, more on
    /// the back (it cuts the back pour), much more on an inner plane.
    pub layer_cost: Vec<f32>,
    /// Nodes one pair pitch from the partner of the net being routed: a
    /// track there costs `pair_gain` of the usual, so the two run together.
    pub pair: Vec<u32>,
    pub pair_epoch: u32,
    pub pair_on: bool,
    /// What each node has gained from being fought over.
    pub hist: Vec<f32>,
    pub smear_seen: Vec<u32>,
    pub smear_epoch: u32,
    /// Today's price of a cell another net holds.
    pub pres: f32,
    pub epoch: u32,
    pub comp_epoch: u32,
    pub neck_epoch: u32,
}

/// `Router::via_choice`, given the router's `smaller` alone.
#[inline]
pub fn via_choice(smaller: &[Vec<usize>], legal: &State, rip: Option<&State>, net: u16, r0: usize, c: usize) -> Option<(usize, usize, bool)> {
    let free = |st: &State, r: usize| {
        let v = st.via[r].cells[c];
        v == 0 || v == net
    };
    let small: &[usize] = smaller.get(r0).map(|s| s.as_slice()).unwrap_or(&[]);
    let size = |k: usize| if k == 0 { r0 } else { small[k - 1] };
    let first = (0..=small.len()).find(|&k| free(legal, size(k)))?;
    match rip {
        None => Some((first, size(first), false)),
        Some(r) => match (first..=small.len()).find(|&k| free(r, size(k))) {
            Some(k) => Some((k, size(k), false)),
            None => Some((first, size(first), true)),
        },
    }
}

/// Where a search may use a narrower track than the class width.
#[derive(Clone, Copy)]
pub struct Narrow {
    /// The narrow width's raster.
    pub raster: usize,
    /// Anywhere, not only near the net's own copper.
    pub anywhere: bool,
}

/// A node's state in a search: the search (epoch) that last reached it, the
/// cost so far, the node it came from, and the way it arrived.
#[derive(Clone, Copy)]
pub struct NodeState {
    pub seen: u32,
    pub dist: f32,
    pub prev: u32,
    pub dir: u8,
    /// Steps on the way here since the last change of layer (0: the step here was one; 255:
    /// that many or more, or none). The fine search's alone, as `popped` is.
    pub since: u8,
    /// Taken off the heap and its neighbours tried, since it was last reached.
    pub popped: bool,
}

impl Default for NodeState {
    fn default() -> Self {
        NodeState { seen: 0, dist: 0.0, prev: 0, dir: NO_DIR, since: 255, popped: false }
    }
}

pub const DIRS: [(i32, i32); 8] = [(1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0), (-1, -1), (0, -1), (1, -1)];
pub const NO_DIR: u8 = 255;
/// A piece of copper the search must not aim for.
pub const NOT_A_TARGET: u32 = u32::MAX;

impl Router {
    /// One value out of a rule list: for a class, on a layer, in a kind of
    /// place. A list with just a value per class answers for all of them.
    pub fn rule(&self, list: &[f64], class: usize, layer: usize, place: usize) -> f64 {
        if list.len() <= self.classes {
            list[class]
        } else {
            list[(class * self.rule_layers + layer.min(self.rule_layers - 1)) * self.rule_places + place]
        }
    }

    /// The largest value a rule list holds for a class.
    pub fn rule_max(&self, list: &[f64], class: usize) -> f64 {
        (0..self.rule_layers).flat_map(|l| (0..self.rule_places).map(move |s| (l, s))).map(|(l, s)| self.rule(list, class, l, s)).fold(0.0, f64::max)
    }

    /// Stamp a shape on one layer with the radius each kind of place asks.
    fn stamp_places(&self, cells: &mut [u16], shape: &Shape, layer: usize, owner: u16, radius: &dyn Fn(usize) -> f64) {
        if self.rule_places == 1 {
            self.grid.stamp(cells, shape, radius(0), owner);
            return;
        }
        for place in 0..self.rule_places {
            if self.place_used[layer][place] {
                self.grid.stamp_in(cells, shape, radius(place), owner, Some((&self.place[layer], place as u8)));
            }
        }
    }

    pub fn apply(&self, st: &mut State, o: &Obj) {
        let g = &self.grid;
        let m = self.par.margin - TIE;
        let owner = if o.owner == 0 { BLOCK } else { o.owner };
        let places = self.rule_places;
        for tr in st.track.iter_mut() {
            let (class, pour, zone_clr, extra) = (tr.class, tr.pour, tr.zone_clr, tr.extra);
            let (flat, hw_by) = (tr.hw, &tr.hw_by);
            for l in 0..self.layers {
                if o.layers & (1 << l) == 0 {
                    continue;
                }
                // the track's half width in each kind of place
                let hw = |s: usize| if hw_by.is_empty() { flat } else { hw_by[l.min(self.rule_layers - 1) * places + s] };
                let cells = &mut tr.cells[l];
                match o.kind {
                    Kind::Copper if pour => self.stamp_places(cells, &o.shape, l, owner, &|s| hw(s) + self.rule(&o.rules.clr.zone, class, l, s).max(zone_clr) + extra + m),
                    Kind::Copper => self.stamp_places(cells, &o.shape, l, owner, &|s| hw(s) + self.rule(&o.rules.clr.track, class, l, s) + m),
                    Kind::Hole if pour => self.stamp_places(cells, &o.shape, l, owner, &|s| hw(s) + self.rule(&o.rules.hole.zone, class, l, s) + extra + m),
                    Kind::Hole => self.stamp_places(cells, &o.shape, l, owner, &|s| hw(s) + self.rule(&o.rules.hole.track, class, l, s) + m),
                    // a keepout with an owner keeps out every net but that one
                    Kind::Keepout { tracks, fills, .. } => {
                        if (pour && fills) || (!pour && tracks) {
                            self.stamp_places(cells, &o.shape, l, owner, &|s| hw(s) + m)
                        }
                    }
                    Kind::Drawing => {}
                }
            }
        }
        for vr in st.via.iter_mut() {
            if o.layers & vr.mask == 0 {
                continue;
            }
            let (class, mask) = (vr.class, vr.mask);
            let (flat, size_by) = ((vr.r, vr.drill), &vr.size_by);
            // the via's radius and drill in each kind of place
            let size = |s: usize| if size_by.is_empty() { flat } else { size_by[s] };
            let r_most = size_by.iter().map(|v| v.0).fold(flat.0, f64::max);
            if let Kind::Keepout { vias, .. } = o.kind {
                if vias {
                    let first = (0..self.layers).find(|l| mask & (1 << l) != 0).unwrap_or(0);
                    self.stamp_places(&mut vr.cells, &o.shape, first, owner, &|s| size(s).0 + m)
                }
                continue;
            }
            // a via stands on every layer of its span: each layer the object is on has its say
            for l in 0..self.layers {
                if o.layers & mask & (1 << l) == 0 {
                    continue;
                }
                match o.kind {
                    // the via's copper clear of this copper, and its hole clear of it by the hole rule
                    Kind::Copper => {
                        self.stamp_places(&mut vr.cells, &o.shape, l, owner, &|s| (size(s).0 + self.rule(&o.rules.clr.via, class, l, s)).max(size(s).1 / 2.0 + self.rule(&o.rules.hole.via, class, l, s)) + m);
                        // a rule that holds inside one net keeps even its own vias off
                        let own = (r_most + o.rules.own_via).max(flat.1 / 2.0 + o.rules.own_hole_via);
                        if o.owner != 0 && (o.rules.own_via > 0.0 || o.rules.own_hole_via > 0.0) {
                            g.stamp(&mut vr.cells, &o.shape, own + m, BLOCK);
                        }
                    }
                    Kind::Hole => {
                        self.stamp_places(&mut vr.cells, &o.shape, l, owner, &|s| size(s).0 + self.rule(&o.rules.hole.via, class, l, s) + m);
                        self.stamp_places(&mut vr.cells, &o.shape, l, BLOCK, &|s| size(s).1 / 2.0 + self.rule(&o.rules.h2h, class, l, s) + m);
                        if o.owner != 0 && o.rules.own_hole_via > 0.0 {
                            g.stamp(&mut vr.cells, &o.shape, r_most + o.rules.own_hole_via + m, BLOCK);
                        }
                    }
                    Kind::Drawing => self.stamp_places(&mut vr.cells, &o.shape, l, BLOCK, &|s| (size(s).0 + self.rule(&o.rules.clr.via, class, l, s)).max(size(s).1 / 2.0 + self.rule(&o.rules.hole.via, class, l, s)) + m),
                    Kind::Keepout { .. } => {}
                }
            }
        }
        if o.kind == Kind::Copper && o.owner != 0 {
            for l in 0..self.layers {
                if o.layers & (1 << l) != 0 {
                    g.stamp_core(&mut st.core[l], &o.shape, o.owner);
                }
            }
            for l in 0..self.layers.saturating_sub(1) {
                if o.joins & (1 << l) != 0 && o.joins & (1 << (l + 1)) != 0 {
                    g.stamp(&mut st.link[l], &o.shape, 0.0, o.owner);
                }
            }
        }
    }

    /// Flood the net's copper into connected pieces. Returns the nodes
    /// (layer * n + cell) of each piece; `self.comp` holds each node's piece
    /// number (1-based) until the next call.
    pub fn components(&mut self, st: &State, net: u16, boxes: &[[f64; 4]]) -> Vec<Vec<u32>> {
        self.comp_epoch += 1;
        let ep = self.comp_epoch;
        let n = self.grid.n;
        let mut out: Vec<Vec<u32>> = Vec::new();
        let mut stack: Vec<u32> = Vec::new();
        for bb in boxes {
            let (xa, ya, xb, yb) = self.grid.span(*bb, self.grid.g);
            for l in 0..self.layers {
                for y in ya..=yb {
                    for x in xa..=xb {
                        let c = y * self.grid.w + x;
                        let node = l * n + c;
                        if st.core[l][c] != net || self.comp_seen[node] == ep {
                            continue;
                        }
                        let id = out.len() as u32 + 1;
                        let mut nodes = Vec::new();
                        // a row at a time: the run of the net's cells through the seed,
                        // then a seed for each run touching it in the rows above and below
                        // (diagonals included) and on the layers its barrels reach
                        stack.push(node as u32);
                        let gw = self.grid.w;
                        while let Some(seed) = stack.pop() {
                            let (sl, sc) = (seed as usize / n, seed as usize % n);
                            if self.comp_seen[sl * n + sc] == ep {
                                continue;
                            }
                            let row = &st.core[sl];
                            let (y, x) = (sc / gw, sc % gw);
                            let base = y * gw;
                            let (mut x0, mut x1) = (x, x);
                            while x0 > 0 && row[base + x0 - 1] == net && self.comp_seen[sl * n + base + x0 - 1] != ep {
                                x0 -= 1;
                            }
                            while x1 + 1 < gw && row[base + x1 + 1] == net && self.comp_seen[sl * n + base + x1 + 1] != ep {
                                x1 += 1;
                            }
                            for xx in x0..=x1 {
                                let nn = sl * n + base + xx;
                                self.comp_seen[nn] = ep;
                                self.comp[nn] = id;
                                nodes.push(nn as u32);
                            }
                            let (lo, hi) = (x0.saturating_sub(1), (x1 + 1).min(gw - 1));
                            for ny in [y.wrapping_sub(1), y + 1] {
                                if ny >= self.grid.h {
                                    continue;
                                }
                                let nb = ny * gw;
                                let mut in_run = false;
                                for xx in lo..=hi {
                                    let nn = sl * n + nb + xx;
                                    if row[nb + xx] == net && self.comp_seen[nn] != ep {
                                        if !in_run {
                                            stack.push(nn as u32);
                                            in_run = true;
                                        }
                                    } else {
                                        in_run = false;
                                    }
                                }
                            }
                            // along the net's barrels, up and down, past layers
                            // where it has no copper at this spot
                            for xx in x0..=x1 {
                                let cc = base + xx;
                                let mut l2 = sl;
                                while l2 + 1 < self.layers && st.link[l2][cc] == net {
                                    l2 += 1;
                                    let nn = l2 * n + cc;
                                    if st.core[l2][cc] == net && self.comp_seen[nn] != ep {
                                        stack.push(nn as u32);
                                    }
                                }
                                let mut l2 = sl;
                                while l2 > 0 && st.link[l2 - 1][cc] == net {
                                    l2 -= 1;
                                    let nn = l2 * n + cc;
                                    if st.core[l2][cc] == net && self.comp_seen[nn] != ep {
                                        stack.push(nn as u32);
                                    }
                                }
                            }
                        }
                        out.push(nodes);
                    }
                }
            }
        }
        #[cfg(debug_assertions)]
        self.check_components(st, net, &out);
        out
    }

    /// Debug builds: the pieces found are exactly those of a plain search
    /// over the same cells (8 neighbours on a layer, barrels between layers).
    #[cfg(debug_assertions)]
    fn check_components(&self, st: &State, net: u16, out: &[Vec<u32>]) {
        let n = self.grid.n;
        let (w, h) = (self.grid.w as i32, self.grid.h as i32);
        for piece in out {
            let mut seen: std::collections::HashSet<u32> = std::collections::HashSet::new();
            let mut stack = vec![piece[0]];
            seen.insert(piece[0]);
            while let Some(cur) = stack.pop() {
                let (cl, cc) = (cur as usize / n, cur as usize % n);
                let (cx, cy) = ((cc % self.grid.w) as i32, (cc / self.grid.w) as i32);
                let mut next: Vec<usize> = Vec::new();
                for (dx, dy) in DIRS {
                    let (nx, ny) = (cx + dx, cy + dy);
                    if nx >= 0 && ny >= 0 && nx < w && ny < h {
                        next.push(cl * n + (ny * w + nx) as usize);
                    }
                }
                let mut l2 = cl;
                while l2 + 1 < self.layers && st.link[l2][cc] == net {
                    l2 += 1;
                    next.push(l2 * n + cc);
                }
                let mut l2 = cl;
                while l2 > 0 && st.link[l2 - 1][cc] == net {
                    l2 -= 1;
                    next.push(l2 * n + cc);
                }
                for nn in next {
                    if st.core[nn / n][nn % n] == net && seen.insert(nn as u32) {
                        stack.push(nn as u32);
                    }
                }
            }
            let mine: std::collections::HashSet<u32> = piece.iter().copied().collect();
            assert!(mine == seen, "a piece found by rows differs from the plain search: {} cells against {}", mine.len(), seen.len());
        }
    }

    /// Stamp the cells within `neck_len` of these boxes as the place where
    /// the next searches may neck down.
    pub fn mark_neck(&mut self, boxes: &[([f64; 4], u32)], len: f64) {
        self.neck_epoch += 1;
        let n = self.grid.n;
        for (bb, layers) in boxes {
            let (xa, ya, xb, yb) = self.grid.span(*bb, len);
            for l in (0..self.layers).filter(|l| layers & (1 << l) != 0) {
                for y in ya..=yb {
                    for x in xa..=xb {
                        self.neck[l * n + y * self.grid.w + x] = self.neck_epoch;
                    }
                }
            }
        }
    }

    /// Mark the nodes one `pitch` from these tracks (layer, from, to) as the
    /// place for the net about to be routed; none = no partner.
    pub fn mark_pair(&mut self, tracks: &[(usize, [f64; 2], [f64; 2])], pitches: &[f64]) {
        self.pair_epoch += 1;
        self.pair_on = !tracks.is_empty();
        let n = self.grid.n;
        for &(l, a, b) in tracks {
            let pitch = pitches.get(l).copied().unwrap_or(0.0);
            let shape = crate::geom::Shape::Seg(a, b, 0.0);
            let (xa, ya, xb, yb) = self.grid.span(shape.bbox(), pitch + self.grid.g);
            for y in ya..=yb {
                for x in xa..=xb {
                    let c = y * self.grid.w + x;
                    if (shape.dist(self.grid.center(c)) - pitch).abs() <= self.grid.g * 0.6 {
                        self.pair[l * n + c] = self.pair_epoch;
                    }
                }
            }
        }
    }

    /// Raise the history of every node within `hist_radius` of this cell
    /// (on its layer, or on all layers for a via), once per smear epoch.
    pub fn smear(&mut self, l: usize, c: usize, all_layers: bool, by: f32) {
        let n = self.grid.n;
        let r = (self.par.hist_radius / self.grid.g).ceil() as i32;
        let (cx, cy) = ((c % self.grid.w) as i32, (c / self.grid.w) as i32);
        for dy in -r..=r {
            for dx in -r..=r {
                let (x, y) = (cx + dx, cy + dy);
                if dx * dx + dy * dy > r * r || x < 0 || y < 0 || x >= self.grid.w as i32 || y >= self.grid.h as i32 {
                    continue;
                }
                let cell = y as usize * self.grid.w + x as usize;
                for layer in 0..self.layers {
                    if !all_layers && layer != l {
                        continue;
                    }
                    let node = layer * n + cell;
                    if self.smear_seen[node] != self.smear_epoch {
                        self.smear_seen[node] = self.smear_epoch;
                        self.hist[node] += by;
                    }
                }
            }
        }
    }

    /// The via a net takes at cell `c`, of the kind whose raster at the class's size is `r0`:
    /// the class's size where that fits on `legal`, else the largest of the smaller sizes
    /// that does (`smaller`). Where the routed board `rip` has another net in that one's way
    /// and a smaller size is in nobody's, the smaller one. Returns how many sizes down it
    /// is, its raster, and whether another net is in its way; None where no size fits.
    /// (A smaller via fits wherever a larger one does, and whatever fits on the routed board
    /// fits on the bare one.)
    #[inline]
    pub fn via_choice(&self, legal: &State, rip: Option<&State>, net: u16, r0: usize, c: usize) -> Option<(usize, usize, bool)> {
        via_choice(&self.smaller, legal, rip, net, r0, c)
    }

    /// May a track centre of this net sit in this cell: at the class width,
    /// or at the narrow width where necking is allowed.
    pub fn cell_ok(&self, st: &State, net: u16, l: usize, c: usize, ti: usize, narrow: Option<Narrow>) -> bool {
        let v = st.track[ti].cells[l][c];
        if v == 0 || v == net {
            return true;
        }
        match narrow {
            Some(nr) => {
                let u = st.track[nr.raster].cells[l][c];
                (u == 0 || u == net) && (nr.anywhere || self.neck[l * self.grid.n + c] == self.neck_epoch)
            }
            None => false,
        }
    }

    /// Has this run done more work than the settings run beside it allow? Once it has, it stays
    /// so: its searches say no way, it ends soon, and its result is thrown away (`tries.rs`).
    pub fn past_allowance(&mut self) -> bool {
        if !self.stopped {
            if let Some(a) = &self.allow {
                self.stopped = self.work > a.load(std::sync::atomic::Ordering::Relaxed);
            }
        }
        self.stopped
    }

    /// A* from one piece of a net to any other piece (as left in `self.comp`
    /// by `components`). `legal` says where a track may go. When `rip` is
    /// given, `legal` is the board with no signals routed, and cells that
    /// the routed board `rip` forbids cost extra, as do cells with a history
    /// of being fought over. Returns the nodes of the path, source first.
    ///
    /// Under a via budget (`via_left`) a path that takes more new vias than
    /// are left is searched again with vias made dear, then with none.
    ///
    /// A run past its allowance of work searches no more (`past_allowance`).
    #[allow(clippy::too_many_arguments)]
    pub fn search(&mut self, legal: &State, cur: &State, rip: Option<&State>, net: u16, ti: usize, narrow: Option<Narrow>, vis: &[usize], src: &[u32], src_id: u32, others: &[Vec<u32>], stubs: &StubSet) -> Option<Found> {
        if self.past_allowance() {
            return None;
        }
        let n = self.grid.n;
        if self.turn_max < 4 {
            // The search keeps one way of arriving per cell, so now and then a
            // path comes out with a turn the rule forbids (the cell was first
            // reached one way, then more cheaply another). Close the cell where
            // it happens and search again.
            self.banned.clear();
            for _ in 0..40 {
                let found = self.search_budget(legal, cur, rip, net, ti, narrow, vis, src, src_id, others, stubs)?;
                // the way each step runs; a change of layer starts afresh (KiCad
                // does not measure the turn through a via)
                let mut last: Option<i32> = None;
                let mut sharp = None;
                for w in found.path.windows(2) {
                    let (ca, cb) = (w[0] as usize % n, w[1] as usize % n);
                    if w[0] as usize / n != w[1] as usize / n {
                        last = None;
                        continue;
                    }
                    let d = ((cb % self.grid.w) as i32 - (ca % self.grid.w) as i32, (cb / self.grid.w) as i32 - (ca / self.grid.w) as i32);
                    let k = DIRS.iter().position(|x| *x == d).unwrap_or(0) as i32;
                    if let Some(k0) = last {
                        if (k0 - k).abs().min(8 - (k0 - k).abs()) > self.turn_max as i32 {
                            sharp = Some(w[0]);
                            break;
                        }
                    }
                    last = Some(k);
                }
                match sharp {
                    None => {
                        self.banned.clear();
                        return Some(found);
                    }
                    Some(node) => self.banned.push(node),
                }
            }
            self.banned.clear();
            return None;
        }
        self.search_budget(legal, cur, rip, net, ti, narrow, vis, src, src_id, others, stubs)
    }

    #[allow(clippy::too_many_arguments)]
    fn search_budget(&mut self, legal: &State, cur: &State, rip: Option<&State>, net: u16, ti: usize, narrow: Option<Narrow>, vis: &[usize], src: &[u32], src_id: u32, others: &[Vec<u32>], stubs: &StubSet) -> Option<Found> {
        let Some(left) = self.via_left else {
            return self.search_once(legal, cur, rip, net, ti, narrow, vis, src, src_id, others, stubs);
        };
        let n = self.grid.n;
        let tries: &[(f32, bool)] = if left == 0 { &[(1.0, true)] } else { &[(1.0, false), (20.0, false), (1.0, true)] };
        let mut out = None;
        for &(scale, none) in tries {
            self.via_scale = scale;
            self.no_vias = none;
            let found = self.search_once(legal, cur, rip, net, ti, narrow, vis, src, src_id, others, stubs);
            if let Some(f) = found {
                let new_vias = f.path.windows(2).filter(|w| w[0] as usize / n != w[1] as usize / n && !cur.linked(net, w[0] as usize / n, w[1] as usize / n, w[0] as usize % n)).count();
                if new_vias <= left {
                    out = Some(f);
                    break;
                }
            }
        }
        self.via_scale = 1.0;
        self.no_vias = false;
        out
    }

    /// A long connection is searched on the coarse grid first and the fine
    /// search kept to a corridor round that path (see coarse.rs): 0.8 mm
    /// either side, then 3.2 mm, then the whole board.
    #[allow(clippy::too_many_arguments)]
    fn search_once(&mut self, legal: &State, cur: &State, rip: Option<&State>, net: u16, ti: usize, narrow: Option<Narrow>, vis: &[usize], src: &[u32], src_id: u32, others: &[Vec<u32>], stubs: &StubSet) -> Option<Found> {
        use crate::coarse::Corridor;
        if self.par.corridor == 0.0 {
            return self.search_fine(legal, cur, rip, net, ti, narrow, vis, src, src_id, others, stubs);
        }
        match crate::prof::time("search: coarse", || self.coarse_path(legal, cur, rip, net, ti, narrow, vis, src, src_id, others, stubs)) {
            Corridor::Skip => return self.search_fine(legal, cur, rip, net, ti, narrow, vis, src, src_id, others, stubs),
            Corridor::NoWay => {
                crate::prof::count("search: no way (coarse says)", 1);
                return None;
            }
            Corridor::Found => {}
        }
        for radius in [4, 16] {
            self.mark_corridor(radius);
            self.corridor_on = true;
            let found = self.search_fine(legal, cur, rip, net, ti, narrow, vis, src, src_id, others, stubs);
            self.corridor_on = false;
            if found.is_some() {
                return found;
            }
            crate::prof::count(if radius == 4 { "search: corridor 4 missed" } else { "search: corridor 16 missed" }, 1);
        }
        self.search_fine(legal, cur, rip, net, ti, narrow, vis, src, src_id, others, stubs)
    }

    #[allow(clippy::too_many_arguments)]
    fn search_fine(&mut self, legal: &State, cur: &State, rip: Option<&State>, net: u16, ti: usize, narrow: Option<Narrow>, vis: &[usize], src: &[u32], src_id: u32, others: &[Vec<u32>], stubs: &StubSet) -> Option<Found> {
        self.epoch += 1;
        let ep = self.epoch;
        let n = self.grid.n;
        let gw = self.grid.w;
        let w = gw as i32;
        let h = self.grid.h as i32;
        let tr = &legal.track[ti];
        let neck: &[u32] = &self.neck;
        let nep = self.neck_epoch;
        let allowed = |s: &State, l: usize, c: usize| -> bool {
            let v = s.track[ti].cells[l][c];
            if v == 0 || v == net {
                return true;
            }
            match narrow {
                Some(nr) => {
                    let u = s.track[nr.raster].cells[l][c];
                    (u == 0 || u == net) && (nr.anywhere || neck[l * n + c] == nep)
                }
                None => false,
            }
        };
        let ok = |l: usize, c: usize| allowed(legal, l, c);
        let pres = if self.favoured { self.pres / 4.0 } else { self.pres };
        let hist: &[f32] = &self.hist;
        let neck_cost = self.par.neck_cost as f32;
        let extra = |l: usize, c: usize| -> f32 {
            let thin = if tr.cells[l][c] == 0 || tr.cells[l][c] == net { 0.0 } else { neck_cost };
            match rip {
                Some(r) => thin + hist[l * n + c] + if allowed(r, l, c) { 0.0 } else { pres },
                None => thin,
            }
        };

        // A box around each other piece, for the heuristic: the distance to
        // the nearest box. (One box round them all made a many-pad net's
        // search a flood of the board.) Past 48 pieces, nearby boxes are merged.
        let mut boxes: Vec<[i32; 4]> = others
            .iter()
            .filter(|p| !p.is_empty())
            .map(|piece| {
                let mut b = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
                for &node in piece {
                    let c = node as usize % n;
                    let (x, y) = ((c % gw) as i32, (c / gw) as i32);
                    b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
                }
                b
            })
            .collect();
        for &(node, _, _) in &stubs.goals {
            let c = node as usize % n;
            let (x, y) = ((c % gw) as i32, (c / gw) as i32);
            boxes.push([x, y, x, y]);
        }
        while boxes.len() > 48 {
            // merge the pair whose joined box grows least
            boxes.sort_by_key(|b| (b[0], b[1]));
            let mut best = (i64::MAX, 0usize);
            for k in 0..boxes.len() - 1 {
                let (a, b) = (boxes[k], boxes[k + 1]);
                let joined = [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])];
                let area = |q: [i32; 4]| (q[2] - q[0] + 1) as i64 * (q[3] - q[1] + 1) as i64;
                let grow = area(joined) - area(a) - area(b);
                if grow < best.0 {
                    best = (grow, k);
                }
            }
            let (a, b) = (boxes[best.1], boxes.remove(best.1 + 1));
            boxes[best.1] = [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])];
        }
        // a box inside another is never the nearer of the two, so it is not asked (a pad's stub
        // goals are points inside its own piece's box: a two-pad net had a box and a point or
        // more for every cell's estimate); the estimate is the same
        let all = boxes.clone();
        let mut k = 0;
        boxes.retain(|b| {
            k += 1;
            !all.iter().enumerate().any(|(j, o)| j != k - 1 && o[0] <= b[0] && o[1] <= b[1] && o[2] >= b[2] && o[3] >= b[3] && (o != b || j < k - 1))
        });
        let pair: &[u32] = &self.pair;
        let (pair_epoch, pair_on) = (self.pair_epoch, self.pair_on);
        let gain = self.par.pair_gain as f32;
        let cheapest = if pair_on { gain } else { 1.0 };
        // The estimate's weight (--astar). 1 = the cheapest path. Tried
        // 2026-11-27: 1.001 (to break ties toward the goal) cost little in
        // cells but stopped the carrier's negotiation settling (60 passes
        // instead of 10); 1.2-2 opened more cells, not fewer, because a
        // greedy search dives into congestion and has to back out.
        let lean = self.par.astar as f32;
        // the estimate, worked out once per cell this search (it was nine times a
        // popped cell over up to 48 boxes: a pop's check and every neighbour's push)
        let mut hval = std::mem::take(&mut self.hval);
        let mut hseen = std::mem::take(&mut self.hseen);
        if hval.len() != n {
            hval = vec![0.0; n];
            hseen = vec![0; n];
        }
        let estimate = |c: usize| -> f32 {
            let (x, y) = ((c % gw) as i32, (c / gw) as i32);
            let mut best = f32::MAX;
            for b in &boxes {
                let dx = (b[0] - x).max(x - b[2]).max(0) as f32;
                let dy = (b[1] - y).max(y - b[3]).max(0) as f32;
                best = best.min(dx.max(dy) + 0.4142 * dx.min(dy));
            }
            // beside a partner a cell costs less than 1, and the estimate must not overshoot
            if best == f32::MAX { 0.0 } else { best * cheapest * lean }
        };
        let mut heur = |c: usize| -> f32 {
            if hseen[c] != ep {
                hseen[c] = ep;
                hval[c] = estimate(c);
            }
            hval[c]
        };

        let mut heap = crate::heap::MinHeap::new();
        for &node in src {
            let (l, c) = (node as usize / n, node as usize % n);
            if !ok(l, c) {
                continue;
            }
            self.node[node as usize] = NodeState { seen: ep, dist: 0.0, prev: u32::MAX, dir: NO_DIR, since: 255, popped: false };
            heap.push(heur(c), node);
        }
        // a stub lets the path begin at a pad's exact centre and join the grid here
        let mut start_at: HashMap<u32, usize> = HashMap::new();
        for &(node, cost, idx) in &stubs.starts {
            let (l, c) = (node as usize / n, node as usize % n);
            if !ok(l, c) || self.node[node as usize].seen == ep {
                continue;
            }
            self.node[node as usize] = NodeState { seen: ep, dist: cost, prev: u32::MAX, dir: NO_DIR, since: 255, popped: false };
            heap.push(cost + heur(c), node);
            start_at.insert(node, idx);
        }
        let mut goal_at: HashMap<u32, Vec<(f32, usize)>> = HashMap::new();
        for &(node, cost, idx) in &stubs.goals {
            goal_at.entry(node).or_default().push((cost, idx));
        }
        // (the nodes that have a stub goal, in order: asked at every pop, and a hash of the node
        // for each was a twentieth of the search's time for the few pops that are one)
        let mut goal_nodes: Vec<u32> = goal_at.keys().copied().collect();
        goal_nodes.sort_unstable();
        let mut stub_goals: Vec<(u32, usize)> = Vec::new();
        let mut goal_stub = None;
        let via_cost = (self.par.via_cost / self.grid.g) as f32 * self.via_scale;
        let shrink_cost = (self.par.shrink_cost / self.grid.g) as f32;
        let turn = self.par.turn_cost as f32;
        let mut goal = None;
        let (corr_on, corr, corr_w, corr_ep) = (self.corridor_on, &self.coarse.corridor, self.coarse.w, self.coarse.corridor_epoch);
        // Each node keeps how many steps back its way last changed layer (`since`), so that the look
        // back along the way for a layer change too near a new via (below) is made only where
        // there is one to find: it was made at every pop, up to twice the reach in steps, a
        // fourteenth of a run's time (2026-12-05).
        //
        // A node's `since` is never more than the truth of the way it now has, and the look is
        // left out only where `since` says no layer change is in reach, so leaving it out is
        // always right. What could break that: a node reached again more cheaply after its
        // neighbours were tried from it (two sums a rounding apart do it often), by a way whose
        // last layer change is nearer than the old way's: the nodes after it would then say more
        // than the truth. From the first time that happens in a search the look is made every
        // time, as before. (A cheaper way whose layer change is no nearer leaves them saying
        // the truth or less.)
        let mut reopened = false;
        let mut popped = 0u64;
        while let Some((f, node)) = heap.pop() {
            popped += 1;
            if node & VIA_STUB != 0 {
                let (at, idx) = stub_goals[(node & !VIA_STUB) as usize];
                goal = Some(at);
                goal_stub = Some(idx);
                break;
            }
            let u = node as usize;
            let (l, c) = (u / n, u % n);
            let d = self.node[u].dist;
            if f > d + heur(c) + 1e-3 {
                continue;
            }
            if self.comp_seen[u] == self.comp_epoch && self.comp[u] != src_id && self.comp[u] != NOT_A_TARGET {
                goal = Some(node);
                break;
            }
            self.node[u].popped = true;
            let since_here = self.node[u].since;
            if let Some(list) = goal_nodes.binary_search(&node).ok().and_then(|_| goal_at.get(&node)) {
                for &(cost, idx) in list {
                    stub_goals.push((node, idx));
                    heap.push(d + cost, VIA_STUB | (stub_goals.len() - 1) as u32);
                }
            }
            let (cx, cy) = ((c % gw) as i32, (c / gw) as i32);
            let lf = self.layer_cost[l];
            // This layer's part of each raster the eight neighbours are asked of, found once a pop
            // (`ok` and `extra` below, written out: they found each raster's layer again for every
            // neighbour; the same tests and the same sums in the same order).
            let lt: &[u16] = &tr.cells[l];
            let rt: Option<&[u16]> = rip.map(|r| r.track[ti].cells[l].as_slice());
            let ln: Option<&[u16]> = narrow.map(|nr| legal.track[nr.raster].cells[l].as_slice());
            let rn: Option<&[u16]> = match (rip, narrow) {
                (Some(r), Some(nr)) => Some(r.track[nr.raster].cells[l].as_slice()),
                _ => None,
            };
            let anywhere = narrow.map_or(false, |nr| nr.anywhere);
            let (hl, nl, pl) = (&hist[l * n..(l + 1) * n], &neck[l * n..(l + 1) * n], &pair[l * n..(l + 1) * n]);
            let dc = self.dir_cost[l];
            let here_dir = self.node[u].dir;
            // may a narrow track of the net stand in this cell of that raster?
            let necked = |cells: &[u16], nc: usize| {
                let q = cells[nc];
                (q == 0 || q == net) && (anywhere || nl[nc] == nep)
            };
            for (k, (dx, dy)) in DIRS.iter().enumerate() {
                let (nx, ny) = (cx + dx, cy + dy);
                if nx < 0 || ny < 0 || nx >= w || ny >= h {
                    continue;
                }
                let nc = (ny * w + nx) as usize;
                if corr_on && corr[(ny as usize / crate::coarse::K) * corr_w + nx as usize / crate::coarse::K] != corr_ep {
                    continue;
                }
                let wide = lt[nc] == 0 || lt[nc] == net;
                if !wide && !ln.map_or(false, |cells| necked(cells, nc)) {
                    continue;
                }
                if self.turn_max < 4 {
                    if here_dir != NO_DIR {
                        let turn = (here_dir as i32 - k as i32).abs();
                        if turn.min(8 - turn) > self.turn_max as i32 {
                            continue;
                        }
                    }
                    if !self.banned.is_empty() && self.banned.contains(&((l * n + nc) as u32)) {
                        continue;
                    }
                }
                let step = if dx * dy != 0 { 1.4142 } else { 1.0 };
                let bend = if here_dir != NO_DIR && here_dir != k as u8 { turn } else { 0.0 };
                let v = l * n + nc;
                let beside = if pair_on && pl[nc] == pair_epoch { gain } else { 1.0 };
                let thin = if wide { 0.0 } else { neck_cost };
                let more = match rt {
                    Some(rt) => thin + hl[nc] + if rt[nc] == 0 || rt[nc] == net || rn.map_or(false, |cells| necked(cells, nc)) { 0.0 } else { pres },
                    None => thin,
                };
                let nd = d + step * lf * beside * dc[k] + bend + more;
                if self.node[v].seen != ep || nd < self.node[v].dist {
                    let since = since_here.saturating_add(1);
                    reopened |= self.node[v].seen == ep && self.node[v].popped && since < self.node[v].since;
                    self.node[v] = NodeState { seen: ep, dist: nd, prev: node, dir: k as u8, since, popped: false };
                    heap.push(nd + heur(nc), v as u32);
                }
            }
            // change layer: nearly free along the net's own barrels, else a via
            // of the kind that joins the two layers
            for l2 in 0..self.layers {
                if l2 == l || !ok(l2, c) {
                    continue;
                }
                let step = if cur.linked(net, l, l2, c) {
                    0.5
                } else {
                    if self.no_vias {
                        continue;
                    }
                    // (its class's size, or a smaller one where that does not fit and it may shrink)
                    let Some((down, raster, fought)) = self.via_choice(legal, rip, net, vis[self.span_for[l][l2]], c) else {
                        continue;
                    };
                    // not within the hole rule of a layer change earlier on this path
                    // (CM5: two vias 0.39 mm apart, a 0.35 mm step between them)
                    let gap = self.via_gap.get(raster).copied().unwrap_or(0.0);
                    let reach = (gap / self.grid.g).ceil() as usize + 2;
                    let here = self.grid.center(c);
                    let (mut at, mut back) = (node, 0);
                    let mut close = false;
                    // (no change of layer within the steps looked back over: nothing to find)
                    let look = reopened || (since_here as usize) < reach * 2;
                    while look && back < reach * 2 && self.node[at as usize].prev != u32::MAX {
                        let before = self.node[at as usize].prev;
                        if before as usize / n != at as usize / n {
                            let p = self.grid.center(at as usize % n);
                            if ((p[0] - here[0]).powi(2) + (p[1] - here[1]).powi(2)).sqrt() < gap {
                                close = true;
                                break;
                            }
                        }
                        at = before;
                        back += 1;
                    }
                    if close {
                        continue;
                    }
                    via_cost + down as f32 * shrink_cost + if fought { pres * 6.0 } else { 0.0 }
                };
                let nd = d + step + extra(l2, c);
                let v = l2 * n + c;
                if self.node[v].seen != ep || nd < self.node[v].dist {
                    reopened |= self.node[v].seen == ep && self.node[v].popped && self.node[v].since > 0;
                    self.node[v] = NodeState { seen: ep, dist: nd, prev: node, dir: NO_DIR, since: 0, popped: false };
                    heap.push(nd + heur(c), v as u32);
                }
            }
        }
        self.hval = hval;
        self.hseen = hseen;
        crate::prof::count("search: nodes popped", popped);
        self.work += popped;
        if goal.is_none() {
            crate::prof::count("search: no way (searches)", 1);
            crate::prof::count("search: no way (nodes popped)", popped);
        } else if popped > 1_000_000 {
            crate::prof::count("search: over 1M popped (searches)", 1);
            crate::prof::count("search: over 1M popped (nodes)", popped);
        }
        let mut path = vec![goal?];
        while self.node[*path.last().unwrap() as usize].prev != u32::MAX {
            path.push(self.node[*path.last().unwrap() as usize].prev);
        }
        path.reverse();
        let start = start_at.get(&path[0]).copied();
        Some(Found { path, start, goal: goal_stub })
    }
}
