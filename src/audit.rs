//! The circuit review (`plumb review circuit.net`, MCP `review_circuit`,
//! and every `build` and `place` from a circuit): the netlist read against
//! KiCad's symbols before there is a board, as the board's review reads
//! the copper after. A board can pass every design rule and not work: a
//! pin wired by a remembered pinout, an open-drain output with nothing to
//! pull it up, an input left to float. None of that is a design rule.
//!
//! Errors are where the circuit contradicts the library (the pin check,
//! `pins.rs`): they stop a build. Warnings are the rules below, which rest
//! on the pin types the library gives: they are said, and one that is
//! meant is accepted in the intent file (`[[accept]]` rule, at, reason) and
//! is then listed as accepted, not repeated as a warning. What was found
//! in order is listed too, and what could not be checked: silence is never
//! a pass.
//!
//! Does not know datasheets: not whether a value is right, nor what a pin
//! tolerates. The rules that go by pin and net names (I2C pull-ups, USB-C
//! CC resistors, a crystal's load capacitors ...) are in `patterns.rs`.

use crate::constraints::{Accept, Constraints};
use crate::library::{Libraries, Pin, Symbol};
use crate::netlist::{Circuit, Net, Node};
use crate::pins::{self, Level};
use crate::review::{is_ground, is_rail};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// A finding: its rule, the pin (`U1.1`) or net it is at, and what it says.
#[derive(Clone, Debug)]
pub struct Item {
    pub rule: &'static str,
    pub at: String,
    pub text: String,
}

#[derive(Default, Debug)]
pub struct Audit {
    /// Parts in the circuit, and those whose symbol was read.
    pub parts: usize,
    pub checked: usize,
    pub errors: Vec<Item>,
    pub warnings: Vec<Item>,
    /// Warnings the intent file accepts, each with its reason.
    pub accepted: Vec<(Item, String)>,
    /// What was looked for and found in order.
    pub recognised: Vec<String>,
    pub not_checked: Vec<String>,
    /// Per part of three pins or more: its pins on a net that the netlist gives no name for
    /// (their numbers are in the symbol; what each is was not set against anything).
    pub names_not_compared: Vec<String>,
    /// Per part: its symbol's pins the netlist has on no net (taken as unused).
    pub pins_on_no_net: Vec<String>,
    /// `[[accept]]` entries that match no finding (the circuit changed).
    pub unused_accepts: Vec<String>,
}

impl Audit {
    pub fn verdict(&self) -> &'static str {
        if !self.errors.is_empty() {
            "fail"
        } else if !self.warnings.is_empty() || !self.unused_accepts.is_empty() {
            "warn"
        } else {
            "pass"
        }
    }

    pub fn json(&self) -> Value {
        let items = |v: &[Item]| v.iter().map(|i| json!({"rule": i.rule, "at": i.at, "text": i.text})).collect::<Vec<_>>();
        json!({
            "verdict": self.verdict(),
            "parts": self.parts,
            "checked": self.checked,
            "errors": items(&self.errors),
            "warnings": items(&self.warnings),
            "accepted": self.accepted.iter().map(|(i, why)| json!({"rule": i.rule, "at": i.at, "text": i.text, "reason": why})).collect::<Vec<_>>(),
            "recognised": self.recognised,
            "not_checked": self.not_checked,
            "names_not_compared": self.names_not_compared,
            "pins_on_no_net": self.pins_on_no_net,
            "unused_accepts": self.unused_accepts,
        })
    }

    /// The review as lines to read, the verdict last.
    pub fn lines(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        out.extend(self.errors.iter().map(|i| format!("error    {}: {}", i.rule, i.text)));
        out.extend(self.warnings.iter().map(|i| format!("warning  {} at {}: {}", i.rule, i.at, i.text)));
        out.extend(self.unused_accepts.iter().map(|a| format!("warning  {a}")));
        out.extend(self.accepted.iter().map(|(i, why)| format!("accepted {} at {}: {why}", i.rule, i.at)));
        out.extend(self.recognised.iter().map(|r| format!("ok       {r}")));
        out.extend(self.not_checked.iter().map(|n| format!("note     {n}")));
        // (what a pass does not cover: a reply read "21 of 21 checked" over a chip three of whose
        // pins had no name to check and a module whose unused pins were not in the netlist, 2026-12-06)
        if !self.names_not_compared.is_empty() {
            out.push(format!("note     pins whose names were not compared (given by number only: that the symbol has such a pin is checked and which pin it is, is not, and a pinfunction names it; or as said): {}", self.names_not_compared.join("; ")));
        }
        if !self.pins_on_no_net.is_empty() {
            out.push(format!("note     pins of a symbol that the netlist has on no net, taken as unused: {}", self.pins_on_no_net.join("; ")));
        }
        if !self.warnings.is_empty() {
            out.push("a warning that is meant: [[accept]] rule = \"...\", at = \"...\", reason = \"...\" in the intent file".into());
        }
        let count = |n: usize, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
        // (a pass with parts unread is a pass of the rest only, and the verdict says so)
        let unread = if self.checked < self.parts { format!(", {} NOT checked (see the notes)", self.parts - self.checked) } else { String::new() };
        out.push(format!("{}: {}, {}; {} of {} parts checked against their symbols{unread}", self.verdict().to_uppercase(), count(self.errors.len(), "error"), count(self.warnings.len() + self.unused_accepts.len(), "warning"), self.checked, self.parts));
        out
    }
}

