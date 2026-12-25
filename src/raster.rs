//! The board sampled on a grid: obstacles, and the rasters that say who may
//! put a track or a via where.

use crate::geom::{Shape, P};
use crate::model::ObjRules;

/// What an obstacle is, which decides how far it pushes tracks and vias away.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    /// Copper of a net (or of no net): keeps foreign copper a clearance away.
    Copper,
    /// A drilled hole: keeps foreign copper `hole_clearance` away and every
    /// other hole `hole_to_hole` away.
    Hole,
    /// A rule area and what it forbids.
    Keepout { tracks: bool, vias: bool, fills: bool },
    /// A drawing on a layer that is not copper, which a rule asks vias to
    /// keep clear of (`rules.clr.via` says how far).
    Drawing,
}

#[derive(Clone)]
pub struct Obj {
    pub shape: Shape,
    /// Bit per copper layer.
    pub layers: u32,
    /// 0 = no net, else net index + 1.
    pub owner: u16,
    /// What the design rules ask around it.
    pub rules: ObjRules,
    pub kind: Kind,
    /// The layers its barrel joins, a bit each (a plated hole's pad: all; a
    /// via: its span); 0 for copper that joins nothing.
    pub joins: u32,
}

/// Raster cell values: 0 = free for all, BLOCK = nobody, else net index + 1.
pub const BLOCK: u16 = 0xFFFF;

#[derive(Clone)]
pub struct Grid {
    pub g: f64,
    pub x0: f64,
    pub y0: f64,
    pub w: usize,
    pub h: usize,
    pub n: usize,
    /// Stamping touches only cells in this box (x0, y0, x1, y1 inclusive);
    /// the whole grid unless a local rebuild narrows it.
    pub clip: [usize; 4],
}

impl Grid {
    pub fn center(&self, c: usize) -> P {
        [self.x0 + (c % self.w) as f64 * self.g, self.y0 + (c / self.w) as f64 * self.g]
    }

    /// The cell whose centre is nearest this point (clamped to the grid).
    pub fn cell_at(&self, p: P) -> usize {
        let x = (((p[0] - self.x0) / self.g).round().max(0.0) as usize).min(self.w - 1);
        let y = (((p[1] - self.y0) / self.g).round().max(0.0) as usize).min(self.h - 1);
        y * self.w + x
    }

    /// Cell index range covering a box grown by `r`.
    pub fn span(&self, bb: [f64; 4], r: f64) -> (usize, usize, usize, usize) {
        let ix = |x: f64| (((x - self.x0) / self.g).floor().max(0.0) as usize).min(self.w - 1);
        let iy = |y: f64| (((y - self.y0) / self.g).floor().max(0.0) as usize).min(self.h - 1);
        (ix(bb[0] - r), iy(bb[1] - r), (ix(bb[2] + r) + 1).min(self.w - 1), (iy(bb[3] + r) + 1).min(self.h - 1))
    }

    /// Mark every cell within `r` of the shape as usable by `owner` only.
    pub fn stamp(&self, cells: &mut [u16], shape: &Shape, r: f64, owner: u16) {
        self.stamp_in(cells, shape, r, owner, None)
    }

    /// Mark the cells that count as a net's copper for joining: the cells that lie well inside
    /// the shape, not every cell in it. KiCad joins copper that overlaps. Two shapes whose marked
    /// cells are neighbours (side by side or corner to corner, at most g x 1.42 apart) must then
    /// truly overlap, so each cell is marked only if it lies half that and a little more inside.
    /// With every cell of the copper marked, copper up to a cell apart read as joined: a via
    /// 0.02 mm from a pad of its net, the pad's own way to the net never drawn (PCBWorld's LED
    /// matrix board, 2026-12-03). A track or via too thin to hold a cell that deep keeps the cells
    /// along its middle, and a pad too small keeps the cells it has: thin copper is not dropped.
    pub fn stamp_core(&self, cells: &mut [u16], shape: &Shape, owner: u16) {
        let reach = self.g * std::f64::consts::FRAC_1_SQRT_2;
        let inset = reach + 0.005;
        // (a line that is on no grid node still has a cell within `reach` of it)
        let thin = |half: f64| (half - inset).max(half.min(reach + 1e-6));
        match shape {
            Shape::Seg(a, b, hw) => self.stamp(cells, &Shape::Seg(*a, *b, thin(*hw)), 0.0, owner),
            Shape::Circle(c, r) => self.stamp(cells, &Shape::Circle(*c, thin(*r)), 0.0, owner),
            Shape::Poly(v) => {
                let (xa, ya, xb, yb) = self.span(shape.bbox(), 0.0);
                let mut any = false;
                for cy in ya.max(self.clip[1])..=(yb + 1).min(self.clip[3]) {
                    for cx in xa.max(self.clip[0])..=(xb + 1).min(self.clip[2]) {
                        let c = cy * self.w + cx;
                        let p = self.center(c);
                        if crate::geom::in_poly(p, v) && crate::geom::edge_distance(p, shape) >= inset {
                            cells[c] = owner;
                            any = true;
                        }
                    }
                }
                if !any {
                    self.stamp(cells, shape, 0.0, owner);
                }
            }
        }
    }

