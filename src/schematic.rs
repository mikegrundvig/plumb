//! A schematic drawn from a netlist: one sheet, every part as its KiCad
//! library symbol, laid out in functional blocks, each pin ending in a
//! short wire with a net label, a power symbol or a no-connect flag. A
//! netlist is a list of which pins touch; nobody reviews one. This is what
//! a person (or a second agent) reads to see a missing pull-up.
//!
//! The layout, block by block (a block is the parts of one `Group` field,
//! in the order the netlist first names the groups):
//! - the part with the most pins is the anchor, at the block's origin;
//! - each anchor pin gets a power symbol (neighbours on one rail share
//!   one), a no-connect flag, a two-pin part hung straight off it (a
//!   pull-up, an LED's resistor, and on through what its far pin leads
//!   to), or a wire and a label;
//! - the rest stand in a row below, decoupling capacitors first;
//! - a block of two-pin parts only is chains in rows;
//! - a power net nothing drives gets a PWR_FLAG where it first appears.
//!
//! Nothing is drawn over anything else: every text is measured (KiCad's own
//! font widths), and each wire, chain and part is placed where what it
//! brings is clear of what is there (`sheet.rs`: what may lie over what).
//! What could not be kept clear is listed in the build report.

use crate::library::{natural, Libraries, Symbol};
use crate::netlist::Circuit;
use crate::pins::symbol_of;
use crate::sheet::{body_box, outward, pins_of, snap, to_sheet, Before, Placed, Sheet, D, G, P};
use std::collections::{BTreeMap, HashMap};

/// What was drawn, and what the build report says of it.
pub struct Drawn {
    /// The `.kicad_sch` file's text.
    pub text: String,
    pub paper: &'static str,
    /// Pins on no net and not marked unused: drawn with a no-connect flag, and said.
    pub open_pins: Vec<String>,
    /// Parts drawn as the usual symbol for what they are (no symbol named).
    pub assumed: Vec<String>,
    /// Parts with no `Group` field, put with the part they share most nets with.
    pub ungrouped: Vec<String>,
    /// Things drawn one over another, each pair named: none, when the drawing can be read.
    pub overlaps: Vec<String>,
    /// How many pairs of wires cross (they are not joined; a reader has to look twice).
    pub crossings: usize,
    /// The drawing is larger than the largest page.
    pub off_page: bool,
}

struct Part {
    reference: String,
    lib_id: String,
    symbol: Symbol,
    value: String,
    footprint: String,
    fields: Vec<(String, String)>,
    group: String,
}

impl Part {
    fn placed(&self, unit: u32) -> Placed<'_> {
        Placed { lib_id: &self.lib_id, reference: &self.reference, unit, value: &self.value, footprint: &self.footprint, fields: &self.fields }
    }

    fn pin_count(&self) -> usize {
        let mut n: Vec<&str> = self.symbol.pins.iter().map(|p| p.number.as_str()).collect();
        n.dedup();
        n.len()
    }

    fn two_pin(&self) -> bool {
        self.pin_count() == 2 && self.symbol.units == 1
    }

    /// A two-pin part whose pins leave it opposite ways (a resistor, a capacitor, a diode): it
    /// can stand in a wire. One whose pins both leave the same side (KiCad's buzzer) cannot: in
    /// a wire it lies across the rows beside it, its far pin's wire back through its own body
    /// (a buzzer drawn over a controller's pins and their labels, 2026-12-06).
    fn in_line(&self) -> bool {
        let mut angles: Vec<(&str, f64)> = Vec::new();
        for p in &self.symbol.pins {
            if !angles.iter().any(|a| a.0 == p.number) {
                angles.push((p.number.as_str(), p.angle));
            }
        }
        self.two_pin() && angles.len() == 2 && ((angles[0].1 - angles[1].1).rem_euclid(360.0) - 180.0).abs() < 1.0
    }
}

/// How long a wire a label of this net needs beside it.
fn room(net: &str) -> f64 {
    (2.0 * G).max(snap(0.9 * net.chars().count() as f64 + 2.5) + G)
}

struct Drawing<'a> {
    sheet: Sheet<'a>,
    parts: Vec<Part>,
    /// The net of each (part, pin number): none for a pin on no net or marked unused.
    net_of: HashMap<(usize, String), String>,
    /// The (part, pin) on each net.
    members: BTreeMap<String, Vec<(usize, String)>>,
    power_nets: Vec<String>,
}