/// A pin as findings name it: `U1 pin 1 (OUT)`.
pub(crate) fn pin_text(reference: &str, pin: &Pin) -> String {
    format!("{reference} pin {}{}", pin.number, if pin.named() { format!(" ({})", pin.name) } else { String::new() })
}

/// The circuit reviewed. `rails`: the intent file's `[review] rails`,
/// supply nets whose names do not say so.
pub fn audit(circuit: &Circuit, libs: &Libraries, accepts: &[Accept], rails: &[String]) -> Audit {
    let (symbols, notes) = pins::load(circuit, libs);
    let mut a = Audit { parts: circuit.parts.len(), checked: symbols.iter().flatten().count(), not_checked: notes.into_iter().map(|n| n.text).collect(), ..Audit::default() };
    for (part, symbol) in circuit.parts.iter().zip(&symbols) {
        if let Some((symbol, assumed)) = symbol {
            a.errors.extend(pins::check_part(circuit, part, symbol, *assumed).into_iter().filter(|f| f.level == Level::Error).map(|f| Item { rule: f.rule, at: f.at, text: f.text }));
        }
    }
    for (part, symbol) in circuit.parts.iter().zip(&symbols) {
        let Some((symbol, _)) = symbol else { continue };
        let mut numbers: Vec<&str> = Vec::new();
        for p in &symbol.pins {
            if !numbers.contains(&p.number.as_str()) {
                numbers.push(&p.number);
            }
        }
        if numbers.len() < 3 {
            continue;
        }
        let on_net = |number: &str| circuit.nets.iter().flat_map(|n| n.nodes.iter()).find(|n| n.reference == part.reference && n.pin == number);
        // (a pin with a name of its own: a header's "Pin_3" says no more than its number)
        let plain = |name: &str, number: &str| name == number || name.to_ascii_lowercase().trim_start_matches("pin").trim_start_matches('_') == number;
        let named = |number: &str| symbol.pins.iter().any(|p| p.number == number && p.named() && !plain(&p.name, number));
        let list = |pins: Vec<&str>| if pins.len() <= 12 { pins.join(", ") } else { format!("{}, and {} more", pins[..10].join(", "), pins.len() - 10) };
        let bare: Vec<&str> = numbers.iter().copied().filter(|n| named(n) && on_net(n).is_some_and(|node| node.function.as_deref().map_or(true, |f| f.is_empty() || f == "~"))).collect();
        if !bare.is_empty() {
            a.names_not_compared.push(format!("{} pin{} {}", part.reference, if bare.len() == 1 { "" } else { "s" }, list(bare)));
        }
        // (and pins the circuit names that the symbol does not: nothing to set the name against.
        // A buffer's symbol with pins 1, 2 and 4 unnamed passed with nothing listed; 2026-12-09)
        // (whether or not the circuit names them: a comparator's two outputs, unnamed in KiCad's
        // symbol and given by number, were in no list)
        let unnamed: Vec<&str> = numbers.iter().copied().filter(|n| symbol.pins.iter().any(|p| p.number == *n && !p.named()) && on_net(n).is_some()).collect();
        if !unnamed.is_empty() {
            a.names_not_compared.push(format!("{} pin{} {} (the symbol {}:{} gives {} no name, so no name was set against anything: the datasheet's pinout is the check)", part.reference, if unnamed.len() == 1 { "" } else { "s" }, list(unnamed.clone()), symbol.lib, symbol.name, if unnamed.len() == 1 { "it" } else { "them" }));
        }
        let open: Vec<&str> = numbers.iter().copied().filter(|n| on_net(n).is_none() && symbol.pins.iter().any(|p| p.number == *n && p.kind != "no_connect")).collect();
        if !open.is_empty() {
            a.pins_on_no_net.push(format!("{} pin{} {}", part.reference, if open.len() == 1 { "" } else { "s" }, list(open)));
        }
    }
    let view = View { circuit, symbols: &symbols, rails };
    view.inputs_floating(&mut a);
    view.open_drains(&mut a);
    view.outputs_tied(&mut a);
    view.patterns(&mut a);
    // what the intent file accepts is no longer a warning; an accept of nothing is said
    let mut used = vec![false; accepts.len()];
    let warnings = std::mem::take(&mut a.warnings);
    for w in warnings {
        match accepts.iter().position(|x| x.rule == w.rule && x.at == w.at) {
            Some(k) => {
                used[k] = true;
                a.accepted.push((w, accepts[k].reason.clone()));
            }
            None => a.warnings.push(w),
        }
    }
    // (an accept of an assembly finding, rule "package", is the fab step's to match, and one of the
    // board review's decoupling distance that review's, not this one's)
    // (one that names a check of the board review: those take no accept, and it is said so; an
    // agent accepted a "pairs" warn, placed again, and could not tell the accept had done nothing)
    const BOARD_CHECKS: [&str; 8] = ["vias_in_pads", "decoupling", "current", "planes", "exposed_pads", "pairs", "sharp_corners", "kicad_warnings"];
    a.unused_accepts = accepts.iter().zip(&used).filter(|(x, u)| !**u && x.rule != crate::assembly::ACCEPT && x.rule != crate::assembly::ACCEPT_NO_POLARITY && x.rule != crate::assembly::ACCEPT_BY_NUMBERS && x.rule != crate::review::ACCEPT_DECOUPLING).map(|(x, _)| {
        if BOARD_CHECKS.contains(&x.rule.as_str()) {
            format!("[[accept]] rule = \"{}\" names a check of the board review, which takes no accept (but `{}` at a pin): it changes nothing, and a warn there does not keep a board from being complete. Take it out of the intent file", x.rule, crate::review::ACCEPT_DECOUPLING)
        } else {
            // (the finding it was meant for, where one stands at that place under another name:
            // `reset_pin_open` was written for `control_pin_open`, and "matches no finding" did
            // not say the name was what was wrong; 2026-12-09)
            let there: Vec<&str> = a.warnings.iter().filter(|w| w.at == x.at).map(|w| w.rule).collect();
            if there.is_empty() {
                format!("[[accept]] rule = \"{}\" at = \"{}\" matches no finding (an accept takes a warning's own `rule` and `at`, as its entry in `warnings` gives them): take it out of the intent file", x.rule, x.at)
            } else {
                format!("[[accept]] rule = \"{}\" at = \"{}\" matches no finding: the warning at {} is of rule \"{}\", and an accept takes the warning's own `rule` and `at` as its entry gives them", x.rule, x.at, x.at, there.join("\", \""))
            }
        }
    }).collect();
    a
}