    /// The same, but only in cells of one kind of place (`only`: the place
    /// of every cell, and the one wanted).
    ///
    /// A track or a via (round) reaches one run of cells in each row, worked
    /// out exactly (`reach_row`): cells well inside it are marked, cells well
    /// outside skipped, and only those within EDGE of its edge tested one by
    /// one, as every cell was before, so the cells marked are the same. Every
    /// cell of the box was tested before: 431 million a stepper-board route,
    /// half its time (2026-11-30).
    pub fn stamp_in(&self, cells: &mut [u16], shape: &Shape, r: f64, owner: u16, only: Option<(&[u8], u8)>) {
        let (xa, ya, xb, yb) = self.span(shape.bbox(), r);
        let (xa, ya, xb, yb) = (xa.max(self.clip[0]), ya.max(self.clip[1]), xb.min(self.clip[2]), yb.min(self.clip[3]));
        if xa > xb || ya > yb {
            return;
        }
        // the shape's run along a row at height y, grown by `by`: a track or a
        // via; or a convex pad (the hull of the runs round its edges: a convex
        // shape grown stays convex, so the hull is the run)
        let convex = matches!(shape, Shape::Poly(v) if is_convex(v));
        let row = |y: f64, by: f64| -> Option<(f64, f64)> {
            match shape {
                Shape::Seg(a, b, hw) => reach_row(*a, *b, r + hw + by, y),
                Shape::Circle(c, rad) => reach_row(*c, *c, r + rad + by, y),
                Shape::Poly(v) => {
                    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
                    for i in 0..v.len() {
                        if let Some((a, b)) = reach_row(v[i], v[(i + 1) % v.len()], r + by, y) {
                            lo = lo.min(a);
                            hi = hi.max(b);
                        }
                    }
                    (lo <= hi).then_some((lo, hi))
                }
            }
        };
        let round = r >= 0.0 && (convex || !matches!(shape, Shape::Poly(_)));
        for y in ya..=yb {
            let (mut from, mut to) = (xa, xb);
            let mut sure: Option<(f64, f64)> = None;
            if round {
                let py = self.y0 + y as f64 * self.g;
                let Some((lo, hi)) = row(py, EDGE) else { continue };
                let ix = |x: f64| ((x - self.x0) / self.g).floor();
                from = from.max((ix(lo) - 1.0).max(0.0) as usize);
                to = to.min((ix(hi) + 2.0).max(0.0) as usize);
                sure = row(py, -EDGE);
            }
            for x in from..=to {
                let c = y * self.w + x;
                if cells[c] == BLOCK || cells[c] == owner || only.map(|(place, want)| place[c] != want).unwrap_or(false) {
                    continue;
                }
                let px = self.x0 + x as f64 * self.g;
                let within = match sure {
                    Some((lo, hi)) if px > lo && px < hi => true,
                    _ => shape.dist(self.center(c)) <= r,
                };
                if within {
                    cells[c] = if cells[c] == 0 { owner } else { BLOCK };
                }
            }
        }
    }
}

