//! From the command line and the board file to a job ready to route: the
//! grid, every fixed obstacle, the rasters, and the order of the nets.

use crate::geom::{self, Shape, P};
use crate::job::*;
use crate::model::*;
use crate::raster::*;
use crate::rules::Rulebook;
use crate::search::*;
use std::collections::HashMap;
use std::time::Instant;

/// What the command line asked for.
pub struct Options {
    pub grid: f64,
    /// The most work the run may do before it is stopped (`Router::allow`): shared by the
    /// settings tried side by side (`tries.rs`), who lower it as they complete the board.
    pub allow: Option<std::sync::Arc<std::sync::atomic::AtomicU64>>,
    pub par: Params,
    pub back_cost: f64,
    pub plane_cost: f64,
    pub max_iters: usize,
    pub max_rounds: usize,
    /// Passes of the clean-up after negotiation; 0 = none.
    pub tidy_passes: usize,
    /// Route the region round a connection still missing again (`repair.rs`). Off for one
    /// run by itself (the placer's search routes thousands, most of them meant to fail);
    /// several tries at once turn it on for the ones that need it (`tries.rs`).
    pub repair: bool,
    /// Radius to round corners to, mm; 0 = leave them as corners.
    pub round: f64,
    /// Net classes or net names (wildcards allowed) to route first and
    /// favour in an argument, and ones not to route at all.
    pub priority: Vec<String>,
    pub ignore: Vec<String>,
    /// Per layer from the front: 'h' or 'v' for the way tracks should run,
    /// anything else for no preference; and what going across it costs.
    pub directions: Vec<char>,
    pub against_cost: f64,
    /// Route the nets longest first instead of shortest first.
    pub longest_first: bool,
    /// Blind and buried vias allowed, as (first layer, last layer).
    pub via_spans: Vec<(usize, usize)>,
    pub pour_extra: f64,
    /// The narrowest track a net may fall back to when its class width
    /// cannot reach a pad.
    pub min_width: f64,
    /// Keep other nets off a pour's layers under a part's exposed pad of
    /// that pour's net (`exposed_pads`).
    pub keep_under_pads: bool,
    /// Let a via stand in a surface pad of its own net. Off by default (an
    /// open via in a small solder pad draws the solder away); a thermal pad
    /// (`thermal_pads`) takes its vias either way.
    pub via_in_pad: bool,
    /// Join every pour pad to its pour on the bare board, before any signal
    /// is routed (what a designer fans out first).
    pub fanout_first: bool,
    /// Where a net's via does not fit, take a smaller one that does, never under what may
    /// be made (`smaller_vias`). Off by default.
    pub via_shrink: bool,
    /// The least ring round a via's hole, named by hand (mm): counts where it is more than
    /// the board's own.
    pub via_ring: f64,
}

/// A via shrunk to fit goes down from its class's size in steps of this, mm.
pub const SHRINK_STEP: f64 = 0.1;

/// The sizes a via of diameter `d` on a hole of `drill` may shrink to where it does not fit,
/// largest first: down in steps of `SHRINK_STEP`, the last one the smallest that may be made.
/// The hole stays as it is; only the copper round it shrinks. The smallest is the larger of
/// `min_via` (the board's least via, or a rule's) and the hole with `ring` round it (the least
/// ring the board's setup, a rule or the command line names; a maker named with `--fab` has
/// raised the board's to its own before the board is read).
///
/// No ring named (0): none. A board that names no ring allows a via with no copper round its
/// hole (PCBWorld's 0638: least via 0.3 mm on a 0.3 mm hole), and that is nobody's intent.
pub fn smaller_vias(d: f64, drill: f64, min_via: f64, ring: f64) -> Vec<f64> {
    if ring <= 0.0 {
        return Vec::new();
    }
    let least = ((min_via.max(drill + 2.0 * ring)) * 1000.0 - 1e-6).ceil() / 1000.0;
    let mut out = Vec::new();
    let mut k = 1;
    loop {
        let size = ((d - k as f64 * SHRINK_STEP) * 1000.0).round() / 1000.0;
        if size <= least + 1e-9 {
            break;
        }
        out.push(size);
        k += 1;
    }
    if least < d - 1e-9 {
        out.push(least);
    }
    out
}

pub fn arg(args: &[String], name: &str, default: f64) -> f64 {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// A comma-separated list after an option, e.g. "--ignore GND,+5V".
fn list(args: &[String], name: &str) -> Vec<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(|v| v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()).unwrap_or_default()
}

/// Does a net match any of these names? Each may be a net class or a net
/// name, with * as a wildcard.
pub fn named(board: &Board, net: usize, names: &[String]) -> bool {
    let like = |text: &str, pattern: &str| match pattern.split_once('*') {
        None => text.eq_ignore_ascii_case(pattern),
        Some((head, tail)) => text.len() >= head.len() + tail.len() && text[..head.len()].eq_ignore_ascii_case(head) && text[text.len() - tail.len()..].eq_ignore_ascii_case(tail),
    };
    let n = &board.nets[net];
    names.iter().any(|p| like(&n.name, p) || like(n.net_class.as_deref().unwrap_or(&n.class), p))
}