impl Drawing<'_> {
    fn net(&self, part: usize, pin: &str) -> Option<&str> {
        self.net_of.get(&(part, pin.to_string())).map(String::as_str)
    }

    fn is_power(&self, net: &str) -> bool {
        self.power_nets.iter().any(|n| n == net)
    }

    /// What goes on a pin's end: a no-connect flag, or a wire out and then a power symbol or a
    /// label. The wire is as short as leaves what it ends in clear of everything drawn so far.
    /// Returns where the wire ends.
    fn finish_pin(&mut self, part: usize, pin: &str, at: P, d: D) -> Result<P, String> {
        let Some(net) = self.net(part, pin).map(str::to_string) else {
            self.sheet.no_connect(at);
            return Ok(at);
        };
        let power = self.is_power(&net);
        let mut best = (usize::MAX, 0);
        for k in (0..12).chain([usize::MAX]) {
            // (the last time round: the least bad, for good)
            let (k, last) = if k == usize::MAX { (best.1, true) } else { (k, false) };
            let before = self.sheet.before();
            let stub = (2 + 2 * k) as f64 * G;
            let end = [snap(at[0] + d.0 as f64 * stub), snap(at[1] + d.1 as f64 * stub)];
            self.sheet.wire(at, end, &net);
            if power {
                self.sheet.power(&net, end, d, false)?;
            } else {
                self.sheet.label(&net, end, d);
            }
            let clashes = self.sheet.cost(before);
            if clashes == 0 || last {
                return Ok(end);
            }
            if clashes < best.0 {
                best = (clashes, k);
            }
            self.sheet.undo(before);
        }
        Ok(at)
    }

    /// A unit's pin ends on the sheet, top to bottom then left to right: pins drawn one on another together.
    fn pin_points(&self, part: usize, unit: u32, at: P, turned: i32) -> Vec<(P, Vec<(String, f64)>)> {
        let mut points: Vec<(P, Vec<(String, f64)>)> = Vec::new();
        for pin in pins_of(&self.parts[part].symbol, unit) {
            let s = to_sheet(at, turned, pin.at);
            let s = [(s[0] * 1e3).round() / 1e3, (s[1] * 1e3).round() / 1e3];
            match points.iter_mut().find(|p| p.0 == s) {
                Some(p) => p.1.push((pin.number.clone(), pin.angle)),
                None => points.push((s, vec![(pin.number.clone(), pin.angle)])),
            }
        }
        points.sort_by(|a, b| a.0[1].total_cmp(&b.0[1]).then(a.0[0].total_cmp(&b.0[0])));
        points
    }

    /// A two-pin part of the block, not yet placed, with a pin on this signal net: the part and that pin.
    fn hang(&self, block: &[usize], placed: &[usize], net: Option<&str>) -> Option<(usize, String)> {
        let net = net.filter(|n| !self.is_power(n))?;
        block.iter().filter(|r| !placed.contains(r) && self.parts[**r].in_line()).find_map(|r| {
            let pin = self.parts[*r].symbol.pins.iter().find(|p| self.net(*r, &p.number) == Some(net))?;
            Some((*r, pin.number.clone()))
        })
    }

    /// A chain hung from a point (see `draw_chain`), its first wire as short as leaves the whole
    /// chain clear of everything drawn so far.
    fn chain(&mut self, block: &[usize], placed: &mut Vec<usize>, from: P, d: D, part: usize, near: String, stub: f64, free: bool) -> Result<(), String> {
        let mut best = (usize::MAX, 0);
        for k in (0..14).chain([usize::MAX]) {
            let (k, last) = if k == usize::MAX { (best.1, true) } else { (k, false) };
            let (before, had) = (self.sheet.before(), placed.len());
            self.draw_chain(block, placed, from, d, part, near.clone(), stub + (4 * k) as f64 * G, free)?;
            let clashes = self.sheet.cost(before);
            if clashes == 0 || last {
                return Ok(());
            }
            if clashes < best.0 {
                best = (clashes, k);
            }
            self.sheet.undo(before);
            placed.truncate(had);
        }
        Ok(())
    }

    /// A wire out from `from` along `d`, the two-pin part `part` (its pin `near` first), then on
    /// through whatever its far pin leads to, ending in a power symbol, a label or a no-connect flag.
    ///
    /// Each wire's net is named (a net drawn in pieces is one net by its name alone): a sheet's own
    /// label lies beside the wire; a global label stands at the wire's start where that is a free
    /// end (`free`), and otherwise is hung beside the wire (`hang_label`).
    fn draw_chain(&mut self, block: &[usize], placed: &mut Vec<usize>, mut from: P, d: D, mut part: usize, mut near: String, mut stub: f64, mut free: bool) -> Result<(), String> {
        loop {
            let start = [snap(from[0] + d.0 as f64 * stub), snap(from[1] + d.1 as f64 * stub)];
            let net = self.net(part, &near).map(str::to_string);
            self.sheet.wire(from, start, net.as_deref().unwrap_or(""));
            match net {
                Some(net) if !Sheet::global(&net) => self.sheet.label(&net, from, d),
                Some(net) if free => self.sheet.label(&net, from, (-d.0, -d.1)),
                Some(net) => self.hang_label(&net, from, start),
                None => {}
            }
            free = false;
            let symbol = &self.parts[part].symbol;
            let a = symbol.pins.iter().find(|p| p.number == near).map(|p| p.at).unwrap_or([0.0, 0.0]);
            let other = symbol.pins.iter().find(|p| p.number != near).ok_or_else(|| format!("{} has one pin", self.parts[part].reference))?;
            let (far_pin, b) = (other.number.clone(), other.at);
            // turned so the far pin is further along d than the near one
            let (va, vb) = ([a[0], -a[1]], [b[0], -b[1]]);
            let turned = [0, 90, 180, 270].into_iter().find(|r| {
                let v = crate::sheet::rot([vb[0] - va[0], vb[1] - va[1]], *r);
                v[0] * d.0 as f64 + v[1] * d.1 as f64 > 0.1
            });
            let turned = turned.unwrap_or(0);
            let ra = crate::sheet::rot(va, turned);
            let at = [start[0] - ra[0], start[1] - ra[1]];
            let placing = self.parts[part].placed(1);
            // (the sheet is borrowed apart from the parts)
            let sheet = &mut self.sheet;
            sheet.symbol_in_line(&placing, at, turned, d)?;
            placed.push(part);
            let far = to_sheet(at, turned, b);
            let next = self.hang(block, placed, self.net(part, &far_pin));
            let Some((next_part, next_pin)) = next else {
                return self.finish_pin(part, &far_pin, far, d).map(|_| ());
            };
            stub = room(self.net(next_part, &next_pin).unwrap_or(""));
            (from, part, near) = (far, next_part, next_pin);
        }
    }

    /// A net's global label hung on a wire that joins a pin straight to a part: a frame the wire
    /// would run through if it lay on it, so it lies beside it, on a short wire off to one side,
    /// where along the wire and on which side it is clear (or least in the way).
    fn hang_label(&mut self, net: &str, a: P, b: P) {
        let length = (b[0] - a[0]).abs() + (b[1] - a[1]).abs();
        let u = [(b[0] - a[0]) / length.max(G), (b[1] - a[1]) / length.max(G)];
        let d: D = (u[0].round() as i32, u[1].round() as i32);
        let steps = (length / G).round() as usize;
        let mut best: Option<(usize, usize, f64)> = None;
        // from the part's end of the wire back toward the pin, either side
        let ways: Vec<(usize, f64)> = (1..steps.max(2)).rev().flat_map(|k| [(k, -1.0), (k, 1.0)]).collect();
        for (k, side, last) in ways.iter().map(|w| (w.0, w.1, false)).chain([(0, 0.0, true)]) {
            let (k, side) = if last { best.map(|b| (b.1, b.2)).unwrap_or((1, -1.0)) } else { (k, side) };
            let before = self.sheet.before();
            let on = [snap(a[0] + u[0] * k as f64 * G), snap(a[1] + u[1] * k as f64 * G)];
            // (off to the side: across the wire)
            let off = [snap(on[0] - u[1] * side * G), snap(on[1] + u[0] * side * G)];
            self.sheet.junction(on);
            self.sheet.wire(on, off, net);
            self.sheet.label(net, off, (-d.0, -d.1));
            let clashes = self.sheet.cost(before);
            if clashes == 0 || last {
                return;
            }
            if best.map(|b| clashes < b.0).unwrap_or(true) {
                best = Some((clashes, k, side));
            }
            self.sheet.undo(before);
        }
    }

    /// One block: its parts drawn from (0, 0). Returns the anchor, if it has one.
    fn block(&mut self, block: &[usize]) -> Result<Option<usize>, String> {
        let since = self.sheet.before();
        let mut placed: Vec<usize> = Vec::new();
        // (the first of the parts with the most pins)
        let anchor = block.iter().copied().fold(block[0], |best, r| if self.parts[r].pin_count() > self.parts[best].pin_count() { r } else { best });
        // which units of which parts stand in the row below
        let mut rest: Vec<(usize, u32)> = Vec::new();
        let anchored = self.parts[anchor].pin_count() > 2;
        if !anchored {
            // two-pin parts only: chains in rows, each from the net that leaves the block
            let mut row = 0;
            for &r in block {
                if placed.contains(&r) || !self.parts[r].in_line() {
                    continue;
                }
                let pins: Vec<String> = self.parts[r].symbol.pins.iter().map(|p| p.number.clone()).collect();
                for pin in pins {
                    let Some(net) = self.net(r, &pin).map(str::to_string) else { continue };
                    let leaves = !self.is_power(&net) && self.members.get(&net).map(|m| m.iter().any(|(x, _)| !block.contains(x))).unwrap_or(false);
                    if leaves {
                        self.chain(block, &mut placed, [0.0, row as f64 * 6.0 * G], (1, 0), r, pin, room(&net), true)?;
                        row += 1;
                        break;
                    }
                }
            }
        } else {
            let unit = (1..=self.parts[anchor].symbol.units).max_by_key(|u| (pins_of(&self.parts[anchor].symbol, *u).len(), std::cmp::Reverse(*u))).unwrap_or(1);
            placed.push(anchor);
            rest.extend((1..=self.parts[anchor].symbol.units).filter(|u| *u != unit).map(|u| (anchor, u)));
            let placing = self.parts[anchor].placed(unit);
            let sheet = &mut self.sheet;
            sheet.symbol(&placing, [0.0, 0.0], 0)?;
            // each rail's wire ends, by side
            let mut rails: HashMap<(String, D), Vec<P>> = HashMap::new();
            for (at, pins) in self.pin_points(anchor, unit, [0.0, 0.0], 0) {
                let (number, angle) = pins[0].clone();
                let d = outward(angle, 0);
                let net = self.net(anchor, &number).map(str::to_string);
                if let Some((part, pin)) = self.hang(block, &placed, net.as_deref()) {
                    self.chain(block, &mut placed, at, d, part, pin, room(net.as_deref().unwrap_or("")), false)?;
                    continue;
                }
                match net.filter(|n| self.is_power(n)) {
                    Some(net) => {
                        let end = [snap(at[0] + d.0 as f64 * 2.0 * G), snap(at[1] + d.1 as f64 * 2.0 * G)];
                        let along = |a: P, b: P| ((a[0] - b[0]) * d.1 as f64).abs() + ((a[1] - b[1]) * d.0 as f64).abs();
                        // (beside, and as far out: a wire between two ends joins them only square)
                        let level = |a: P, b: P| ((a[0] - b[0]) * d.0 as f64).abs() + ((a[1] - b[1]) * d.1 as f64).abs() < 0.01;
                        let beside = rails.get(&(net.clone(), d)).and_then(|ends| ends.iter().find(|e| along(end, **e) <= 2.0 * G + 0.01 && level(end, **e)).copied());
                        let end = match beside {
                            Some(e) => {
                                self.sheet.wire(at, end, &net);
                                self.sheet.wire(end, e, &net);
                                end
                            }
                            // (its own symbol, as far out as clears what is there: two supply
                            // pins three steps apart had their symbols' names one over the
                            // other, "VBUSVBUS"; 2026-12-06)
                            None => self.finish_pin(anchor, &number, at, d)?,
                        };
                        rails.entry((net, d)).or_default().push(end);
                    }
                    None => {
                        self.finish_pin(anchor, &number, at, d)?;
                    }
                }
            }
        }
        // the rest, in a row below what is drawn: decoupling capacitors first, then by reference
        for &r in block.iter().filter(|r| !placed.contains(r)) {
            rest.extend((1..=self.parts[r].symbol.units).map(|u| (r, u)));
        }
        let decoupling = |d: &Self, r: usize| d.parts[r].two_pin() && d.parts[r].symbol.pins.iter().all(|p| d.net(r, &p.number).map(|n| d.is_power(n)).unwrap_or(false));
        rest.sort_by(|a, b| (!decoupling(self, a.0)).cmp(&!decoupling(self, b.0)).then(natural(&self.parts[a.0].reference, &self.parts[b.0].reference)).then(a.1.cmp(&b.1)));
        let b = self.sheet.extent(since, self.sheet.before()).unwrap_or([0.0; 4]);
        let (mut x, y) = (snap(b[0]), snap(b[3] + 4.0 * G));
        for (r, unit) in rest {
            let bb = body_box(&self.parts[r].symbol, unit);
            // along the row until it and what its pins end in are clear of everything
            let mut best = (usize::MAX, 0);
            for k in (0..60).chain([usize::MAX]) {
                let (k, last) = if k == usize::MAX { (best.1, true) } else { (k, false) };
                let before = self.sheet.before();
                let at = [snap(x - bb[0] + (2 + 2 * k) as f64 * G), snap(y + bb[3] + 2.0 * G)];
                let placing = self.parts[r].placed(unit);
                let sheet = &mut self.sheet;
                sheet.symbol(&placing, at, 0)?;
                for (p, pins) in self.pin_points(r, unit, at, 0) {
                    let (number, angle) = pins[0].clone();
                    self.finish_pin(r, &number, p, outward(angle, 0))?;
                }
                let clashes = self.sheet.cost(before);
                if clashes == 0 || last {
                    x = snap(self.sheet.extent(before, self.sheet.before()).map(|e| e[2]).unwrap_or(x) + 2.0 * G);
                    break;
                }
                if clashes < best.0 {
                    best = (clashes, k);
                }
                self.sheet.undo(before);
            }
        }
        Ok(anchored.then_some(anchor))
    }
}

