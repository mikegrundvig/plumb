//! Breaking out the pins of a dense part before the board is routed
//! (docs/breakout-design.md; off unless `--breakout 1`).
//!
//! On a part whose pins stand too close for a track to pass between them,
//! every pin has one way out, and whichever nets are routed first run across
//! the ways the others need. A designer settles that first. So does this:
//! each dense part and a window round it are cut out as a small board of
//! their own, the small board is routed by the router itself, and the copper
//! it finds inside the window goes onto the board as copper already there.
//! The board is then routed from the ends of those breakouts. Two checks on
//! PCBWorld's boards (2026-12-04) said this was worth building: with the
//! breakout in place the connections missing over the 21 settings fell on
//! every board tried, and one board that no setting completed was completed
//! by all of them.
//!
//! Which pins change layer is not decided by a rule (the rule by the order
//! of the pins was tested against 6,529 pins as designers routed them and
//! barely beat chance). On the small board each net of the part has only to
//! get out of the window: its far end is stood in by a pad beyond an empty
//! band round the window, so it may leave anywhere and on any layer, and the
//! nets change places in the band where nothing is in their way. What the
//! window itself forces (a pad to get round, a partner inside it) is settled
//! there, with vias where they are needed and where they fit.
//!
//! What it does not do: it is not told where a net goes beyond the direction
//! of its nearest other pad; two dense parts whose windows do not overlap are
//! not settled together; a breakout the routed board did not need is cut back
//! to what was used (`finish`), not routed again.

use crate::geom::{in_poly, inside_distance, seg_dist, P};
use crate::model::*;
use std::collections::HashMap;

/// How far the window reaches past the part's pads, mm (`--breakout-window`).
/// Nine in ten of the vias designers gave fine-pitch pins are within 3.4 mm
/// of their pad (334 parts on PCBWorld's pool boards, 2026-12-04).
pub const WINDOW: f64 = 4.0;
/// The empty band round the window on the small board, mm: room for the nets
/// to change places on their way to their stand-ins.
const BAND: f64 = 8.0;
/// A stand-in pad's side and hole, mm.
const STAND_IN: f64 = 0.3;
const STAND_IN_HOLE: f64 = 0.2;
/// The fewest pads with a net, each too near a neighbour for a track to pass,
/// that make a part dense.
const PADS: usize = 8;
/// Breakout copper is cut this far inside the window's edge, mm.
const CUT: f64 = 0.15;

type Rect = [f64; 4];

fn span(poly: &[P]) -> Rect {
    poly.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])])
}

/// The box round a pad's copper, or its hole, or the point it stands at.
fn pad_box(p: &Pad) -> Option<Rect> {
    let mut b: Option<Rect> = None;
    for poly in p.polys.values() {
        let s = span(poly);
        b = Some(b.map(|b| [b[0].min(s[0]), b[1].min(s[1]), b[2].max(s[2]), b[3].max(s[3])]).unwrap_or(s));
    }
    b.or(p.drill.map(|d| [d[0] - d[2] / 2.0, d[1] - d[2] / 2.0, d[0] + d[2] / 2.0, d[1] + d[2] / 2.0])).or(p.at.map(|a| [a[0], a[1], a[0], a[1]]))
}

/// How far apart two boxes are (0 where they meet).
fn apart(a: Rect, b: Rect) -> f64 {
    let dx = (a[0] - b[2]).max(b[0] - a[2]).max(0.0);
    let dy = (a[1] - b[3]).max(b[1] - a[3]).max(0.0);
    (dx * dx + dy * dy).sqrt()
}

fn meet(a: Rect, b: Rect) -> bool {
    !(a[2] < b[0] || b[2] < a[0] || a[3] < b[1] || b[3] < a[1])
}

fn within(p: P, r: Rect) -> bool {
    p[0] >= r[0] && p[0] <= r[2] && p[1] >= r[1] && p[1] <= r[3]
}

fn dist(a: P, b: P) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