pub fn options(args: &[String], board: &Board) -> Options {
    Options {
        // 0 = chosen from the board (see `pick_grid`)
        grid: arg(args, "--grid", 0.0),
        allow: None,
        par: Params {
            margin: arg(args, "--margin", 0.01),
            via_cost: arg(args, "--via-cost", 4.0),
            shrink_cost: arg(args, "--shrink-cost", 2.0),
            turn_cost: arg(args, "--turn-cost", 0.4),
            pres0: arg(args, "--pres", 1.0),
            pres_growth: arg(args, "--pres-growth", 1.5),
            pres_cap: arg(args, "--pres-cap", 2000.0),
            hist_inc: arg(args, "--hist", 0.5),
            hist_radius: arg(args, "--hist-radius", 0.6),
            neck_len: arg(args, "--neck-len", 2.5),
            neck_cost: arg(args, "--neck-cost", 3.0),
            pair_gain: arg(args, "--pair-gain", 0.5),
            stitch_min_area: arg(args, "--stitch-min-area", 2.0),
            astar: arg(args, "--astar", 1.0),
            corridor: arg(args, "--corridor", 1.0),
            losers_first: arg(args, "--losers-first", 0.0) != 0.0,
            stall: arg(args, "--stall", 12.0) as usize,
            // off by default: on CM5 it drew 78 % of pair length side by side against
            // 73 %, but left 26 connections for 5 (2026-11-28); --tries runs it second
            couple: arg(args, "--couple", 0.0) != 0.0,
        },
        back_cost: arg(args, "--back-cost", 1.2),
        plane_cost: arg(args, "--plane-cost", 30.0),
        max_iters: arg(args, "--iters", 60.0) as usize,
        max_rounds: arg(args, "--rounds", 8.0) as usize,
        tidy_passes: arg(args, "--tidy", 3.0) as usize,
        repair: arg(args, "--repair", 0.0) != 0.0,
        round: arg(args, "--round", 0.0),
        // --power-first 1: the wider classes (power, by the usual naming of
        // widths) first, when no --priority names nets
        priority: {
            let named = list(args, "--priority");
            if named.is_empty() && arg(args, "--power-first", 0.0) != 0.0 {
                let narrowest = board.classes.values().map(|c| c.track).fold(f64::MAX, f64::min);
                let mut wide: Vec<String> = board.classes.iter().filter(|(_, c)| c.track > narrowest + 1e-9).map(|(k, _)| k.clone()).collect();
                wide.sort();
                wide
            } else {
                named
            }
        },
        ignore: list(args, "--ignore"),
        directions: list(args, "--directions").iter().filter_map(|s| s.chars().next()).collect(),
        against_cost: arg(args, "--against-cost", 2.5),
        longest_first: args.windows(2).any(|w| w[0] == "--order" && w[1] == "longest"),
        // "--via-spans 0-1,2-3": layers counted from the front, 0 first
        via_spans: args
            .iter()
            .position(|a| a == "--via-spans")
            .and_then(|i| args.get(i + 1))
            .map(|v| v.split(',').filter_map(|s| s.split_once('-')).filter_map(|(a, b)| Some((a.trim().parse().ok()?, b.trim().parse().ok()?))).collect())
            .unwrap_or_default(),
        via_shrink: arg(args, "--via-shrink", 0.0) != 0.0,
        via_ring: arg(args, "--via-ring", 0.0),
        pour_extra: arg(args, "--pour-extra", 0.05),
        // the narrowest a track may neck to: the board's own minimum (what its
        // designer allows; tinytapeout's RP2040 needs its 0.16 mm between
        // 0.4 mm-pitch pads), 0.2 mm where the board sets none
        min_width: arg(args, "--min-width", if board.min_track > 0.0 { board.min_track } else { 0.2 }).max(board.min_track),
        // off by default: on 48 generated boards it changed nothing (44 complete,
        // 7 unconnected either way) and on the carrier it left a 1 mm2 sliver of
        // ground joined only through a track (2026-11-29)
        keep_under_pads: arg(args, "--keep-under-pads", 0.0) != 0.0,
        via_in_pad: arg(args, "--via-in-pad", 0.0) != 0.0,
        fanout_first: arg(args, "--fanout-first", 0.0) != 0.0,
    }
}

/// A part's thermal pads: a surface pad with a net, the part's other pads round it, and more
/// than twice the area of any of them (a QFN's or DFN's middle pad, a regulator's tab set in
/// among its pins). Round it: on all four sides; or on two opposite sides, beside its middle
/// half (the pad under an SOIC, ESOP or TSSOP with one, a module's ground pad between its two
/// rows: those were not seen, and the review said "no exposed pads" of a charger whose pad is its
/// heat's way out, 2026-12-08). A via of its net may stand in one (heat and ground go down
/// through it), poured under or not. The size is what tells it from a ball in the middle of a
/// grid of balls, which is ringed just the same and must not be drilled. Pads of one number are
/// one pad drawn in pieces: measured together, and not against each other.
pub fn thermal_pads(board: &Board) -> Vec<usize> {
    let span = |poly: &[P]| {
        let (x0, x1) = poly.iter().fold((f64::MAX, f64::MIN), |(a, b), p| (a.min(p[0]), b.max(p[0])));
        let (y0, y1) = poly.iter().fold((f64::MAX, f64::MIN), |(a, b), p| (a.min(p[1]), b.max(p[1])));
        (x0, y0, x1, y1)
    };
    let surface = |pad: &crate::model::Pad| pad.net.is_some() && pad.at.is_some() && pad.drill.is_none() && !pad.reference.is_empty() && pad.polys.len() == 1;
    let mut out = Vec::new();
    for (k, pad) in board.pads.iter().enumerate() {
        if !surface(pad) {
            continue;
        }
        let at = pad.at.expect("a surface pad's place");
        // the pad's pieces: the surface pads of its part with its number, on its layer and net
        let pieces: Vec<&crate::model::Pad> = board.pads.iter().filter(|q| q.reference == pad.reference && q.num == pad.num && surface(q) && q.net == pad.net && q.polys.keys().next() == pad.polys.keys().next()).collect();
        let spans: Vec<(f64, f64, f64, f64)> = pieces.iter().map(|q| span(q.polys.values().next().unwrap())).collect();
        let (x0, y0, x1, y1) = spans.iter().fold((f64::MAX, f64::MAX, f64::MIN, f64::MIN), |a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)));
        let area: f64 = spans.iter().map(|b| (b.2 - b.0) * (b.3 - b.1)).sum();
        let rest: Vec<&crate::model::Pad> = board.pads.iter().filter(|q| q.reference == pad.reference && q.num != pad.num).collect();
        let others: Vec<P> = rest.iter().filter_map(|q| q.at).collect();
        // the part's other pads on all four sides, each beside the pad's span
        let left = others.iter().any(|q| q[0] < x0 && q[1] > y0 && q[1] < y1);
        let right = others.iter().any(|q| q[0] > x1 && q[1] > y0 && q[1] < y1);
        let above = others.iter().any(|q| q[1] < y0 && q[0] > x0 && q[0] < x1);
        let below = others.iter().any(|q| q[1] > y1 && q[0] > x0 && q[0] < x1);
        // or on two opposite sides, beside its middle half
        let (qx, qy) = ((x1 - x0) / 4.0, (y1 - y0) / 4.0);
        let rows = others.iter().any(|q| q[0] < x0 && q[1] > y0 + qy && q[1] < y1 - qy) && others.iter().any(|q| q[0] > x1 && q[1] > y0 + qy && q[1] < y1 - qy);
        let columns = others.iter().any(|q| q[1] < y0 && q[0] > x0 + qx && q[0] < x1 - qx) && others.iter().any(|q| q[1] > y1 && q[0] > x0 + qx && q[0] < x1 - qx);
        let largest = rest.iter().flat_map(|q| q.polys.values()).all(|poly| {
            let (a0, b0, a1, b1) = span(poly);
            area > 2.0 * (a1 - a0) * (b1 - b0)
        });
        let own = span(pad.polys.values().next().unwrap());
        if ((left && right && above && below) || rows || columns) && largest && (at[0] - (own.0 + own.2) / 2.0).abs() < (own.2 - own.0) {
            out.push(k);
        }
    }
    out
}

/// A part's exposed pads: its thermal pads (`thermal_pads`) whose net is poured on another
/// copper layer. Returns (pad index, the pour layers under it).
pub fn exposed_pads(board: &Board) -> Vec<(usize, Vec<usize>)> {
    let mut out = Vec::new();
    for k in thermal_pads(board) {
        let pad = &board.pads[k];
        let (Some(i), Some(own)) = (pad.net, pad.polys.keys().next().and_then(|l| l.parse::<usize>().ok())) else { continue };
        let under: Vec<usize> = board.zones.iter().filter(|z| z.net == i && z.layer != own).map(|z| z.layer).fold(Vec::new(), |mut v, l| {
            if !v.contains(&l) {
                v.push(l);
            }
            v
        });
        if !under.is_empty() {
            out.push((k, under));
        }
    }
    out
}

