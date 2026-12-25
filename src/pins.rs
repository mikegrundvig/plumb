//! The pin check: a circuit's pins against the symbols its parts name. A
//! netlist says "U1 pin 12 is on LED1"; whoever wrote it believed pin 12 is
//! PB0. The library knows. A pin number the symbol does not have, a pin the
//! netlist calls by a name the symbol gives another pin, a power pin left
//! on no net: each makes a board that passes every design rule and does
//! not work, so each stops the build here, before there is a board.
//!
//! A part with no symbol named (and none that can be assumed) is not
//! checked, and that is said.

use crate::library::{natural, Libraries, Symbol};
use crate::netlist::{Circuit, Part};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Level {
    /// The circuit contradicts the library: no board is built.
    Error,
    /// Not checked, or worth a look.
    Note,
}

#[derive(Clone, Debug)]
pub struct Finding {
    pub level: Level,
    /// pin_number, pin_name, stacked_pin, power_pin_open; not_checked for a note.
    pub rule: &'static str,
    /// The pin (`U1.12`) or the part it is about.
    pub at: String,
    pub text: String,
}

/// The symbol a part is drawn as and checked against: the one it names
/// (`libsource`), else the usual one for what it plainly is (true then).
///
/// The usual one is taken only where the pins the circuit gives the part are
/// pins such a symbol has (numbered from 1 up to its count). A part named R
/// with a pin 3 is no plain resistor (a potentiometer, a network): held to
/// Device:R's two pins it stopped the build for a guess of ours (PCBWorld's
/// 0538, 2026-12-05). It is then a part with no symbol named: not checked,
/// and said.
pub fn symbol_of(circuit: &Circuit, part: &Part) -> Option<(String, String, bool)> {
    if let Some((lib, name)) = &part.symbol {
        return Some((lib.clone(), name.clone(), false));
    }
    let (lib, name, pins) = usual(part)?;
    let fits = circuit.nets.iter().flat_map(|n| &n.nodes).filter(|n| n.reference == part.reference).all(|n| n.pin.parse::<u32>().map(|k| (1..=pins).contains(&k)).unwrap_or(false));
    fits.then_some((lib.to_string(), name, true))
}

/// The usual symbol for what a part plainly is, by its footprint or its
/// reference, and how many pins that symbol has.
fn usual(part: &Part) -> Option<(&'static str, String, u32)> {
    let footprint = part.footprint.split(':').nth(1).unwrap_or("");
    let prefix: String = part.reference.chars().take_while(|c| c.is_ascii_alphabetic()).collect();
    // PinHeader_2x05_P2.54mm_Vertical: rows and pins a row
    if let Some(size) = footprint.strip_prefix("PinHeader_").or(footprint.strip_prefix("PinSocket_")).and_then(|s| s.split('_').next()) {
        if let Some((rows, per)) = size.split_once('x').and_then(|(r, n)| Some((r.parse::<u32>().ok()?, n.parse::<u32>().ok()?))) {
            return Some(("Connector_Generic", format!("Conn_{rows:02}x{per:02}{}", if rows == 2 { "_Odd_Even" } else { "" }), rows * per));
        }
    }
    if footprint.starts_with("MountingHole") {
        return Some(if footprint.contains("_Pad") { ("Mechanical", "MountingHole_Pad".into(), 1) } else { ("Mechanical", "MountingHole".into(), 0) });
    }
    match prefix.as_str() {
        "R" => Some(("Device", "R".into(), 2)),
        "C" => Some(("Device", "C".into(), 2)),
        "L" => Some(("Device", "L".into(), 2)),
        "FB" => Some(("Device", "FerriteBead".into(), 2)),
        _ => None,
    }
}

/// A pin name as people write it: `~{RESET}/PC6` goes by `~{RESET}/PC6`,
/// `RESET` and `PC6`, whatever the case.
pub(crate) fn names(name: &str) -> Vec<String> {
    let plain = |s: &str| s.replace("~{", "").replace(['}', '~'], "").to_lowercase();
    let mut out = vec![plain(name)];
    out.extend(name.split('/').map(plain));
    out
}

/// Whether the netlist's name for a pin is the symbol's: by its whole name
/// or any part of it between slashes, or one of its alternates; KiCad 10
/// writes the name with `_<number>` after it.
fn same_pin(written: &str, number: &str, name: &str, alternates: &[String]) -> bool {
    let w = names(written);
    let tail = format!("_{}", number.to_lowercase());
    let known: Vec<String> = std::iter::once(name).chain(alternates.iter().map(String::as_str)).flat_map(names).collect();
    w.iter().any(|x| known.contains(x) || x.strip_suffix(&tail).map(|short| known.iter().any(|k| k == short)).unwrap_or(false))
}