/// Is a polygon convex (every turn the same way; straight runs allowed)?
fn is_convex(v: &[P]) -> bool {
    if v.len() < 3 {
        return false;
    }
    let mut sign = 0.0f64;
    for i in 0..v.len() {
        let (a, b, c) = (v[i], v[(i + 1) % v.len()], v[(i + 2) % v.len()]);
        let z = (b[0] - a[0]) * (c[1] - b[1]) - (b[1] - a[1]) * (c[0] - b[0]);
        if z.abs() < 1e-12 {
            continue;
        }
        if sign == 0.0 {
            sign = z.signum();
        } else if z.signum() != sign {
            return false;
        }
    }
    sign != 0.0
}

/// How close to a stamped shape's edge a cell is tested one by one (mm).
const EDGE: f64 = 1e-6;

/// The run of x within `reach` of the segment a-b (a disc if a = b) along
/// the line at height y, or None if the line misses it. The shape is convex,
/// so the run is the hull of the runs through its end discs and its side band.
pub fn reach_row(a: P, b: P, reach: f64, y: f64) -> Option<(f64, f64)> {
    if reach < 0.0 {
        return None;
    }
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for q in [a, b] {
        let dy = y - q[1];
        if dy.abs() <= reach {
            let s = (reach * reach - dy * dy).sqrt();
            lo = lo.min(q[0] - s);
            hi = hi.max(q[0] + s);
        }
    }
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let len2 = dx * dx + dy * dy;
    if len2 > 0.0 {
        let len = len2.sqrt();
        let ry = y - a[1];
        // along the segment: 0 <= (x - ax) dx + ry dy <= len2
        let along = if dx != 0.0 {
            let (p, q) = (a[0] - ry * dy / dx, a[0] + (len2 - ry * dy) / dx);
            Some((p.min(q), p.max(q)))
        } else if ry * dy >= 0.0 && ry * dy <= len2 {
            Some((f64::NEG_INFINITY, f64::INFINITY))
        } else {
            None
        };
        // across it: |(x - ax) dy - ry dx| <= reach * len
        let across = if dy != 0.0 {
            let (p, q) = (a[0] + (ry * dx - reach * len) / dy, a[0] + (ry * dx + reach * len) / dy);
            Some((p.min(q), p.max(q)))
        } else if (ry * dx).abs() <= reach * len {
            Some((f64::NEG_INFINITY, f64::INFINITY))
        } else {
            None
        };
        if let (Some(u), Some(v)) = (along, across) {
            let (p, q) = (u.0.max(v.0), u.1.min(v.1));
            if p <= q {
                lo = lo.min(p);
                hi = hi.max(q);
            }
        }
    }
    (lo <= hi).then_some((lo, hi))
}

/// One raster set for one track width and clearance. A pour raster is the
/// same thing for the thinnest sliver a pour may fill.
pub struct TrackRaster {
    pub hw: f64,
    /// The net class whose tracks (or whose pour) this raster is for.
    pub class: usize,
    pub pour: bool,
    /// For a pour: the zone's own clearance, and how far short of KiCad's
    /// fill the model is kept.
    pub zone_clr: f64,
    pub extra: f64,
    /// Half width by layer and place where a rule varies the width (index =
    /// layer * places + place); empty = `hw` everywhere.
    pub hw_by: Vec<f64>,
    pub cells: Vec<Vec<u16>>,
}

/// One raster for one via size (a via crosses every layer, so one raster).
pub struct ViaRaster {
    pub r: f64,
    pub drill: f64,
    /// The net class whose vias this raster is for.
    pub class: usize,
    /// The layers the via spans, a bit each: only what is on those layers
    /// is in its way.
    pub mask: u32,
    /// (radius, drill) by place where a rule varies the via's size; empty
    /// = `r` and `drill` everywhere.
    pub size_by: Vec<(f64, f64)>,
    pub cells: Vec<u16>,
}

/// A cell where the fixed state differs from the bare board (the pour nets'
/// routes stamped it), and its value on the bare board: kept instead of a
/// whole copy of the bare board (`Job::unfix`).
#[derive(Clone, Copy)]
pub struct Undo {
    /// 0 a track raster, 1 a via raster, 2 copper, 3 links.
    pub what: u8,
    pub raster: u16,
    pub layer: u8,
    pub cell: u32,
    pub value: u16,
}

