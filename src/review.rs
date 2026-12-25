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

/// A net that is one IC pin's own supply, by what is on it and not by its
/// name: pins of one IC (a U or IC part of five pads or more) and two-pad C
/// parts whose other pad is ground, and nothing else. An internal regulator's
/// output (a CH340C's V3, an RP2040's VREG_VOUT) is such a net: its cap
/// belongs at that pin as a rail's decoupling cap does (a trial run's V3 cap
/// stood 5.3 mm off and the review passed, 2026-12-02).
pub fn pin_supply(board: &Board, net: usize) -> bool {
    let digit_after = |r: &str, pre: &str| r.starts_with(pre) && r[pre.len()..].chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false);
    let pads_of = |r: &str| board.pads.iter().filter(|p| p.reference == r).collect::<Vec<&Pad>>();
    let (mut ic, mut caps): (Option<&str>, usize) = (None, 0);
    for p in board.pads.iter().filter(|p| p.net == Some(net)) {
        let r = p.reference.as_str();
        let all = pads_of(r);
        if (digit_after(r, "U") || digit_after(r, "IC")) && all.len() >= 5 {
            if ic.is_some_and(|x| x != r) || !supply_pin(board, p) {
                return false;
            }
            ic = Some(r);
        } else if digit_after(r, "C") && all.len() == 2 && all.iter().any(|q| q.net != Some(net) && q.net.map(|i| is_ground(&board.nets[i].name)).unwrap_or(false)) {
            caps += 1;
        } else {
            return false;
        }
    }
    ic.is_some() && caps > 0
}

/// A net a decoupling capacitor is measured on: a rail by its name or the intent's list, one IC
/// pin's own supply (`pin_supply`), or a net an IC's pin typed as a power input is on, whatever
/// it is called. The last is what the circuit review counts by, and the board review did not: a
/// Hall sensor's VCC on a net named VHALL, fed through a diode, had "2 capacitors to ground for
/// 1 IC" in one review and "nothing to measure" in the other (2026-12-09).
pub fn supply_net(board: &Board, net: usize, rails: &[String]) -> bool {
    let digit_after = |r: &str, pre: &str| r.starts_with(pre) && r[pre.len()..].chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false);
    let name = &board.nets[net].name;
    is_rail(name, rails)
        || pin_supply(board, net)
        || board.pads.iter().any(|p| p.net == Some(net) && (digit_after(&p.reference, "U") || digit_after(&p.reference, "IC")) && p.pin_type.as_deref().is_some_and(|t| t.split('+').next() == Some("power_in")))
}

/// A net that is ground, by its name.
pub fn is_ground(name: &str) -> bool {
    let n = name.to_ascii_uppercase();
    n.contains("GND") || n == "VSS" || n == "0V"
}

/// The copper plated into a via's barrel, mm (25 um: the usual minimum),
/// and how far apart two vias of a net may be and still share its current.
const VIA_PLATING: f64 = 0.025;
const VIAS_SHARE: f64 = 1.5;
/// The largest drill the router gives a via for a current, mm. A net that
/// needs more needs vias side by side, which the router does not add: the
/// review says where.
pub const MOST_DRILL: f64 = 1.0;

/// What a via's barrel carries, as the width of a track of the board's
/// copper: its circumference, of the plating's thickness.
fn barrel_as_track(drill: f64, oz: f64) -> f64 {
    std::f64::consts::PI * drill * VIA_PLATING / (0.035 * oz)
}

/// The via a net takes: its class's (diameter, drill), drilled larger where
/// the barrel would carry less than the net's current needs, in steps of
/// 0.05 mm up to `MOST_DRILL`, the ring round the hole as wide as it was.
pub fn via_for(net: &Net, d: f64, drill: f64) -> (f64, f64) {
    match net.carry_drill {
        Some(need) if need > drill + 1e-9 => {
            let to = (((need / 0.05 - 1e-6).ceil() * 5.0).round() / 100.0).min(MOST_DRILL).max(drill);
            (((d + to - drill) * 1000.0).round() / 1000.0, to)
        }
        _ => (d, drill),
    }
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
        pairs(board, out),
        sharp_corners(board, out),
    ]
}