/// The circuit drawn. `project`: the board's name (the schematic's too);
/// `source`: the netlist's file name, for the mark the file carries.
pub fn draw(circuit: &Circuit, libs: &Libraries, project: &str, source: &str) -> Result<Drawn, String> {
    let mut sheet = Sheet::new(libs, project);
    // each part's symbol; without one there is nothing true to draw
    let mut parts: Vec<Part> = Vec::new();
    let (mut assumed, mut missing) = (Vec::new(), Vec::new());
    for p in &circuit.parts {
        let Some((lib, name, usual)) = symbol_of(circuit, p) else {
            missing.push(format!("{} names no symbol", p.reference));
            continue;
        };
        let lib_id = format!("{lib}:{name}");
        match sheet.need(&lib_id) {
            Ok(s) => {
                if usual {
                    assumed.push(format!("{} as {lib_id}", p.reference));
                }
                let group = p.fields.iter().find(|f| f.0 == "Group").map(|f| f.1.clone()).unwrap_or_default();
                parts.push(Part { reference: p.reference.clone(), lib_id, symbol: s.clone(), value: p.value.clone(), footprint: p.footprint.clone(), fields: p.fields.clone(), group });
            }
            Err(e) => missing.push(format!("{}: {e}", p.reference)),
        }
    }
    if !missing.is_empty() {
        return Err(format!("no schematic is drawn: {} (a libsource in the netlist names a part's symbol; `plumb lookup symbol <words>` finds it)", missing.join("; ")));
    }
    if parts.is_empty() {
        return Err("no schematic is drawn: the circuit has no parts".into());
    }
    let index = |reference: &str| parts.iter().position(|p| p.reference == reference);
    let mut net_of: HashMap<(usize, String), String> = HashMap::new();
    let mut members: BTreeMap<String, Vec<(usize, String)>> = BTreeMap::new();
    let mut marked: Vec<(usize, String)> = Vec::new();
    for net in &circuit.nets {
        for node in &net.nodes {
            let Some(k) = index(&node.reference) else { continue };
            // unused, as KiCad marks it: a no-connect flag, not a net
            if net.name.starts_with("unconnected-") || node.kind.as_deref().unwrap_or("").ends_with("+no_connect") {
                marked.push((k, node.pin.clone()));
                continue;
            }
            net_of.insert((k, node.pin.clone()), net.name.clone());
            members.entry(net.name.clone()).or_default().push((k, node.pin.clone()));
        }
    }
    let mut open_pins = Vec::new();
    for (k, p) in parts.iter().enumerate() {
        let mut seen: Vec<&str> = Vec::new();
        for pin in p.symbol.pins.iter().filter(|pin| pin.kind != "no_connect") {
            if !seen.contains(&pin.number.as_str()) && !net_of.contains_key(&(k, pin.number.clone())) && !marked.contains(&(k, pin.number.clone())) {
                open_pins.push(format!("{}.{}", p.reference, pin.number));
            }
            seen.push(&pin.number);
        }
    }
    let power_nets: Vec<String> = members.keys().filter(|n| sheet.is_power(n)).cloned().collect();
    // the blocks: by Group field; a part with none goes with the part it shares most signal nets with
    let shared = |a: usize, b: usize| members.iter().filter(|(n, m)| !power_nets.contains(n) && m.iter().any(|x| x.0 == a) && m.iter().any(|x| x.0 == b)).count();
    let mut ungrouped = Vec::new();
    let named: Vec<usize> = (0..parts.len()).filter(|k| !parts[*k].group.is_empty()).collect();
    // (with no groups at all, each part of three pins or more heads a block of its own)
    let heads: Vec<usize> = if named.is_empty() { (0..parts.len()).filter(|k| parts[*k].pin_count() > 2).collect() } else { named };
    let mut groups: Vec<String> = parts.iter().map(|p| p.group.clone()).collect();
    for k in 0..parts.len() {
        if !groups[k].is_empty() {
            continue;
        }
        if heads.contains(&k) {
            groups[k] = parts[k].reference.clone();
            continue;
        }
        ungrouped.push(parts[k].reference.clone());
        let best = heads.iter().copied().map(|h| (shared(k, h), h)).filter(|s| s.0 > 0).fold(None, |best: Option<(usize, usize)>, s| if best.map(|b| s.0 > b.0).unwrap_or(true) { Some(s) } else { best });
        groups[k] = match best {
            Some((_, h)) if !parts[h].group.is_empty() => parts[h].group.clone(),
            Some((_, h)) => parts[h].reference.clone(),
            None => "Other".to_string(),
        };
    }
    for (p, g) in parts.iter_mut().zip(&groups) {
        p.group = g.clone();
    }
    let mut order: Vec<&String> = Vec::new();
    for g in &groups {
        if !order.contains(&g) {
            order.push(g);
        }
    }
    let blocks: Vec<Vec<usize>> = order.iter().map(|g| (0..parts.len()).filter(|k| &&groups[*k] == g).collect()).collect();

    let mut d = Drawing { sheet, parts, net_of, members, power_nets };
    // a net with power inputs and nothing driving it is fed from outside (a connector): ERC wants it flagged
    let kind = |d: &Drawing, m: &(usize, String)| d.parts[m.0].symbol.pins.iter().find(|p| p.number == m.1).map(|p| p.kind.clone()).unwrap_or_default();
    // (and so is a net drawn with a power symbol, whatever its pins are: the symbol is a power
    // input itself, and a supply with passive pins only, VBUS through a fuse, was left undriven:
    // KiCad's ERC failed three boards on it, 2026-12-06)
    let mut undriven: Vec<String> = d.members.iter().filter(|(n, m)| (d.is_power(n) || m.iter().any(|x| kind(&d, x) == "power_in")) && !m.iter().any(|x| kind(&d, x) == "power_out")).map(|(n, _)| n.clone()).collect();
    // (no flags without KiCad's power library: the drawing stands, and ERC says what is not driven)
    if d.sheet.need("power:PWR_FLAG").is_err() {
        undriven.clear();
    }
    let mut flagged: Vec<String> = Vec::new();
    // each block is laid out by itself, and put in its place on the page afterwards
    let mut spans: Vec<(Before, Before)> = Vec::new();
    for block in &blocks {
        d.sheet.apart();
        let since = d.sheet.before();
        d.block(block)?;
        // flags for the undriven power nets first seen in this block, to its right
        for net in undriven.iter().filter(|n| d.members[*n].iter().any(|m| block.contains(&m.0))) {
            if flagged.contains(net) {
                continue;
            }
            flagged.push(net.clone());
            let b = d.sheet.extent(since, d.sheet.before()).unwrap_or([0.0; 4]);
            let ground = crate::review::is_ground(net);
            for k in 0..12 {
                let before = d.sheet.before();
                let at = [snap(b[2] + (6 + 4 * k) as f64 * G), snap(b[1] + 6.0 * G)];
                if d.is_power(net) {
                    d.sheet.power(net, at, if ground { (0, 1) } else { (0, -1) }, false)?;
                } else {
                    // (the label at the end of a short wire: at the flag's own point it lies
                    // under the flag wherever the pair is put)
                    let end = [snap(at[0] + 4.0 * G), at[1]];
                    d.sheet.wire(at, end, net);
                    d.sheet.label(net, end, (1, 0));
                }
                d.sheet.power(net, at, if ground { (0, -1) } else { (0, 1) }, true)?;
                if d.sheet.cost(before) == 0 || k == 11 {
                    break;
                }
                d.sheet.undo(before);
            }
        }
        spans.push((since, d.sheet.before()));
    }
    // the smallest page the blocks fit on, in rows as wide as that page
    let boxes: Vec<[f64; 4]> = spans.iter().map(|s| d.sheet.extent(s.0, s.1).unwrap_or([0.0; 4])).collect();
    let sizes: Vec<(f64, f64)> = boxes.iter().map(|b| (b[2] - b[0], b[3] - b[1])).collect();
    let (paper, places, off_page) = page(&sizes);
    for ((span, b), at) in spans.iter().zip(&boxes).zip(&places) {
        d.sheet.shift(span.0, span.1, snap(at[0] - b[0]), snap(at[1] - b[1]));
    }
    Ok(Drawn { text: d.sheet.file(source, paper), paper, open_pins, assumed, ungrouped, overlaps: d.sheet.overlaps(), crossings: d.sheet.crossed(), off_page })
}