/// Is a straight track from `a` to `b` on this layer, this wide, clear of
/// every fixed thing that is not its own net? Exact geometry, sampled every
/// 0.01 mm, with 0.005 mm to spare.
#[allow(clippy::too_many_arguments)]
fn stub_is_clear(router: &Router, objs: &[Obj], layer: usize, owner: u16, a: [f64; 2], b: [f64; 2], width: f64, class: usize, place: usize) -> bool {
    let len = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt();
    let steps = (len / 0.01).ceil().max(1.0) as usize;
    let (x0, y0, x1, y1) = (a[0].min(b[0]), a[1].min(b[1]), a[0].max(b[0]), a[1].max(b[1]));
    for o in objs {
        if o.layers & (1 << layer) == 0 || (o.owner == owner && owner != 0) {
            continue;
        }
        let need = 0.005
            + match o.kind {
                Kind::Copper => width / 2.0 + router.rule(&o.rules.clr.track, class, layer, place),
                Kind::Hole => width / 2.0 + router.rule(&o.rules.hole.track, class, layer, place),
                Kind::Keepout { tracks: true, .. } => width / 2.0,
                Kind::Keepout { .. } | Kind::Drawing => continue,
            };
        let bb = o.shape.bbox();
        if bb[0] > x1 + need || bb[2] < x0 - need || bb[1] > y1 + need || bb[3] < y0 - need {
            continue;
        }
        for q in 0..=steps {
            let f = q as f64 / steps as f64;
            if o.shape.dist([a[0] + f * (b[0] - a[0]), a[1] + f * (b[1] - a[1])]) < need {
                return false;
            }
        }
    }
    true
}

/// The grid pitch for a board: metric 0.05 mm, or 0.0635 mm (2.54 / 40)
/// where more pad centres sit on that one. On an inch board every pad sits on
/// a 0.635 mm lattice, and with the grid on it too, the midline between two
/// pins 2.54 mm apart is a grid line: a track squeezed between DIP pins (0.4
/// mm with 0.254 clearance leaves 0.012 mm for its centre) has a cell to
/// stand on. On a 0.05 grid it almost never does. (KiCad's interf_u demo,
/// 2026-11-27: Freerouting, off the grid, routed every net there.)
pub fn pick_grid(board: &Board) -> f64 {
    let on = |g: f64| {
        board
            .pads
            .iter()
            .filter_map(|p| p.at)
            .filter(|at| at.iter().all(|v| ((v / g) - (v / g).round()).abs() < 1e-3))
            .count()
    };
    if on(0.0635) > on(0.05) {
        0.0635
    } else {
        0.05
    }
}

/// Each pour net's raster and the layers it has a zone on.
pub type PourRasters = HashMap<usize, (usize, Vec<usize>)>;

/// Build the job: returns it with the signal nets in routing order and the
/// pour rasters.
pub fn prepare<'a>(board: &'a Board, opt: Options, t0: Instant) -> (Job<'a>, Vec<usize>, PourRasters) {
    crate::prof::time("prepare", || prepare_inner(board, opt, t0))
}