/// The circuit with each part's symbol beside it.
pub(crate) struct View<'a> {
    pub(crate) circuit: &'a Circuit,
    pub(crate) symbols: &'a [Option<(Symbol, bool)>],
    rails: &'a [String],
}

impl<'a> View<'a> {
    pub(crate) fn symbol(&self, reference: &str) -> Option<&Symbol> {
        let k = self.circuit.parts.iter().position(|p| p.reference == reference)?;
        self.symbols[k].as_ref().map(|s| &s.0)
    }

    /// The symbol's pin a node is.
    pub(crate) fn pin(&self, node: &Node) -> Option<&Pin> {
        self.symbol(&node.reference)?.pins.iter().find(|p| p.number == node.pin)
    }

    /// A supply net: its name says so, the intent file does, or a power pin is on it.
    pub(crate) fn supply(&self, net: &Net) -> bool {
        !is_ground(&net.name) && (is_rail(&net.name, self.rails) || net.nodes.iter().any(|n| self.pin(n).map(|p| p.kind == "power_in" || p.kind == "power_out").unwrap_or(false)))
    }

    /// The nets a two-pin resistor, diode or LED on this net leads to: the part and the net.
    fn through(&self, net: &'a Net) -> Vec<(&'a str, &'a Net)> {
        let mut out = Vec::new();
        for node in &net.nodes {
            let prefix: String = node.reference.chars().take_while(|c| c.is_ascii_alphabetic()).collect();
            if !["R", "D", "LED"].contains(&prefix.as_str()) {
                continue;
            }
            let circuit: &'a Circuit = self.circuit;
            let pins: Vec<(&'a Net, &'a Node)> = circuit.nets.iter().flat_map(|n| n.nodes.iter().filter(|x| x.reference == node.reference).map(move |x| (n, x))).collect();
            if pins.len() == 2 {
                out.extend(pins.iter().filter(|(_, x)| x.pin != node.pin).map(|(n, _)| (node.reference.as_str(), *n)));
            }
        }
        out
    }

