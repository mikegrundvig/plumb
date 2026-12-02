//! The review: what a person checking a routed board would look at that
//! KiCad's DRC does not. A board can pass the DRC and still be one nobody
//! should order: vias in solder pads, decoupling caps far from the pins they
//! serve, a motor track too thin for its current, a ground plane cut up by
//! signals, an exposed pad with no via to carry its heat away.
//!
//! Each check gives pass, warn or fail with the numbers and the parts
//! involved, so whoever placed the parts (a person or a program) can act on
//! it. Fail: the board should not be built like this. Warn: worth a look,
//! often fine. The limits come from the intent file's `[review]` and
//! `[[current]]` (`constraints.rs`), with the usual defaults.

use crate::constraints::Constraints;
use crate::geom::{in_poly, P};
use crate::model::*;
use serde::Serialize;
use serde_json::{json, Value};

#[derive(Serialize)]
pub struct Check {
    pub check: String,
    /// "pass", "warn" or "fail".
    pub status: String,
    pub summary: String,
    pub items: Vec<Value>,
}

impl Check {
    fn new(check: &str, status: &str, summary: String, items: Vec<Value>) -> Check {
        Check { check: check.into(), status: status.into(), summary, items }
    }
}

/// A net that is a supply rail, by the usual names (+3V3, VCC, VDD, VBUS,
/// VIN, VM, 5V, 1V8, ...), or one the intent file lists.
pub fn is_rail(name: &str, listed: &[String]) -> bool {
    if listed.iter().any(|l| l == name) {
        return true;
    }
    let n = name.trim_start_matches('/').to_ascii_uppercase();
    if n.starts_with('+') {
        return true;
    }
    if ["VCC", "VDD", "VBUS", "VIN", "VBAT", "VSYS", "VM", "VS", "VREG", "VOUT"].iter().any(|p| n == *p || n.starts_with(&format!("{p}_")) || n.starts_with(&format!("{p}-"))) {
        return true;
    }
    // a voltage in the name: 3V3, 5V, 1V8, 12V, 5V0
    let b = n.as_bytes();
    (0..b.len()).any(|i| b[i] == b'V' && i > 0 && b[i - 1].is_ascii_digit())
}

/// A net that is ground, by its name.
pub fn is_ground(name: &str) -> bool {
    let n = name.to_ascii_uppercase();
    n.contains("GND") || n == "VSS" || n == "0V"
}

/// A track this short ending in one of its net's pads is the pad's way in.
const PAD_ENTRY: f64 = 1.5;

fn dist(a: P, b: P) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