/// The rule an `[[accept]]` names for a pin the decoupling check should not count: `at` is the
/// pin as the check names it (`U1.7`).
pub const ACCEPT_DECOUPLING: &str = "decoupling_distance";

/// A via in a small solder pad draws the solder down the hole.
fn vias_in_pads(board: &Board, out: &Output) -> Check {
    let exposed = crate::setup::thermal_pads(board);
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
        Check::new("vias_in_pads", "pass", "no via in a surface pad (thermal pads excepted)".into(), items)
    } else {
        Check::new("vias_in_pads", "fail", format!("{n} via{} in surface pads: solder runs down an open via", if n == 1 { "" } else { "s" }), items)
    }
}

/// Every power pin of an IC or a regulator with a small capacitor close by. A cap is
/// a two-pad C part from a rail (`is_rail`) to ground; small = no bigger than a 1210
/// (bigger ones are bulk, and may stand anywhere on the rail); an IC or a regulator is
/// a U part of three pads or more. A regulator's input and output capacitors are held
/// to the same distance as an IC's: a three-pin regulator (four pads, with its tab) was
/// not looked at, and one stood with its capacitors 17 and 30 mm off and nothing said
/// (an agent's sensor board, 2026-12-05).
/// The largest courtyard (mm2) of a capacitor that counts as one at a pin: a 1210's.
const SMALL_CAP: f64 = 17.0;

/// Is this pad a pin the board says is a signal (an input, an output, an open collector), and
/// so no supply pin whatever net it is on?
/// A pin the decoupling check counts as one that may draw supply current: not a signal pin,
/// and not a pin typed passive on a part whose symbol types its supply pins as power inputs.
/// Such a symbol has told its supply pins from the rest, and a passive pin of it on a rail or
/// on a capacitor of its own is a reference, a filter or a timing pin: a timer's control
/// voltage pin was "a power pin" on two rounds' boards (2026-12-09). A pin of no known type
/// counts, and so does a passive pin of a symbol that types no pin as a power input.
pub fn supply_pin(board: &Board, p: &Pad) -> bool {
    let kind = |q: &Pad| q.pin_type.as_deref().map(|t| t.split('+').next().unwrap_or("").to_string());
    if signal_pin(p) {
        return false;
    }
    !(kind(p).as_deref() == Some("passive") && board.pads.iter().any(|q| q.reference == p.reference && kind(q).as_deref() == Some("power_in")))
}

/// A net counted as a supply only because one IC pin and capacitors to ground are all that is
/// on it (`pin_supply`), with no rail's name and no pin typed as a power input: an internal
/// regulator's pin looks so, and so does a timing or filter capacitor's.
pub fn supply_by_shape_only(board: &Board, net: usize, rails: &[String]) -> bool {
    let digit_after = |r: &str, pre: &str| r.starts_with(pre) && r[pre.len()..].chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false);
    !is_rail(&board.nets[net].name, rails)
        && !board.pads.iter().any(|p| p.net == Some(net) && (digit_after(&p.reference, "U") || digit_after(&p.reference, "IC")) && p.pin_type.as_deref().is_some_and(|t| t.split('+').next() == Some("power_in")))
        && pin_supply(board, net)
}