    /// From a net through resistors, diodes and LEDs (three at most, one a
    /// resistor) to a supply net, or to ground: the parts passed and the net reached.
    fn load_to(&self, from: &'a Net, ground: bool) -> Option<(Vec<String>, String)> {
        let mut ways: Vec<(Vec<&'a str>, &'a Net)> = vec![(Vec::new(), from)];
        for _ in 0..3 {
            let mut next = Vec::new();
            for (parts, net) in &ways {
                for (part, to) in self.through(net) {
                    if parts.contains(&part) || to.name == from.name {
                        continue;
                    }
                    let mut passed = parts.clone();
                    passed.push(part);
                    if (if ground { is_ground(&to.name) } else { self.supply(to) }) && passed.iter().any(|p| p.starts_with('R')) {
                        return Some((passed.iter().map(|p| p.to_string()).collect(), to.name.clone()));
                    }
                    next.push((passed, to));
                }
            }
            ways = next;
        }
        None
    }

    /// An input on no net, or alone on one, floats: it reads noise. One
    /// marked unused as KiCad marks it (an `unconnected-` net, a pintype
    /// ending `+no_connect`) is meant.
    fn inputs_floating(&self, a: &mut Audit) {
        for (part, symbol) in self.circuit.parts.iter().zip(self.symbols) {
            let Some((symbol, _)) = symbol else { continue };
            let mut seen: Vec<&str> = Vec::new();
            for pin in symbol.pins.iter().filter(|p| p.kind == "input") {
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
                    rule: "input_floating",
                    at: format!("{}.{}", part.reference, pin.number),
                    // (the library's word for the pin, said as the library's: KiCad's 555 types DISCH an
                    // input, and it is an open-collector output)
                    text: format!(
                        "{} is typed an input by the symbol {}:{} and is {how}: an open input floats. Wire it, or tie it to a rail if it is not used; if the datasheet says the pin is not an input (the library's type is the library's), accept this with that as the reason",
                        pin_text(&part.reference, pin),
                        symbol.lib,
                        symbol.name
                    ),
                });
            }
        }
    }

    /// An open-collector (open-drain) output only pulls low: its net needs
    /// a resistor to a supply, or a load from one (an LED and its resistor).
    /// An open-emitter output, the other way: to ground.
    fn open_drains(&self, a: &mut Audit) {
        for net in self.circuit.nets.iter().filter(|n| n.nodes.len() > 1) {
            for node in &net.nodes {
                let Some(pin) = self.pin(node).filter(|p| p.kind == "open_collector" || p.kind == "open_emitter") else { continue };
                let emitter = pin.kind == "open_emitter";
                let (what, to, up) = if emitter { ("open-emitter", "ground", "down") } else { ("open-collector", "a supply", "up") };
                let name = pin_text(&node.reference, pin);
                match self.load_to(net, emitter) {
                    Some((parts, rail)) => a.recognised.push(format!("{name}, an {what} output on {}, is pulled {up} to {rail} through {}", net.name, parts.join(", "))),
                    None => a.warnings.push(Item {
                        rule: "open_drain_pull_up",
                        at: format!("{}.{}", node.reference, node.pin),
                        text: format!("{name} is an {what} output on {} with no resistor to {to}: it can only pull {}, so {} is never driven the other way. Add a pull-{up} resistor (accept this if something else on the net pulls it {up})", net.name, if emitter { "high" } else { "low" }, net.name),
                    }),
                }
            }
        }
    }

    /// Two outputs on one net fight when they disagree. (Two pins of one
    /// part with one name are one output on two pins: a regulator's tab.)
    fn outputs_tied(&self, a: &mut Audit) {
        for net in &self.circuit.nets {
            let drivers: Vec<(&Node, &Pin)> = net.nodes.iter().filter_map(|n| Some((n, self.pin(n)?))).filter(|(_, p)| p.kind == "output" || p.kind == "power_out").collect();
            let Some((first, pin)) = drivers.first() else { continue };
            if let Some((other, other_pin)) = drivers.iter().find(|(n, p)| n.reference != first.reference || p.name != pin.name) {
                a.warnings.push(Item {
                    rule: "outputs_tied",
                    at: net.name.clone(),
                    text: format!("{} is driven by two outputs, {} and {}: tied together they fight whenever they disagree", net.name, pin_text(&first.reference, pin), pin_text(&other.reference, other_pin)),
                });
            }
        }
    }
}

