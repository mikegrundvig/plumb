//! A circuit as a KiCad netlist gives it (the s-expression kind, what
//! `kicad-cli sch export netlist` writes and what an agent writes by hand):
//! the parts, and the nets with the pins on each. Read here for what Plumb
//! itself does with a circuit (the pin check, the schematic); the board is
//! still built by KiCad's own Python (tools/kicad_build.py).

use crate::sexpr::Sexp;

/// A part: `(comp (ref "U1") (value ..) (footprint "Lib:Name") (fields ..)
/// (libsource (lib ..) (part ..)))`.
#[derive(Clone, Debug)]
pub struct Part {
    pub reference: String,
    #[allow(dead_code)] // (value, fields, and a node's pintype: for the schematic drawn from a netlist, the next step)
    pub value: String,
    pub footprint: String,
    /// Its other fields, in the order written (Group, MPN, LCSC ...).
    #[allow(dead_code)]
    pub fields: Vec<(String, String)>,
    /// The symbol it names: library and symbol.
    pub symbol: Option<(String, String)>,
}

/// A pin on a net, and what the netlist says the pin is.
#[derive(Clone, Debug)]
pub struct Node {
    pub reference: String,
    pub pin: String,
    /// `pinfunction`: the pin's name as whoever wrote the netlist has it.
    pub function: Option<String>,
    /// `pintype`: passive, power_in, input+no_connect ...
    #[allow(dead_code)]
    pub kind: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Net {
    pub name: String,
    pub nodes: Vec<Node>,
}

#[derive(Clone, Debug, Default)]
pub struct Circuit {
    pub parts: Vec<Part>,
    pub nets: Vec<Net>,
}

impl Circuit {
    pub fn read(text: &str) -> Result<Circuit, String> {
        let root = Sexp::parse(text).map_err(|e| format!("not a KiCad netlist: {e}"))?;
        let comps = root.child("components").ok_or("no (components ...): not a KiCad netlist")?;
        let own = |s: Option<&str>| s.unwrap_or("").to_string();
        let mut c = Circuit::default();
        for comp in comps.all("comp") {
            let reference = comp.value("ref").ok_or("a component without a ref")?.to_string();
            let fields = comp
                .child("fields")
                .map(|f| f.all("field").filter_map(|x| Some((x.value("name")?.to_string(), own(x.items().last().and_then(Sexp::atom))))).collect())
                .unwrap_or_default();
            let symbol = comp.child("libsource").and_then(|l| Some((l.value("lib")?.to_string(), l.value("part")?.to_string()))).filter(|(lib, part)| !lib.is_empty() && !part.is_empty());
            c.parts.push(Part { reference, value: own(comp.value("value")), footprint: own(comp.value("footprint")), fields, symbol });
        }
        for net in root.child("nets").map(|n| n.all("net").collect::<Vec<_>>()).unwrap_or_default() {
            let nodes = net
                .all("node")
                .filter_map(|n| Some(Node { reference: n.value("ref")?.to_string(), pin: n.value("pin")?.to_string(), function: n.value("pinfunction").map(str::to_string), kind: n.value("pintype").map(str::to_string) }))
                .collect();
            c.nets.push(Net { name: own(net.value("name")), nodes });
        }
        Ok(c)
    }

    /// The net a part's pin is on, and the node that puts it there.
    pub fn at_pin(&self, reference: &str, pin: &str) -> Option<(&Net, &Node)> {
        self.nets.iter().find_map(|n| n.nodes.iter().find(|x| x.reference == reference && x.pin == pin).map(|x| (n, x)))
    }
}