pub fn signal_pin(p: &Pad) -> bool {
    p.pin_type.as_deref().is_some_and(|t| matches!(t.split('+').next().unwrap_or(""), "input" | "output" | "bidirectional" | "tri_state" | "open_collector" | "open_emitter"))
}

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
        if !starts(&f.reference, "C") || fp_area(&f.reference).map(|a| a > SMALL_CAP).unwrap_or(true) {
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
                if !is_ground(&board.nets[i].name) && supply_net(board, i, &intent.review.rails) {
                    caps.push((p, i));
                    if !rails.contains(&i) {
                        rails.push(i);
                    }
                }
            }
        }
    }
    let mut items = Vec::new();
    let (mut far, mut accepted) = (0, 0);
    for f in &board.footprints {
        if !(starts(&f.reference, "U") || starts(&f.reference, "IC")) || pads_of(&f.reference).len() < 3 {
            continue;
        }
        // each pin once: a pin that is two pads (a regulator's middle lead and its tab, one
        // number) is as near its cap as the nearer of them
        // (not a pin the board says is a signal: an input tied to a rail, a USB controller's VBUS
        // sense pin, draws no supply current and wants no capacitor; flagged on two rounds'
        // keypads and waved off each time, 2026-12-06. A pin of no known type, a power pin and a
        // passive one all count.)
        let on_rails: Vec<&Pad> = pads_of(&f.reference).into_iter().filter(|p| p.net.map(|i| rails.contains(&i)).unwrap_or(false) && supply_pin(board, p)).collect();
        let mut numbers: Vec<&str> = Vec::new();
        for pin in &on_rails {
            if numbers.contains(&pin.num.as_str()) {
                continue;
            }
            numbers.push(pin.num.as_str());
            let i = pin.net.unwrap();
            let nearest = on_rails
                .iter()
                .filter(|p| p.num == pin.num && p.net == pin.net)
                .flat_map(|p| caps.iter().filter(|(_, n)| *n == i).map(move |(c, _)| (dist(pad_centre(c), pad_centre(p)), c.reference.clone())))
                .min_by(|a, b| a.0.total_cmp(&b.0));
            let (d, cap) = match nearest {
                Some((d, c)) => (d, c),
                None => continue,
            };
            let ok = d <= limit + 1e-9;
            // a pin that is no supply to decouple (a controller's VBUS sense pin), said so in the
            // intent file: listed with its reason, and not counted
            let meant = intent.accept.iter().find(|a| a.rule == ACCEPT_DECOUPLING && a.at == name(pin));
            if !ok && meant.is_none() {
                far += 1;
            }
            let mut item = json!({ "pin": name(pin), "net": board.nets[i].name, "nearest_cap": cap, "mm": round(d), "ok": ok });
            // (why a pin with no supply's name or type is here: "every decoupling cap within
            // 3 mm" counted a PWM chip's timing capacitor, and the report repeated it)
            if supply_by_shape_only(board, i, &intent.review.rails) {
                item["counted_because"] = json!("the only things on its net are this pin and capacitors to ground, and its symbol types it as nothing: an internal regulator's pin looks so, and so does a timing or filter capacitor's, which is no decoupling (accept it then, so that it is not counted)");
            }
            if let (false, Some(a)) = (ok, meant) {
                item["accepted"] = json!(a.reason);
                accepted += 1;
            }
            items.push(item);
        }
    }
    // an accept that waves off nothing: the pin is near enough now, is not counted (a signal pin),
    // or is not there. Said, so that a reason written for an earlier board does not stay in the
    // intent file as if it still explained something (two were left stale, 2026-12-06).
    let idle: Vec<String> = intent
        .accept
        .iter()
        .filter(|a| a.rule == ACCEPT_DECOUPLING && !items.iter().any(|i| i["pin"] == json!(a.at) && i.get("accepted").is_some()))
        .map(|a| a.at.clone())
        .collect();
    // (apart: a pin that has its cap near in this placement, where the accept does nothing and
    // costs nothing, and a pin this check does not count. "Take it out of the intent file" for
    // the first was a change to the intent after a board that was done, and so another
    // placement, which may put the cap off again; four such on one board, 2026-12-09)
    let (near_now, uncounted): (Vec<String>, Vec<String>) = idle.iter().cloned().partition(|at| items.iter().any(|i| i["pin"] == json!(at) && i["ok"] == json!(true)));
    let mut stale = String::new();
    if !near_now.is_empty() {
        stale += &format!("; [[accept]] rule = \"{ACCEPT_DECOUPLING}\" at {} waves off nothing in this placement (the pin has its cap near enough): nothing to do, it may stay, and a placement that leaves the cap further off would use it", near_now.join(", "));
    }
    if !uncounted.is_empty() {
        stale += &format!("; [[accept]] rule = \"{ACCEPT_DECOUPLING}\" at {} names no pin this check counts (a signal pin, or not there): it does nothing, and can go when the intent is next changed", uncounted.join(", "));
    }
    for at in &idle {
        items.push(json!({ "pin": at, "accept_not_needed": true }));
    }
    if items.len() == idle.len() {
        // (nothing was measured: said so, and not as a pass that reads like a finding)
        return Check::new("decoupling", "skip", format!("nothing to measure: no IC or regulator has a supply pin on a rail that a small capacitor to ground is on{stale}"), items);
    }
    if far == 0 {
        Check::new("decoupling", "pass", format!("every IC power pin has a small cap within {limit} mm{}{stale}", if accepted > 0 { format!(", but for {accepted} accepted in the intent file") } else { String::new() }), items)
    } else {
        // (what to do, and for which: an agent held the two caps named, and the next placement
        // moved three others; 16 nears over two more placements, 2026-12-09)
        Check::new("decoupling", "warn", format!("{far} IC power pin{} with no small cap within {limit} mm (pad centre to pad centre: the cap's pad on the pin's net){stale}. A cap is started at its pin and not held there: a [[near]] holds one (part = the cap, to = the pin, within = {limit}), and one for each pin in `items` with its `nearest_cap`, not only the pins that are short now, keeps the next placement from moving the others. A pin that is no supply to decouple is waved off with an [[accept]] of this rule at the pin; route_board on the placed board then shows it in seconds, its copper kept, with no new placement", if far == 1 { "" } else { "s" }), items)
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
/// width IPC-2221 asks (an inner layer asks more, and the review says so);
/// and `carry_drill`, the drill whose barrel carries as much.
pub fn carry(board: &mut Board, intent: &Constraints) {
    for c in &intent.current {
        let w = width_for(c.amps, intent.review.temp_rise, intent.review.copper_oz, true);
        for i in 0..board.nets.len() {
            if crate::setup::named(board, i, &c.nets) {
                let net = &mut board.nets[i];
                let w = net.carry.unwrap_or(0.0).max(w);
                net.carry = Some(w);
                net.carry_drill = Some(w / barrel_as_track(1.0, intent.review.copper_oz));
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
    let mut thin_vias = 0;
    // (the nets a [[current]] names that there was nothing to measure on: said, not left out)
    let mut unmeasured: Vec<String> = Vec::new();
    for c in &intent.current {
        for (i, net) in board.nets.iter().enumerate() {
            if !crate::setup::named(board, i, &c.nets) {
                continue;
            }
            let before = items.len();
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
            // its vias: a barrel carries what a track as wide as its circumference does, of the
            // plating's thickness; vias within NEAR of each other share the current
            let mut vias: Vec<(P, f64)> = out.vias.iter().filter(|v| v.net == net.name).map(|v| (v.p, v.drill)).chain(board.vias.iter().filter(|v| v.net == Some(i)).map(|v| (v.p, v.drill))).collect();
            let need = width_for(c.amps, intent.review.temp_rise, intent.review.copper_oz, true);
            while let Some(first) = vias.pop() {
                let mut group = vec![first];
                let mut k = 0;
                while k < group.len() {
                    let at = group[k].0;
                    let (near, far): (Vec<_>, Vec<_>) = vias.iter().partition(|v| dist(v.0, at) <= VIAS_SHARE);
                    group.extend(near);
                    vias = far;
                    k += 1;
                }
                let as_track: f64 = group.iter().map(|v| barrel_as_track(v.1, intent.review.copper_oz)).sum();
                let ok = as_track + 1e-6 >= need;
                if !ok {
                    thin_vias += 1;
                }
                items.push(json!({ "net": net.name, "vias": group.len(), "at": [round(group[0].0[0]), round(group[0].0[1])], "amps": c.amps, "carries_as_mm": round(as_track), "needs_mm": round(need), "ok": ok }));
            }
            if items.len() == before {
                items.push(json!({ "net": net.name, "amps": c.amps, "measured": false, "why": "no track of its own beyond its pads' entries: its pads touch, or a pour joins them" }));
                unmeasured.push(net.name.clone());
            }
        }
    }
    let bare = if unmeasured.is_empty() { String::new() } else { format!("; nothing to measure on {} (no track beyond the pads' entries: pads that touch, or a pour joins them)", unmeasured.join(", ")) };
    if thin == 0 && thin_vias > 0 {
        return Check::new(
            "current",
            "warn",
            format!("{thin_vias} place{} where a net's current passes through too little via (the barrel as a track of {} um plating; more vias side by side, or a larger drill: the router drills up to {MOST_DRILL} mm and does not add vias)", if thin_vias == 1 { "" } else { "s" }, VIA_PLATING * 1000.0),
            items,
        );
    }
    if thin == 0 {
        Check::new("current", "pass", format!("every track wide enough for its net's current (pad entries up to 1.5 mm aside){bare}"), items)
    } else {
        Check::new("current", "fail", format!("{thin} net/layer{} with a track too narrow for its current (IPC-2221, {} deg C rise, {} oz){bare}", if thin == 1 { "" } else { "s" }, intent.review.temp_rise, intent.review.copper_oz), items)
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
        return Check::new("planes", "skip", "nothing to measure: the board has no pour".into(), items);
    }
    if !out.split_pours.is_empty() {
        Check::new("planes", "fail", format!("pour{} in pieces: {}", if out.split_pours.len() == 1 { "" } else { "s" }, out.split_pours.join(", ")), items)
    } else if out.unstitched_islands > 0 {
        // where each is, so it can be looked at (a count alone could not be judged or mended)
        let layer = |l: usize| if l == 0 { "F.Cu".to_string() } else if l + 1 == board.layers { "B.Cu".to_string() } else { format!("In{l}.Cu") };
        let said: Vec<String> = out.islands.iter().take(4).map(|i| format!("{} on {}, {:.1} mm2 around ({:.1}, {:.1}): {}", i.net, layer(i.layer), i.mm2, i.at[0], i.at[1], i.why)).collect();
        items.extend(out.islands.iter().map(|i| json!({ "island_of": i.net, "layer": layer(i.layer), "at": [round(i.at[0]), round(i.at[1])], "mm2": round(i.mm2), "why": i.why })));
        let more = if out.islands.len() > said.len() { format!(", and {} more", out.islands.len() - said.len()) } else { String::new() };
        Check::new("planes", "warn", format!("{} fill island{} no via reaches{}{}{more}", out.unstitched_islands, if out.unstitched_islands == 1 { "" } else { "s" }, if said.is_empty() { "" } else { ": " }, said.join("; ")), items)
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
        // (a battery holder's middle contact is a large pad among its lugs and carries no heat:
        // a coin cell's holder was warned of for a via it has no use for; 2026-12-09)
        if pad.reference.starts_with("BT") {
            continue;
        }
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
    if items.is_empty() {
        // (nothing found is nothing measured, not a pass: said as what was looked for)
        return Check::new("exposed_pads", "skip", "nothing to measure: no part has a large pad set among its other pads whose net is poured on another layer (that is what is taken for an exposed pad; a tab at a part's edge, or a pad whose net has no pour under it, is not)".into(), items);
    }
    if bare == 0 {
        Check::new("exposed_pads", "pass", "every exposed pad has vias in it".into(), items)
    } else {
        Check::new("exposed_pads", "warn", format!("{bare} exposed pad{} with no via in it: heat and ground leave through its edge only", if bare == 1 { "" } else { "s" }), items)
    }
}

/// The nets that read as a pair and are not named as KiCad names one (X+ and X-, or X_P and
/// X_N): "A and B" each. They are routed and judged each alone (USB_DP and USB_DM, "no
/// differential pairs: pass"; 2026-12-08; USB_DP_C and USB_DM_C, where the letters are not at
/// the end; 2026-12-09). Said by the review, and before any routing by the placement's notes.
pub fn pairs_not_named(board: &Board) -> Vec<String> {
    let name = |i: usize| board.nets[i].name.as_str();
    let mut alike: Vec<String> = Vec::new();
    for (i, n) in board.nets.iter().enumerate() {
        let mut others: Vec<String> = Vec::new();
        for (a, b) in [("DP", "DM"), ("_DP", "_DN"), ("P", "N"), ("p", "n"), ("_POS", "_NEG")] {
            if let Some(stem) = n.name.strip_suffix(a).filter(|s| !s.is_empty()) {
                others.push(format!("{stem}{b}"));
            }
        }
        for (a, b) in [("DP", "DM"), ("DP", "DN"), ("D+", "D-"), ("_P_", "_N_")] {
            for (at, _) in n.name.match_indices(a).filter(|(at, _)| *at > 0) {
                others.push(format!("{}{b}{}", &n.name[..at], &n.name[at + a.len()..]));
            }
        }
        for other in others {
            if let Some(j) = (0..board.nets.len()).find(|&j| j != i && name(j) == other) {
                let said = format!("{} and {}", n.name, name(j));
                if !alike.contains(&said) && !board.pairs.iter().any(|p| (p[0] == i && p[1] == j) || (p[0] == j && p[1] == i)) {
                    alike.push(said);
                }
            }
        }
    }
    alike
}

fn pairs(board: &Board, out: &Output) -> Check {
    let alike = pairs_not_named(board);
    let also = if alike.is_empty() { String::new() } else { format!("; {} read as {} and are not named as one, so each net was routed and judged alone", alike.join(", "), if alike.len() == 1 { "a pair" } else { "pairs" }) };
    if out.pairs.is_empty() {
        // (nothing found is nothing measured, and the names that make a pair are said)
        return Check::new("pairs", "skip", format!("nothing to measure: no two nets are named as a pair (X+ and X-, or X_P and X_N, as KiCad names them){also}"), Vec::new());
    }
    let mut items = Vec::new();
    let mut loose = 0;
    let mut skewed = 0;
    // (what makes them pairs: their names, and a skew rule of the board's where it has one. A
    // comparator's OSC_P and OSC_N were "side by side for most of their length: pass"; 2026-12-09)
    let mut by_name: Vec<String> = Vec::new();
    for p in &out.pairs {
        let over = p.skew_max.map(|m| p.skew_mm > m + 1e-6).unwrap_or(false);
        if p.side_by_side < 0.5 {
            loose += 1;
        }
        if over {
            skewed += 1;
        }
        if p.skew_max.is_none() {
            by_name.push(format!("{} and {}", p.nets[0], p.nets[1]));
        }
        items.push(json!({ "pair": [p.nets[0], p.nets[1]], "side_by_side": round(p.side_by_side), "skew_mm": round(p.skew_mm), "skew_max": p.skew_max, "taken_as_a_pair_by": if p.skew_max.is_some() { "its nets' names and a skew rule of the board's" } else { "its nets' names alone" } }));
    }
    let named = if by_name.is_empty() { String::new() } else { format!(" ({} taken as {} by the nets' names alone, X+ and X- or X_P and X_N: two nets so named that are no differential pair were routed side by side all the same, and this check says nothing of them)", by_name.join(", "), if by_name.len() == 1 { "a pair" } else { "pairs" }) };
    if skewed > 0 {
        Check::new("pairs", "fail", format!("{skewed} pair{} longer than its skew rule allows{named}{also}", if skewed == 1 { "" } else { "s" }), items)
    } else if loose > 0 {
        Check::new("pairs", "warn", format!("{loose} pair{} side by side for less than half its length{named}{also}", if loose == 1 { "" } else { "s" }), items)
    } else {
        Check::new("pairs", "pass", format!("pairs side by side for most of their length{named}{also}"), items)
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