/// Each part's symbol (and whether it was assumed), where it names one
/// that is there; and a note for each part that goes unchecked.
pub fn load(circuit: &Circuit, libs: &Libraries) -> (Vec<Option<(Symbol, bool)>>, Vec<Finding>) {
    let mut symbols = Vec::new();
    let mut notes = Vec::new();
    let mut unnamed: Vec<&str> = Vec::new();
    for part in &circuit.parts {
        let Some((lib, name, assumed)) = symbol_of(circuit, part) else {
            // a part with no pads and nothing wired to it (a legend, a logo) has no pins to check:
            // it is not one that went unchecked for want of a symbol
            let wired = circuit.nets.iter().any(|n| n.nodes.iter().any(|x| x.reference == part.reference));
            let padless = part.footprint.split_once(':').and_then(|(l, n)| libs.footprint(l, n).ok()).is_some_and(|f| f.pads.iter().all(|p| p.number.is_empty()));
            if wired || !padless {
                unnamed.push(&part.reference);
            }
            symbols.push(None);
            continue;
        };
        match libs.symbol(&lib, &name) {
            Ok(s) => symbols.push(Some((s, assumed))),
            Err(e) => {
                notes.push(Finding { level: Level::Note, rule: "not_checked", at: part.reference.clone(), text: format!("{}: pins not checked: {e}", part.reference) });
                symbols.push(None);
            }
        }
    }
    if !unnamed.is_empty() {
        notes.push(Finding {
            level: Level::Note,
            rule: "not_checked",
            at: unnamed.join(", "),
            text: format!("pins not checked for {} ({}): no symbol named (a libsource in the netlist names one; `plumb lookup symbol <words>` finds it)", if unnamed.len() == 1 { "1 part".to_string() } else { format!("{} parts", unnamed.len()) }, unnamed.join(", ")),
        });
    }
    (symbols, notes)
}

/// The findings: each part's in the netlist's order, then the notes.
#[cfg(test)]
pub fn check(circuit: &Circuit, libs: &Libraries) -> Vec<Finding> {
    let (symbols, notes) = load(circuit, libs);
    let mut out: Vec<Finding> = circuit.parts.iter().zip(&symbols).filter_map(|(p, s)| s.as_ref().map(|(s, assumed)| check_part(circuit, p, s, *assumed))).flatten().collect();
    out.extend(notes);
    out
}

