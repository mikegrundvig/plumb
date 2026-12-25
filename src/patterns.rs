//! The circuit review's rules that go by names: a pin called SDA, a
//! connector with CC1 and CC2, a part that is a crystal. Each looks for the
//! usual support parts round a thing it recognises, and says which are
//! missing: the omission that passes every design rule and gives a board
//! that does not work.
//!
//! They recognise by name, so a part that names things otherwise is not
//! seen; and they know no datasheet, so a part that needs nothing (pull-ups
//! inside, load capacitors inside) is warned of all the same. That is what
//! `[[accept]]` in the intent file is for. Every finding is a warning.
//!
//! Where each requirement comes from:
//! - I2C: both lines are open drain and need a pull-up each (NXP UM10204, 3.1.1).
//! - USB-C: a device shows 5.1k to ground (Rd) on each CC pin, apart; a
//!   source a pull-up (USB Type-C spec, 4.5.1.2.1 and table 4-27).
//! - Crystal: a parallel-resonant crystal's load is the two capacitors to
//!   ground (any crystal oscillator application note; chips with them
//!   inside say so).
//! - Decoupling: a capacitor at each IC's supply pin (every logic family's
//!   design guide).
//! - Regulator: a capacitor on input and on output, for stability (every
//!   linear regulator's datasheet).
//! - LED: a series resistor sets its current.

use crate::audit::{pin_text, Audit, Item, View};
use crate::library::Pin;
use crate::netlist::{Net, Node};
use crate::pins::{names, symbol_of};
use crate::review::is_ground;

/// What a two-pin part is, by the symbol it names (or would be taken as) and its reference.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Resistor,
    Capacitor,
    Led,
    Crystal,
    Other,
}

/// A resistor's value in ohms: 5.1k, 5k1, 4R7, 330, 330R, 1M, 10K 1%.
pub fn ohms(value: &str) -> Option<f64> {
    let token = value.split_whitespace().next()?.trim_end_matches("ohms").trim_end_matches("ohm").trim_end_matches('Ω');
    let scale = |c: char| match c {
        'R' | 'r' => Some(1.0),
        'k' | 'K' => Some(1e3),
        'M' => Some(1e6),
        'm' => Some(1e-3),
        _ => None,
    };
    match token.char_indices().find(|(_, c)| scale(*c).is_some()) {
        Some((i, c)) => {
            let (whole, part) = (&token[..i], &token[i + c.len_utf8()..]);
            let digits = if part.is_empty() { whole.to_string() } else { format!("{whole}.{part}") };
            digits.parse::<f64>().ok().map(|v| v * scale(c).unwrap_or(1.0))
        }
        None => token.parse().ok(),
    }
}

/// The voltage a rail's name gives: +3V3, 5V, VCC_1V8, 3.3V; VBUS is USB's 5.
pub fn volts(name: &str) -> Option<f64> {
    let n = name.trim_start_matches('/').to_ascii_uppercase();
    if n == "VBUS" {
        return Some(5.0);
    }
    let b: Vec<char> = n.chars().collect();
    let at = (1..b.len()).find(|&i| b[i] == 'V' && b[i - 1].is_ascii_digit())?;
    let start = (0..at).rev().take_while(|&i| b[i].is_ascii_digit() || b[i] == '.').last()?;
    let whole: String = b[start..at].iter().collect();
    let part: String = b[at + 1..].iter().take_while(|c| c.is_ascii_digit()).collect();
    if part.is_empty() { whole.parse().ok() } else { format!("{whole}.{part}").parse().ok() }
}

/// Whether a pin goes by one of these names (any part of its name between slashes, or an alternate).
fn called(pin: &Pin, wanted: &[&str]) -> bool {
    std::iter::once(&pin.name).chain(&pin.alternates).flat_map(|n| names(n)).any(|n| wanted.contains(&n.as_str()))
}

/// Is a part with a power output a regulator, or a chip with a regulator inside it? By its pins:
/// eight or fewer is a regulator.
fn regulator(symbol: &crate::library::Symbol) -> bool {
    let mut numbers: Vec<&str> = symbol.pins.iter().map(|p| p.number.as_str()).collect();
    numbers.sort();
    numbers.dedup();
    numbers.len() <= 8
}

