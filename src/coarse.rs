//! A coarse search first, to keep the fine one to a corridor.
//!
//! On a 0.05 mm grid a connection across a large board makes A* open
//! millions of cells: every cell whose cost so far plus the straight-line
//! estimate is under the path's real cost, and congestion makes that real
//! cost well over the straight line. (interf_u, a plain two-layer board of
//! 116 x 108 mm: 2.1 million cells per long connection, 2026-11-27.)
//!
//! So a long connection is first searched on blocks of K x K cells. A block
//! is open if any of its cells is, and costs what its cheapest open cell
//! costs, so anything the fine grid can do the coarse one can too: if the
//! coarse search finds no way, there is none. Its path, widened, is the
//! corridor the fine search keeps to; if the fine search finds nothing in
//! it, a wider corridor, then the whole board.

use crate::raster::State;
use crate::search::*;


/// Cells per block side.
pub const K: usize = 4;
/// Connections shorter than this many cells are searched fine at once.
const SHORT: i32 = 120;

pub enum Corridor {
    /// Too short to bother: search the whole board.
    Skip,
    /// The coarse grid has no way: neither has the fine one.
    NoWay,
    /// `Router::c_path` holds the coarse path.
    Found,
}

/// The coarse search's scratch memory.
#[derive(Default, Clone)]
pub struct Coarse {
    pub w: usize,
    pub h: usize,
    pub n: usize,
    epoch: u32,
    seen: Vec<u32>,
    dist: Vec<f32>,
    prev: Vec<u32>,
    /// Per block and layer, worked out once a search: open (any cell a
    /// track may use) and the cheapest open cell's extra cost.
    info_seen: Vec<u32>,
    open: Vec<bool>,
    cheap: Vec<f32>,
    /// A cell of the block lies one pitch from the differential partner.
    beside: Vec<bool>,
    target: Vec<u32>,
    /// The estimate for each block (the same on every layer), worked out once a search.
    hseen: Vec<u32>,
    hval: Vec<f32>,
    /// The coarse path, blocks (layer * n + block), and the corridor around it.
    pub path: Vec<u32>,
    pub corridor: Vec<u32>,
    pub corridor_epoch: u32,
}