pub fn check_part(circuit: &Circuit, part: &Part, symbol: &Symbol, assumed: bool) -> Vec<Finding> {
    let mut out = Vec::new();
    let id = format!("{}:{}{}", symbol.lib, symbol.name, if assumed { " (assumed: the netlist names no symbol)" } else { "" });
    let reference = &part.reference;
    let error = |rule: &'static str, pin: &str, text: String| Finding { level: Level::Error, rule, at: format!("{reference}.{pin}"), text };
    let mut numbers: Vec<&str> = symbol.pins.iter().map(|p| p.number.as_str()).collect();
    numbers.dedup();
    for net in &circuit.nets {
        for node in net.nodes.iter().filter(|n| &n.reference == reference) {
            let Some(pin) = symbol.pins.iter().find(|p| p.number == node.pin) else {
                let has = if numbers.len() <= 12 { numbers.join(", ") } else { format!("{} to {}, {} pins", numbers[0], numbers[numbers.len() - 1], numbers.len()) };
                out.push(error("pin_number", &node.pin, format!("{reference} pin {} is on {}, but the symbol {id} has no pin {} (it has {has})", node.pin, net.name, node.pin)));
                continue;
            };
            let Some(written) = node.function.as_deref().filter(|w| !w.is_empty() && *w != "~") else { continue };
            if !pin.named() || same_pin(written, &pin.number, &pin.name, &pin.alternates) {
                continue;
            }
            // where the name it was given is, if anywhere
            let mut there: Vec<&str> = symbol.pins.iter().filter(|p| p.named() && same_pin(written, &p.number, &p.name, &p.alternates)).map(|p| p.number.as_str()).collect();
            there.sort_by(|a, b| natural(a, b));
            let hint = if there.is_empty() { String::new() } else { format!("; {written} is pin {}", there.join(" and ")) };
            out.push(error("pin_name", &node.pin, format!("{reference} pin {} is written as {written} (on {}), but on {id} pin {} is {}{hint}", node.pin, net.name, pin.number, pin.name)));
        }
    }
    // pins drawn one on another (a second ground pin under the first) are one point of the
    // schematic: one net, all of them
    let mut done: Vec<&str> = Vec::new();
    for pin in &symbol.pins {
        if done.contains(&pin.number.as_str()) {
            continue;
        }
        let stack: Vec<&crate::library::Pin> = symbol.pins.iter().filter(|p| p.unit == pin.unit && p.at == pin.at && p.number != pin.number).collect();
        let Some((net, _)) = circuit.at_pin(reference, &pin.number) else { continue };
        for other in stack {
            done.push(&other.number);
            let on = circuit.at_pin(reference, &other.number).map(|(n, _)| n.name.as_str());
            if on != Some(net.name.as_str()) {
                let name = |p: &crate::library::Pin| if p.named() { format!(" ({})", p.name) } else { String::new() };
                out.push(error("stacked_pin", &other.number, format!(
                    "{reference} pin {}{} is drawn on pin {}{} in {id}, so it is on {} with it; the circuit has it on {}",
                    other.number,
                    name(other),
                    pin.number,
                    name(pin),
                    net.name,
                    on.unwrap_or("no net")
                )));
            }
        }
    }
    // a power input on no net: the part is not powered (or not grounded)
    if !symbol.power {
        let mut seen: Vec<&str> = Vec::new();
        for pin in symbol.pins.iter().filter(|p| p.kind == "power_in") {
            if seen.contains(&pin.number.as_str()) || circuit.at_pin(reference, &pin.number).is_some() {
                continue;
            }
            seen.push(&pin.number);
            out.push(error("power_pin_open", &pin.number, format!("{reference} pin {} ({}) is a power input of {id} and is on no net", pin.number, if pin.named() { pin.name.as_str() } else { "unnamed" })));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::tests::project;

    /// One comparator (the test library's CMP2), a resistor and a header.
    fn netlist(u1: &str, nodes: &str) -> Circuit {
        let text = format!(
            r#"(export (version "E")
  (components
    (comp (ref "U1") (value "CMP2") (footprint "mine:SOIC-8") {u1})
    (comp (ref "R1") (value "10k") (footprint "Resistor_SMD:R_0603_1608Metric"))
    (comp (ref "J1") (value "IN") (footprint "Connector_PinHeader_2.54mm:PinHeader_2x03_P2.54mm_Vertical"))
    (comp (ref "Q1") (value "BSS138") (footprint "Package_TO_SOT_SMD:SOT-23")))
  (nets
    (net (code "1") (name "+5V") (node (ref "U1") (pin "8") (pinfunction "V+") (pintype "power_in")) (node (ref "R1") (pin "1")))
    (net (code "2") (name "GND") (node (ref "U1") (pin "4") (pinfunction "GND_4")) (node (ref "U1") (pin "9")))
    {nodes}))"#
        );
        Circuit::read(&text).expect("the netlist")
    }

    #[test]
    fn the_symbol_a_part_goes_by() {
        let c = netlist(r#"(libsource (lib "mine") (part "CMP2") (description "x"))"#, "");
        let of = |r: &str| symbol_of(&c, c.parts.iter().find(|p| p.reference == r).expect("the part"));
        assert_eq!(of("U1"), Some(("mine".into(), "CMP2".into(), false)), "the one it names");
        assert_eq!(of("R1"), Some(("Device".into(), "R".into(), true)), "a resistor by its reference");
        assert_eq!(of("J1"), Some(("Connector_Generic".into(), "Conn_02x03_Odd_Even".into(), true)), "a header by its footprint");
        assert_eq!(of("Q1"), None, "a transistor could be any of many: none assumed");
        // a part named R with a third pin is no plain resistor; a header with a pin past its count no such header
        let c = netlist("", r#"(net (name "W") (node (ref "R1") (pin "3"))) (net (name "X") (node (ref "J1") (pin "7")))"#);
        let of = |r: &str| symbol_of(&c, c.parts.iter().find(|p| p.reference == r).expect("the part"));
        assert_eq!(of("R1"), None, "three pins: not Device:R");
        assert_eq!(of("J1"), None, "a seventh pin on a 2x03 header: not that header");
    }

    #[test]
    fn a_guessed_symbol_never_stops_a_build() {
        let (_, libs) = project("pins-guess");
        // R1 with a pin 3 (a potentiometer nobody named a symbol for): no error, and it is listed as not checked
        let found = check(&netlist(r#"(libsource (lib "mine") (part "CMP2"))"#, r#"(net (name "W") (node (ref "R1") (pin "3")))"#), &libs);
        let errors: Vec<&str> = found.iter().filter(|f| f.level == Level::Error).map(|f| f.text.as_str()).collect();
        assert!(errors.is_empty(), "{errors:?}");
        assert!(found.iter().any(|f| f.level == Level::Note && f.text.contains("pins not checked for 2 parts (R1, Q1)")), "{:?}", found.iter().map(|f| &f.text).collect::<Vec<_>>());
    }

    #[test]
    fn a_circuit_against_its_symbols() {
        let (_, libs) = project("pins");
        let named = r#"(libsource (lib "mine") (part "CMP2"))"#;
        // rows: U1's symbol, the nets added to +5V (pin 8) and GND (pin 4), and what each error must say
        let rows: [(&str, &str, &str, &[&str]); 7] = [
            ("as the symbol has it, in every way a name is written", named, r#"(net (name "A") (node (ref "U1") (pin "1") (pinfunction "ALERT"))) (net (name "B") (node (ref "U1") (pin "3") (pinfunction "+_3"))) (net (name "C") (node (ref "U1") (pin "2") (pinfunction "-")))"#, &[]),
            ("a pin the symbol does not have", named, r#"(net (name "A") (node (ref "U1") (pin "12")))"#, &["U1 pin 12 is on A, but the symbol mine:CMP2 has no pin 12 (it has 1, 2, 3, 4, 5, 6, 7, 8, 9, 10)"]),
            ("a pin called what another pin is", named, r#"(net (name "A") (node (ref "U1") (pin "2") (pinfunction "OUT")))"#, &["U1 pin 2 is written as OUT (on A), but on mine:CMP2 pin 2 is -; OUT is pin 1 and 7"]),
            ("a pin called what no pin is", named, r#"(net (name "A") (node (ref "U1") (pin "2") (pinfunction "ENABLE")))"#, &["U1 pin 2 is written as ENABLE (on A), but on mine:CMP2 pin 2 is -"]),
            ("a derived symbol is checked as its parent's pins", r#"(libsource (lib "mine") (part "CMP2X"))"#, r#"(net (name "A") (node (ref "U1") (pin "11")))"#, &["the symbol mine:CMP2X has no pin 11"]),
            ("no symbol named: not checked, and said", "", r#"(net (name "A") (node (ref "U1") (pin "99")))"#, &[]),
            ("a symbol that is not there: not checked, and said", r#"(libsource (lib "mine") (part "CMP9"))"#, r#"(net (name "A") (node (ref "U1") (pin "99")))"#, &[]),
        ];
        for (name, u1, nodes, want) in rows {
            let found = check(&netlist(u1, nodes), &libs);
            let errors: Vec<&str> = found.iter().filter(|f| f.level == Level::Error).map(|f| f.text.as_str()).collect();
            assert_eq!(errors.len(), want.len(), "{name}: {errors:?}");
            for w in want {
                assert!(errors.iter().any(|e| e.contains(w)), "{name}: wanted {w:?} in {errors:?}");
            }
            let notes: Vec<&str> = found.iter().filter(|f| f.level == Level::Note).map(|f| f.text.as_str()).collect();
            // Q1 never has a symbol; U1 joins it in the two rows where it has none
            let unchecked = if u1.is_empty() { "2 parts (U1, Q1)" } else { "1 part (Q1)" };
            assert!(notes.iter().any(|n| n.contains(&format!("pins not checked for {unchecked}"))), "{name}: {notes:?}");
            assert_eq!(notes.iter().any(|n| n.contains("U1: pins not checked: the library mine has no symbol CMP9")), u1.contains("CMP9"), "{name}: {notes:?}");
        }
        // a power input on no net (the Connector library is not in the test's: J1 is noted, not checked)
        let mut c = netlist(named, "");
        c.nets.retain(|n| n.name != "GND");
        let errors: Vec<String> = check(&c, &libs).into_iter().filter(|f| f.level == Level::Error).map(|f| f.text).collect();
        assert_eq!(errors, ["U1 pin 4 (GND) is a power input of mine:CMP2 and is on no net"]);
        // pin 9 is drawn on pin 4: left off the ground net, or put on another, it is said
        for (other, on) in [("", "no net"), (r#"(net (name "AGND") (node (ref "U1") (pin "9")))"#, "AGND")] {
            let text = r#"(export (components (comp (ref "U1") (value "CMP2") (footprint "mine:SOIC-8") (libsource (lib "mine") (part "CMP2"))))
              (nets (net (name "+5V") (node (ref "U1") (pin "8"))) (net (name "GND") (node (ref "U1") (pin "4"))) OTHER))"#
                .replace("OTHER", other);
            let errors: Vec<String> = check(&Circuit::read(&text).expect("read"), &libs).into_iter().filter(|f| f.level == Level::Error).map(|f| f.text).collect();
            assert_eq!(errors, [format!("U1 pin 9 (GND) is drawn on pin 4 (GND) in mine:CMP2, so it is on GND with it; the circuit has it on {on}")]);
        }
    }
}