/// KiCad's pages lying wide: name, width, height.
const PAPERS: [(&str, f64, f64); 5] = [("A4", 297.0, 210.0), ("A3", 420.0, 297.0), ("A2", 594.0, 420.0), ("A1", 841.0, 594.0), ("A0", 1189.0, 841.0)];
/// From the page's edge to the drawing (the frame is 10 in, its letters and numbers 2 more), and between blocks.
const MARGIN: f64 = 12.0 * G;
const GAP: f64 = 8.0 * G;

/// Where each block goes on a page of this size (its top left corner): in rows, in the order
/// given, inside the margins and clear of the title block in the bottom right corner. None when
/// they do not fit (`fit` not asked: the rows run off the bottom).
fn pack(sizes: &[(f64, f64)], width: f64, height: f64, fit: bool) -> Option<Vec<P>> {
    let (right, bottom) = (width - MARGIN, height - MARGIN);
    // KiCad's title block is 108 by 32 in the frame's corner; a little room round it
    let title = [width - 122.5, height - 46.5];
    let ok = |at: P, s: (f64, f64)| at[0] + s.0 <= right && (!fit || (at[1] + s.1 <= bottom && !(at[0] + s.0 > title[0] && at[1] + s.1 > title[1])));
    let mut at = [MARGIN, MARGIN];
    let mut row: f64 = 0.0;
    let mut out = Vec::new();
    for s in sizes {
        if !ok(at, *s) && at[0] > MARGIN {
            at = [MARGIN, snap(at[1] + row + GAP)];
            row = 0.0;
        }
        if !ok(at, *s) && fit {
            return None;
        }
        out.push(at);
        row = row.max(s.1);
        at[0] = snap(at[0] + s.0 + GAP);
    }
    Some(out)
}