/// Which segments are a pad's way in: those with every point within
/// PAD_ENTRY of a pad, measured along the track (one net's
/// segments as (layer, a, b, width)).
fn entries(segs: &[(usize, P, P, f64)], at_pad: &dyn Fn(usize, P) -> bool) -> Vec<bool> {
    let same = |a: P, b: P| dist(a, b) < 1e-3;
    // distance from a pad to each segment's ends, shortest first
    let mut reach: Vec<[f64; 2]> = vec![[f64::INFINITY; 2]; segs.len()];
    for (k, s) in segs.iter().enumerate() {
        let len = dist(s.1, s.2);
        if at_pad(s.0, s.1) {
            reach[k] = [0.0, len];
        }
        if at_pad(s.0, s.2) {
            reach[k] = [len.min(reach[k][0]), 0.0];
        }
    }
    loop {
        let mut changed = false;
        for k in 0..segs.len() {
            let (layer, a, b, _) = segs[k];
            let len = dist(a, b);
            for (end, q) in [(0, a), (1, b)] {
                let near = segs.iter().enumerate().filter(|(m, t)| *m != k && t.0 == layer).flat_map(|(m, t)| {
                    [(same(t.1, q), reach[m][0]), (same(t.2, q), reach[m][1])]
                }).filter(|x| x.0).map(|x| x.1).fold(f64::INFINITY, f64::min);
                if near < reach[k][end] - 1e-9 {
                    reach[k][end] = near;
                    changed = true;
                }
            }
            let far = [reach[k][0].min(reach[k][1] + len), reach[k][1].min(reach[k][0] + len)];
            if far[0] < reach[k][0] - 1e-9 || far[1] < reach[k][1] - 1e-9 {
                reach[k] = far;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    // a segment's farthest point from a pad, along the track: its middle when
    // both ends lead to pads (a track from one pad to the next is not a way in)
    segs.iter().zip(&reach).map(|(s, r)| (r[0] + r[1] + dist(s.1, s.2)) / 2.0 <= PAD_ENTRY + 1e-9).collect()
}

fn pad_centre(p: &Pad) -> P {
    p.at.unwrap_or_else(|| {
        let pts: Vec<P> = p.polys.values().flatten().copied().collect();
        let n = pts.len().max(1) as f64;
        [pts.iter().map(|q| q[0]).sum::<f64>() / n, pts.iter().map(|q| q[1]).sum::<f64>() / n]
    })
}

fn name(p: &Pad) -> String {
    format!("{}.{}", p.reference, p.num)
}

fn round(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// Every via on the routed board, routed or there before: net name, place,
/// first and last copper layer.
fn all_vias(board: &Board, out: &Output) -> Vec<(String, P, usize, usize)> {
    let mut v: Vec<(String, P, usize, usize)> = out.vias.iter().map(|v| (v.net.clone(), v.p, v.layers[0], v.layers[1])).collect();
    for b in &board.vias {
        if let Some(i) = b.net {
            let [l0, l1] = b.layers.unwrap_or([0, board.layers.saturating_sub(1)]);
            v.push((board.nets[i].name.clone(), b.p, l0, l1));
        }
    }
    v
}

pub fn review(board: &Board, out: &Output, intent: &Constraints) -> Vec<Check> {
    vec![
        vias_in_pads(board, out),
        decoupling(board, intent),
        current(board, out, intent),
        planes(board, out),
        exposed_pads(board, out),
        pairs(out),
        sharp_corners(board, out),
    ]
}

/// A via in a small solder pad draws the solder down the hole.
fn vias_in_pads(board: &Board, out: &Output) -> Check {
    let exposed: Vec<usize> = crate::setup::exposed_pads(board).into_iter().map(|(k, _)| k).collect();
    let mut items = Vec::new();
    for (net, p, l0, l1) in all_vias(board, out) {
        for (k, pad) in board.pads.iter().enumerate() {
            if pad.drill.is_some() || exposed.contains(&k) || pad.net.map(|i| board.nets[i].name != net).unwrap_or(true) {
                continue;
            }
            if pad.polys.iter().any(|(l, poly)| l.parse::<usize>().map(|l| l0 <= l && l <= l1).unwrap_or(false) && in_poly(p, poly)) {
                items.push(json!({ "pad": name(pad), "net": net, "at": [round(p[0]), round(p[1])] }));
            }
        }
    }
    let n = items.len();
    if n == 0 {
        Check::new("vias_in_pads", "pass", "no via in a surface pad (exposed pads excepted)".into(), items)
    } else {
        Check::new("vias_in_pads", "fail", format!("{n} via{} in surface pads: solder runs down an open via", if n == 1 { "" } else { "s" }), items)
    }
}

/// Every power pin of an IC with a small decoupling cap close by. A cap is
/// a two-pad C part from a rail (`is_rail`) to ground; small = no bigger than an 0805
/// (bigger ones are bulk, and may stand anywhere on the rail); an IC is a U
/// part of five pads or more.
fn decoupling(board: &Board, intent: &Constraints) -> Check {
    let limit = intent.review.decap_within;
    let fp_area = |r: &str| {
        board.footprints.iter().find(|f| f.reference == r).map(|f| {
            let pts: Vec<P> = f.courtyard.iter().flatten().copied().collect();
            if pts.is_empty() {
                return f64::MAX;
            }
            let (x0, x1) = pts.iter().fold((f64::MAX, f64::MIN), |a, p| (a.0.min(p[0]), a.1.max(p[0])));
            let (y0, y1) = pts.iter().fold((f64::MAX, f64::MIN), |a, p| (a.0.min(p[1]), a.1.max(p[1])));
            (x1 - x0) * (y1 - y0)
        })
    };
    let starts = |r: &str, pre: &str| r.starts_with(pre) && r[pre.len()..].chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false);
    let pads_of = |r: &str| -> Vec<&Pad> { board.pads.iter().filter(|p| p.reference == r).collect() };
    // the small caps: (pad on the rail, rail net)
    let mut caps: Vec<(&Pad, usize)> = Vec::new();
    let mut rails: Vec<usize> = Vec::new();
    for f in &board.footprints {
        if !starts(&f.reference, "C") || fp_area(&f.reference).map(|a| a > 7.5).unwrap_or(true) {
            continue;
        }
        let ps: Vec<&Pad> = pads_of(&f.reference);
        if ps.len() != 2 {
            continue;
        }
        let nets: Vec<Option<usize>> = ps.iter().map(|p| p.net).collect();
        let ground = |n: Option<usize>| n.map(|i| is_ground(&board.nets[i].name)).unwrap_or(false);
        for (k, p) in ps.iter().enumerate() {
            if let (Some(i), true) = (p.net, ground(nets[1 - k])) {
                if !is_ground(&board.nets[i].name) && is_rail(&board.nets[i].name, &intent.review.rails) {
                    caps.push((p, i));
                    if !rails.contains(&i) {
                        rails.push(i);
                    }
                }
            }
        }
    }
    let mut items = Vec::new();
    let mut far = 0;
    for f in &board.footprints {
        if !(starts(&f.reference, "U") || starts(&f.reference, "IC")) || pads_of(&f.reference).len() < 5 {
            continue;
        }
        for pin in pads_of(&f.reference).into_iter().filter(|p| p.net.map(|i| rails.contains(&i)).unwrap_or(false)) {
            let i = pin.net.unwrap();
            let at = pad_centre(pin);
            let nearest = caps.iter().filter(|(_, n)| *n == i).map(|(c, _)| (dist(pad_centre(c), at), c.reference.clone())).min_by(|a, b| a.0.total_cmp(&b.0));
            let (d, cap) = match nearest {
                Some((d, c)) => (d, c),
                None => continue,
            };
            let ok = d <= limit + 1e-9;
            if !ok {
                far += 1;
            }
            items.push(json!({ "pin": name(pin), "net": board.nets[i].name, "nearest_cap": cap, "mm": round(d), "ok": ok }));
        }
    }
    if items.is_empty() {
        return Check::new("decoupling", "pass", "no IC power pin with a small decoupling cap on its rail".into(), items);
    }
    if far == 0 {
        Check::new("decoupling", "pass", format!("every IC power pin has a small cap within {limit} mm"), items)
    } else {
        Check::new("decoupling", "warn", format!("{far} IC power pin{} with no small cap within {limit} mm (pad centre to pad centre)", if far == 1 { "" } else { "s" }), items)
    }
}

/// Track width for a current by IPC-2221: area (mil^2) = (I / (k dT^0.44))^(1/0.725),
/// k 0.048 on an outer layer, 0.024 inside; width = area / (1.378 mil per oz).
pub fn width_for(amps: f64, temp_rise: f64, oz: f64, outer: bool) -> f64 {
    let k = if outer { 0.048 } else { 0.024 };
    let area = (amps / (k * temp_rise.powf(0.44))).powf(1.0 / 0.725);
    area / (1.378 * oz) * 0.0254
}

/// Set each net's `carry` from the intent file's currents: the outer-layer
/// width IPC-2221 asks (an inner layer asks more, and the review says so).
pub fn carry(board: &mut Board, intent: &Constraints) {
    for c in &intent.current {
        let w = width_for(c.amps, intent.review.temp_rise, intent.review.copper_oz, true);
        for i in 0..board.nets.len() {
            if crate::setup::named(board, i, &c.nets) {
                let net = &mut board.nets[i];
                net.carry = Some(net.carry.unwrap_or(0.0).max(w));
            }
        }
    }
}

fn current(board: &Board, out: &Output, intent: &Constraints) -> Check {
    if intent.current.is_empty() {
        return Check::new("current", "skip", "not checked: no currents given ([[current]] in the intent file)".into(), Vec::new());
    }
    // a pad's way in is short and may be as narrow as the pad: a QFN pin is
    // 0.25 mm wide whatever the current. Judged on the rest of the net. The way
    // in may bend (a dog-leg out of the pin is several segments), so it is
    // measured along the track from the pad, not one segment at a time.
    let last = board.layers.saturating_sub(1);
    let mut items = Vec::new();
    let mut thin = 0;
    for c in &intent.current {
        for (i, net) in board.nets.iter().enumerate() {
            if !crate::setup::named(board, i, &c.nets) {
                continue;
            }
            // the narrowest track on each layer, routed or there before
            let segs: Vec<(usize, P, P, f64)> = out.tracks.iter().filter(|t| t.net == net.name).map(|t| (t.layer, t.a, t.b, t.w))
                .chain(board.tracks.iter().filter(|t| t.net == Some(i)).map(|t| (t.layer, t.a, t.b, t.w)))
                .collect();
            let pads: Vec<&Pad> = board.pads.iter().filter(|p| p.net == Some(i)).collect();
            let at_pad = |layer: usize, q: P| pads.iter().any(|p| p.polys.get(&layer.to_string()).map(|poly| in_poly(q, poly)).unwrap_or(false));
            let inside = entries(&segs, &at_pad);
            let mut widths: Vec<(usize, f64)> = segs.iter().enumerate().filter(|(k, _)| !inside[*k]).map(|(_, s)| (s.0, s.3)).collect();
            widths.extend(out.arcs.iter().filter(|a| a.net == net.name).map(|a| (a.layer, a.w)));
            for layer in 0..board.layers {
                let Some(w) = widths.iter().filter(|x| x.0 == layer).map(|x| x.1).reduce(f64::min) else { continue };
                let need = width_for(c.amps, intent.review.temp_rise, intent.review.copper_oz, layer == 0 || layer == last);
                let ok = w + 1e-6 >= need;
                if !ok {
                    thin += 1;
                }
                items.push(json!({ "net": net.name, "layer": layer, "amps": c.amps, "narrowest_mm": round(w), "needs_mm": round(need), "ok": ok }));
            }
        }
    }
    if thin == 0 {
        Check::new("current", "pass", "every track wide enough for its net's current (pad entries up to 1.5 mm aside)".into(), items)
    } else {
        Check::new("current", "fail", format!("{thin} net/layer{} with a track too narrow for its current (IPC-2221, {} deg C rise, {} oz)", if thin == 1 { "" } else { "s" }, intent.review.temp_rise, intent.review.copper_oz), items)
    }
}

/// Pours in pieces, fill islands no via reaches, and how much signal track
/// runs through each pour's layer (every mm of it is a cut in the plane).
fn planes(board: &Board, out: &Output) -> Check {
    let mut items = Vec::new();
    let mut seen: Vec<(usize, usize)> = Vec::new();
    for z in &board.zones {
        if seen.contains(&(z.net, z.layer)) {
            continue;
        }
        seen.push((z.net, z.layer));
        let pour = &board.nets[z.net].name;
        let cut: f64 = out.tracks.iter().filter(|t| t.layer == z.layer && t.net != *pour).map(|t| dist(t.a, t.b)).sum();
        items.push(json!({ "pour": pour, "layer": z.layer, "signal_track_mm": round(cut), "in_pieces": out.split_pours.contains(pour) }));
    }
    if items.is_empty() {
        return Check::new("planes", "pass", "no pours".into(), items);
    }
    if !out.split_pours.is_empty() {
        Check::new("planes", "fail", format!("pour{} in pieces: {}", if out.split_pours.len() == 1 { "" } else { "s" }, out.split_pours.join(", ")), items)
    } else if out.unstitched_islands > 0 {
        Check::new("planes", "warn", format!("{} fill island{} no via reaches", out.unstitched_islands, if out.unstitched_islands == 1 { "" } else { "s" }), items)
    } else {
        Check::new("planes", "pass", "every pour whole".into(), items)
    }
}

/// An exposed pad carries heat and ground down through vias in it.
fn exposed_pads(board: &Board, out: &Output) -> Check {
    let vias = all_vias(board, out);
    let mut items: Vec<Value> = Vec::new();
    let mut bare = 0;
    for (k, _) in crate::setup::exposed_pads(board) {
        let pad = &board.pads[k];
        if items.iter().any(|i| i["pad"] == name(pad)) {
            continue; // a pad drawn in pieces (one number) is one pad
        }
        let net = pad.net.map(|i| board.nets[i].name.clone()).unwrap_or_default();
        let routed = vias.iter().filter(|(vn, p, _, _)| *vn == net && pad.polys.values().any(|poly| in_poly(*p, poly))).count();
        // and the plated holes the footprint itself has in the pad (KiCad's ThermalVias footprints)
        let own = board.pads.iter().filter(|q| q.reference == pad.reference && q.drill.is_some() && q.net == pad.net).filter(|q| q.at.map(|a| pad.polys.values().any(|poly| in_poly(a, poly))).unwrap_or(false)).count();
        let n = routed + own;
        if n == 0 {
            bare += 1;
        }
        items.push(json!({ "pad": name(pad), "net": net, "vias": n }));
    }
    if bare == 0 {
        Check::new("exposed_pads", "pass", if items.is_empty() { "no exposed pads".into() } else { "every exposed pad has vias in it".into() }, items)
    } else {
        Check::new("exposed_pads", "warn", format!("{bare} exposed pad{} with no via in it: heat and ground leave through its edge only", if bare == 1 { "" } else { "s" }), items)
    }
}

fn pairs(out: &Output) -> Check {
    let mut items = Vec::new();
    let mut loose = 0;
    let mut skewed = 0;
    for p in &out.pairs {
        let over = p.skew_max.map(|m| p.skew_mm > m + 1e-6).unwrap_or(false);
        if p.side_by_side < 0.5 {
            loose += 1;
        }
        if over {
            skewed += 1;
        }
        items.push(json!({ "pair": [p.nets[0], p.nets[1]], "side_by_side": round(p.side_by_side), "skew_mm": round(p.skew_mm), "skew_max": p.skew_max }));
    }
    if skewed > 0 {
        Check::new("pairs", "fail", format!("{skewed} pair{} longer than its skew rule allows", if skewed == 1 { "" } else { "s" }), items)
    } else if loose > 0 {
        Check::new("pairs", "warn", format!("{loose} pair{} side by side for less than half its length", if loose == 1 { "" } else { "s" }), items)
    } else {
        Check::new("pairs", "pass", if items.is_empty() { "no differential pairs".into() } else { "pairs side by side for most of their length".into() }, items)
    }
}

/// Tracks of a net meeting at under 90 degrees: etchant pools in the
/// corner (an acid trap).
fn sharp_corners(board: &Board, out: &Output) -> Check {
    let index = |n: &str| board.nets.iter().position(|x| x.name == n);
    let mut lines: Vec<crate::check::Line> = board.tracks.iter().filter_map(|t| t.net.map(|net| crate::check::Line { net, layer: t.layer, a: t.a, b: t.b, ours: false })).collect();
    lines.extend(out.tracks.iter().filter_map(|t| index(&t.net).map(|net| crate::check::Line { net, layer: t.layer, a: t.a, b: t.b, ours: true })));
    let items: Vec<Value> = crate::check::track_angles(board, &lines)
        .into_iter()
        .filter(|a| a.ours && a.degrees < 90.0 - 1e-6)
        .map(|a| json!({ "net": board.nets[a.net].name, "layer": a.layer, "at": [round(a.at[0]), round(a.at[1])], "degrees": round(a.degrees) }))
        .collect();
    if items.is_empty() {
        Check::new("sharp_corners", "pass", "no routed corner under 90 degrees".into(), items)
    } else {
        let n = items.len();
        Check::new("sharp_corners", "warn", format!("{n} routed corner{} under 90 degrees (acid traps)", if n == 1 { "" } else { "s" }), items)
    }
}

/// One number for how much the review dislikes a board, for placement to
/// compare two complete candidates: a failing check 100; a decoupling cap
/// beyond its limit, its distance (mm); signal track through a pour's layer,
/// 0.02 a mm (every mm cuts the plane); an unjoined island 5; an exposed pad
/// with no via 5; a pair 5 for all its length apart; a sharp corner 1.
pub fn penalty(checks: &[Check]) -> f64 {
    let mut p = 0.0;
    let num = |v: &Value, k: &str| v.get(k).and_then(Value::as_f64).unwrap_or(0.0);
    for c in checks {
        if c.status == "fail" {
            p += 100.0;
        }
        match c.check.as_str() {
            "decoupling" => p += c.items.iter().filter(|i| i.get("ok") == Some(&Value::Bool(false))).map(|i| num(i, "mm")).sum::<f64>(),
            "planes" => {
                p += c.items.iter().map(|i| num(i, "signal_track_mm") * 0.02).sum::<f64>();
                if c.status == "warn" {
                    p += 5.0;
                }
            }
            "exposed_pads" => p += 5.0 * c.items.iter().filter(|i| num(i, "vias") == 0.0).count() as f64,
            "pairs" => p += c.items.iter().map(|i| (1.0 - num(i, "side_by_side")) * 5.0).sum::<f64>(),
            "sharp_corners" => p += c.items.len() as f64,
            _ => {}
        }
    }
    p
}

#[cfg(test)]
mod entry_tests {
    use super::*;

    /// Pads at the origin and at (4, 0), 0.5 mm squares; each row is one net's track
    /// segments on one layer and which of them count as the pad's way in.
    #[test]
    fn a_way_in_is_measured_along_the_track() {
        let pad = |_: usize, q: P| [0.0, 4.0].iter().any(|x| (q[0] - x).abs() <= 0.25 && q[1].abs() <= 0.25);
        let seg = |a: P, b: P| (0usize, a, b, 0.1);
        let rows: Vec<(&str, Vec<(usize, P, P, f64)>, Vec<bool>)> = vec![
            ("one short segment", vec![seg([0.0, 0.0], [1.0, 0.0])], vec![true]),
            ("one long segment", vec![seg([0.0, 0.0], [2.0, 0.0])], vec![false]),
            ("a dog-leg inside 1.5 mm", vec![seg([0.0, 0.0], [0.55, 0.0]), seg([0.55, 0.0], [0.7, 0.15])], vec![true, true]),
            ("a chain past 1.5 mm", vec![seg([0.0, 0.0], [0.1, 0.0]), seg([0.1, 0.0], [1.3, 1.2]), seg([1.3, 1.2], [1.6, 1.2])], vec![true, false, false]),
            ("drawn backwards", vec![seg([0.7, 0.15], [0.55, 0.0]), seg([0.55, 0.0], [0.0, 0.0])], vec![true, true]),
            ("not touching a pad", vec![seg([3.0, 0.0], [3.5, 0.0])], vec![false]),
            ("pad to pad, 4 mm", vec![seg([0.0, 0.0], [0.5, 0.0]), seg([0.5, 0.0], [3.5, 0.0]), seg([3.5, 0.0], [4.0, 0.0])], vec![true, false, true]),
            ("other layer at the joint", vec![seg([0.0, 0.0], [0.5, 0.0]), (1, [0.5, 0.0], [0.8, 0.0], 0.1)], vec![true, false]),
        ];
        for (what, segs, want) in rows {
            assert_eq!(entries(&segs, &pad), want, "{what}");
        }
    }
}