/// A netlist file reviewed, with the intent file's accepts and rails (the
/// file named, else `<circuit>.intent.toml` beside it if there is one).
pub fn review_file(circuit: &Path, intent: Option<&Path>) -> Result<Audit, String> {
    let text = std::fs::read_to_string(circuit).map_err(|e| format!("cannot read {}: {e}", circuit.display()))?;
    let c = Circuit::read(&text).map_err(|e| format!("{}: {e}", circuit.display()))?;
    let beside = circuit.with_extension("intent.toml");
    let constraints = match intent.map(Path::to_path_buf).or_else(|| beside.exists().then_some(beside)) {
        Some(path) => {
            let t = std::fs::read_to_string(&path).map_err(|e| format!("cannot read the intent file {}: {e}", path.display()))?;
            Constraints::parse(&t).map_err(|e| format!("the intent file {} cannot be read: {e}", path.display()))?
        }
        None => Constraints::default(),
    };
    let libs = Libraries::find(circuit.parent().unwrap_or(Path::new("")));
    Ok(audit(&c, &libs, &constraints.accept, &constraints.review.rails))
}

pub const USAGE: &str = "usage: plumb review circuit.net [--intent file.toml] [--report file.json]";

/// `plumb review circuit.net`. Exit 0 no errors (warnings or none), 1
/// errors, 2 a bad command line or a file that cannot be read.
pub fn run(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        eprintln!("{USAGE}\n\nThe circuit read against KiCad's symbols, before there is a board: pins the symbols do not have or\nname otherwise (errors: a build stops on them); inputs left to float, open-drain outputs with no\npull-up, outputs tied together; and the usual parts missing round what is recognised: I2C pull-ups,\na USB-C port's CC resistors, a crystal's load capacitors, a regulator's capacitors, decoupling, an\nLED's resistor, a reset pin left open (warnings). A warning that is meant is accepted in the intent file:\n  [[accept]]\n  rule = \"open_drain_pull_up\"\n  at = \"U1.1\"\n  reason = \"pulled up inside the microcontroller\"\n`build` and `place` run the same review on a circuit. Report: circuit.review.json.");
        return 0;
    }
    let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let Some(circuit) = args.first().filter(|a| !a.starts_with("--")).map(PathBuf::from) else {
        eprintln!("{USAGE}");
        return 2;
    };
    let a = match review_file(&circuit, value("--intent").map(PathBuf::from).as_deref()) {
        Ok(a) => a,
        Err(e) => {
            println!("ERROR: {e}");
            return 2;
        }
    };
    let report = value("--report").map(PathBuf::from).unwrap_or_else(|| circuit.with_extension("review.json"));
    let _ = std::fs::write(&report, serde_json::to_string_pretty(&a.json()).unwrap_or_default() + "\n");
    let lines = a.lines();
    for line in &lines[..lines.len() - 1] {
        println!("{line}");
    }
    println!("{} (report: {})", lines[lines.len() - 1], report.display());
    i32::from(!a.errors.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::tests::project;

    /// A comparator (open-collector outputs), two buffers, each with its
    /// decoupling capacitor, a resistor, an LED and a header. Every part
    /// powered and every input on IN, but for the pins in `open`; then the
    /// nets given, added to those.
    fn circuit(extra: &[(&str, &[&str])], open: &[&str]) -> Circuit {
        let inputs: Vec<&str> = ["U1.2", "U1.3", "U1.5", "U1.6", "U2.1", "U3.1", "J1.2"].into_iter().filter(|p| !open.contains(p)).collect();
        let mut nets: Vec<(String, Vec<String>)> = vec![
            ("+5V".into(), ["U1.8", "U2.3", "U3.3", "C1.1", "C2.1", "C3.1"].map(String::from).to_vec()),
            ("GND".into(), ["U1.4", "U1.9", "U2.4", "U3.4", "C1.2", "C2.2", "C3.2"].map(String::from).to_vec()),
            ("IN".into(), inputs.iter().map(|s| s.to_string()).collect()),
        ];
        for (name, pins) in extra {
            match nets.iter_mut().find(|n| n.0 == *name) {
                Some(n) => n.1.extend(pins.iter().map(|s| s.to_string())),
                None => nets.push((name.to_string(), pins.iter().map(|s| s.to_string()).collect())),
            }
        }
        let node = |p: &String| {
            let (pin, kind) = p.split_once(':').map(|(a, b)| (a, format!(" (pintype \"{b}\")"))).unwrap_or((p, String::new()));
            let (reference, number) = pin.split_once('.').expect("REF.PIN");
            format!("(node (ref \"{reference}\") (pin \"{number}\"){kind})")
        };
        let nets: String = nets.iter().map(|(name, pins)| format!("(net (name \"{name}\") {})\n", pins.iter().map(node).collect::<String>())).collect();
        let text = format!(
            r#"(export (components
  (comp (ref "U1") (value "CMP2") (footprint "mine:SOIC-8") (libsource (lib "mine") (part "CMP2")))
  (comp (ref "U2") (value "BUF") (footprint "mine:SOIC-8") (libsource (lib "mine") (part "BUF")))
  (comp (ref "U3") (value "BUF") (footprint "mine:SOIC-8") (libsource (lib "mine") (part "BUF")))
  (comp (ref "R1") (value "10k") (footprint "Resistor_SMD:R_0603_1608Metric"))
  (comp (ref "C1") (value "100n") (footprint "Capacitor_SMD:C_0603_1608Metric"))
  (comp (ref "C2") (value "100n") (footprint "Capacitor_SMD:C_0603_1608Metric"))
  (comp (ref "C3") (value "100n") (footprint "Capacitor_SMD:C_0603_1608Metric"))
  (comp (ref "D1") (value "LED") (footprint "LED_SMD:LED_0603_1608Metric"))
  (comp (ref "J1") (value "IO") (footprint "Connector_PinHeader_2.54mm:PinHeader_1x02_P2.54mm_Vertical")))
 (nets {nets}))"#
        );
        Circuit::read(&text).expect("the netlist")
    }

    #[test]
    fn a_circuit_reviewed() {
        let (_, libs) = project("audit");
        let accept = |rule: &str, at: &str| Accept { rule: rule.into(), at: at.into(), reason: "meant".into() };
        type Nets<'a> = &'a [(&'a str, &'a [&'a str])];
        // rows: the nets added, the inputs left off IN, what the intent file accepts; then the verdict,
        // the errors and warnings as (rule, at), what is accepted, and a word a recognised line must hold
        #[allow(clippy::type_complexity)]
        let rows: [(&str, Nets<'_>, &[&str], Vec<Accept>, &str, &[(&str, &str)], usize, &str); 12] = [
            ("an open-collector output with its pull-up", &[("A", &["U1.1", "R1.1", "J1.1"]), ("+5V", &["R1.2"])], &[], vec![], "pass", &[], 0, "pulled up to +5V through R1"),
            ("an LED and its resistor from the supply are its load", &[("A", &["U1.1", "R1.1"]), ("B", &["R1.2", "D1.1"]), ("+5V", &["D1.2"])], &[], vec![], "pass", &[], 0, "through R1, D1"),
            ("no pull-up: it can only pull low", &[("A", &["U1.1", "J1.1"])], &[], vec![], "warn", &[("open_drain_pull_up", "U1.1")], 0, ""),
            ("a resistor to ground is no pull-up", &[("A", &["U1.1", "R1.1"]), ("GND", &["R1.2"])], &[], vec![], "warn", &[("open_drain_pull_up", "U1.1")], 0, ""),
            ("an LED alone is no pull-up (nothing limits it), and has no resistor", &[("A", &["U1.1", "D1.1"]), ("+5V", &["D1.2"])], &[], vec![], "warn", &[("open_drain_pull_up", "U1.1"), ("led_resistor", "D1")], 0, ""),
            ("no pull-up, and that is meant", &[("A", &["U1.1", "J1.1"])], &[], vec![accept("open_drain_pull_up", "U1.1")], "pass", &[], 1, ""),
            ("an accept of nothing is said", &[("A", &["U1.1", "R1.1", "J1.1"]), ("+5V", &["R1.2"])], &[], vec![accept("open_drain_pull_up", "U1.1")], "warn", &[], 0, "pulled up"),
            ("an input on no net", &[], &["U1.2"], vec![], "warn", &[("input_floating", "U1.2")], 0, ""),
            ("an input alone on a net", &[("X", &["U1.2"])], &["U1.2"], vec![], "warn", &[("input_floating", "U1.2")], 0, ""),
            ("an input marked unused, as KiCad marks it", &[("unconnected-(U1---Pad2)", &["U1.2:input+no_connect"])], &["U1.2"], vec![], "pass", &[], 0, ""),
            ("two outputs on one net", &[("Y", &["U2.2", "U3.2"])], &[], vec![], "warn", &[("outputs_tied", "Y")], 0, ""),
            ("a pin the symbol does not have is an error, and no accept covers it", &[("A", &["U1.12", "J1.1"])], &[], vec![accept("pin_number", "U1.12")], "fail", &[("pin_number", "U1.12")], 0, ""),
        ];
        for (name, extra, open, accepts, verdict, found, accepted, recognised) in rows {
            let a = audit(&circuit(extra, open), &libs, &accepts, &[]);
            let got: Vec<(&str, &str)> = a.errors.iter().chain(&a.warnings).map(|i| (i.rule, i.at.as_str())).collect();
            assert_eq!(got, found, "{name}: {:?} {:?}", a.errors, a.warnings);
            assert_eq!(a.verdict(), verdict, "{name}: {:?}", a.lines());
            assert_eq!(a.accepted.len(), accepted, "{name}");
            assert_eq!(a.errors.len(), usize::from(verdict == "fail"), "{name}");
            assert!(a.recognised.iter().any(|r| r.contains(recognised)) || recognised.is_empty(), "{name}: {:?}", a.recognised);
            // an accept that matched nothing is the only warning the verdict can have with none listed
            assert_eq!(a.unused_accepts.len(), usize::from(name.contains("accept") && verdict != "pass"), "{name}: {:?}", a.unused_accepts);
            // the ICs, the resistor and the capacitors are checked; the LED (no symbol named) and the header (its library
            // is not the test's) are not, and each is said
            assert_eq!((a.parts, a.checked), (9, 7), "{name}");
            assert!(["J1: pins not checked", "1 part (D1)"].iter().all(|w| a.not_checked.iter().any(|n| n.contains(w))), "{name}: {:?}", a.not_checked);
            // and the report says the same
            let j = a.json();
            assert_eq!((j["verdict"].as_str(), j["warnings"].as_array().map(Vec::len), j["accepted"].as_array().map(Vec::len)), (Some(verdict), Some(a.warnings.len()), Some(accepted)), "{name}");
            assert!(a.lines().last().expect("a verdict").starts_with(&verdict.to_uppercase()), "{name}");
        }
    }
}