/// The smallest page the blocks fit on and where each goes on it; and whether they fit on none
/// (the largest page then, its rows running off it).
fn page(sizes: &[(f64, f64)]) -> (&'static str, Vec<P>, bool) {
    if let Some((name, places)) = PAPERS.iter().find_map(|p| pack(sizes, p.1, p.2, true).map(|at| (p.0, at))) {
        return (name, places, false);
    }
    let last = PAPERS[PAPERS.len() - 1];
    (last.0, pack(sizes, last.1, last.2, false).unwrap_or_default(), true)
}

/// How the circuit KiCad reads back from the drawing differs from the one drawn: nothing, when
/// they are the same. Every part with its value and footprint; every net by its name with the
/// pins on it. Pins marked unused are on no net in either.
pub fn differences(circuit: &Circuit, back: &Circuit) -> Vec<String> {
    let mut out = Vec::new();
    let value = |v: &str| if v == "~" { String::new() } else { v.to_string() };
    for p in &circuit.parts {
        match back.parts.iter().find(|b| b.reference == p.reference) {
            None => out.push(format!("{} is not in the drawing", p.reference)),
            Some(b) if value(&b.value) != value(&p.value) => out.push(format!("{}'s value is {:?} in the drawing, {:?} in the circuit", p.reference, b.value, p.value)),
            Some(b) if b.footprint != p.footprint => out.push(format!("{}'s footprint is {:?} in the drawing, {:?} in the circuit", p.reference, b.footprint, p.footprint)),
            Some(_) => {}
        }
    }
    out.extend(back.parts.iter().filter(|b| !circuit.parts.iter().any(|p| p.reference == b.reference)).map(|b| format!("{} is in the drawing and not in the circuit", b.reference)));
    let nets = |c: &Circuit| -> BTreeMap<String, Vec<String>> {
        let mut m: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for net in c.nets.iter().filter(|n| !n.name.starts_with("unconnected-")) {
            let mut pins: Vec<String> = net.nodes.iter().filter(|n| !n.kind.as_deref().unwrap_or("").ends_with("+no_connect")).map(|n| format!("{}.{}", n.reference, n.pin)).collect();
            pins.sort_by(|a, b| natural(a, b));
            pins.dedup();
            if !pins.is_empty() {
                m.entry(net.name.clone()).or_default().extend(pins);
            }
        }
        m
    };
    let (want, got) = (nets(circuit), nets(back));
    for (name, pins) in &want {
        match got.get(name) {
            None => out.push(format!("the net {name} is not in the drawing")),
            Some(g) if g != pins => {
                let lost: Vec<&str> = pins.iter().filter(|p| !g.contains(p)).map(String::as_str).collect();
                let more: Vec<&str> = g.iter().filter(|p| !pins.contains(p)).map(String::as_str).collect();
                let part = |what: &str, pins: &[&str]| if pins.is_empty() { String::new() } else { format!(" {what} {}", pins.join(", ")) };
                out.push(format!("the net {name}:{}{}", part("is without", &lost), part("has also", &more)));
            }
            Some(_) => {}
        }
    }
    out.extend(got.keys().filter(|n| !want.contains_key(*n)).map(|n| format!("the net {n} is in the drawing and not in the circuit")));
    out
}