impl<'a> View<'a> {
    fn kind(&self, reference: &str) -> Kind {
        let Some(part) = self.circuit.parts.iter().find(|p| p.reference == reference) else { return Kind::Other };
        let name = symbol_of(self.circuit, part).map(|s| s.1).unwrap_or_default();
        let prefix: String = reference.chars().take_while(|c| c.is_ascii_alphabetic()).collect();
        let is = |base: &str| name == base || name.starts_with(&format!("{base}_"));
        // A symbol that is not one of KiCad's general ones says nothing of what the part is: a
        // board maker's symbols are named by part number (an LED's `KT-0603R`, a resistor's
        // `0603WAF1002T5E`) and may be drawn as something else altogether. The part then goes by
        // its reference, as one with no symbol does (three LEDs on a maker's symbols were not
        // seen as LEDs, their resistors never looked for, and nothing said so; 2026-12-06).
        let general = ["Device", "LED", "Diode", "power", ""].contains(&symbol_of(self.circuit, part).map(|s| s.0).unwrap_or_default().as_str());
        let by_reference = name.is_empty() || !general;
        let says_led = |text: &str| text.to_uppercase().contains("LED");
        if is("R") || (by_reference && prefix == "R") {
            Kind::Resistor
        } else if is("C") || is("CP") || (by_reference && prefix == "C") {
            Kind::Capacitor
        } else if name.starts_with("LED") || (by_reference && (prefix == "LED" || (prefix == "D" && (says_led(&part.value) || says_led(&part.footprint) || says_led(&name))))) {
            Kind::Led
        } else if name.starts_with("Crystal") || (by_reference && prefix == "Y") {
            Kind::Crystal
        } else {
            Kind::Other
        }
    }

    /// A part's pins that are on nets.
    fn on(&self, reference: &str) -> Vec<(&'a Net, &'a Node)> {
        let circuit = self.circuit;
        circuit.nets.iter().flat_map(|n| n.nodes.iter().filter(|x| x.reference == reference).map(move |x| (n, x))).collect()
    }

    /// The two-pin parts of a kind on a net: each with the net its other pin is on.
    fn across(&self, net: &'a Net, kind: Kind) -> Vec<(&'a str, &'a Net)> {
        let mut out = Vec::new();
        for node in &net.nodes {
            if self.kind(&node.reference) != kind {
                continue;
            }
            let pins = self.on(&node.reference);
            if pins.len() == 2 {
                out.extend(pins.iter().filter(|(_, x)| x.pin != node.pin).map(|(n, _)| (node.reference.as_str(), *n)));
            }
        }
        out
    }