impl Router {
    /// The coarse path for a connection from `src` to any of `others` (or a
    /// stub goal), with the same rules and prices as the fine search.
    #[allow(clippy::too_many_arguments)]
    pub fn coarse_path(&mut self, legal: &State, cur: &State, rip: Option<&State>, net: u16, ti: usize, narrow: Option<Narrow>, vis: &[usize], src: &[u32], src_id: u32, others: &[Vec<u32>], stubs: &StubSet) -> Corridor {
        let n = self.grid.n;
        let (gw, gh) = (self.grid.w, self.grid.h);
        let cell_xy = |node: u32| {
            let c = node as usize % n;
            ((c % gw) as i32, (c / gw) as i32)
        };
        // how far: the source's box to the nearest other piece's box, in cells
        let bbox = |nodes: &mut dyn Iterator<Item = u32>| {
            let mut b = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
            for node in nodes {
                let (x, y) = cell_xy(node);
                b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
            }
            b
        };
        let from = bbox(&mut src.iter().copied().chain(stubs.starts.iter().map(|s| s.0)));
        let mut near = i32::MAX;
        for piece in others.iter().filter(|p| !p.is_empty()) {
            let b = bbox(&mut piece.iter().copied());
            let dx = (b[0] - from[2]).max(from[0] - b[2]).max(0);
            let dy = (b[1] - from[3]).max(from[1] - b[3]).max(0);
            near = near.min(dx.max(dy));
        }
        if near < SHORT {
            return Corridor::Skip;
        }

        // scratch memory, sized on first use
        let (cw, ch) = (gw.div_ceil(K), gh.div_ceil(K));
        let cn = cw * ch;
        let layers = self.layers;
        let co = &mut self.coarse;
        if co.n != cn {
            *co = Coarse { w: cw, h: ch, n: cn, ..Default::default() };
            co.seen = vec![0; layers * cn];
            co.dist = vec![0.0; layers * cn];
            co.prev = vec![0; layers * cn];
            co.info_seen = vec![0; layers * cn];
            co.open = vec![false; layers * cn];
            co.cheap = vec![0.0; layers * cn];
            co.beside = vec![false; layers * cn];
            co.target = vec![0; layers * cn];
            co.hseen = vec![0; cn];
            co.hval = vec![0.0; cn];
            co.corridor = vec![0; cn];
        }
        co.epoch += 1;
        let ep = co.epoch;

        let neck: &[u32] = &self.neck;
        let nep = self.neck_epoch;
        let tr = &legal.track[ti];
        let pres = if self.favoured { self.pres / 4.0 } else { self.pres };
        let hist: &[f32] = &self.hist;
        let neck_cost = self.par.neck_cost as f32;
        let cells_of = |b: usize| {
            let (bx, by) = (b % cw, b / cw);
            let (x0, y0) = (bx * K, by * K);
            (y0..(y0 + K).min(gh)).flat_map(move |y| (x0..(x0 + K).min(gw)).map(move |x| y * gw + x))
        };
        // block info, once per search
        let (pair, pair_epoch, pair_on) = (&self.pair, self.pair_epoch, self.pair_on);
        let anywhere = narrow.map_or(false, |nr| nr.anywhere);
        let info = |co: &mut Coarse, l: usize, b: usize| -> (bool, f32, bool) {
            let k = l * cn + b;
            if co.info_seen[k] != ep {
                co.info_seen[k] = ep;
                let mut best = f32::MAX;
                let mut beside = false;
                // The block's cells row by row, this layer's part of each raster found once a
                // block. A cell is open where a track of the net may stand at its class's width,
                // or at the narrow one where necking is allowed; its price is the neck's, the
                // history of the cell, and the present price where the routed board forbids it:
                // as the fine search reckons a cell.
                let lt: &[u16] = &tr.cells[l];
                let rt: Option<&[u16]> = rip.map(|r| r.track[ti].cells[l].as_slice());
                let ln: Option<&[u16]> = narrow.map(|nr| legal.track[nr.raster].cells[l].as_slice());
                let rn: Option<&[u16]> = match (rip, narrow) {
                    (Some(r), Some(nr)) => Some(r.track[nr.raster].cells[l].as_slice()),
                    _ => None,
                };
                let (hl, nl, pl) = (&hist[l * n..(l + 1) * n], &neck[l * n..(l + 1) * n], &pair[l * n..(l + 1) * n]);
                let necked = |cells: &[u16], c: usize| {
                    let q = cells[c];
                    (q == 0 || q == net) && (anywhere || nl[c] == nep)
                };
                let (x0, y0) = ((b % cw) * K, (b / cw) * K);
                for y in y0..(y0 + K).min(gh) {
                    for c in y * gw + x0..y * gw + (x0 + K).min(gw) {
                        let wide = lt[c] == 0 || lt[c] == net;
                        if !wide && !ln.map_or(false, |cells| necked(cells, c)) {
                            continue;
                        }
                        let thin = if wide { 0.0 } else { neck_cost };
                        let more = match rt {
                            Some(rt) => thin + hl[c] + if rt[c] == 0 || rt[c] == net || rn.map_or(false, |cells| necked(cells, c)) { 0.0 } else { pres },
                            None => thin,
                        };
                        best = best.min(more);
                        beside |= pair_on && pl[c] == pair_epoch;
                    }
                }
                co.open[k] = best < f32::MAX;
                co.cheap[k] = if best < f32::MAX { best } else { 0.0 };
                co.beside[k] = beside;
            }
            (co.open[k], co.cheap[k], co.beside[k])
        };
        let block = |node: u32| {
            let (x, y) = cell_xy(node);
            (node as usize / n) * cn + (y as usize / K) * cw + x as usize / K
        };

        // targets: blocks holding another piece's copper or a stub goal
        let mut tboxes: Vec<[i32; 4]> = Vec::new();
        for piece in others.iter().filter(|p| !p.is_empty()) {
            let mut b = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
            for &node in piece {
                let id = self.comp[node as usize];
                if self.comp_seen[node as usize] == self.comp_epoch && (id == src_id || id == NOT_A_TARGET) {
                    continue;
                }
                co.target[block(node)] = ep;
                let k = block(node) % cn;
                let (bx, by) = ((k % cw) as i32, (k / cw) as i32);
                b = [b[0].min(bx), b[1].min(by), b[2].max(bx), b[3].max(by)];
            }
            if b[0] != i32::MAX {
                tboxes.push(b);
            }
        }
        for &(node, _, _) in &stubs.goals {
            co.target[block(node)] = ep;
            let k = block(node) % cn;
            let (bx, by) = ((k % cw) as i32, (k / cw) as i32);
            tboxes.push([bx, by, bx, by]);
        }
        if tboxes.is_empty() {
            return Corridor::Skip;
        }
        // a box per piece is fine here: the coarse grid is 16 times smaller
        let cheapest = if self.pair_on { self.par.pair_gain as f32 } else { 1.0 };
        // the estimate, worked out once per block this search (it ran for a pop's check and for every
        // neighbour's push, over a box for each of the net's other pieces)
        let (mut hseen, mut hval) = (std::mem::take(&mut co.hseen), std::mem::take(&mut co.hval));
        let mut heur = |k: usize| -> f32 {
            let b = k % cn;
            if hseen[b] != ep {
                hseen[b] = ep;
                let (x, y) = ((b % cw) as i32, (b / cw) as i32);
                let mut best = f32::MAX;
                for t in &tboxes {
                    let dx = (t[0] - x).max(x - t[2]).max(0) as f32;
                    let dy = (t[1] - y).max(y - t[3]).max(0) as f32;
                    best = best.min(dx.max(dy) + 0.4142 * dx.min(dy));
                }
                // a block is K cells; the first and last block may be crossed only in part
                hval[b] = ((best - 1.0).max(0.0)) * K as f32 * cheapest * 1.001;
            }
            hval[b]
        };

        let mut heap = crate::heap::MinHeap::new();
        for node in src.iter().copied().chain(stubs.starts.iter().map(|s| s.0)) {
            let k = block(node);
            if co.seen[k] == ep {
                continue;
            }
            co.seen[k] = ep;
            co.dist[k] = 0.0;
            co.prev[k] = u32::MAX;
            heap.push(heur(k), k as u32);
        }
        let via_cost = (self.par.via_cost / self.grid.g) as f32 * self.via_scale;
        let shrink_cost = (self.par.shrink_cost / self.grid.g) as f32;
        // (no via costs less than the class's own uncontested, unless a price was set below nothing)
        let floor = shrink_cost >= 0.0 && pres >= 0.0;
        let mut goal = None;
        let mut popped = 0u64;
        while let Some((f, k)) = heap.pop() {
            popped += 1;
            let k = k as usize;
            let d = co.dist[k];
            if f > d + heur(k) + 1e-3 {
                continue;
            }
            if co.target[k] == ep {
                goal = Some(k);
                break;
            }
            let (l, b) = (k / cn, k % cn);
            let (bx, by) = ((b % cw) as i32, (b / cw) as i32);
            let lf = self.layer_cost[l];
            for (dir, (dx, dy)) in DIRS.iter().enumerate() {
                let (nx, ny) = (bx + dx, by + dy);
                if nx < 0 || ny < 0 || nx >= cw as i32 || ny >= ch as i32 {
                    continue;
                }
                let nb = ny as usize * cw + nx as usize;
                let (open, cheap, beside) = info(co, l, nb);
                if !open {
                    continue;
                }
                let step = if dx * dy != 0 { 1.4142 } else { 1.0 };
                // beside the partner a step costs what it does in the fine search, so
                // the coarse path runs along the partner and the corridor covers it
                let gain = if beside { cheapest } else { 1.0 };
                let nd = d + K as f32 * (step * lf * self.dir_cost[l][dir] * gain + cheap);
                let v = l * cn + nb;
                if co.seen[v] != ep || nd < co.dist[v] {
                    co.seen[v] = ep;
                    co.dist[v] = nd;
                    co.prev[v] = k as u32;
                    heap.push(nd + heur(v), v as u32);
                }
            }
            // change layer where any cell of the block lets it
            for l2 in 0..layers {
                if l2 == l {
                    continue;
                }
                let (open, cheap, _) = info(co, l2, b);
                if !open {
                    continue;
                }
                let raster = vis[self.span_for[l][l2]];
                // the net's own barrel anywhere in the block, else the cheapest via any of its cells
                // takes: its class's own, uncontested, is the least there is, so the first cell
                // that takes one ends the look (every cell was asked, 16 a block, at every pop)
                let mut step = f32::MAX;
                if cells_of(b).any(|c| cur.linked(net, l, l2, c)) {
                    step = 0.5;
                } else if !self.no_vias {
                    for c in cells_of(b) {
                        if let Some((down, _, fought)) = crate::search::via_choice(&self.smaller, legal, rip, net, raster, c) {
                            step = step.min(via_cost + down as f32 * shrink_cost + if fought { pres * 6.0 } else { 0.0 });
                            if down == 0 && !fought && floor {
                                break;
                            }
                        }
                    }
                }
                if step == f32::MAX {
                    continue;
                }
                let nd = d + step + cheap;
                let v = l2 * cn + b;
                if co.seen[v] != ep || nd < co.dist[v] {
                    co.seen[v] = ep;
                    co.dist[v] = nd;
                    co.prev[v] = k as u32;
                    heap.push(nd + heur(v), v as u32);
                }
            }
        }
        crate::prof::count("coarse: blocks popped", popped);
        self.work += popped;
        let co = &mut self.coarse;
        (co.hseen, co.hval) = (hseen, hval);
        let Some(goal) = goal else { return Corridor::NoWay };
        co.path.clear();
        let mut k = goal as u32;
        loop {
            co.path.push(k);
            let p = co.prev[k as usize];
            if p == u32::MAX {
                break;
            }
            k = p;
        }
        Corridor::Found
    }

    /// Mark the blocks within `radius` blocks of the coarse path, on every
    /// layer, as the corridor.
    pub fn mark_corridor(&mut self, radius: usize) {
        let co = &mut self.coarse;
        co.corridor_epoch += 1;
        let (cw, ch, cn) = (co.w as i32, co.h as i32, co.n);
        let r = radius as i32;
        for &k in &co.path {
            let b = k as usize % cn;
            let (bx, by) = ((b % co.w) as i32, (b / co.w) as i32);
            for y in (by - r).max(0)..=(by + r).min(ch - 1) {
                for x in (bx - r).max(0)..=(bx + r).min(cw - 1) {
                    co.corridor[y as usize * co.w + x as usize] = co.corridor_epoch;
                }
            }
        }
    }
}