/// The parts no track can pass between the pins of: at least `PADS` surface
/// pads with a net, each nearer a neighbouring pad of the part (on its layer)
/// than a track of its own class and a clearance each side. From the board's
/// rules, not from a pitch: 0.65 mm pins are dense at 0.2 mm tracks and may
/// not be at 0.1 mm. Sorted by reference.
pub fn dense_parts(board: &Board) -> Vec<String> {
    let mut by: HashMap<&str, Vec<usize>> = HashMap::new();
    for (k, p) in board.pads.iter().enumerate() {
        if !p.reference.is_empty() && p.drill.is_none() && p.polys.len() == 1 {
            by.entry(p.reference.as_str()).or_default().push(k);
        }
    }
    let mut out: Vec<String> = Vec::new();
    for (part, pads) in by {
        let tight = pads
            .iter()
            .filter(|&&k| {
                let pad = &board.pads[k];
                let need = pad.net.and_then(|n| board.classes.get(&board.nets[n].class)).map(|c| c.track + 2.0 * c.clearance);
                let (Some(need), Some(a)) = (need, pad_box(pad)) else { return false };
                pads.iter().any(|&j| j != k && board.pads[j].polys.keys().eq(pad.polys.keys()) && pad_box(&board.pads[j]).map(|b| apart(a, b) < need).unwrap_or(false))
            })
            .count();
        if tight >= PADS {
            out.push(part.to_string());
        }
    }
    out.sort();
    out
}

/// A window: the dense parts in it and its area (x0, y0, x1, y1).
#[derive(Clone, Debug)]
pub struct Window {
    pub parts: Vec<String>,
    pub area: Rect,
}

/// A window for each dense part: its pads' box grown by `grow`, no further
/// than the board's own box. Windows that overlap are one window.
pub fn windows(board: &Board, grow: f64) -> Vec<Window> {
    let Some(outer) = board.outline.first() else { return Vec::new() };
    let bb = span(outer);
    let mut out: Vec<Window> = Vec::new();
    for part in dense_parts(board) {
        let b = board.pads.iter().filter(|p| p.reference == part).filter_map(pad_box).fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, s| [b[0].min(s[0]), b[1].min(s[1]), b[2].max(s[2]), b[3].max(s[3])]);
        out.push(Window { parts: vec![part], area: [(b[0] - grow).max(bb[0]), (b[1] - grow).max(bb[1]), (b[2] + grow).min(bb[2]), (b[3] + grow).min(bb[3])] });
    }
    // overlapping windows joined, until none overlap
    loop {
        let hit = (0..out.len()).flat_map(|i| (i + 1..out.len()).map(move |j| (i, j))).find(|&(i, j)| meet(out[i].area, out[j].area));
        let Some((i, j)) = hit else { break };
        let other = out.remove(j);
        let w = &mut out[i];
        w.area = [w.area[0].min(other.area[0]), w.area[1].min(other.area[1]), w.area[2].max(other.area[2]), w.area[3].max(other.area[3])];
        w.parts.extend(other.parts);
    }
    out
}

/// A place on a box's edge as a distance round it from its first corner, and back.
fn along(p: P, r: Rect) -> f64 {
    let (w, h) = (r[2] - r[0], r[3] - r[1]);
    if (p[1] - r[1]).abs() < 1e-6 {
        p[0] - r[0]
    } else if (p[0] - r[2]).abs() < 1e-6 {
        w + p[1] - r[1]
    } else if (p[1] - r[3]).abs() < 1e-6 {
        w + h + r[2] - p[0]
    } else {
        2.0 * w + h + r[3] - p[1]
    }
}

fn at_along(s: f64, r: Rect) -> P {
    let (w, h) = (r[2] - r[0], r[3] - r[1]);
    let s = s.rem_euclid(2.0 * (w + h));
    if s < w {
        [r[0] + s, r[1]]
    } else if s < w + h {
        [r[2], r[1] + s - w]
    } else if s < 2.0 * w + h {
        [r[2] - (s - w - h), r[3]]
    } else {
        [r[0], r[3] - (s - 2.0 * w - h)]
    }
}

/// Where the straight way from `a` (inside the box) towards `t` leaves the box.
fn leaves(a: P, t: P, r: Rect) -> Option<P> {
    let (dx, dy) = (t[0] - a[0], t[1] - a[1]);
    let mut best: Option<(f64, P)> = None;
    for (edge, level) in [(r[0], false), (r[2], false), (r[1], true), (r[3], true)] {
        let d = if level { dy } else { dx };
        if d.abs() < 1e-12 {
            continue;
        }
        let f = if level { (edge - a[1]) / d } else { (edge - a[0]) / d };
        if f <= 0.0 {
            continue;
        }
        let p = if level { [a[0] + f * dx, edge] } else { [edge, a[1] + f * dy] };
        if within(p, [r[0] - 1e-6, r[1] - 1e-6, r[2] + 1e-6, r[3] + 1e-6]) && best.map(|b| f < b.0).unwrap_or(true) {
            best = Some((f, p));
        }
    }
    best.map(|b| b.1)
}