    fn value(&self, reference: &str) -> &'a str {
        self.circuit.parts.iter().find(|p| p.reference == reference).map(|p| p.value.as_str()).unwrap_or("")
    }

    /// A part and its value, for a finding: `R4 (1k)`.
    fn valued(&self, reference: &str) -> String {
        let v = self.value(reference);
        if v.is_empty() { reference.to_string() } else { format!("{reference} ({v})") }
    }

    /// The capacitors from a net to ground.
    fn capacitors(&self, net: &'a Net) -> Vec<&'a str> {
        self.across(net, Kind::Capacitor).into_iter().filter(|(_, other)| is_ground(&other.name)).map(|(c, _)| c).collect()
    }

    pub(crate) fn patterns(&self, a: &mut Audit) {
        self.i2c(a);
        self.usb_c(a);
        self.crystals(a);
        self.regulators(a);
        self.decoupling(a);
        self.leds(a);
        self.control_pins(a);
    }

    /// I2C's two lines are open drain: each needs a pull-up resistor to a supply.
    fn i2c(&self, a: &mut Audit) {
        for net in self.circuit.nets.iter().filter(|n| n.nodes.len() > 1) {
            // by a pin whose whole name it is (a sensor's SDA). A microcontroller's PC4/SDA is a port pin
            // that can be SDA: its net's name says whether it is
            let whole = |p: &Pin| names(&p.name).first().map(|n| n == "sda" || n == "scl").unwrap_or(false);
            let by_pin = net.nodes.iter().find_map(|n| self.pin(n).filter(|p| whole(p)).map(|p| pin_text(&n.reference, p)));
            let by_name = net.name.split(|c: char| !c.is_ascii_alphanumeric()).any(|t| t.eq_ignore_ascii_case("sda") || t.eq_ignore_ascii_case("scl"));
            if by_pin.is_none() && !by_name {
                continue;
            }
            let ups: Vec<(&str, &Net)> = self.across(net, Kind::Resistor).into_iter().filter(|(_, other)| self.supply(other)).collect();
            match ups.first() {
                Some((r, rail)) => a.recognised.push(format!("I2C: {} is pulled up to {} through {}", net.name, rail.name, self.valued(r))),
                None => a.warnings.push(Item {
                    rule: "i2c_pull_up",
                    at: net.name.clone(),
                    text: format!("{} is an I2C line{} with no pull-up resistor to a supply: I2C lines are open drain and stay low without one. Add a resistor (4.7k is usual) from {} to the bus's supply", net.name, by_pin.map(|p| format!(" ({p})")).unwrap_or_default(), net.name),
                }),
            }
        }
    }

    /// A USB-C receptacle's CC pins: a device shows 5.1k to ground on each, apart.
    fn usb_c(&self, a: &mut Audit) {
        for (part, symbol) in self.circuit.parts.iter().zip(self.symbols) {
            let Some((symbol, _)) = symbol else { continue };
            let cc = |name: &str| symbol.pins.iter().find(|p| called(p, &[name]));
            let (Some(cc1), Some(cc2)) = (cc("cc1"), cc("cc2")) else { continue };
            // (a USB-C receptacle has VBUS pins too: a seven-segment display's common cathodes,
            // named CC1 and CC2, were "recognised" as a port going to a port controller; 2026-12-09)
            if !symbol.pins.iter().any(|p| called(p, &["vbus"])) {
                continue;
            }
            let reference = &part.reference;
            let net = |pin: &Pin| self.circuit.at_pin(reference, &pin.number).map(|(n, _)| n).filter(|n| n.nodes.len() > 1);
            if let (Some(n1), Some(n2)) = (net(cc1), net(cc2)) {
                if n1.name == n2.name {
                    a.warnings.push(Item {
                        rule: "usb_c_cc",
                        at: format!("{reference}.{}", cc1.number),
                        text: format!("{reference}'s CC1 and CC2 are tied together on {}: each needs its own 5.1k resistor to ground (with one shared, a cable that has a chip in it hides the port from the charger)", n1.name),
                    });
                    continue;
                }
            }
            for pin in [cc1, cc2] {
                let at = format!("{reference}.{}", pin.number);
                let name = pin_text(reference, pin);
                let Some(net) = net(pin) else {
                    a.warnings.push(Item { rule: "usb_c_cc", at, text: format!("{name} is not connected: a USB-C source gives a port no power unless each CC pin has 5.1k to ground") });
                    continue;
                };
                let resistors = self.across(net, Kind::Resistor);
                let controller = net.nodes.iter().find(|n| &n.reference != reference && self.on(&n.reference).len() > 2);
                if let Some((r, _)) = resistors.iter().find(|(_, other)| is_ground(&other.name)) {
                    match ohms(self.value(r)) {
                        Some(v) if (v - 5100.0).abs() > 5100.0 * 0.06 => a.warnings.push(Item { rule: "usb_c_cc", at, text: format!("{name} has {} to ground: a device's CC resistor is 5.1k (another value asks the charger for the wrong thing, or for nothing)", self.valued(r)) }),
                        _ => a.recognised.push(format!("USB-C: {name} has {} to ground (a device port)", self.valued(r))),
                    }
                } else if let Some((r, rail)) = resistors.iter().find(|(_, other)| self.supply(other)) {
                    a.recognised.push(format!("USB-C: {name} is pulled up to {} through {} (a source port)", rail.name, self.valued(r)));
                } else if let Some(n) = controller {
                    a.recognised.push(format!("USB-C: {name} goes to {} (a port controller)", n.reference));
                } else {
                    a.warnings.push(Item { rule: "usb_c_cc", at, text: format!("{name} (on {}) has no resistor: a USB-C source gives a port no power unless each CC pin has 5.1k to ground", net.name) });
                }
            }
        }
    }

    /// A crystal needs a load capacitor to ground on each side.
    fn crystals(&self, a: &mut Audit) {
        for part in self.circuit.parts.iter().filter(|p| self.kind(&p.reference) == Kind::Crystal) {
            // (a crystal's case pins are on ground: not sides)
            let sides: Vec<(&Net, &Node)> = self.on(&part.reference).into_iter().filter(|(n, _)| !is_ground(&n.name)).collect();
            let mut found = Vec::new();
            for (net, node) in &sides {
                match self.capacitors(net).first() {
                    Some(c) => found.push(self.valued(c)),
                    None => a.warnings.push(Item {
                        rule: "crystal_load",
                        at: format!("{}.{}", part.reference, node.pin),
                        text: format!("{} pin {} (on {}) has no capacitor to ground: a crystal needs a load capacitor on each side (accept this if the chip it drives has them inside)", part.reference, node.pin, net.name),
                    }),
                }
            }
            if found.len() == sides.len() && !found.is_empty() {
                a.recognised.push(format!("{}: load capacitors {}", self.valued(&part.reference), found.join(" and ")));
            }
        }
    }

    /// A regulator (a part with a power output and a power input) needs a capacitor on each.
    ///
    /// A part of more than eight pins with a power output among them is a chip with a regulator
    /// of its own (a controller's core supply), not a regulator: its output wants its capacitor,
    /// its supply pins are the decoupling rule's, and it is counted there like any chip (an
    /// RP2040 was called a regulator, its core supply an input, and left out of the count of
    /// chips on its rail; 2026-12-06). A net its output pin is on is its output, whatever other
    /// pins of its own are on that net.
    fn regulators(&self, a: &mut Audit) {
        for (part, symbol) in self.circuit.parts.iter().zip(self.symbols) {
            let Some((symbol, _)) = symbol else { continue };
            if symbol.power || !symbol.pins.iter().any(|p| p.kind == "power_out") {
                continue;
            }
            // (a connector whose pins are typed as power outputs brings a supply onto the board:
            // the regulator is on the far side of it. A socket onto a Raspberry Pi was called a
            // regulator with no capacitor on its output; 2026-12-09)
            let prefix: String = part.reference.chars().take_while(|c| c.is_ascii_alphabetic()).collect();
            if matches!(prefix.as_str(), "J" | "P" | "CN" | "X" | "BT") {
                continue;
            }
            let whole = regulator(symbol);
            let mut seen: Vec<&str> = Vec::new();
            let mut found = Vec::new();
            for pin in symbol.pins.iter().filter(|p| p.kind == "power_out").chain(symbol.pins.iter().filter(|p| p.kind == "power_in" && whole)) {
                let Some((net, _)) = self.circuit.at_pin(&part.reference, &pin.number) else { continue };
                if is_ground(&net.name) || seen.contains(&net.name.as_str()) {
                    continue;
                }
                seen.push(&net.name);
                let side = if pin.kind == "power_out" { "output" } else { "input" };
                let its = if whole { format!("its {side}") } else { format!("the output of its own regulator (pin {})", pin.number) };
                match self.capacitors(net).first() {
                    Some(c) => found.push(format!("{} on {its}", self.valued(c))),
                    None => a.warnings.push(Item {
                        rule: "regulator_capacitor",
                        at: format!("{}.{}", part.reference, pin.number),
                        text: format!("{} has no capacitor to ground on {its}, {}: a regulator needs one on each side to be stable (its datasheet says how much)", self.valued(&part.reference), net.name),
                    }),
                }
            }
            // (said input first, as a regulator is read)
            found.sort_by_key(|f| !f.contains("on its input"));
            if !found.is_empty() {
                a.recognised.push(format!("{}{}: {}", if whole { "regulator " } else { "" }, self.valued(&part.reference), found.join(", ")));
            }
        }
    }

    /// Each IC wants a decoupling capacitor of its own on its supply.
    fn decoupling(&self, a: &mut Audit) {
        // each supply net, and the ICs with a power input on it (regulators have their own rule)
        let mut fed: Vec<(&Net, Vec<&str>)> = Vec::new();
        for (part, symbol) in self.circuit.parts.iter().zip(self.symbols) {
            let Some((symbol, _)) = symbol else { continue };
            if symbol.power || (symbol.pins.iter().any(|p| p.kind == "power_out") && regulator(symbol)) {
                continue;
            }
            // (a connector is no IC, whatever its symbol types its supply pins as: a Raspberry
            // Pi's header was asked for a decoupling capacitor of its own; 2026-12-09)
            if symbol.lib.starts_with("Connector") {
                continue;
            }
            for pin in symbol.pins.iter().filter(|p| p.kind == "power_in") {
                let Some((net, _)) = self.circuit.at_pin(&part.reference, &pin.number) else { continue };
                if is_ground(&net.name) {
                    continue;
                }
                match fed.iter_mut().find(|f| f.0.name == net.name) {
                    Some(f) if !f.1.contains(&part.reference.as_str()) => f.1.push(&part.reference),
                    Some(_) => {}
                    None => fed.push((net, vec![&part.reference])),
                }
            }
        }
        // A chip whose symbol types no pin as a power input (a maker's symbol, every pin
        // "unspecified") has no supply this rule can find: said, where a pass with nothing
        // beside it read as covering the chip, and the placed board's review, which goes by
        // nets, then found its supply pins (2026-12-09).
        for (part, symbol) in self.circuit.parts.iter().zip(self.symbols) {
            let Some((symbol, _)) = symbol else { continue };
            let chip = part.reference.starts_with('U') || part.reference.starts_with("IC");
            let untyped = symbol.pins.iter().filter(|p| p.kind == "unspecified").count();
            if chip && symbol.pins.len() >= 3 && !symbol.pins.iter().any(|p| p.kind == "power_in" || p.kind == "power_out") && untyped * 2 >= symbol.pins.len() {
                a.not_checked.push(format!("{}: its symbol types no pin as a power input ({untyped} of its {} pins are \"unspecified\"), so its supply pins and their decoupling were not looked for here; the placed board's review finds supply pins by their nets (decoupling)", part.reference, symbol.pins.len()));
            }
        }
        for (net, ics) in fed {
            let caps = self.capacitors(net);
            let (n, c) = (ics.len(), caps.len());
            let them = |v: &[&str]| if v.len() <= 6 { v.join(", ") } else { format!("{} ... {}", v[..3].join(", "), v[v.len() - 1]) };
            if c >= n {
                a.recognised.push(format!("decoupling: {} has {c} capacitor{} to ground for {n} IC{} ({})", net.name, if c == 1 { "" } else { "s" }, if n == 1 { "" } else { "s" }, them(&ics)));
                continue;
            }
            let has = if c == 0 { "no capacitor to ground".to_string() } else { format!("{c} capacitor{} to ground ({})", if c == 1 { "" } else { "s" }, them(&caps)) };
            a.warnings.push(Item {
                rule: "decoupling",
                at: net.name.clone(),
                text: format!("{} supplies {n} IC{} ({}) and has {has}: each IC wants a decoupling capacitor (100n is usual) of its own at its supply pin", net.name, if n == 1 { "" } else { "s" }, them(&ics)),
            });
        }
    }

    /// An LED needs a resistor in series, and with a rail each side the current is known.
    fn leds(&self, a: &mut Audit) {
        for part in self.circuit.parts.iter().filter(|p| self.kind(&p.reference) == Kind::Led) {
            let pins = self.on(&part.reference);
            let [(n1, _), (n2, _)] = pins[..] else { continue };
            let rail = |n: &Net| is_ground(&n.name) || self.supply(n);
            // The resistor on a side that is not a rail, and where its other end goes: the one that
            // is this LED's alone before one it shares, so by the fewest pins on the net between
            // them. (Three LEDs, each with its own resistor, and one more resistor in their common
            // return, were each said to be in series with the shared one: an agent's night light,
            // 2026-12-05.)
            // (a net of two pins, the LED's and one other, is a link in the chain whatever it is
            // called: "LED5V" between a resistor and its LED reads as a 5 V rail by its name, and
            // the LED was said to have no resistor; an agent's breadboard adapter, 2026-12-05)
            let series = [n1, n2].into_iter().filter(|n| !rail(n) || n.nodes.len() == 2).flat_map(|n| self.across(n, Kind::Resistor).into_iter().map(move |(r, beyond)| (r, beyond, n))).min_by_key(|x| x.2.nodes.len());
            let Some((r, beyond, between)) = series else {
                a.warnings.push(Item {
                    rule: "led_resistor",
                    at: part.reference.clone(),
                    text: format!("{} is between {} and {} with no resistor in series: nothing limits its current (accept this if what drives it limits the current itself)", self.valued(&part.reference), n1.name, n2.name),
                });
                continue;
            };
            // one resistor for several LEDs side by side is said as it is (the review notes what is
            // there; whether to share one is the designer's call)
            let sharing: Vec<String> = between.nodes.iter().filter(|x| x.reference != part.reference && self.kind(&x.reference) == Kind::Led).map(|x| x.reference.clone()).collect();
            if !sharing.is_empty() {
                a.recognised.push(format!("{} in series with {}, which it shares with {}", self.valued(&part.reference), self.valued(r), sharing.join(", ")));
                continue;
            }
            // from a supply through the resistor and the LED to ground, or the other way: about how much
            let other = if rail(n1) { n1 } else { n2 };
            let supply = [beyond, other].into_iter().find(|n| self.supply(n));
            let grounded = is_ground(&beyond.name) || is_ground(&other.name);
            let current = match (supply.and_then(|s| volts(&s.name).map(|v| (v, &s.name))), ohms(self.value(r)), grounded) {
                // (what an LED drops goes by its colour, and the review does not know the colour)
                (Some((v, rail)), Some(ohm), true) if v > 1.8 && ohm > 0.0 => format!(": {:.1} to {:.1} mA from {rail} (an LED drops 1.8 to 3.2 V, by its colour)", (v - 3.2).max(0.0) / ohm * 1000.0, (v - 1.8) / ohm * 1000.0),
                _ => String::new(),
            };
            a.recognised.push(format!("{} in series with {}{current}", self.valued(&part.reference), self.valued(r)));
        }
    }

    /// A reset or enable pin on no net. (One the library types as an input is `input_floating`'s.)
    fn control_pins(&self, a: &mut Audit) {
        const NAMES: [&str; 11] = ["reset", "nreset", "nrst", "rst", "rstn", "mclr", "en", "enable", "chip_pu", "chip_en", "shdn"];
        for (part, symbol) in self.circuit.parts.iter().zip(self.symbols) {
            let Some((symbol, _)) = symbol else { continue };
            let mut seen: Vec<&str> = Vec::new();
            for pin in symbol.pins.iter().filter(|p| p.kind != "input" && p.kind != "no_connect" && called(p, &NAMES)) {
                if seen.contains(&pin.number.as_str()) {
                    continue;
                }
                seen.push(&pin.number);
                let how = match self.circuit.at_pin(&part.reference, &pin.number) {
                    None => "on no net".to_string(),
                    Some((net, node)) if net.nodes.len() == 1 && !net.name.starts_with("unconnected-") && !node.kind.as_deref().unwrap_or("").ends_with("+no_connect") => format!("alone on {}", net.name),
                    Some(_) => continue,
                };
                a.warnings.push(Item {
                    rule: "control_pin_open",
                    at: format!("{}.{}", part.reference, pin.number),
                    text: format!("{} is {how}: a reset or enable pin left open can hold the part off, or reset it at random (accept this if the part pulls it inside)", pin_text(&part.reference, pin)),
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::audit;
    use crate::library::tests::project;
    use crate::netlist::Circuit;

    /// A circuit from rows: parts as (reference, value, symbol or nothing), nets as (name, pins).
    fn circuit(parts: &[(&str, &str, &str)], nets: &[(&str, &[&str])]) -> Circuit {
        let comp = |(reference, value, symbol): &(&str, &str, &str)| {
            let source = symbol.split_once(':').map(|(lib, part)| format!(" (libsource (lib \"{lib}\") (part \"{part}\"))")).unwrap_or_default();
            format!("(comp (ref \"{reference}\") (value \"{value}\") (footprint \"mine:SOIC-8\"){source})\n")
        };
        let node = |p: &&str| {
            let (reference, pin) = p.split_once('.').expect("REF.PIN");
            format!("(node (ref \"{reference}\") (pin \"{pin}\"))")
        };
        let net = |(name, pins): &(&str, &[&str])| format!("(net (name \"{name}\") {})\n", pins.iter().map(node).collect::<String>());
        Circuit::read(&format!("(export (components {}) (nets {}))", parts.iter().map(comp).collect::<String>(), nets.iter().map(net).collect::<String>())).expect("the netlist")
    }

    #[test]
    fn values_and_rails_read() {
        for (text, want) in [("5.1k", 5100.0), ("5k1", 5100.0), ("4R7", 4.7), ("330", 330.0), ("330R", 330.0), ("10K 1%", 10000.0), ("1M", 1e6), ("2M2", 2.2e6), ("5.1kΩ", 5100.0), ("10m", 0.01)] {
            assert_eq!(ohms(text), Some(want), "{text}");
        }
        assert_eq!(ohms("DNP"), None);
        for (name, want) in [("+3V3", Some(3.3)), ("+5V", Some(5.0)), ("VCC_1V8", Some(1.8)), ("12V", Some(12.0)), ("3.3V", Some(3.3)), ("VBUS", Some(5.0)), ("/+5V", Some(5.0)), ("VDD", None), ("V", None)] {
            assert_eq!(volts(name), want, "{name}");
        }
    }

    #[test]
    fn the_usual_parts_round_what_is_recognised() {
        let (_, libs) = project("patterns");
        type Parts<'a> = &'a [(&'a str, &'a str, &'a str)];
        type Nets<'a> = &'a [(&'a str, &'a [&'a str])];
        // an MCU with its supply, its capacitor and its reset pulled up: what every row with one starts from
        const MCU: [(&str, &str, &str); 3] = [("U1", "MCU", "mine:MCU"), ("C1", "100n", ""), ("R9", "10k", "")];
        const MCU_NETS: [(&str, &[&str]); 3] = [("+3V3", &["U1.1", "C1.1", "R9.1"]), ("GND", &["U1.2", "C1.2"]), ("RESET", &["U1.7", "R9.2"])];
        // rows: the parts and nets added, the warnings as (rule, at), and what a recognised line must hold
        #[allow(clippy::type_complexity)]
        let rows: [(&str, bool, Parts<'_>, Nets<'_>, &[(&str, &str)], &[&str]); 26] = [
            ("the MCU alone, in order", true, &[], &[], &[], &["decoupling: +3V3 has 1 capacitor to ground for 1 IC (U1)"]),
            // I2C
            ("I2C by a pin's name and by a net's, each line pulled up", true, &[("U2", "MCU", "mine:MCU"), ("C2", "100n", ""), ("R1", "4k7", ""), ("R2", "4k7", ""), ("R8", "10k", "")],
             &[("+3V3", &["U2.1", "C2.1", "R1.1", "R2.1", "R8.1"]), ("GND", &["U2.2", "C2.2"]), ("RST2", &["U2.7", "R8.2"]), ("A", &["U1.3", "U2.3", "R1.2"]), ("SCL", &["U1.4", "U2.4", "R2.2"])], &[], &["I2C: A is pulled up to +3V3 through R1 (4k7)", "I2C: SCL is pulled up"]),
            ("I2C with one pull-up missing", true, &[("J1", "IO", ""), ("R1", "4k7", "")], &[("+3V3", &["R1.1"]), ("A", &["U1.3", "J1.1", "R1.2"]), ("SCL", &["U1.4", "J1.2"])], &[("i2c_pull_up", "SCL")], &["I2C: A is pulled up"]),
            ("a port pin that can be SCL, used for something else: not I2C", true, &[("J1", "IO", "")], &[("BUTTON", &["U1.4", "J1.1"])], &[], &[]),
            ("I2C by the nets' names alone, and a pull-down is no pull-up", true, &[("J1", "IO", ""), ("R1", "4k7", "")], &[("GND", &["R1.1"]), ("I2C_SDA", &["U1.8", "J1.1", "R1.2"])], &[("i2c_pull_up", "I2C_SDA")], &[]),
            // USB-C
            ("USB-C with 5.1k on each CC", false, &[("J1", "USBC", "mine:USBC"), ("R1", "5.1k", ""), ("R2", "5k1", "")], &[("GND", &["J1.A1", "R1.2", "R2.2"]), ("CC1", &["J1.A5", "R1.1"]), ("CC2", &["J1.B5", "R2.1"])], &[], &["USB-C: J1 pin A5 (CC1) has R1 (5.1k) to ground (a device port)", "J1 pin B5 (CC2) has R2 (5k1)"]),
            ("USB-C with the CC pins tied to one resistor", false, &[("J1", "USBC", "mine:USBC"), ("R1", "5.1k", "")], &[("GND", &["J1.A1", "R1.2"]), ("CC", &["J1.A5", "J1.B5", "R1.1"])], &[("usb_c_cc", "J1.A5")], &[]),
            ("USB-C with one CC left open", false, &[("J1", "USBC", "mine:USBC"), ("R1", "5.1k", "")], &[("GND", &["J1.A1", "R1.2"]), ("CC1", &["J1.A5", "R1.1"])], &[("usb_c_cc", "J1.B5")], &["J1 pin A5 (CC1) has R1"]),
            ("USB-C with the wrong value", false, &[("J1", "USBC", "mine:USBC"), ("R1", "10k", ""), ("R2", "5.1k", "")], &[("GND", &["J1.A1", "R1.2", "R2.2"]), ("CC1", &["J1.A5", "R1.1"]), ("CC2", &["J1.B5", "R2.1"])], &[("usb_c_cc", "J1.A5")], &["J1 pin B5 (CC2) has R2"]),
            ("USB-C to a port controller", true, &[("J1", "USBC", "mine:USBC")], &[("GND", &["J1.A1"]), ("CC1", &["J1.A5", "U1.8"]), ("CC2", &["J1.B5", "U1.4"])], &[], &["USB-C: J1 pin A5 (CC1) goes to U1 (a port controller)"]),
            // a crystal
            ("a crystal with both load capacitors", true, &[("Y1", "8MHz", "Device:Crystal"), ("C6", "22pF", ""), ("C7", "22pF", "")], &[("GND", &["C6.2", "C7.2"]), ("XTAL1", &["U1.5", "Y1.1", "C6.1"]), ("XTAL2", &["U1.6", "Y1.2", "C7.1"])], &[], &["Y1 (8MHz): load capacitors C6 (22pF) and C7 (22pF)"]),
            ("a crystal with one, by its reference alone", true, &[("Y1", "8MHz", ""), ("C6", "22pF", "")], &[("GND", &["C6.2"]), ("XTAL1", &["U1.5", "Y1.1", "C6.1"]), ("XTAL2", &["U1.6", "Y1.2"])], &[("crystal_load", "Y1.2")], &[]),
            // a regulator
            ("a regulator with a capacitor each side", false, &[("U2", "REG", "mine:REG"), ("C1", "10u", ""), ("C2", "10u", "")], &[("+5V", &["U2.3", "C1.1"]), ("+3V3", &["U2.2", "C2.1"]), ("GND", &["U2.1", "C1.2", "C2.2"])], &[], &["regulator U2 (REG): C1 (10u) on its input, C2 (10u) on its output"]),
            ("a regulator with nothing on its output", false, &[("U2", "REG", "mine:REG"), ("C1", "10u", "")], &[("+5V", &["U2.3", "C1.1"]), ("+3V3", &["U2.2"]), ("GND", &["U2.1", "C1.2"])], &[("regulator_capacitor", "U2.2")], &["C1 (10u) on its input"]),
            // decoupling
            ("two ICs on a rail with one capacitor", true, &[("U2", "MCU", "mine:MCU"), ("R8", "10k", "")], &[("+3V3", &["U2.1", "R8.1"]), ("GND", &["U2.2"]), ("RST2", &["U2.7", "R8.2"])], &[("decoupling", "+3V3")], &[]),
            ("an IC on a rail with none", false, &[("U2", "MCU", "mine:MCU"), ("R8", "10k", "")], &[("+5V", &["U2.1", "R8.1"]), ("GND", &["U2.2"]), ("RST2", &["U2.7", "R8.2"])], &[("decoupling", "+5V")], &[]),
            // LEDs
            ("an LED with its resistor, from a pin", true, &[("D1", "red", "Device:LED"), ("R1", "1k", "")], &[("GND", &["D1.1"]), ("LED_A", &["D1.2", "R1.2"]), ("LED", &["U1.8", "R1.1"])], &[], &["D1 (red) in series with R1 (1k)"]),
            ("an LED with its resistor, rail to rail: the current", true, &[("D1", "LED", ""), ("R1", "330", "")], &[("GND", &["D1.1"]), ("PWR_A", &["D1.2", "R1.2"]), ("+3V3", &["R1.1"])], &[], &["D1 (LED) in series with R1 (330): 0.3 to 4.5 mA from +3V3 (an LED drops 1.8 to 3.2 V, by its colour)"]),
            ("LEDs each with a resistor of their own, and one more in their common return: each with its own", true, &[("D1", "LED", ""), ("D2", "LED", ""), ("R1", "330", ""), ("R2", "330", ""), ("R5", "100", "")], &[("+3V3", &["R1.1", "R2.1"]), ("A1", &["R1.2", "D1.2"]), ("A2", &["R2.2", "D2.2"]), ("RETURN", &["D1.1", "D2.1", "R5.1"]), ("GND", &["R5.2"])], &[], &["D1 (LED) in series with R1 (330)", "D2 (LED) in series with R2 (330)"]),
            ("two LEDs side by side on one resistor", true, &[("D1", "LED", ""), ("D2", "LED", ""), ("R1", "330", "")], &[("+3V3", &["R1.1"]), ("A", &["R1.2", "D1.2", "D2.2"]), ("GND", &["D1.1", "D2.1"])], &[], &["D1 (LED) in series with R1 (330), which it shares with D2", "D2 (LED) in series with R1 (330), which it shares with D1"]),
            ("the resistor on the anode side, the net between them named like a rail", true, &[("D1", "LED", ""), ("R4", "1k", "")], &[("+5V", &["R4.1", "U1.1"]), ("LED5V", &["R4.2", "D1.2"]), ("GND", &["D1.1", "U1.2"])], &[], &["D1 (LED) in series with R4 (1k)"]),
            ("an LED and its resistor on a board maker's symbols, named by part number: known by their references", true, &[("LED1", "red", "JLC-MCP-Inductors:KT-0603R"), ("R1", "1k", "JLC-MCP-Resistors:0603WAF1001T5E")], &[("GND", &["LED1.1"]), ("LED_A", &["LED1.2", "R1.2"]), ("LED", &["U1.8", "R1.1"])], &[], &["LED1 (red) in series with R1 (1k)"]),
            ("an LED straight from a pin", true, &[("D1", "LED", "Device:LED")], &[("GND", &["D1.1"]), ("LED", &["U1.8", "D1.2"])], &[("led_resistor", "D1")], &[]),
            ("an LED across the rails", true, &[("D1", "LED", "Device:LED")], &[("GND", &["D1.1"]), ("+3V3", &["D1.2"])], &[("led_resistor", "D1")], &[]),
            // reset
            ("a reset pin left off every net", false, &[("U2", "MCU", "mine:MCU"), ("C2", "100n", "")], &[("+5V", &["U2.1", "C2.1"]), ("GND", &["U2.2", "C2.2"])], &[("control_pin_open", "U2.7")], &[]),
            ("a reset pin alone on a net", false, &[("U2", "MCU", "mine:MCU"), ("C2", "100n", "")], &[("+5V", &["U2.1", "C2.1"]), ("GND", &["U2.2", "C2.2"]), ("NRST", &["U2.7"])], &[("control_pin_open", "U2.7")], &[]),
        ];
        for (name, with_mcu, parts, nets, want, recognised) in rows {
            let mut all_parts: Vec<(&str, &str, &str)> = if with_mcu { MCU.to_vec() } else { Vec::new() };
            all_parts.extend(parts.iter().copied());
            // (a net named in both is one net)
            let mut all_nets: Vec<(&str, Vec<&str>)> = if with_mcu { MCU_NETS.iter().map(|n| (n.0, n.1.to_vec())).collect() } else { Vec::new() };
            for (net, pins) in nets {
                match all_nets.iter_mut().find(|n| n.0 == *net) {
                    Some(n) => n.1.extend(pins.iter().copied()),
                    None => all_nets.push((net, pins.to_vec())),
                }
            }
            let borrowed: Vec<(&str, &[&str])> = all_nets.iter().map(|n| (n.0, n.1.as_slice())).collect();
            let a = audit(&circuit(&all_parts, &borrowed), &libs, &[], &[]);
            assert!(a.errors.is_empty(), "{name}: {:?}", a.errors);
            let got: Vec<(&str, &str)> = a.warnings.iter().map(|i| (i.rule, i.at.as_str())).collect();
            assert_eq!(got, want, "{name}: {:#?}", a.warnings.iter().map(|w| &w.text).collect::<Vec<_>>());
            for r in recognised {
                assert!(a.recognised.iter().any(|x| x.contains(r)), "{name}: wanted {r:?} in {:#?}", a.recognised);
            }
        }
    }
}