/// Everything that changes while routing: cloned from the fixed state.
#[derive(Default)]
pub struct State {
    pub track: Vec<TrackRaster>,
    pub via: Vec<ViaRaster>,
    /// Which net's copper covers each cell, per layer.
    pub core: Vec<Vec<u16>>,
    /// `link[l]`: which net's barrel joins layer l to layer l + 1 at each cell.
    pub link: Vec<Vec<u16>>,
}

// Clone written out so that `clone_from` refills the cells in place: the
// derived one makes a whole new copy first, and `Job::rebuild_into` did that
// every negotiation pass (jetson: 10 GB to 14 GB and back each pass,
// 2026-11-28).
impl Clone for TrackRaster {
    fn clone(&self) -> Self {
        TrackRaster { hw: self.hw, class: self.class, pour: self.pour, zone_clr: self.zone_clr, extra: self.extra, hw_by: self.hw_by.clone(), cells: self.cells.clone() }
    }
    fn clone_from(&mut self, src: &Self) {
        (self.hw, self.class, self.pour, self.zone_clr, self.extra) = (src.hw, src.class, src.pour, src.zone_clr, src.extra);
        self.hw_by.clone_from(&src.hw_by);
        self.cells.clone_from(&src.cells);
    }
}

impl Clone for ViaRaster {
    fn clone(&self) -> Self {
        ViaRaster { r: self.r, drill: self.drill, class: self.class, mask: self.mask, size_by: self.size_by.clone(), cells: self.cells.clone() }
    }
    fn clone_from(&mut self, src: &Self) {
        (self.r, self.drill, self.class, self.mask) = (src.r, src.drill, src.class, src.mask);
        self.size_by.clone_from(&src.size_by);
        self.cells.clone_from(&src.cells);
    }
}

impl Clone for State {
    fn clone(&self) -> Self {
        State { track: self.track.clone(), via: self.via.clone(), core: self.core.clone(), link: self.link.clone() }
    }
    fn clone_from(&mut self, src: &Self) {
        self.track.clone_from(&src.track);
        self.via.clone_from(&src.via);
        self.core.clone_from(&src.core);
        self.link.clone_from(&src.link);
    }
}

impl State {
    /// Memory held, bytes.
    pub fn bytes(&self) -> usize {
        let v = |x: &Vec<u16>| x.len() * 2;
        self.track.iter().map(|t| t.cells.iter().map(v).sum::<usize>()).sum::<usize>()
            + self.via.iter().map(|t| v(&t.cells)).sum::<usize>()
            + self.core.iter().map(v).sum::<usize>()
            + self.link.iter().map(v).sum::<usize>()
    }

    /// Are layers a and b joined at this cell by a barrel of this net?
    pub fn linked(&self, net: u16, a: usize, b: usize, c: usize) -> bool {
        (a.min(b)..a.max(b)).all(|l| self.link[l][c] == net)
    }
}

/// Where a pour may not fill, one bit per cell, kept only for the layers the
/// net has a pour on (a mask of bools on every layer for every pour net took
/// 3.2 GB on KiCad's 10-layer jetson demo).
#[derive(Clone, Default)]
pub struct FillMask {
    n: usize,
    layers: Vec<Option<Vec<u64>>>,
}

impl FillMask {
    pub fn new(layers: usize, n: usize) -> FillMask {
        FillMask { n, layers: vec![None; layers] }
    }

    pub fn get(&self, l: usize, c: usize) -> bool {
        self.layers[l].as_ref().map(|b| b[c >> 6] >> (c & 63) & 1 == 1).unwrap_or(false)
    }

    pub fn set(&mut self, l: usize, c: usize) {
        let n = self.n;
        let b = self.layers[l].get_or_insert_with(|| vec![0u64; n.div_ceil(64)]);
        b[c >> 6] |= 1 << (c & 63);
    }

    pub fn bytes(&self) -> usize {
        self.layers.iter().flatten().map(|b| b.len() * 8).sum()
    }
}

/// A bit for each layer from `a` to `b`.
pub fn layer_mask(a: usize, b: usize) -> u32 {
    (a..=b).fold(0, |m, l| m | (1 << l))
}