/// The small board for a window, and the nets of the window's parts (the
/// ones whose copper is taken from its result). On it: every pad that
/// reaches into the window, the board's rules as they are, an empty band
/// round the window (no further than the board's own box), and for each of
/// the parts' nets with a pad outside the window a stand-in pad beyond the
/// band, plated through, in the direction of the net's nearest pad outside.
/// Length rules are left off: a breakout is not where a net is made longer.
pub fn window_board(board: &Board, win: &Window) -> (Board, Vec<usize>) {
    let bb = span(&board.outline[0]);
    let o: Rect = [(win.area[0] - BAND).max(bb[0]), (win.area[1] - BAND).max(bb[1]), (win.area[2] + BAND).min(bb[2]), (win.area[3] + BAND).min(bb[3])];
    let mut b = board.clone();
    let rect = vec![[o[0], o[1]], [o[2], o[1]], [o[2], o[3]], [o[0], o[3]]];
    b.outline = std::iter::once(rect)
        .chain(board.outline.iter().skip(1).filter(|h| {
            let s = span(h);
            s[0] > o[0] && s[1] > o[1] && s[2] < o[2] && s[3] < o[3]
        }).cloned())
        .collect();
    let kept: Vec<bool> = board.pads.iter().map(|p| pad_box(p).map(|x| meet(x, win.area)).unwrap_or(false)).collect();
    b.pads = board.pads.iter().zip(&kept).filter(|(_, k)| **k).map(|(p, _)| p.clone()).collect();
    b.tracks.retain(|t| within(t.a, win.area) || within(t.b, win.area));
    b.vias.retain(|v| within(v.p, win.area));
    b.footprints.clear();
    b.skew_groups.clear();
    for n in b.nets.iter_mut() {
        (n.length_min, n.length_max, n.length_opt, n.skew_max) = (None, None, None, None);
    }
    let mut nets: Vec<usize> = board.pads.iter().filter(|p| win.parts.contains(&p.reference)).filter_map(|p| p.net).filter(|&n| !board.nets[n].pour).collect();
    nets.sort();
    nets.dedup();
    // the stand-ins: on a ring just inside the small board's edge, each where the straight way
    // from the net's pin to its nearest pad outside the window crosses the ring
    let inset = board.edge_clearance + STAND_IN / 2.0 + 0.5;
    let ring: Rect = [o[0] + inset, o[1] + inset, o[2] - inset, o[3] - inset];
    let mut stand: Vec<(f64, usize, usize)> = Vec::new(); // place along the ring, net, the pin's pad
    for &n in &nets {
        let pins: Vec<usize> = (0..board.pads.len()).filter(|&k| board.pads[k].net == Some(n) && win.parts.contains(&board.pads[k].reference) && board.pads[k].at.is_some()).collect();
        let far: Vec<P> = board.pads.iter().zip(&kept).filter(|(p, k)| p.net == Some(n) && !**k).filter_map(|(p, _)| p.at).collect();
        let mut best: Option<(f64, usize, P)> = None;
        for &k in &pins {
            for &t in &far {
                let d = dist(board.pads[k].at.unwrap(), t);
                if best.map(|b| d < b.0).unwrap_or(true) {
                    best = Some((d, k, t));
                }
            }
        }
        let Some((d, k, t)) = best else { continue };
        let a = board.pads[k].at.unwrap();
        // (a target nearer than the ring: the same direction, carried on to the ring)
        let far_on = [a[0] + (t[0] - a[0]) / d.max(1e-9) * 1e4, a[1] + (t[1] - a[1]) / d.max(1e-9) * 1e4];
        if let Some(e) = leaves(a, far_on, ring) {
            stand.push((along(e, ring), n, k));
        }
    }
    stand.sort_by(|x, y| x.0.partial_cmp(&y.0).unwrap().then(x.1.cmp(&y.1)));
    // no two nearer than a stand-in and a clearance each side; if the ring is too short for
    // that from where they fall, evenly round it in the same order
    let clearance = board.classes.values().map(|c| c.clearance).fold(0.0, f64::max).max(board.hole_to_hole);
    let gap = STAND_IN + 2.0 * clearance + 0.1;
    let round = 2.0 * ((ring[2] - ring[0]) + (ring[3] - ring[1]));
    for i in 1..stand.len() {
        if stand[i].0 < stand[i - 1].0 + gap {
            stand[i].0 = stand[i - 1].0 + gap;
        }
    }
    if stand.len() > 1 && stand[stand.len() - 1].0 + gap > stand[0].0 + round {
        let n = stand.len() as f64;
        for (i, s) in stand.iter_mut().enumerate() {
            s.0 = i as f64 * round / n;
        }
    }
    for (i, &(s, n, k)) in stand.iter().enumerate() {
        let p = at_along(s, ring);
        let h = STAND_IN / 2.0;
        let square = vec![[p[0] - h, p[1] - h], [p[0] + h, p[1] - h], [p[0] + h, p[1] + h], [p[0] - h, p[1] + h]];
        let mut pad = board.pads[k].clone();
        pad.reference = String::new();
        pad.num = format!("out{}", i + 1);
        pad.net = Some(n);
        pad.polys = (0..board.layers).map(|l| (l.to_string(), square.clone())).collect();
        pad.drill = Some([p[0], p[1], STAND_IN_HOLE]);
        pad.slot = None;
        pad.plated = true;
        pad.at = Some(p);
        pad.zone_connection = None;
        (pad.thermal_gap, pad.spoke_width, pad.min_spokes) = (None, None, None);
        pad.pad_to_die = 0.0;
        b.pads.push(pad);
    }
    (b, nets)
}