fn prepare_inner<'a>(board: &'a Board, opt: Options, t0: Instant) -> (Job<'a>, Vec<usize>, PourRasters) {
    let Options { grid: g, par, back_cost, plane_cost, pour_extra, min_width, via_spans, priority, ignore, directions, against_cost, longest_first, via_shrink, via_ring, .. } = opt;
    let layers = board.layers;
    let all_layers: u32 = (1 << layers) - 1;

    // grid over the outline's box
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for ring in &board.outline {
        for p in ring {
            x0 = x0.min(p[0]);
            y0 = y0.min(p[1]);
            x1 = x1.max(p[0]);
            y1 = y1.max(p[1]);
        }
    }
    let g = if g > 0.0 { g } else { pick_grid(board) };
    // cells on whole multiples of the pitch from the board's own origin, so
    // pads on the pitch's lattice fall on cell centres
    x0 = (x0 / g).floor() * g;
    y0 = (y0 / g).floor() * g;
    let w = ((x1 - x0) / g).ceil() as usize + 1;
    let h = ((y1 - y0) / g).ceil() as usize + 1;
    let grid = Grid { g, x0, y0, w, h, n: w * h, clip: [0, 0, w - 1, h - 1] };
    let n = grid.n;

    // every fixed thing as an obstacle
    let book = Rulebook::new(board);
    let class_id: Vec<usize> = (0..board.nets.len()).map(|i| book.class_of(board, i)).collect();
    // a fixed track or via keeps what a routed one of its class would
    let like_track = |net: Option<usize>| net.map(|i| book.track[class_id[i]].clone()).unwrap_or_else(|| book.plain(0.0));
    let like_via = |net: Option<usize>| net.map(|i| book.via[class_id[i]].clone()).unwrap_or_else(|| book.plain(0.0));
    let owner_of = |net: Option<usize>| net.map(|i| i as u16 + 1).unwrap_or(0);
    let mut objs: Vec<Obj> = Vec::new();
    let mut net_boxes: Vec<Vec<[f64; 4]>> = vec![Vec::new(); board.nets.len()];
    // the copper layers of each box, for where a net may neck
    let mut net_box_layers: Vec<Vec<u32>> = vec![Vec::new(); board.nets.len()];
    for pad in &board.pads {
        let rules = book.of(&pad.rules, pad.net.map(|i| book.classes[class_id[i]].clearance).unwrap_or(0.0));
        for (k, poly) in &pad.polys {
            let l: usize = k.parse().expect("layer index");
            let shape = Shape::Poly(poly.clone());
            if let Some(i) = pad.net {
                net_boxes[i].push(shape.bbox());
                net_box_layers[i].push(1 << l);
            }
            objs.push(Obj { shape, layers: 1 << l, owner: owner_of(pad.net), rules: rules.clone(), kind: Kind::Copper, joins: if pad.drill.is_some() && pad.plated { all_layers } else { 0 } });
        }
        if let Some(d) = pad.drill {
            let owner = if pad.polys.is_empty() { 0 } else { owner_of(pad.net) };
            // a slot is as long and as narrow as it is cut (taken for a round hole as wide as it
            // is long, an isolation slot swallowed its own chip's pads: PCBWorld's ISO-port, 2026-12-03)
            let shape = match pad.slot {
                Some([a, b]) => Shape::Seg(a, b, d[2] / 2.0),
                None => Shape::Circle([d[0], d[1]], d[2] / 2.0),
            };
            objs.push(Obj { shape, layers: all_layers, owner, rules: rules.clone(), kind: Kind::Hole, joins: 0 });
        }
    }
    for t in &board.tracks {
        let shape = Shape::Seg(t.a, t.b, t.w / 2.0);
        if let Some(i) = t.net {
            net_boxes[i].push(shape.bbox());
            net_box_layers[i].push(1 << t.layer.min(layers - 1));
        }
        objs.push(Obj { shape, layers: 1 << t.layer, owner: owner_of(t.net), rules: t.rules.clone().unwrap_or_else(|| like_track(t.net)), kind: Kind::Copper, joins: 0 });
    }
    for v in &board.vias {
        let shape = Shape::Circle(v.p, v.d / 2.0);
        let mask = v.layers.map(|s| layer_mask(s[0], s[1].min(layers - 1))).unwrap_or(all_layers);
        if let Some(i) = v.net {
            net_boxes[i].push(shape.bbox());
            net_box_layers[i].push(mask);
        }
        let rules = v.rules.clone().unwrap_or_else(|| like_via(v.net));
        objs.push(Obj { shape, layers: mask, owner: owner_of(v.net), rules: rules.clone(), kind: Kind::Copper, joins: mask });
        objs.push(Obj { shape: Shape::Circle(v.p, v.drill / 2.0), layers: mask, owner: owner_of(v.net), rules, kind: Kind::Hole, joins: 0 });
    }
    for gr in &board.graphics {
        for poly in &gr.polys {
            objs.push(Obj { shape: Shape::Poly(poly.clone()), layers: 1 << gr.layer.min(layers - 1), owner: 0, rules: book.of(&gr.rules, 0.0), kind: Kind::Copper, joins: 0 });
        }
    }
    for gr in &board.via_graphics {
        let rules = ObjRules { clr: ByItem { via: gr.via_gap.clone(), ..Default::default() }, hole: ByItem { via: gr.via_hole_gap.clone(), ..Default::default() }, ..Default::default() };
        for poly in &gr.polys {
            objs.push(Obj { shape: Shape::Poly(poly.clone()), layers: 1 << gr.side.min(layers - 1), owner: 0, rules: rules.clone(), kind: Kind::Drawing, joins: 0 });
        }
    }
    // An opening in the mask exposes what is under it, and copper of two nets
    // under one opening is a solder mask bridge. One that holds pads of a net
    // keeps out every other net: that net's tracks must get out of it (a
    // solder jumper's opening over its own pads, pic_programmer's JP1, walled
    // VCC in, 2026-11-28). One that holds pads of two or more nets is bridged
    // by design (the footprint allows it) and is left to them.
    for m in &board.mask_openings {
        let l = m.side.min(layers - 1);
        for poly in &m.polys {
            let mut nets: Vec<usize> = Vec::new();
            for pad in &board.pads {
                let Some(i) = pad.net else { continue };
                let Some(pp) = pad.polys.get(&l.to_string()) else { continue };
                if pp.iter().any(|&q| crate::geom::in_poly(q, poly)) || pad.at.map(|q| crate::geom::in_poly(q, poly)).unwrap_or(false) {
                    if !nets.contains(&i) {
                        nets.push(i);
                    }
                }
            }
            if nets.len() > 1 {
                continue;
            }
            objs.push(Obj { shape: Shape::Poly(poly.clone()), layers: 1 << l, owner: owner_of(nets.first().copied()), rules: ObjRules::default(), kind: Kind::Keepout { tracks: true, vias: true, fills: false }, joins: 0 });
        }
    }
    // under an exposed pad, the pour's layers are its net's alone: signals
    // there cut the plane under the part into an island that the pad's via
    // then lands on (gen0006, 2026-11-29). The pad's own layer is left alone.
    // no via in a surface pad (its copper clear of the pad: joined by a short
    // track, the usual dogbone), but for a thermal pad's vias. 40 %
    // of routed vias stood in pads on the generated boards, 2026-11-29: KiCad
    // allows it, assembly does not like it.
    if !opt.via_in_pad {
        let thermal = thermal_pads(board);
        for (k, pad) in board.pads.iter().enumerate() {
            if pad.drill.is_some() || thermal.contains(&k) {
                continue;
            }
            for (l, poly) in &pad.polys {
                let Ok(l) = l.parse::<usize>() else { continue };
                objs.push(Obj { shape: Shape::Poly(poly.clone()), layers: 1 << l, owner: 0, rules: ObjRules::default(), kind: Kind::Keepout { tracks: false, vias: true, fills: false }, joins: 0 });
            }
        }
    }
    if opt.keep_under_pads {
        let exposed = exposed_pads(board);
        if !exposed.is_empty() {
            crate::say!("{} exposed pad{} kept clear underneath: {}", exposed.len(), if exposed.len() == 1 { "" } else { "s" }, exposed.iter().map(|(k, _)| format!("{}.{}", board.pads[*k].reference, board.pads[*k].num)).collect::<Vec<_>>().join(", "));
        }
        for (k, under) in exposed {
            let pad = &board.pads[k];
            let poly = pad.polys.values().next().unwrap().clone();
            let mask = under.iter().fold(0u32, |m, &l| m | (1 << l));
            objs.push(Obj { shape: Shape::Poly(poly), layers: mask, owner: owner_of(pad.net), rules: ObjRules::default(), kind: Kind::Keepout { tracks: true, vias: true, fills: false }, joins: 0 });
        }
    }
    for k in &board.keepouts {
        let mut mask = 0u32;
        for &l in &k.layers {
            mask |= 1 << l;
        }
        objs.push(Obj { shape: Shape::Poly(k.poly.clone()), layers: mask, owner: 0, rules: ObjRules::default(), kind: Kind::Keepout { tracks: k.no_tracks, vias: k.no_vias, fills: k.no_fills }, joins: 0 });
    }

    // the widths each net may use: its class width, then narrower ones
    // (half width, class, is a pour, the zone's clearance)
    let mut track_keys: Vec<(f64, usize, bool, f64)> = Vec::new();
    // the kinds of via: what was asked for, shortest first, then the through via
    let mut spans: Vec<(usize, usize)> = via_spans.into_iter().filter(|&(a, b)| a < b && b < layers && (a, b) != (0, layers - 1)).collect();
    spans.sort_by_key(|&(a, b)| (b - a, a));
    spans.dedup();
    spans.push((0, layers - 1));
    let span_for: Vec<Vec<usize>> = (0..layers).map(|a| (0..layers).map(|b| spans.iter().position(|&(lo, hi)| lo <= a.min(b) && a.max(b) <= hi).unwrap()).collect()).collect();
    // (radius, drill, class, kind of via)
    let mut via_keys: Vec<(f64, f64, usize, usize)> = Vec::new();
    // (by via raster: the rasters of the smaller sizes a via of that kind may shrink to, largest first)
    let mut smaller: Vec<(usize, Vec<usize>)> = Vec::new();
    // (classes whose vias may not shrink because nothing names a least ring)
    let mut no_ring: Vec<String> = Vec::new();
    let mut profiles: Vec<Vec<Profile>> = Vec::new();
    for (i, net) in board.nets.iter().enumerate() {
        let c = board.classes[&net.class];
        let cid = class_id[i];
        // a net with a current is drawn as wide as the current needs, where that is
        // more than its class (the intent's [[current]]; drawn at the class width,
        // the review failed what the router had just called complete, 2026-12-02)
        let mut widths = vec![c.track.max(net.carry.unwrap_or(0.0))];
        // the narrowest a track may go: near its pads (the way into a fine-pitch
        // pin), the board's minimum; along its run, half its class width, and
        // never under what its current needs (`Job::attempts`)
        let floor = min_width.max(c.min_track.unwrap_or(0.0));
        for nw in [c.track, 0.25, floor] {
            if nw < *widths.last().unwrap() - 1e-6 && nw >= floor - 1e-6 {
                widths.push(nw);
            }
        }
        // its via: the class's, drilled larger where its current needs more barrel (a via
        // some rule sizes stays as the rule has it)
        let sized = board.sizes.get(&net.class).map(|s| !s.via_d.is_empty()).unwrap_or(false);
        let (via_d, via_drill) = if sized { (c.via_d, c.via_drill) } else { crate::review::via_for(net, c.via_d, c.via_drill) };
        let via_rasters: Vec<usize> = (0..spans.len())
            .map(|sp| {
                let vk = (via_d / 2.0, via_drill, cid, sp);
                via_keys.iter().position(|k| *k == vk).unwrap_or_else(|| {
                    via_keys.push(vk);
                    via_keys.len() - 1
                })
            })
            .collect();
        // with --via-shrink: the smaller sizes it may take where that one does not fit (a via
        // some rule sizes stays as the rule has it)
        if via_shrink && !sized && !net.pour && !smaller.iter().any(|(r, _)| *r == via_rasters[0]) {
            let ring = c.min_ring.unwrap_or(0.0).max(via_ring);
            let sizes = smaller_vias(via_d, via_drill, c.min_via.unwrap_or(0.0), ring);
            if ring <= 0.0 && !no_ring.contains(&net.class) {
                no_ring.push(net.class.clone());
            }
            for (sp, &r0) in via_rasters.iter().enumerate() {
                let list: Vec<usize> = sizes
                    .iter()
                    .map(|&d| {
                        let vk = (d / 2.0, via_drill, cid, sp);
                        via_keys.iter().position(|k| *k == vk).unwrap_or_else(|| {
                            via_keys.push(vk);
                            via_keys.len() - 1
                        })
                    })
                    .collect();
                smaller.push((r0, list));
            }
        }
        profiles.push(
            widths
                .iter()
                .map(|&wd| {
                    let tk = (wd / 2.0, cid, false, 0.0);
                    let track_raster = track_keys.iter().position(|k| *k == tk).unwrap_or_else(|| {
                        track_keys.push(tk);
                        track_keys.len() - 1
                    });
                    Profile { width: wd, track_raster, via_rasters: via_rasters.clone() }
                })
                .collect(),
        );
    }
    // one more raster per pour: where its thinnest sliver may fill (kept a
    // little short of KiCad's fill, so an island here is never missed)
    let mut pour_raster: HashMap<usize, (usize, Vec<usize>)> = HashMap::new();
    for z in &board.zones {
        let tk = (z.min_thickness / 2.0, class_id[z.net], true, z.clearance);
        let ri = track_keys.iter().position(|k| *k == tk).unwrap_or_else(|| {
            track_keys.push(tk);
            track_keys.len() - 1
        });
        let e = pour_raster.entry(z.net).or_insert((ri, Vec::new()));
        if !e.1.contains(&z.layer) {
            e.1.push(z.layer);
        }
    }

    // The kind of place each cell is, per layer: for each area a rule tests,
    // 0 = clear of it, 1 = in it, 2 = on its edge (where a track might or
    // might not count as touching it, so the stricter rule is used). "On
    // the edge" is within the widest track or via's reach, plus a cell.
    let reach = board.region_reach.unwrap_or(board.classes.values().map(|c| (c.track / 2.0).max(c.via_d / 2.0)).fold(0.0, f64::max) + g);
    let mut place = vec![vec![0u64; n]; layers];
    for (k, region) in board.regions.iter().enumerate() {
        let weight = 3u64.pow(k as u32);
        for (key, polys) in &region.polys {
            let l: usize = key.parse().expect("layer index");
            for c in 0..n {
                let p = grid.center(c);
                let inside = polys.iter().any(|poly| geom::in_poly(p, poly));
                let to_edge = polys.iter().map(|poly| Shape::Poly(poly.clone())).map(|s| if inside { geom::edge_distance(p, &s) } else { s.dist(p) }).fold(f64::MAX, f64::min);
                let answer = match (region.enclosed, inside) {
                    (false, true) => 1,                              // touches: any cell in it
                    (false, false) => if to_edge < reach { 2 } else { 0 },
                    (true, true) => if to_edge >= reach { 1 } else { 2 },   // wholly inside: only well in
                    (true, false) => 0,
                };
                // an earlier polygon of the same region may already have said yes
                let had = (place[l][c] / weight) % 3;
                if answer == 1 || (answer == 2 && had == 0) {
                    place[l][c] = place[l][c] - had * weight + answer * weight;
                }
            }
        }
    }
    // from a cell's answers to its place: the export lists the combinations
    // that occur; one it missed (a sliver its polygons lost) takes the
    // nearest listed place that is at least as strict (an "edge" answer
    // stands for both)
    let place: Vec<Vec<u8>> = if board.places.is_empty() {
        place.iter().map(|row| row.iter().map(|&v| v as u8).collect()).collect()
    } else {
        let code = |digits: &[u8]| digits.iter().enumerate().map(|(k, &d)| d as u64 * 3u64.pow(k as u32)).sum::<u64>();
        let mut index: HashMap<u64, u8> = board.places.iter().enumerate().map(|(i, d)| (code(d), i as u8)).collect();
        let tests = board.regions.len();
        place
            .iter()
            .map(|row| {
                row.iter()
                    .map(|&v| {
                        if let Some(&i) = index.get(&v) {
                            return i;
                        }
                        let digits: Vec<u8> = (0..tests).map(|k| ((v / 3u64.pow(k as u32)) % 3) as u8).collect();
                        let best = board
                            .places
                            .iter()
                            .enumerate()
                            .filter(|(_, p)| p.iter().zip(&digits).all(|(a, b)| a == b || *a == 2))
                            .min_by_key(|(_, p)| p.iter().zip(&digits).filter(|(a, b)| a != b).count())
                            .map(|(i, _)| i as u8)
                            .unwrap_or_else(|| panic!("a cell's answers to the area tests {digits:?} match no place the export listed"));
                        index.insert(v, best);
                        best
                    })
                    .collect()
            })
            .collect()
    };
    let mut place_used = vec![vec![false; board.rule_places.max(1)]; layers];
    for l in 0..layers {
        for c in 0..n {
            place_used[l][place[l][c] as usize] = true;
        }
    }

    let margin = par.margin;
    let router = Router {
        grid,
        work: 0,
        allow: opt.allow.clone(),
        stopped: false,
        classes: book.classes.len(),
        rule_layers: board.rule_layers.max(1),
        rule_places: board.rule_places.max(1),
        place,
        place_used,
        layers,
        par,
        node: vec![crate::search::NodeState::default(); layers * n],
        hval: vec![0.0; n],
        hseen: vec![0; n],
        comp: vec![0; layers * n],
        comp_seen: vec![0; layers * n],
        neck: vec![0; layers * n],
        layer_cost: (0..layers)
            .map(|l| {
                if l == 0 {
                    1.0
                } else if l == layers - 1 {
                    back_cost as f32
                } else if board.zones.iter().any(|z| z.layer == l) {
                    plane_cost as f32
                } else {
                    1.0
                }
            })
            .collect(),
        // what a step in each of the eight directions costs on each layer:
        // across a layer's preferred direction costs `against_cost`, a diagonal half way
        dir_cost: (0..layers)
            .map(|l| {
                let want = directions.get(l).copied().unwrap_or('-').to_ascii_lowercase();
                [(1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0), (-1, -1), (0, -1), (1, -1)].map(|(dx, dy): (i32, i32)| {
                    let across = match want {
                        'h' => dy != 0,
                        'v' => dx != 0,
                        _ => false,
                    };
                    let along = match want {
                        'h' => dx != 0,
                        'v' => dy != 0,
                        _ => true,
                    };
                    (if across && along { (1.0 + against_cost) / 2.0 } else if across { against_cost } else { 1.0 }) as f32
                })
            })
            .collect(),
        spans: spans.clone(),
        span_for,
        via_gap: via_keys.iter().map(|&(_, drill, class, _)| drill + book.via[class].h2h.iter().cloned().fold(0.0, f64::max) + margin).collect(),
        smaller: {
            let mut by_raster = vec![Vec::new(); via_keys.len()];
            for (r0, list) in &smaller {
                by_raster[*r0] = list.clone();
            }
            by_raster
        },
        favoured: false,
        via_left: None,
        no_vias: false,
        via_scale: 1.0,
        turn_max: 8,
        banned: Vec::new(),
        coarse: Default::default(),
        corridor_on: false,
        pair: vec![0; layers * n],
        pair_epoch: 0,
        pair_on: false,
        hist: vec![0.0; layers * n],
        smear_seen: vec![0; layers * n],
        smear_epoch: 0,
        pres: 0.0,
        epoch: 0,
        comp_epoch: 0,
        neck_epoch: 0,
    };

    // the fixed state: board edge first, then every obstacle
    let edge: Vec<f32> = (0..n).map(|c| geom::inside_distance(router.grid.center(c), &board.outline) as f32).collect();
    // where a rule varies a group's track width or via size: the size in each kind of place
    let mut class_names: Vec<String> = vec![String::new(); book.classes.len()];
    for (name, &id) in &book.ids {
        class_names[id] = name.clone();
    }
    let slots = router.rule_layers * router.rule_places;
    let hw_by = |hw: f64, class: usize, pour: bool| -> Vec<f64> {
        match board.sizes.get(&class_names[class]) {
            Some(s) if !pour && !s.track.is_empty() => (0..slots).map(|k| sized_width(Some(s), book.classes[class].track, hw * 2.0, k) / 2.0).collect(),
            _ => Vec::new(),
        }
    };
    let size_by = |class: usize| -> Vec<(f64, f64)> {
        match board.sizes.get(&class_names[class]) {
            Some(s) if !s.via_d.is_empty() => (0..router.rule_places).map(|k| (s.via_d[k] / 2.0, s.via_drill[k])).collect(),
            _ => Vec::new(),
        }
    };
    let mut base = State {
        track: track_keys.iter().map(|&(hw, class, pour, zone_clr)| TrackRaster { hw, class, pour, zone_clr, extra: if pour { pour_extra } else { 0.0 }, hw_by: hw_by(hw, class, pour), cells: vec![vec![0u16; n]; layers] }).collect(),
        via: via_keys.iter().map(|&(r, drill, class, sp)| ViaRaster { r, drill, class, mask: layer_mask(spans[sp].0, spans[sp].1), size_by: size_by(class), cells: vec![0u16; n] }).collect(),
        core: vec![vec![0u16; n]; layers],
        link: vec![vec![0u16; n]; layers.saturating_sub(1)],
    };
    // one more raster per kind of differential pair, for its centreline: as
    // wide as both tracks and the gap, and what a 45° corner of the two adds
    let mut pair_raster: Vec<Option<usize>> = vec![None; board.nets.len()];
    if router.par.couple {
        let mut kinds: Vec<(usize, Vec<f64>, usize)> = Vec::new();
        for p in &board.pairs {
            let (i, j) = (p[0], p[1]);
            let hw: Vec<f64> = (0..slots)
                .map(|k| {
                    let (l, s) = (k / router.rule_places, k % router.rule_places);
                    let (wi, wj, d) = crate::pair::geometry(board, &router, &book, &class_id, i, j, l, s);
                    d / 22.5f64.to_radians().cos() + wi.max(wj) / 2.0
                })
                .collect();
            let key = hw.iter().map(|v| (v * 1e6).round() as i64).collect::<Vec<_>>();
            let found = kinds.iter().find(|k| k.0 == class_id[i] && k.1.iter().map(|v| (v * 1e6).round() as i64).collect::<Vec<_>>() == key).map(|k| k.2);
            let ri = found.unwrap_or_else(|| {
                let most = hw.iter().cloned().fold(0.0, f64::max);
                let flat = hw.iter().all(|v| (v - most).abs() < 1e-9);
                base.track.push(TrackRaster { hw: most, class: class_id[i], pour: false, zone_clr: 0.0, extra: 0.0, hw_by: if flat { Vec::new() } else { hw.clone() }, cells: vec![vec![0u16; n]; layers] });
                kinds.push((class_id[i], hw.clone(), base.track.len() - 1));
                base.track.len() - 1
            });
            pair_raster[i] = Some(ri);
            pair_raster[j] = Some(ri);
        }
    }
    let banned = |list: Option<&Vec<bool>>, class: usize, l: usize, c: usize| -> bool {
        list.map(|v| v[(class * router.rule_layers + l.min(router.rule_layers - 1)) * router.rule_places + router.place[l][c] as usize]).unwrap_or(false)
    };
    let ban = board.disallow.as_ref();
    for tr in base.track.iter_mut() {
        for l in 0..layers {
            for c in 0..n {
                let here = router.place[l][c] as usize;
                let hw = if tr.hw_by.is_empty() { tr.hw } else { tr.hw_by[l.min(router.rule_layers - 1) * router.rule_places + here] };
                let need = (router.rule(&book.edge_track, tr.class, l, here) + hw + router.par.margin) as f32;
                let no = if tr.pour { banned(ban.map(|b| &b.zone), tr.class, l, c) } else { banned(ban.map(|b| &b.track), tr.class, l, c) };
                if edge[c] < need || no {
                    tr.cells[l][c] = BLOCK;
                }
            }
        }
    }
    for vr in base.via.iter_mut() {
        for c in 0..n {
            for l in (0..layers).filter(|l| vr.mask & (1 << l) != 0) {
                let here = router.place[l][c] as usize;
                let r = if vr.size_by.is_empty() { vr.r } else { vr.size_by[here].0 };
                let need = (router.rule(&book.edge_via, vr.class, l, here) + r + router.par.margin) as f32;
                if edge[c] < need || banned(ban.map(|b| &b.via), vr.class, l, c) {
                    vr.cells[c] = BLOCK;
                }
            }
        }
    }
    for o in &objs {
        router.apply(&mut base, o);
    }
    off_where_not_joined(board, &router.grid, &mut base);
    crate::say!(
        "grid {} x {} at {} mm, {} layers, {} obstacles, {} track rasters, {} via rasters, set up in {:.1} s",
        w,
        h,
        g,
        layers,
        objs.len(),
        base.track.len(),
        via_keys.len(),
        t0.elapsed().as_secs_f64()
    );

    // where each pour stays off its own pads
    let mut no_fill: HashMap<usize, FillMask> = HashMap::new();
    let mut thermals: Vec<crate::spokes::Thermal> = Vec::new();
    // A net may have several zones on one layer: the fill may go wherever any
    // of them is, and the pads are relieved once, by the first zone's settings.
    let mut seen_zone: Vec<(usize, usize)> = Vec::new();
    for z in &board.zones {
        if seen_zone.contains(&(z.net, z.layer)) {
            continue;
        }
        seen_zone.push((z.net, z.layer));
        let class = board.classes[&board.nets[z.net].class];
        let mask = no_fill.entry(z.net).or_insert_with(|| FillMask::new(layers, n));
        let same: Vec<&Zone> = board.zones.iter().filter(|o| o.net == z.net && o.layer == z.layer).collect();
        if same.iter().all(|o| !(o.outline.is_empty() && o.rings.is_empty())) {
            for c in 0..n {
                let p = router.grid.center(c);
                if !same.iter().any(|o| o.contains(p)) {
                    mask.set(z.layer, c);
                }
            }
        }
        for pad in &board.pads {
            let (Some(poly), true) = (pad.polys.get(&z.layer.to_string()), pad.net == Some(z.net)) else { continue };
            let how = pad.zone_connection.as_deref().or(z.pad_connection.as_deref()).unwrap_or("full");
            let thermal = how == "thermal" || (how == "tht_thermal" && pad.drill.is_some());
            let apart = how == "none";
            if !thermal && !apart {
                continue;
            }
            let shape = Shape::Poly(poly.clone());
            let gap = if thermal { pad.thermal_gap.unwrap_or(z.thermal_gap) } else { z.clearance.max(class.clearance) };
            let spoke_width = pad.spoke_width.unwrap_or(z.spoke_width);
            let bb = shape.bbox();
            let reach = ((bb[2] - bb[0]).powi(2) + (bb[3] - bb[1]).powi(2)).sqrt() / 2.0 + gap + spoke_width;
            let mut spokes: Vec<Shape> = Vec::new();
            if let (true, Some(at)) = (thermal, pad.at) {
                thermals.push(crate::spokes::Thermal { net: z.net, layer: z.layer, at, shape: shape.clone(), gap, spoke_width, angle: pad.spoke_angle, need: pad.min_spokes.unwrap_or(board.min_spokes) });
                for k in 0..4 {
                    let a = (pad.spoke_angle + 90.0 * k as f64).to_radians();
                    spokes.push(Shape::Seg(at, [at[0] + reach * a.cos(), at[1] - reach * a.sin()], spoke_width / 2.0));
                }
            }
            let (xa, ya, xb, yb) = router.grid.span(bb, gap);
            for y in ya..=yb {
                for x in xa..=xb {
                    let c = y * router.grid.w + x;
                    let p = router.grid.center(c);
                    if shape.dist(p) <= gap && !spokes.iter().any(|s| s.dist(p) <= 0.0) {
                        mask.set(z.layer, c);
                    }
                }
            }
        }
    }

    // exact ways into pads: from each pad's centre along its axis to the first
    // cell a class-width track may use, at the widest width that is truly
    // clear of the fixed copper
    let mut stubs: Vec<Vec<Stub>> = (0..board.nets.len()).map(|_| Vec::new()).collect();
    // Is a straight track from `a` to `b`, this wide, on the board and as far from its edge as
    // the rule there asks, wherever it is not over its own pad's copper `poly`? The cells' own
    // distances where they leave a cell to spare, else the exact geometry, sampled every
    // 0.005 mm with 0.0025 mm to spare. A pad off the board has no way in: its entry ran over
    // the gap between two pieces of a board (found by a test board, 2026-12-04). Over the pad's
    // own copper the entry adds none, so a pad with a slot drawn on Edge.Cuts through its
    // middle is entered as before (a barrel jack's pins on PCBWorld's RGBMatrixPanel board).
    let stub_on_board = |l: usize, class: usize, here: usize, a: [f64; 2], b: [f64; 2], width: f64, poly: &[[f64; 2]]| -> bool {
        let need = router.rule(&book.edge_track, class, l, here) + width / 2.0;
        let len = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt();
        let at = |q: usize, steps: usize| [a[0] + (b[0] - a[0]) * q as f64 / steps as f64, a[1] + (b[1] - a[1]) * q as f64 / steps as f64];
        let coarse = (len / g).ceil().max(1.0) as usize;
        if (0..=coarse).all(|q| edge[router.grid.cell_at(at(q, coarse))] as f64 >= need + 2.0 * g) {
            return true;
        }
        let fine = (len / 0.005).ceil().max(1.0) as usize;
        (0..=fine).all(|q| geom::in_poly(at(q, fine), poly) || geom::inside_distance(at(q, fine), &board.outline) >= need + 0.0025)
    };
    for pad in &board.pads {
        let (Some(i), Some(at)) = (pad.net, pad.at) else { continue };
        for (k, poly) in &pad.polys {
            let l: usize = k.parse().expect("layer index");
            // (no way in on a layer where a track would not be joined to the pad)
            if !pad.joins_on(l) {
                continue;
            }
            let bb = Shape::Poly(poly.clone()).bbox();
            let (pw, ph) = (bb[2] - bb[0], bb[3] - bb[1]);
            let along_x = [(1.0, 0.0), (-1.0, 0.0)];
            let along_y = [(0.0, 1.0), (0.0, -1.0)];
            let dirs: Vec<(f64, f64)> = if pw > 1.2 * ph { along_x.to_vec() } else if ph > 1.2 * pw { along_y.to_vec() } else { [along_x, along_y].concat() };
            for d in dirs {
                let mut refused = 0;
                for step in 0..=(router.par.neck_len / g) as usize {
                    let c = router.grid.cell_at([at[0] + d.0 * step as f64 * g, at[1] + d.1 * step as f64 * g]);
                    let v = base.track[profiles[i][0].track_raster].cells[l][c];
                    if !(v == 0 || v == i as u16 + 1) {
                        continue;
                    }
                    let to = router.grid.center(c);
                    let len = ((to[0] - at[0]).powi(2) + (to[1] - at[1]).powi(2)).sqrt();
                    // one kind of place from end to end, or KiCad may judge the stub by a rule the cells did not see
                    let here = router.place[l][c];
                    let steps = (len / g).ceil().max(1.0) as usize;
                    if (0..=steps).any(|q| router.place[l][router.grid.cell_at([at[0] + (to[0] - at[0]) * q as f64 / steps as f64, at[1] + (to[1] - at[1]) * q as f64 / steps as f64])] != here) {
                        break;
                    }
                    let slot = l.min(router.rule_layers - 1) * router.rule_places + here as usize;
                    let sizes = board.sizes.get(&board.nets[i].class);
                    let class_track = book.classes[class_id[i]].track;
                    let width = profiles[i].iter().map(|p| sized_width(sizes, class_track, p.width, slot)).find(|&w| stub_on_board(l, class_id[i], here as usize, at, to, w, poly) && stub_is_clear(&router, &objs, l, i as u16 + 1, at, to, w, class_id[i], here as usize));
                    if let Some(width) = width {
                        let steps = (len / 0.01).ceil().max(1.0) as usize;
                        let inside = (0..=steps).filter(|&q| geom::in_poly([at[0] + (to[0] - at[0]) * q as f64 / steps as f64, at[1] + (to[1] - at[1]) * q as f64 / steps as f64], poly)).count();
                        let outside = len * (1.0 - inside as f64 / (steps + 1) as f64);
                        stubs[i].push(Stub { layer: l, from: at, node: (l * n + c) as u32, pad_node: (l * n + router.grid.cell_at(at)) as u32, len, outside, width });
                        break;
                    }
                    refused += 1;
                    if refused > 3 {
                        break;
                    }
                }
            }
        }
    }

    let class_wide = |i: usize, s: &Stub| {
        let slot = s.layer.min(router.rule_layers - 1) * router.rule_places + router.place[s.layer][s.node as usize % n] as usize;
        s.width >= sized_width(board.sizes.get(&board.nets[i].class), book.classes[class_id[i]].track, profiles[i][0].width, slot) - 1e-9
    };
    crate::say!(
        "{} exact pad entries, {} of them at full class width",
        stubs.iter().map(|s| s.len()).sum::<usize>(),
        stubs.iter().enumerate().map(|(i, v)| v.iter().filter(|s| class_wide(i, s)).count()).sum::<usize>()
    );

    let mut mate: Vec<Option<usize>> = vec![None; board.nets.len()];
    for p in &board.pairs {
        mate[p[0]] = Some(p[1]);
        mate[p[1]] = Some(p[0]);
    }

    if std::env::var_os("PLUMB_PROFILE").is_some() {
        let gb = |b: usize| b as f64 / 1e9;
        let r = &router;
        let scratch = r.node.len() * std::mem::size_of::<crate::search::NodeState>() + r.comp.len() * 4 + r.comp_seen.len() * 4 + r.neck.len() * 4 + r.pair.len() * 4 + r.hist.len() * 4 + r.smear_seen.len() * 4;
        let place: usize = r.place.iter().map(|p| p.len()).sum();
        let fill: usize = no_fill.values().map(|m| m.bytes()).sum();
        crate::say!(
            "memory: {} track rasters + {} via rasters + copper/links = {:.2} GB per copy of the board state, held twice (fixed board and pours, working; the bare board kept as what the pours changed); search scratch {:.2} GB; places {:.2} GB; pour masks {:.2} GB",
            base.track.len(),
            base.via.len(),
            gb(base.bytes()),
            gb(scratch),
            gb(place),
            gb(fill)
        );
    }
    // --via-shrink on a board that names no least ring: said, not guessed at
    let mut notes: Vec<String> = Vec::new();
    if !no_ring.is_empty() {
        no_ring.sort();
        notes.push(format!(
            "vias keep their class's size ({}): nothing names the least ring round a via's hole. Name a maker (--fab) or a ring (--via-ring, mm; or the minimum annular width in KiCad's board setup) and a via may shrink to fit where the class's does not",
            no_ring.join(", ")
        ));
    }
    let mut job = Job { board, router, base_undo: Vec::new(), profiles, net_boxes, net_box_layers, fixed: base, order: Vec::new(), favoured: Vec::new(), stubs, mate, pair_raster, book, class_id, no_fill, dropped: Vec::new(), objs, thermals, iterations: 0, soft_routes: 0, repair_boxes: 0, notes };

    // which nets need routing
    let mut order: Vec<usize> = Vec::new();
    for (i, net) in board.nets.iter().enumerate() {
        if net.pour || named(board, i, &ignore) {
            continue;
        }
        let boxes = job.net_boxes[i].clone();
        if job.router.components(&job.fixed, i as u16 + 1, &boxes).len() > 1 {
            order.push(i);
        }
    }
    let span = |i: usize| {
        let (mut a, mut c, mut d, mut e) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for bb in &job.net_boxes[i] {
            a = a.min(bb[0]);
            c = c.min(bb[1]);
            d = d.max(bb[2]);
            e = e.max(bb[3]);
        }
        (d - a) + (e - c)
    };
    // shortest first
    order.sort_by(|a, b| span(*a).partial_cmp(&span(*b)).unwrap());
    if longest_first {
        order.reverse();
    }
    // nets named as priority go first (a stable sort: shortest first among them)
    order.sort_by_key(|&i| !named(board, i, &priority));
    job.favoured = (0..board.nets.len()).map(|i| named(board, i, &priority)).collect();
    // a differential pair routes back to back: the second right after the first
    for p in &board.pairs {
        if let (Some(a), Some(b)) = (order.iter().position(|&i| i == p[0]), order.iter().position(|&i| i == p[1])) {
            let (first, second) = (a.min(b), a.max(b));
            let net = order.remove(second);
            order.insert(first + 1, net);
        }
    }
    crate::say!("{} nets to route, {} pour nets to keep whole", order.len(), pour_raster.len());
    job.order = order.clone();
    (job, order, pour_raster)
}