/// Whether a schematic file is one Plumb wrote (and may write again).
pub fn ours(path: &std::path::Path) -> bool {
    std::fs::read_to_string(path).map(|t| t.contains(crate::sheet::MARK)).unwrap_or(false)
}

/// The circuit's schematic written beside the board (`board.kicad_sch`),
/// KiCad's ERC run on it and a PDF made of it; returns the build report's
/// `schematic`. A circuit that cannot be drawn is said there and nothing is
/// written: the board is built all the same.
pub fn write(circuit: &Circuit, libs: &Libraries, source: &std::path::Path, board: &std::path::Path, kicad_cli: Option<&std::path::Path>, work: &std::path::Path) -> serde_json::Value {
    use serde_json::json;
    let path = board.with_extension("kicad_sch");
    let name = |p: &std::path::Path| p.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let project = board.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let drawn = match draw(circuit, libs, &project, &name(source)) {
        Ok(d) => d,
        Err(e) => return json!({"written": false, "why": e}),
    };
    // KiCad reads the circuit back from the drawing first (in the work folder): a drawing that
    // says another circuit than the board's is worse than none, and is not put beside the board
    let mut same = json!({"checked": false, "why": "kicad-cli was not found"});
    if let Some(cli) = kicad_cli {
        let (trial, back) = (work.join(name(&path)), work.join("schematic-back.net"));
        let read = std::fs::write(&trial, &drawn.text).ok().and_then(|_| std::process::Command::new(cli).args(["sch", "export", "netlist", "--format", "kicadsexpr", "--output"]).arg(&back).arg(&trial).output().ok()).and_then(|_| std::fs::read_to_string(&back).ok()).and_then(|t| Circuit::read(&t).ok());
        same = match read {
            None => json!({"checked": false, "why": "KiCad gave no netlist of the drawing"}),
            Some(b) => {
                let differs = differences(circuit, &b);
                if !differs.is_empty() {
                    return json!({"written": false, "why": format!("no schematic is written: KiCad reads another circuit back from the drawing ({})", differs.iter().take(4).cloned().collect::<Vec<_>>().join("; ")), "differences": differs});
                }
                json!({"checked": true})
            }
        };
    }
    if let Err(e) = std::fs::write(&path, &drawn.text) {
        return json!({"written": false, "why": format!("cannot write {}: {e}", path.display())});
    }
    let mut report = json!({"written": true, "file": path.display().to_string(), "paper": drawn.paper, "same_circuit": same, "open_pins": drawn.open_pins, "assumed_symbols": drawn.assumed, "no_group": drawn.ungrouped, "overlaps": drawn.overlaps, "crossings": drawn.crossings});
    if drawn.off_page {
        report["off_page"] = json!(true);
    }
    let Some(cli) = kicad_cli else {
        report["erc"] = json!({"ran": false, "why": "kicad-cli was not found"});
        return report;
    };
    // KiCad's own check of it. A library this machine's KiCad is not set up with is not the schematic's fault
    let erc = work.join("erc.json");
    let ran = std::process::Command::new(cli).args(["sch", "erc", "--format", "json", "--units", "mm", "--severity-all", "--output"]).arg(&erc).arg(&path).output();
    let found: Option<serde_json::Value> = ran.ok().and_then(|_| std::fs::read_to_string(&erc).ok()).and_then(|t| serde_json::from_str(&t).ok());
    report["erc"] = match found {
        None => json!({"ran": false, "why": "KiCad's ERC gave no result"}),
        Some(v) => {
            let all: Vec<&serde_json::Value> = v["sheets"].as_array().into_iter().flatten().flat_map(|s| s["violations"].as_array().into_iter().flatten()).filter(|x| !["lib_symbol_issues", "lib_symbol_mismatch", "footprint_link_issues"].contains(&x["type"].as_str().unwrap_or(""))).collect();
            let of = |severity: &str| all.iter().filter(|x| x["severity"] == severity).count();
            // (what it is about, as KiCad names it: "Symbol U3 Pin 5 [SDO, Output, Line]"; a place on
            // the sheet alone left an agent to find the two pins by their coordinates; 2026-12-09)
            let first: Vec<serde_json::Value> = all.iter().take(8).map(|x| json!({"type": x["type"], "severity": x["severity"], "description": x["description"], "about": x["items"].as_array().into_iter().flatten().filter_map(|i| i["description"].as_str()).collect::<Vec<_>>(), "at": x["items"].as_array().and_then(|i| i.first()).map(|i| json!([i["pos"]["x"], i["pos"]["y"]]))})).collect();
            json!({"ran": true, "errors": of("error"), "warnings": of("warning"), "first": first})
        }
    };
    // and a page to read
    let pdf = board.with_file_name(format!("{project}-schematic.pdf"));
    let made = std::process::Command::new(cli).args(["sch", "export", "pdf", "--output"]).arg(&pdf).arg(&path).output().map(|o| o.status.success()).unwrap_or(false);
    if made && pdf.exists() {
        report["pdf"] = json!(pdf.display().to_string());
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::tests::project;
    use crate::sexpr::Sexp;

    #[test]
    fn a_circuit_drawn() {
        let (_, libs) = project("schematic");
        // a three-unit comparator and two buffers, by the test's own library: nets written as an agent
        // writes them (global labels) and as KiCad exports them (`/X`: the sheet's own)
        let text = r#"(export (components
  (comp (ref "U1") (value "CMP2") (footprint "mine:SOIC-8") (libsource (lib "mine") (part "CMP2")) (fields (field (name "Group") "Compare") (field (name "MPN") "CMP2-X")))
  (comp (ref "U2") (value "BUF") (footprint "mine:SOIC-8") (libsource (lib "mine") (part "BUF")) (fields (field (name "Group") "Drive")))
  (comp (ref "U3") (value "BUF") (footprint "mine:SOIC-8") (libsource (lib "mine") (part "BUF"))))
 (nets
  (net (name "+5V") (node (ref "U1") (pin "8")) (node (ref "U2") (pin "3")) (node (ref "U3") (pin "3")))
  (net (name "GND") (node (ref "U1") (pin "4")) (node (ref "U1") (pin "9")) (node (ref "U2") (pin "4")) (node (ref "U3") (pin "4")))
  (net (name "SENSE_INPUT_A") (node (ref "U1") (pin "3")) (node (ref "U2") (pin "2")))
  (net (name "/REF") (node (ref "U1") (pin "2")) (node (ref "U1") (pin "5")) (node (ref "U3") (pin "2")))
  (net (name "OUT") (node (ref "U1") (pin "1")) (node (ref "U2") (pin "1")) (node (ref "U3") (pin "1")))
  (net (name "unconnected-(U1-Pad7)") (node (ref "U1") (pin "7") (pintype "open_collector+no_connect")))))"#;
        let c = Circuit::read(text).expect("the netlist");
        let drawn = draw(&c, &libs, "board", "board.net").expect("drawn");
        assert_eq!(drawn.overlaps, Vec::<String>::new(), "nothing drawn over anything");
        assert_eq!((drawn.crossings, drawn.paper, drawn.off_page), (0, "A4", false), "no wires cross, and it fits the smallest page");
        assert_eq!(drawn.open_pins, ["U1.6"], "the one pin on no net and not marked unused");
        assert_eq!(drawn.ungrouped, ["U3"], "the part with no Group goes with one it shares a net with");
        assert_eq!(draw(&c, &libs, "board", "board.net").expect("again").text, drawn.text, "the same circuit, the same file");
        let sheet = Sexp::parse(&drawn.text).expect("a KiCad file");
        assert!(drawn.text.contains(crate::sheet::MARK) && sheet.head() == Some("kicad_sch"));
        // every unit of every part is there, by its reference (the comparator's three)
        let placed: Vec<(String, String)> = sheet.all("symbol").filter_map(|s| Some((s.all("property").find(|p| p.arg(1) == Some("Reference"))?.arg(2)?.to_string(), s.value("unit")?.to_string()))).collect();
        for want in [("U1", "1"), ("U1", "2"), ("U1", "3"), ("U2", "1"), ("U3", "1")] {
            assert!(placed.contains(&(want.0.to_string(), want.1.to_string())), "{want:?} in {placed:?}");
        }
        // each symbol used is in the file once, whole, under its library's name
        let embedded: Vec<&str> = sheet.child("lib_symbols").expect("lib_symbols").all("symbol").filter_map(|s| s.arg(1)).collect();
        assert_eq!(embedded, ["mine:CMP2", "mine:BUF", "power:+5V", "power:GND", "power:PWR_FLAG"]);
        // a net as KiCad exports it gets the sheet's own label; one as written, a global label
        let labels = |kind: &str| -> Vec<String> { sheet.all(kind).filter_map(|x| x.arg(1)).map(str::to_string).collect() };
        assert!(labels("label").iter().all(|n| n == "REF") && labels("label").len() == 3, "{:?}", labels("label"));
        assert!(labels("global_label").contains(&"SENSE_INPUT_A".to_string()) && labels("global_label").contains(&"OUT".to_string()) && !labels("global_label").contains(&"REF".to_string()));
        // the pin marked unused, the open one, and the pin the symbol itself types as not connected: a flag each
        assert_eq!(sheet.all("no_connect").count(), 3);
        // a part's other fields ride along, hidden
        assert!(drawn.text.contains(r#"(property "MPN" "CMP2-X""#));
        // a part with no symbol: nothing is drawn, and the part is named
        let bare = Circuit::read(&text.replace(r#"(libsource (lib "mine") (part "BUF")))"#, ")")).expect("the netlist");
        assert!(draw(&bare, &libs, "board", "board.net").err().expect("refused").contains("U3 names no symbol"));
    }

    #[test]
    fn blocks_on_the_smallest_page_they_fit() {
        // rows: the blocks' sizes, the page, where each block's corner goes, whether they run off it
        let m = MARGIN;
        let rows: [(&str, &[(f64, f64)], &str, &[P], bool); 6] = [
            ("three in two rows on the smallest page", &[(100.0, 60.0), (100.0, 60.0), (100.0, 60.0)], "A4", &[[m, m], [125.73, m], [m, 85.09]], false),
            ("one that would reach into the title block goes a page up", &[(200.0, 150.0)], "A3", &[[m, m]], false),
            ("a last row left of the title block stays", &[(250.0, 120.0), (150.0, 45.0)], "A4", &[[m, m], [m, 144.78]], false),
            ("a last row that would reach it goes a page up", &[(250.0, 120.0), (165.0, 45.0)], "A3", &[[m, m], [m, 144.78]], false),
            ("too tall for the page in rows: the next page, its rows wider", &[(120.0, 90.0), (120.0, 90.0), (120.0, 90.0)], "A3", &[[m, m], [144.78, m], [274.32, m]], false),
            ("larger than any page: the largest, and said", &[(1300.0, 100.0)], "A0", &[[m, m]], true),
        ];
        for (name, sizes, paper, places, off) in rows {
            let got = page(sizes);
            assert_eq!((got.0, got.2), (paper, off), "{name}");
            assert!(got.1.len() == places.len() && got.1.iter().zip(places).all(|(a, b)| (a[0] - b[0]).abs() < 0.7 && (a[1] - b[1]).abs() < 0.7), "{name}: {:?}", got.1);
        }
    }

    #[test]
    fn the_circuit_read_back_from_a_drawing() {
        let circuit = |nets: &str| Circuit::read(&format!(r#"(export (components (comp (ref "R1") (value "1k") (footprint "R:0603")) (comp (ref "U1") (value "~") (footprint "S:SOIC"))) (nets {nets}))"#)).expect("a netlist");
        let drawn = circuit(r#"(net (name "A") (node (ref "R1") (pin "1")) (node (ref "U1") (pin "1"))) (net (name "B") (node (ref "R1") (pin "2")) (node (ref "U1") (pin "2")) (node (ref "U1") (pin "7") (pintype "input+no_connect"))) (net (name "unconnected-(U1-Pad3)") (node (ref "U1") (pin "3")))"#);
        // rows: what KiCad reads back, and what is said of it (nothing: the same circuit)
        let rows = [
            ("the same, its unused pins on nets of KiCad's own naming", r#"(net (name "B") (node (ref "U1") (pin "2")) (node (ref "R1") (pin "2"))) (net (name "A") (node (ref "R1") (pin "1")) (node (ref "U1") (pin "1"))) (net (name "unconnected-(U1-NC-Pad7)") (node (ref "U1") (pin "7")))"#, vec![]),
            ("two nets drawn into one", r#"(net (name "A") (node (ref "R1") (pin "1")) (node (ref "U1") (pin "1")) (node (ref "R1") (pin "2")) (node (ref "U1") (pin "2")))"#, vec!["the net A: has also R1.2, U1.2", "the net B is not in the drawing"]),
            ("a pin left off its net", r#"(net (name "A") (node (ref "R1") (pin "1")) (node (ref "U1") (pin "1"))) (net (name "B") (node (ref "R1") (pin "2")))"#, vec!["the net B: is without U1.2"]),
            ("a net under another name", r#"(net (name "A") (node (ref "R1") (pin "1")) (node (ref "U1") (pin "1"))) (net (name "/B") (node (ref "R1") (pin "2")) (node (ref "U1") (pin "2")))"#, vec!["the net B is not in the drawing", "the net /B is in the drawing and not in the circuit"]),
        ];
        for (name, nets, want) in rows {
            assert_eq!(differences(&drawn, &circuit(nets)), want, "{name}");
        }
        // a part gone, or with another value: named (an empty value is KiCad's "~")
        let other = Circuit::read(r#"(export (components (comp (ref "U1") (value "") (footprint "S:SOT"))) (nets))"#).expect("a netlist");
        let said = differences(&drawn, &other);
        assert!(said.contains(&"R1 is not in the drawing".to_string()) && said.iter().any(|s| s.starts_with("U1's footprint is \"S:SOT\" in the drawing")), "{said:?}");
    }
}