/// The part of a-b inside a box (Liang-Barsky).
fn clip(a: P, b: P, r: Rect) -> Option<(P, P)> {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let (mut t0, mut t1) = (0.0f64, 1.0f64);
    for (p, q) in [(-dx, a[0] - r[0]), (dx, r[2] - a[0]), (-dy, a[1] - r[1]), (dy, r[3] - a[1])] {
        if p.abs() < 1e-12 {
            if q < 0.0 {
                return None;
            }
            continue;
        }
        let f = q / p;
        if p < 0.0 {
            t0 = t0.max(f);
        } else {
            t1 = t1.min(f);
        }
    }
    (t0 < t1).then(|| ([a[0] + t0 * dx, a[1] + t0 * dy], [a[0] + t1 * dx, a[1] + t1 * dy]))
}

/// Breakout copper: tracks and vias to stand on the board as copper already there.
#[derive(Default, Clone)]
pub struct Breakout {
    pub tracks: Vec<InTrack>,
    pub vias: Vec<InVia>,
}

/// From a routed small board, the copper of the window's nets that lies
/// inside the window, tracks cut a little inside its edge. Only what hangs
/// together from a pad of its net in the window is taken (a track that left
/// the window and came back is a piece on its own: not taken), and nothing
/// nearer the board's real edge than a track may be (the small board's edge
/// is a box; the board's may not be).
pub fn collect(board: &Board, win: &Window, nets: &[usize], out: &Output) -> Breakout {
    let index: HashMap<&str, usize> = nets.iter().map(|&n| (board.nets[n].name.as_str(), n)).collect();
    let area: Rect = [win.area[0] + CUT, win.area[1] + CUT, win.area[2] - CUT, win.area[3] - CUT];
    let on_board = |p: P, half: f64| inside_distance(p, &board.outline) >= board.edge_clearance + half + 0.05;
    let mut tracks: Vec<InTrack> = Vec::new();
    for t in &out.tracks {
        let Some(&n) = index.get(t.net.as_str()) else { continue };
        let Some((a, b)) = clip(t.a, t.b, area) else { continue };
        if dist(a, b) > 0.02 && on_board(a, t.w / 2.0) && on_board(b, t.w / 2.0) {
            tracks.push(InTrack { net: Some(n), layer: t.layer, a, b, w: t.w, rules: None });
        }
    }
    let mut vias: Vec<InVia> = Vec::new();
    for v in &out.vias {
        let Some(&n) = index.get(v.net.as_str()) else { continue };
        let h = v.d / 2.0;
        if within(v.p, [area[0] + h, area[1] + h, area[2] - h, area[3] - h]) && on_board(v.p, h) {
            vias.push(InVia { net: Some(n), p: v.p, d: v.d, drill: v.drill, layers: Some(v.layers), rules: None });
        }
    }
    // what hangs together from a pad of its net: (is a via, its index)
    let n_t = tracks.len();
    let total = n_t + vias.len();
    let on_pad = |net: usize, layer: usize, p: P| board.pads.iter().any(|pad| pad.net == Some(net) && pad.polys.get(&layer.to_string()).map(|poly| in_poly(p, poly)).unwrap_or(false));
    let touches = |i: usize, j: usize| -> bool {
        match (i < n_t, j < n_t) {
            (true, true) => {
                let (a, b) = (&tracks[i], &tracks[j]);
                a.net == b.net && a.layer == b.layer && (seg_dist(a.a, b.a, b.b) <= b.w / 2.0 + 1e-3 || seg_dist(a.b, b.a, b.b) <= b.w / 2.0 + 1e-3 || seg_dist(b.a, a.a, a.b) <= a.w / 2.0 + 1e-3 || seg_dist(b.b, a.a, a.b) <= a.w / 2.0 + 1e-3)
            }
            (true, false) | (false, true) => {
                let (t, v) = if i < n_t { (&tracks[i], &vias[j - n_t]) } else { (&tracks[j], &vias[i - n_t]) };
                let l = v.layers.unwrap_or([0, board.layers - 1]);
                t.net == v.net && l[0] <= t.layer && t.layer <= l[1] && seg_dist(v.p, t.a, t.b) <= v.d / 2.0
            }
            (false, false) => false,
        }
    };
    let mut held = vec![false; total];
    let mut stack: Vec<usize> = Vec::new();
    for i in 0..total {
        let seed = if i < n_t {
            let t = &tracks[i];
            on_pad(t.net.unwrap(), t.layer, t.a) || on_pad(t.net.unwrap(), t.layer, t.b)
        } else {
            let v = &vias[i - n_t];
            let l = v.layers.unwrap_or([0, board.layers - 1]);
            (l[0]..=l[1]).any(|layer| on_pad(v.net.unwrap(), layer, v.p))
        };
        if seed {
            held[i] = true;
            stack.push(i);
        }
    }
    while let Some(i) = stack.pop() {
        for j in 0..total {
            if !held[j] && touches(i, j) {
                held[j] = true;
                stack.push(j);
            }
        }
    }
    let mut tracks: Vec<InTrack> = tracks.into_iter().enumerate().filter(|(i, _)| held[*i]).map(|(_, t)| t).collect();
    let vias: Vec<InVia> = vias.into_iter().enumerate().filter(|(i, _)| held[n_t + *i]).map(|(_, v)| v).collect();
    // A track cut at the window's edge can end beside a pad of its own net that reaches into the
    // window: copper on copper, and its end not in the pad. KiCad joins a track to a pad by the
    // track's end, so it would read that as unconnected while the copper touches (PCBWorld's
    // 0482: a pin and a header pad 5 mm from it, the whole connection inside the window but for
    // its last 0.6 mm, 2026-12-04). Such an end is drawn back until it is clear of the pad, and
    // the board's own routing makes the last of the way.
    loop {
        let mut changed = false;
        let mut k = 0;
        while k < tracks.len() {
            let (net, layer, w) = (tracks[k].net.unwrap(), tracks[k].layer, tracks[k].w);
            let mut gone = false;
            for end in 0..2 {
                let (e, from) = if end == 0 { (tracks[k].a, tracks[k].b) } else { (tracks[k].b, tracks[k].a) };
                let joined = on_pad(net, layer, e)
                    || tracks.iter().enumerate().any(|(j, o)| j != k && o.net == Some(net) && o.layer == layer && seg_dist(e, o.a, o.b) <= o.w / 2.0 + 1e-3)
                    || vias.iter().any(|v| v.net == Some(net) && seg_dist(e, v.p, v.p) <= v.d / 2.0);
                if joined {
                    continue;
                }
                // how near a pad of its net the end's copper comes
                let near = |q: P| board.pads.iter().filter(|pad| pad.net == Some(net)).filter_map(|pad| pad.polys.get(&layer.to_string())).map(|poly| crate::geom::Shape::Poly(poly.clone()).dist(q)).fold(f64::MAX, f64::min);
                let clear = w / 2.0 + 0.1;
                if near(e) >= clear {
                    continue;
                }
                let len = dist(e, from);
                let steps = (len / 0.05).floor() as usize;
                let back = (1..=steps).map(|i| i as f64 * 0.05 / len).map(|f| [e[0] + f * (from[0] - e[0]), e[1] + f * (from[1] - e[1])]).find(|&q| near(q) >= clear);
                match back {
                    Some(q) if dist(q, from) > 0.02 => {
                        if end == 0 { tracks[k].a = q } else { tracks[k].b = q }
                    }
                    _ => gone = true,
                }
                changed = true;
                if gone {
                    break;
                }
            }
            if gone {
                tracks.remove(k);
            } else {
                k += 1;
            }
        }
        if !changed {
            break;
        }
    }
    Breakout { tracks, vias }
}