/// A pad with no plated hole is joined on the first layer of its stack only (`Pad::joins_on`):
/// its copper on any other layer keeps other nets off as before and joins nothing, so it is
/// taken out of the copper its net is joined by. (Two back-side tracks ending on an edge
/// connector's back copper were taken for joined: PCBWorld's Kefersender, 2026-12-03.)
///
/// (Pads of one net that only seem to touch need no pass of their own any more: a cell counts
/// as joining copper only well inside its shape, `Grid::stamp_core`, so cells side by side mean
/// copper that overlaps.)
fn off_where_not_joined(board: &Board, grid: &Grid, base: &mut State) {
    for pad in &board.pads {
        let Some(i) = pad.net else { continue };
        for (k, poly) in &pad.polys {
            let l: usize = k.parse().expect("layer index");
            if pad.joins_on(l) {
                continue;
            }
            let shape = Shape::Poly(poly.clone());
            let (xa, ya, xb, yb) = grid.span(shape.bbox(), 0.0);
            for cy in ya..=(yb + 1).min(grid.h - 1) {
                for cx in xa..=(xb + 1).min(grid.w - 1) {
                    let c = cy * grid.w + cx;
                    if base.core[l][c] == i as u16 + 1 && shape.dist(grid.center(c)) <= 1e-9 {
                        base.core[l][c] = 0;
                    }
                }
            }
        }
    }
}