/// The breakouts for a board: each window's small board routed with the same
/// options as the board itself (never with a breakout of its own, with
/// square corners: the copper is cut and joined again, and without the
/// repair: see below), and its copper taken.
///
/// Without the repair, because a net the small board leaves unconnected is
/// not lost: it gets no breakout, or part of one, and the board's own runs
/// route it and repair round it. With it, a small board no setting completed
/// sent all 21 through the repair: 171 s on PCBWorld's 0588, 303 s on 0638's
/// first window, and on 0588, 0583 and 0638 the setting kept was not one the
/// repair had bettered (2026-12-05).
pub fn find(board: &Board, args: &[String]) -> Breakout {
    let grow = crate::setup::arg(args, "--breakout-window", WINDOW);
    let mut found = Breakout::default();
    for win in windows(board, grow) {
        let (small, nets) = window_board(board, &win);
        let mut a: Vec<String> = ["--breakout", "0", "--round", "0", "--repair", "0"].iter().map(|s| s.to_string()).collect();
        a.extend(args.iter().cloned());
        crate::say!("breakout: {} in a window of {:.1} x {:.1} mm, {} nets", win.parts.join(", "), win.area[2] - win.area[0], win.area[3] - win.area[1], nets.len());
        let out = crate::solve_plain(&small, &a);
        let got = collect(board, &win, &nets, &out);
        crate::say!("breakout: {}: {} tracks and {} vias taken ({} connections missing on the small board)", win.parts.join(", "), got.tracks.len(), got.vias.len(), out.missing);
        found.tracks.extend(got.tracks);
        found.vias.extend(got.vias);
    }
    found
}

/// The board with the breakouts on it as copper already there.
pub fn apply(board: &Board, found: &Breakout) -> Board {
    let mut b = board.clone();
    b.tracks.extend(found.tracks.iter().cloned());
    b.vias.extend(found.vias.iter().cloned());
    b
}

/// After the board is routed with the breakouts on it: each breakout cut
/// back to what the result uses, and what is left written into the result
/// (the breakouts are the router's copper, not the designer's: the board as
/// it came has none of it). A track is kept between the first and the last
/// place other copper of its net touches it; one touched at a single place,
/// or nowhere, leads nowhere and goes, and so does a via that fewer than two
/// things hang on. Round again until nothing changes, since taking one dead
/// end away can make another.
pub fn finish(board: &Board, out: &mut Output, found: Breakout) {
    let index: HashMap<&str, usize> = board.nets.iter().enumerate().map(|(i, n)| (n.name.as_str(), i)).collect();
    let Breakout { mut tracks, mut vias } = found;
    // the copper that stays whatever happens here: (net, layer, a, b, width) and (net, at, diameter, first, last layer)
    let mut segs: Vec<(usize, usize, P, P, f64)> = out.tracks.iter().filter_map(|t| index.get(t.net.as_str()).map(|&n| (n, t.layer, t.a, t.b, t.w))).collect();
    segs.extend(board.tracks.iter().filter_map(|t| t.net.map(|n| (n, t.layer, t.a, t.b, t.w))));
    let mut dots: Vec<(usize, P, f64, usize, usize)> = out.vias.iter().filter_map(|v| index.get(v.net.as_str()).map(|&n| (n, v.p, v.d, v.layers[0], v.layers[1]))).collect();
    dots.extend(board.vias.iter().filter_map(|v| v.net.map(|n| (n, v.p, v.d, v.layers.map(|l| l[0]).unwrap_or(0), v.layers.map(|l| l[1]).unwrap_or(board.layers - 1)))));
    let pad_at = |net: usize, layer: usize, p: P| board.pads.iter().any(|pad| pad.net == Some(net) && pad.polys.get(&layer.to_string()).map(|poly| in_poly(p, poly)).unwrap_or(false));
    loop {
        let mut changed = false;
        let mut k = 0;
        while k < tracks.len() {
            let (net, layer, a, b, w) = (tracks[k].net.unwrap(), tracks[k].layer, tracks[k].a, tracks[k].b, tracks[k].w);
            let len = dist(a, b).max(1e-9);
            let along = |q: P| (((q[0] - a[0]) * (b[0] - a[0]) + (q[1] - a[1]) * (b[1] - a[1])) / (len * len)).clamp(0.0, 1.0);
            // every place other copper of the net touches this track, as how far along it (0 at a, 1 at b)
            let mut touch: Vec<f64> = Vec::new();
            if pad_at(net, layer, a) {
                touch.push(0.0);
            }
            if pad_at(net, layer, b) {
                touch.push(1.0);
            }
            let others = segs.iter().copied().chain(tracks.iter().enumerate().filter(|(j, _)| *j != k).map(|(_, t)| (t.net.unwrap(), t.layer, t.a, t.b, t.w)));
            for (n2, l2, a2, b2, w2) in others {
                if n2 != net || l2 != layer {
                    continue;
                }
                for e in [a2, b2] {
                    if seg_dist(e, a, b) <= w / 2.0 + 1e-3 {
                        touch.push(along(e));
                    }
                }
                if seg_dist(a, a2, b2) <= w2 / 2.0 + 1e-3 {
                    touch.push(0.0);
                }
                if seg_dist(b, a2, b2) <= w2 / 2.0 + 1e-3 {
                    touch.push(1.0);
                }
            }
            let all_dots = dots.iter().copied().chain(vias.iter().map(|v| (v.net.unwrap(), v.p, v.d, v.layers.map(|l| l[0]).unwrap_or(0), v.layers.map(|l| l[1]).unwrap_or(board.layers - 1))));
            for (n2, p, d, l0, l1) in all_dots {
                if n2 == net && l0 <= layer && layer <= l1 && seg_dist(p, a, b) <= d / 2.0 {
                    touch.push(along(p));
                }
            }
            let (lo, hi) = touch.iter().fold((f64::MAX, f64::MIN), |(lo, hi), &t| (lo.min(t), hi.max(t)));
            if touch.is_empty() || (hi - lo) * len < 0.02 {
                tracks.remove(k);
                changed = true;
                continue;
            }
            if lo * len > 0.01 || (1.0 - hi) * len > 0.01 {
                let at = |f: f64| [a[0] + f * (b[0] - a[0]), a[1] + f * (b[1] - a[1])];
                tracks[k].a = at(lo);
                tracks[k].b = at(hi);
                changed = true;
            }
            k += 1;
        }
        let mut k = 0;
        while k < vias.len() {
            let v = &vias[k];
            let (net, p, d) = (v.net.unwrap(), v.p, v.d);
            let (l0, l1) = (v.layers.map(|l| l[0]).unwrap_or(0), v.layers.map(|l| l[1]).unwrap_or(board.layers - 1));
            let on = segs.iter().copied().chain(tracks.iter().map(|t| (t.net.unwrap(), t.layer, t.a, t.b, t.w))).filter(|&(n2, l2, a2, b2, _)| n2 == net && l0 <= l2 && l2 <= l1 && seg_dist(p, a2, b2) <= d / 2.0).count();
            let pads = (l0..=l1).filter(|&l| pad_at(net, l, p)).count().min(1);
            if on + pads < 2 {
                vias.remove(k);
                changed = true;
                continue;
            }
            k += 1;
        }
        if !changed {
            break;
        }
    }
    for t in tracks {
        out.track_mm += dist(t.a, t.b);
        segs.push((t.net.unwrap(), t.layer, t.a, t.b, t.w));
        out.tracks.push(OutTrack { net: board.nets[t.net.unwrap()].name.clone(), layer: t.layer, a: t.a, b: t.b, w: t.w });
    }
    for v in vias {
        out.vias.push(OutVia { net: board.nets[v.net.unwrap()].name.clone(), p: v.p, d: v.d, drill: v.drill, layers: v.layers.unwrap_or([0, board.layers - 1]) });
    }
    // (a breakout's vias may be ones shrunk to fit in its window)
    out.shrunk_vias = crate::run::shrunk(board, &out.vias);
}
