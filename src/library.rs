//! KiCad's libraries, read as KiCad finds them: a symbol by library and
//! name with its pins, a footprint with its pads, and a search by words for
//! either. Libraries are named by the project's `sym-lib-table` and
//! `fp-lib-table`, then the user's own tables, then the stock folders
//! KiCad installs (KICAD_SYMBOLS and KICAD_FOOTPRINTS name other folders).
//!
//! For the pin check (does the netlist's pin 12 exist, and is it what the
//! netlist calls it?), for `plumb lookup` (so pin numbers are read from the
//! library and not remembered), and for the schematic drawn from a netlist.

use crate::sexpr::{string_at, Sexp};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// A symbol's pin.
#[derive(Clone, Debug)]
pub struct Pin {
    pub number: String,
    /// Its name; empty or `~` when it has none.
    pub name: String,
    /// input, output, bidirectional, passive, power_in, power_out, no_connect ...
    pub kind: String,
    /// The unit it belongs to (0: every unit).
    pub unit: u32,
    /// Where a wire meets it, in the symbol's own coordinates (y up), and
    /// the direction it runs from there toward the body.
    pub at: [f64; 2],
    #[allow(dead_code)] // (angle, length, and a symbol's tree: for the schematic drawn from a netlist, the next step)
    pub angle: f64,
    #[allow(dead_code)]
    pub length: f64,
    pub hidden: bool,
    /// Other names the pin can go by (a microcontroller pin's functions).
    pub alternates: Vec<String>,
}

impl Pin {
    pub fn named(&self) -> bool {
        !self.name.is_empty() && self.name != "~"
    }
}

/// A library symbol, a derived one made whole (`extends` resolved).
#[derive(Clone, Debug)]
pub struct Symbol {
    pub lib: String,
    pub name: String,
    pub pins: Vec<Pin>,
    /// Reference, Value, Footprint, Datasheet, Description, ki_keywords ...
    pub properties: Vec<(String, String)>,
    pub units: u32,
    /// A power symbol (GND, +3V3): it names a net, it is not a part.
    pub power: bool,
    /// The whole symbol as the library has it, for a schematic to embed.
    #[allow(dead_code)]
    pub tree: Sexp,
}

impl Symbol {
    pub fn property(&self, name: &str) -> &str {
        self.properties.iter().find(|p| p.0 == name).map(|p| p.1.as_str()).unwrap_or("")
    }
}

/// A footprint's pad.
#[derive(Clone, Debug)]
pub struct Pad {
    /// Empty for a hole or a pad with no number.
    pub number: String,
    /// smd, thru_hole, np_thru_hole, connect.
    pub kind: String,
    pub shape: String,
    pub at: [f64; 2],
    pub size: [f64; 2],
    /// The middle of the whole pad: `at`, but for a pad drawn as a polygon round a token
    /// anchor (a maker's SOT-89 tab: an anchor 0.01 mm square at one end of a polygon that is
    /// the tab and the middle pin both), the middle of all that is drawn.
    pub middle: [f64; 2],
    pub drill: Option<f64>,
    /// A slot's two sizes as the file gives them, along the pad's own x and y (`(drill oval 1
    /// 3.3)`): None for a round hole. `drill` is the first of them.
    pub slot: Option<[f64; 2]>,
    pub layers: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Footprint {
    pub lib: String,
    pub name: String,
    pub description: String,
    pub pads: Vec<Pad>,
    /// The box round its courtyard on the side it is drawn on, [x0, y0, x1, y1] in the
    /// footprint's own frame (mm from its origin, y down); none drawn: None.
    pub courtyard: Option<[f64; 4]>,
    /// Keep-out areas drawn in the footprint: they go with the part wherever it is placed.
    pub keepouts: Vec<Keepout>,
    /// The box round its body as the fabrication layer draws it, in the same frame; none: None.
    pub body: Option<[f64; 4]>,
    /// The box of what its silkscreen draws.
    pub silk: Option<[f64; 4]>,
}

/// A keep-out area of a footprint: the copper layers it is on, what it forbids (tracks, vias,
/// pads, copperpour, footprints), and the box round it in the footprint's own frame.
#[derive(Clone, Debug)]
pub struct Keepout {
    pub layers: Vec<String>,
    pub forbids: Vec<String>,
    pub area: [f64; 4],
}

/// What a search that found nothing found for less: the words it was, how they came from the
/// query, and what holds them.
#[derive(Clone, Debug)]
pub struct Near {
    pub words: String,
    pub how: &'static str,
    pub found: Vec<Found>,
}

/// One thing a search looks through: its `Library:Name`, its description, and the text the
/// words are looked for in (lower case): the name alone, and everything said of it.
struct Entry {
    id: String,
    description: String,
    short: String,
    long: String,
}

/// The entries that hold every word (lower case), those with the words in the name first.
fn search(entries: &[Entry], words: &[String]) -> Vec<Found> {
    let found = entries.iter().filter(|e| words.iter().all(|w| e.long.contains(w))).map(|e| (!words.iter().all(|w| e.short.contains(w)), Found { id: e.id.clone(), description: e.description.clone() })).collect();
    ranked(found)
}

/// What to show when no entry holds every word. Of several words, each that finds something
/// alone, the rarest first (a part number beside a word the library does not use: the part
/// number alone finds it). Of a word that finds nothing, the longest start of it and the
/// longest end of it that find something, four letters at least (74LVC1G74: the family by its
/// start, the same function in other families by its end).
fn nearest(entries: &[Entry], words: &[String]) -> Vec<Near> {
    let mut out: Vec<Near> = Vec::new();
    if words.len() > 1 {
        for w in words {
            let found = search(entries, std::slice::from_ref(w));
            if !found.is_empty() {
                out.push(Near { words: w.clone(), how: "this word alone", found });
            }
        }
        out.sort_by_key(|n| n.found.len());
    }
    for w in words {
        if out.iter().any(|n| &n.words == w) {
            continue;
        }
        let chars: Vec<char> = w.chars().collect();
        let part = |from: usize, to: usize| chars[from..to].iter().collect::<String>();
        let longest = |parts: &mut dyn Iterator<Item = String>| parts.map(|p| (search(entries, std::slice::from_ref(&p)), p)).find(|(found, _)| !found.is_empty());
        if let Some((found, p)) = longest(&mut (4..chars.len()).rev().map(|n| part(0, n))) {
            out.push(Near { words: p, how: "the start of the word", found });
        }
        if let Some((found, p)) = longest(&mut (1..chars.len().saturating_sub(3)).map(|n| part(n, chars.len()))) {
            out.push(Near { words: p, how: "the end of the word", found });
        }
    }
    out
}

/// What a search found: `Library:Name` and its description.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub id: String,
    pub description: String,
}

/// Where KiCad's own files are installed, by platform (the first that is there).
const INSTALLS: [&str; 6] = [
    "/usr/share/kicad",
    "/usr/local/share/kicad",
    "/var/lib/flatpak/app/org.kicad.KiCad/current/active/files/share/kicad",
    "/Applications/KiCad/KiCad.app/Contents/SharedSupport",
    "C:\\Program Files\\KiCad\\10.0\\share\\kicad",
    "C:\\Program Files\\KiCad\\9.0\\share\\kicad",
];

pub struct Libraries {
    symbols: BTreeMap<String, PathBuf>,
    footprints: BTreeMap<String, PathBuf>,
    stock_symbols: Option<PathBuf>,
    stock_footprints: Option<PathBuf>,
    read: RefCell<HashMap<PathBuf, Rc<Sexp>>>,
}

impl Libraries {
    /// The libraries a project in this folder sees.
    pub fn find(project: &Path) -> Libraries {
        // (a file named with no folder is in the folder the command runs in: its folder is ""
        // by its name, and a table's ${KIPRJMOD}/libraries then read as /libraries; 2026-12-06)
        let here = if project.as_os_str().is_empty() { Path::new(".") } else { project };
        let project = &std::fs::canonicalize(here).unwrap_or_else(|_| here.to_path_buf());
        let stock = |var: &str, leaf: &str| std::env::var_os(var).map(PathBuf::from).or_else(|| INSTALLS.iter().map(|d| Path::new(d).join(leaf)).find(|p| p.is_dir()));
        let mut tables: Vec<PathBuf> = Vec::new();
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let mut roots: Vec<PathBuf> = Vec::new();
        roots.extend(std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("kicad")));
        roots.extend(home.iter().map(|h| h.join("Library/Preferences/kicad")));
        roots.extend(home.iter().map(|h| h.join(".config/kicad")));
        roots.extend(std::env::var_os("XDG_CONFIG_HOME").map(|x| PathBuf::from(x).join("kicad")));
        // (the last read wins: the newest KiCad's tables over an older one's)
        for version in ["9.0", "10.0"] {
            tables.extend(roots.iter().map(|r| r.join(version)));
        }
        Libraries::with(project, &tables, stock("KICAD_SYMBOLS", "symbols"), stock("KICAD_FOOTPRINTS", "footprints"))
    }

    /// The libraries of a project folder, the user's table folders (least
    /// first) and the stock folders given.
    pub fn with(project: &Path, user: &[PathBuf], stock_symbols: Option<PathBuf>, stock_footprints: Option<PathBuf>) -> Libraries {
        let mut libs = Libraries { symbols: BTreeMap::new(), footprints: BTreeMap::new(), stock_symbols, stock_footprints, read: RefCell::new(HashMap::new()) };
        // (the project's table is read last: it wins)
        for dir in user.iter().map(PathBuf::as_path).chain([project]) {
            libs.table(&dir.join("sym-lib-table"), project, true, 0);
            libs.table(&dir.join("fp-lib-table"), project, false, 0);
        }
        libs
    }

    /// A library table's entries; a table it names is read too.
    fn table(&mut self, path: &Path, project: &Path, symbols: bool, depth: usize) {
        let Some(tree) = std::fs::read_to_string(path).ok().and_then(|t| Sexp::parse(&t).ok()) else { return };
        for lib in tree.all("lib") {
            let (Some(name), Some(uri)) = (lib.value("name"), lib.value("uri")) else { continue };
            let at = PathBuf::from(self.expand(uri, project));
            if lib.value("type") == Some("Table") {
                if depth < 4 {
                    self.table(&at, project, symbols, depth + 1);
                }
            } else if symbols {
                self.symbols.insert(name.to_string(), at);
            } else {
                self.footprints.insert(name.to_string(), at);
            }
        }
    }

    /// `${KIPRJMOD}` and KiCad's folder variables in a table's path.
    fn expand(&self, uri: &str, project: &Path) -> String {
        let mut out = String::new();
        let mut rest = uri;
        while let Some(a) = rest.find("${") {
            let Some(len) = rest[a..].find('}') else { break };
            let var = &rest[a + 2..a + len];
            out.push_str(&rest[..a]);
            let stock = |dir: &Option<PathBuf>| dir.as_ref().map(|d| d.display().to_string());
            let value = if var == "KIPRJMOD" {
                Some(project.display().to_string())
            } else if let Ok(v) = std::env::var(var) {
                Some(v)
            } else if var.starts_with("KICAD") && var.ends_with("_SYMBOL_DIR") {
                stock(&self.stock_symbols)
            } else if var.starts_with("KICAD") && var.ends_with("_FOOTPRINT_DIR") {
                stock(&self.stock_footprints)
            } else {
                None
            };
            out.push_str(&value.unwrap_or_else(|| rest[a..a + len + 1].to_string()));
            rest = &rest[a + len + 1..];
        }
        out + rest
    }

    fn symbol_file(&self, lib: &str) -> Option<PathBuf> {
        self.symbols.get(lib).cloned().or_else(|| self.stock_symbols.as_ref().map(|d| d.join(format!("{lib}.kicad_sym"))))
    }

    fn footprint_folder(&self, lib: &str) -> Option<PathBuf> {
        self.footprints.get(lib).cloned().or_else(|| self.stock_footprints.as_ref().map(|d| d.join(format!("{lib}.pretty"))))
    }

    /// A symbol library, read once.
    fn symbol_library(&self, lib: &str) -> Result<Rc<Sexp>, String> {
        let path = self.symbol_file(lib).ok_or_else(|| format!("no symbol library {lib}: no table names it and KiCad's symbol folder was not found (KICAD_SYMBOLS names it)"))?;
        if let Some(tree) = self.read.borrow().get(&path) {
            return Ok(tree.clone());
        }
        let text = std::fs::read_to_string(&path).map_err(|_| {
            // which case it is: a table names the library and its file is not there, or no table
            // names it at all (a parts tool wrote a table under another name than its symbols say)
            if self.symbols.contains_key(lib) {
                format!("no symbol library {lib}: a library table names it, and its file is not there (looked for {})", path.display())
            } else {
                let mut named: Vec<&str> = self.symbols.keys().map(String::as_str).filter(|n| !self.stock_symbols.as_ref().is_some_and(|d| self.symbols[*n].starts_with(d))).collect();
                named.sort();
                format!("no symbol library {lib}: no library table names it (the project's sym-lib-table beside the netlist names {}), and KiCad's own folder has none (looked for {})", if named.is_empty() { "none of its own".to_string() } else { named.into_iter().take(8).collect::<Vec<_>>().join(", ") }, path.display())
            }
        })?;
        let tree = Rc::new(Sexp::parse(&text).map_err(|e| format!("{}: {e}", path.display()))?);
        self.read.borrow_mut().insert(path, tree.clone());
        Ok(tree)
    }

    /// A symbol, made whole.
    pub fn symbol(&self, lib: &str, name: &str) -> Result<Symbol, String> {
        let library = self.symbol_library(lib)?;
        let Some(tree) = whole(&library, name, 0) else {
            let like: Vec<&str> = library.all("symbol").filter_map(|s| s.arg(1)).filter(|n| n.to_lowercase().contains(&name.to_lowercase()) || (n.len() > 2 && name.to_lowercase().contains(&n.to_lowercase()))).take(6).collect();
            return Err(format!("the library {lib} has no symbol {name}{}", if like.is_empty() { String::new() } else { format!(" (it has {})", like.join(", ")) }));
        };
        let mut pins: Vec<Pin> = Vec::new();
        let mut units = 1;
        for sub in tree.all("symbol") {
            // a body's name ends _<unit>_<style>; style 2 is the other (De Morgan) drawing of the same pins
            let mut parts = sub.arg(1).unwrap_or("").rsplitn(3, '_');
            let style: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1);
            let unit: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
            units = units.max(unit);
            if style > 1 {
                continue;
            }
            for p in sub.all("pin") {
                let Some(number) = p.value("number") else { continue };
                let at = p.child("at");
                let n = |k: usize| at.and_then(|a| a.number(k)).unwrap_or(0.0);
                pins.push(Pin {
                    number: number.to_string(),
                    name: p.value("name").unwrap_or("").to_string(),
                    kind: p.arg(1).unwrap_or("").to_string(),
                    unit,
                    at: [n(1), n(2)],
                    angle: n(3),
                    length: p.child("length").and_then(|l| l.number(1)).unwrap_or(0.0),
                    hidden: p.value("hide") == Some("yes") || p.items().iter().any(|x| x == &Sexp::Word("hide".into())),
                    alternates: p.all("alternate").filter_map(|a| a.arg(1)).map(str::to_string).collect(),
                });
            }
        }
        pins.sort_by(|a, b| natural(&a.number, &b.number));
        let properties = tree.all("property").filter_map(|p| Some((p.arg(1)?.to_string(), p.arg(2)?.to_string()))).collect();
        Ok(Symbol { lib: lib.to_string(), name: name.to_string(), pins, properties, units, power: tree.child("power").is_some(), tree })
    }

    /// A footprint and its pads.
    pub fn footprint(&self, lib: &str, name: &str) -> Result<Footprint, String> {
        let folder = self.footprint_folder(lib).ok_or_else(|| format!("no footprint library {lib}: no table names it and KiCad's footprint folder was not found (KICAD_FOOTPRINTS names it)"))?;
        if !folder.is_dir() {
            return Err(format!("no footprint library {lib} (looked for {})", folder.display()));
        }
        let path = folder.join(format!("{name}.kicad_mod"));
        if !path.exists() {
            return Err(format!("the library {lib} has no footprint {name} (looked for {})", path.display()));
        }
        footprint_file(&path).map(|f| Footprint { lib: lib.to_string(), name: name.to_string(), ..f })
    }

    /// Every symbol library there is: the tables' and the stock folder's.
    fn symbol_files(&self) -> BTreeMap<String, PathBuf> {
        let mut all = self.symbols.clone();
        for entry in self.stock_symbols.iter().flat_map(std::fs::read_dir).flatten().flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("kicad_sym") {
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    all.entry(stem.to_string()).or_insert(path.clone());
                }
            }
        }
        all
    }

    /// The symbols whose library, name, description or keywords hold every
    /// word (whatever the case): those with the words in the name first,
    /// the shortest names before the longest.
    #[cfg(test)]
    pub fn search_symbols(&self, words: &[String]) -> Vec<Found> {
        search(&self.symbol_entries(), &lower(words))
    }

    /// The footprints whose library and name hold every word.
    #[cfg(test)]
    pub fn search_footprints(&self, words: &[String]) -> Vec<Found> {
        search(&self.footprint_entries(), &lower(words))
    }

    /// A search and, where it finds nothing, what the words find for less (`nearest`).
    pub fn search_or_near(&self, footprints: bool, words: &[String]) -> (Vec<Found>, Vec<Near>) {
        let entries = if footprints { self.footprint_entries() } else { self.symbol_entries() };
        let words = lower(words);
        let found = search(&entries, &words);
        let near = if found.is_empty() { nearest(&entries, &words) } else { Vec::new() };
        (found, near)
    }

    fn symbol_entries(&self) -> Vec<Entry> {
        let mut out = Vec::new();
        for (lib, path) in self.symbol_files() {
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            for (name, description, keywords) in summaries(&text) {
                let id = format!("{lib}:{name}");
                let (short, long) = (id.to_lowercase(), format!("{id} {description} {keywords}").to_lowercase());
                out.push(Entry { id, description, short, long });
            }
        }
        out
    }

    fn footprint_entries(&self) -> Vec<Entry> {
        let mut folders = self.footprints.clone();
        for entry in self.stock_footprints.iter().flat_map(std::fs::read_dir).flatten().flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("pretty") {
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    folders.entry(stem.to_string()).or_insert(path.clone());
                }
            }
        }
        let mut out = Vec::new();
        for (lib, folder) in folders {
            for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("kicad_mod") {
                    continue;
                }
                let id = format!("{lib}:{}", path.file_stem().and_then(|s| s.to_str()).unwrap_or(""));
                let short = id.to_lowercase();
                out.push(Entry { id, description: String::new(), long: short.clone(), short });
            }
        }
        out
    }
}

fn lower(words: &[String]) -> Vec<String> {
    words.iter().map(|w| w.to_lowercase()).collect()
}

fn ranked(mut found: Vec<(bool, Found)>) -> Vec<Found> {
    found.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.id.len().cmp(&b.1.id.len())).then(a.1.id.cmp(&b.1.id)));
    found.into_iter().map(|f| f.1).collect()
}

/// The middle of a custom pad: of its anchor and every polygon point drawn with it (given
/// from the anchor, in the pad's own turn, which KiCad counts counter-clockwise with y down).
fn drawn_middle(pad: &Sexp, at: [f64; 2], size: [f64; 2]) -> [f64; 2] {
    let turn = pad.child("at").and_then(|a| a.number(3)).unwrap_or(0.0).to_radians();
    let (c, s) = (turn.cos(), turn.sin());
    let mut pts: Vec<[f64; 2]> = vec![[-size[0] / 2.0, -size[1] / 2.0], [size[0] / 2.0, -size[1] / 2.0], [size[0] / 2.0, size[1] / 2.0], [-size[0] / 2.0, size[1] / 2.0]];
    fn gather(x: &Sexp, into: &mut Vec<[f64; 2]>) {
        for item in x.items() {
            if matches!(item, Sexp::List(_)) {
                if item.head() == Some("xy") {
                    into.push([item.number(1).unwrap_or(0.0), item.number(2).unwrap_or(0.0)]);
                } else {
                    gather(item, into);
                }
            }
        }
    }
    if let Some(prims) = pad.child("primitives") {
        gather(prims, &mut pts);
    }
    let b = pts.iter().map(|q| [q[0] * c + q[1] * s, -q[0] * s + q[1] * c]).fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, q| [b[0].min(q[0]), b[1].min(q[1]), b[2].max(q[0]), b[3].max(q[1])]);
    [at[0] + (b[0] + b[2]) / 2.0, at[1] + (b[1] + b[3]) / 2.0]
}

/// A footprint file (`.kicad_mod`) by its path: its pads. For one a library table does not name
/// (a board maker's own footprint for a part number).
pub fn footprint_file(path: &Path) -> Result<Footprint, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read the footprint {}: {e}", path.display()))?;
    let tree = Sexp::parse(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let name = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let pads = tree
        .all("pad")
        .map(|p| {
            let pair = |key: &str| p.child(key).map(|a| [a.number(1).unwrap_or(0.0), a.number(2).unwrap_or(0.0)]).unwrap_or([0.0, 0.0]);
            // (drill 0.8), (drill oval 0.8 1.6), (drill 0.8 (offset ..))
            let drill = p.child("drill").and_then(|d| d.number(1).or(d.number(2)));
            // (a slot was read as a round hole of its width: `(drill oval 0.8 2.3)` as 0.8, and a
            // slot drawn across its pad showed nowhere; 2026-12-09)
            let slot = p.child("drill").filter(|d| d.arg(1) == Some("oval")).and_then(|d| Some([d.number(2)?, d.number(3)?])).filter(|s| (s[0] - s[1]).abs() > 1e-9);
            let layers = p.child("layers").map(|l| l.items()[1..].iter().filter_map(Sexp::atom).map(str::to_string).collect()).unwrap_or_default();
            let (at, size, shape) = (pair("at"), pair("size"), p.arg(3).unwrap_or("").to_string());
            let middle = if shape == "custom" { drawn_middle(p, at, size) } else { at };
            Pad { number: p.arg(1).unwrap_or("").to_string(), kind: p.arg(2).unwrap_or("").to_string(), shape, at, size, middle, drill, slot, layers }
        })
        .collect();
    // the courtyard: every point of what is drawn on a courtyard layer (the front's, for a
    // footprint as it is in a library)
    let mut court: Option<[f64; 4]> = None;
    let mut body: Option<[f64; 4]> = None;
    let mut silk: Option<[f64; 4]> = None;
    let add = |b: &mut Option<[f64; 4]>, x: f64, y: f64| {
        let o = b.get_or_insert([x, y, x, y]);
        *o = [o[0].min(x), o[1].min(y), o[2].max(x), o[3].max(y)];
    };
    let xy = |n: &Sexp| Some((n.number(1)?, n.number(2)?));
    for g in tree.items().iter().filter(|g| matches!(g.head(), Some("fp_line" | "fp_rect" | "fp_poly" | "fp_circle" | "fp_arc"))) {
        // (the courtyard, and the body on the fabrication layer: the same reading of each)
        let layer = g.value("layer").unwrap_or("");
        let into = if layer.ends_with(".CrtYd") {
            &mut court
        } else if layer.ends_with(".Fab") {
            &mut body
        } else if layer.ends_with(".SilkS") {
            &mut silk
        } else {
            continue;
        };
        // a drawing with a number that is none is no drawing: a footprint converted from another
        // tool had an arc whose middle was "NaN NaN" and whose end lay 266 mm off, and the part
        // was said to reach 262 mm past its courtyard (2026-12-06)
        let points = ["start", "end", "mid", "center"].iter().filter_map(|k| g.child(k).and_then(xy)).chain(g.child("pts").into_iter().flat_map(|p| p.all("xy")).filter_map(xy));
        if points.into_iter().any(|(x, y)| !x.is_finite() || !y.is_finite()) {
            continue;
        }
        if g.head() == Some("fp_circle") {
            if let (Some((cx, cy)), Some((ex, ey))) = (g.child("center").and_then(xy), g.child("end").and_then(xy)) {
                let r = (ex - cx).hypot(ey - cy);
                add(into, cx - r, cy - r);
                add(into, cx + r, cy + r);
            }
            continue;
        }
        if g.head() == Some("fp_arc") {
            // an arc reaches past its three points: the box of the part of its circle it covers
            // (a coin cell holder drawn in arcs came out 6 mm deep for 24, 2026-12-06)
            if let (Some(a), Some(m), Some(e)) = (g.child("start").and_then(xy), g.child("mid").and_then(xy), g.child("end").and_then(xy)) {
                for (x, y) in arc_reach(a, m, e) {
                    add(into, x, y);
                }
                continue;
            }
        }
        for key in ["start", "end", "mid"] {
            if let Some((x, y)) = g.child(key).and_then(xy) {
                add(into, x, y);
            }
        }
        for (x, y) in g.child("pts").into_iter().flat_map(|p| p.all("xy")).filter_map(xy) {
            add(into, x, y);
        }
    }
    // keep-out areas: a zone with a `keepout` list, what it says is not allowed, on its layers
    let keepouts = tree
        .all("zone")
        .filter_map(|z| {
            let rules = z.child("keepout")?;
            let forbids: Vec<String> = rules.items()[1..].iter().filter(|r| r.arg(1) == Some("not_allowed")).filter_map(|r| r.head().map(str::to_string)).collect();
            let layers: Vec<String> = z.child("layers").or(z.child("layer")).map(|l| l.items()[1..].iter().filter_map(Sexp::atom).map(str::to_string).collect()).unwrap_or_default();
            let mut area: Option<[f64; 4]> = None;
            for (x, y) in z.all("polygon").flat_map(|p| p.child("pts")).flat_map(|p| p.all("xy")).filter_map(xy) {
                add(&mut area, x, y);
            }
            Some(Keepout { layers, forbids, area: area? })
        })
        .collect();
    // a body is a drawing the size of the part: a dot or a pin 1 mark alone on the fabrication
    // layer is none (two makers' footprints gave a 0.06 mm "body", 2026-12-06)
    let pads: Vec<Pad> = pads;
    let span = |b: &[f64; 4]| (b[2] - b[0]).max(b[3] - b[1]);
    let pad_span = pads.iter().fold(None, |b: Option<[f64; 4]>, p| {
        let o = b.unwrap_or([p.at[0], p.at[1], p.at[0], p.at[1]]);
        Some([o[0].min(p.at[0]), o[1].min(p.at[1]), o[2].max(p.at[0]), o[3].max(p.at[1])])
    });
    let body = body.filter(|b| pad_span.map(|p| span(b) >= 0.5 * span(&p)).unwrap_or(true));
    Ok(Footprint { lib: String::new(), name, description: tree.value("descr").unwrap_or("").to_string(), pads, courtyard: court, keepouts, body, silk })
}

/// The points that bound an arc drawn from `a` through `m` to `e`: its ends, and each of its
/// circle's four extremes that lies on it.
fn arc_reach(a: (f64, f64), m: (f64, f64), e: (f64, f64)) -> Vec<(f64, f64)> {
    let mut out = vec![a, m, e];
    // the circle through the three
    let d = 2.0 * (a.0 * (m.1 - e.1) + m.0 * (e.1 - a.1) + e.0 * (a.1 - m.1));
    if d.abs() < 1e-12 {
        return out; // (in a line: no circle)
    }
    let sq = |p: (f64, f64)| p.0 * p.0 + p.1 * p.1;
    let cx = (sq(a) * (m.1 - e.1) + sq(m) * (e.1 - a.1) + sq(e) * (a.1 - m.1)) / d;
    let cy = (sq(a) * (e.0 - m.0) + sq(m) * (a.0 - e.0) + sq(e) * (m.0 - a.0)) / d;
    let r = (a.0 - cx).hypot(a.1 - cy);
    let angle = |p: (f64, f64)| (p.1 - cy).atan2(p.0 - cx);
    let turn = std::f64::consts::TAU;
    // the sweep from the start to the end that passes the middle point
    let (a0, am, ae) = (angle(a), (angle(m) - angle(a)).rem_euclid(turn), (angle(e) - angle(a)).rem_euclid(turn));
    let forward = am <= ae;
    for quarter in 0..4 {
        let q = quarter as f64 * turn / 4.0;
        let from_start = (q - a0).rem_euclid(turn);
        if (forward && from_start <= ae) || (!forward && from_start >= ae) {
            out.push((cx + r * q.cos(), cy + r * q.sin()));
        }
    }
    out
}

/// What a symbol's pins are called, by pin number, from a symbol library file (`.kicad_sym`) by
/// its path: the symbol whose LCSC property is `lcsc`, else the one whose Footprint property
/// names `footprint`, else the file's only symbol. For a board maker's own symbol for a part
/// number (which of an LED's pads the maker calls the cathode).
pub fn pin_names(path: &Path, lcsc: &str, footprint: &str) -> Result<Vec<(String, String)>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read the symbol library {}: {e}", path.display()))?;
    let tree = Sexp::parse(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let symbols: Vec<&Sexp> = tree.all("symbol").collect();
    let property = |s: &Sexp, name: &str| s.all("property").find(|p| p.arg(1) == Some(name)).and_then(|p| p.arg(2)).unwrap_or("").to_string();
    let pick = symbols
        .iter()
        .find(|s| !lcsc.is_empty() && property(s, "LCSC").eq_ignore_ascii_case(lcsc))
        .or_else(|| symbols.iter().find(|s| !footprint.is_empty() && property(s, "Footprint").rsplit(':').next() == Some(footprint)))
        .or(if symbols.len() == 1 { symbols.first() } else { None })
        .ok_or_else(|| format!("{} has no symbol for {lcsc} or for the footprint {footprint}", path.display()))?;
    let whole = whole(&tree, pick.arg(1).unwrap_or(""), 0).unwrap_or_else(|| (*pick).clone());
    let mut pins: Vec<(String, String)> = whole.all("symbol").flat_map(|sub| sub.all("pin")).filter_map(|p| Some((p.value("number")?.to_string(), p.value("name").unwrap_or("").to_string()))).collect();
    pins.sort_by(|a, b| natural(&a.0, &b.0));
    pins.dedup();
    Ok(pins)
}

/// A symbol of a library made whole: one that `extends` another is its
/// parent's drawing and pins under its own name and properties, the
/// parent's bodies renamed after it (`Parent_1_1` to `Child_1_1`).
fn whole(library: &Sexp, name: &str, depth: usize) -> Option<Sexp> {
    let own = library.all("symbol").find(|s| s.arg(1) == Some(name))?;
    let Some(parent) = own.value("extends") else { return Some(own.clone()) };
    if depth > 8 {
        return None;
    }
    let base = whole(library, parent, depth + 1)?;
    let mine: Vec<&Sexp> = own.all("property").collect();
    let mut items = vec![Sexp::Word("symbol".into()), Sexp::Text(name.to_string())];
    let mut properties_in = false;
    for x in base.items().iter().skip(2) {
        match x.head() {
            Some("property") => {
                // the child's properties, where the parent's stood; then any the child does not give
                if !properties_in {
                    items.extend(mine.iter().map(|p| (*p).clone()));
                    properties_in = true;
                }
                if !mine.iter().any(|p| p.arg(1) == x.arg(1)) {
                    items.push(x.clone());
                }
            }
            Some("symbol") => {
                let mut body = x.items().to_vec();
                if let Some(rest) = x.arg(1).and_then(|n| n.strip_prefix(parent)) {
                    body[1] = Sexp::Text(format!("{name}{rest}"));
                }
                items.push(Sexp::List(body));
            }
            _ => items.push(x.clone()),
        }
    }
    if !properties_in {
        items.extend(mine.iter().map(|p| (*p).clone()));
    }
    Some(Sexp::List(items))
}

/// Each symbol of a library's text: its name, description and keywords.
/// The text is walked, not read whole: KiCad's stock symbols are 200 MB.
fn summaries(text: &str) -> Vec<(String, String, String)> {
    let b = text.as_bytes();
    let mut out: Vec<(String, String, String)> = Vec::new();
    let (mut depth, mut i) = (0usize, 0usize);
    let quoted = |mut k: usize| -> Option<(String, usize)> {
        while b.get(k).map(|c| c.is_ascii_whitespace()).unwrap_or(false) {
            k += 1;
        }
        string_at(b, k)
    };
    while i < b.len() {
        match b[i] {
            b'"' => i = string_at(b, i).map(|s| s.1).unwrap_or(b.len()),
            b'(' => {
                depth += 1;
                i += 1;
                if depth == 2 && b[i..].starts_with(b"symbol") {
                    if let Some((name, next)) = quoted(i + 6) {
                        out.push((name, String::new(), String::new()));
                        i = next;
                    }
                } else if depth == 3 && b[i..].starts_with(b"property") {
                    if let Some((key, next)) = quoted(i + 8) {
                        i = next;
                        if key == "Description" || key == "ki_keywords" {
                            if let (Some((value, after)), Some(last)) = (quoted(next), out.last_mut()) {
                                *(if key == "Description" { &mut last.1 } else { &mut last.2 }) = value;
                                i = after;
                            }
                        }
                    }
                }
            }
            b')' => {
                depth = depth.saturating_sub(1);
                i += 1;
            }
            _ => i += 1,
        }
    }
    out
}

/// Pin and pad numbers in the order a person counts them: 2 before 10, A2
/// before A10, A10 before B1.
pub fn natural(a: &str, b: &str) -> std::cmp::Ordering {
    let key = |s: &str| {
        let digits = s.find(|c: char| c.is_ascii_digit()).unwrap_or(s.len());
        let end = s[digits..].find(|c: char| !c.is_ascii_digit()).map(|k| digits + k).unwrap_or(s.len());
        (s[..digits].to_string(), s[digits..end].parse::<u64>().unwrap_or(0), s[end..].to_string())
    };
    key(a).cmp(&key(b)).then(a.cmp(b))
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A small symbol library: a two-unit comparator with a hidden pin, a
    /// second ground pin drawn on the first (9 on 4), an alternate pin name
    /// and a second (De Morgan) drawing; a part derived
    /// from it; a buffer (an input, an output); a power symbol.
    pub const SYMBOLS: &str = r##"(kicad_symbol_lib (version 20241209) (generator "test")
	(symbol "CMP2" (pin_names (offset 0.5)) (in_bom yes) (on_board yes)
		(property "Reference" "U" (at 0 5 0))
		(property "Value" "CMP2" (at 0 -5 0))
		(property "Footprint" "" (at 0 0 0))
		(property "Description" "Dual comparator, open collector" (at 0 0 0))
		(property "ki_keywords" "comparator dual" (at 0 0 0))
		(symbol "CMP2_0_1" (rectangle (start -5 5) (end 5 -5)))
		(symbol "CMP2_1_1"
			(pin input line (at -7.62 2.54 0) (length 2.54) (name "+" (effects (font (size 1.27 1.27)))) (number "3" (effects (font (size 1.27 1.27)))))
			(pin input line (at -7.62 -2.54 0) (length 2.54) (name "-") (number "2"))
			(pin open_collector line (at 7.62 0 180) (length 2.54) (name "OUT") (number "1") (alternate "ALERT" output line)))
		(symbol "CMP2_1_2"
			(pin input line (at -7.62 2.54 0) (length 2.54) (name "+") (number "3")))
		(symbol "CMP2_2_1"
			(pin input line (at -7.62 2.54 0) (length 2.54) (name "+") (number "5"))
			(pin input line (at -7.62 -2.54 0) (length 2.54) (name "-") (number "6"))
			(pin open_collector line (at 7.62 0 180) (length 2.54) (name "OUT") (number "7")))
		(symbol "CMP2_3_1"
			(pin power_in line (at 0 7.62 270) (length 2.54) (name "V+") (number "8"))
			(pin power_in line (at 0 -7.62 90) (length 2.54) (hide yes) (name "GND") (number "4"))
			(pin passive line (at 0 -7.62 90) (length 2.54) (hide yes) (name "GND") (number "9"))
			(pin no_connect line (at 2.54 -7.62 90) (length 2.54) hide (name "~") (number "10")))
		(embedded_fonts no))
	(symbol "CMP2X" (extends "CMP2")
		(property "Reference" "U" (at 0 5 0))
		(property "Value" "CMP2X" (at 0 -5 0))
		(property "Description" "Dual comparator, the fast one" (at 0 0 0)))
	(symbol "BUF" (property "Reference" "U" (at 1.27 6.35 0) (effects (font (size 1.27 1.27)) (justify left))) (property "Value" "BUF" (at 1.27 -6.35 0) (effects (font (size 1.27 1.27)) (justify left))) (property "Description" "Buffer" (at 0 0 0) (hide yes))
		(symbol "BUF_1_1"
			(pin input line (at -5.08 0 0) (length 2.54) (name "A") (number "1"))
			(pin output line (at 5.08 0 180) (length 2.54) (name "Y") (number "2"))
			(pin power_in line (at 0 5.08 270) (length 2.54) (name "VCC") (number "3"))
			(pin power_in line (at 0 -5.08 90) (length 2.54) (name "GND") (number "4"))))
	(symbol "MCU" (property "Reference" "U" (at 6.35 13.97 0)) (property "Value" "MCU" (at 6.35 -13.97 0)) (property "Description" "A microcontroller, as far as a review needs one" (at 0 0 0) (hide yes))
		(symbol "MCU_1_1"
			(pin power_in line (at 0 12.7 270) (length 2.54) (name "VCC") (number "1"))
			(pin power_in line (at 0 -12.7 90) (length 2.54) (name "GND") (number "2"))
			(pin bidirectional line (at 10.16 7.62 180) (length 2.54) (name "SDA") (number "3"))
			(pin bidirectional line (at 10.16 5.08 180) (length 2.54) (name "SCL/PC5") (number "4"))
			(pin bidirectional line (at -10.16 2.54 0) (length 2.54) (name "XTAL1/PB6") (number "5"))
			(pin bidirectional line (at -10.16 0 0) (length 2.54) (name "XTAL2/PB7") (number "6"))
			(pin bidirectional line (at -10.16 7.62 0) (length 2.54) (name "~{RESET}/PC6") (number "7"))
			(pin bidirectional line (at 10.16 0 180) (length 2.54) (name "PB0") (number "8"))))
	(symbol "USBC" (property "Reference" "J" (at 0 10.16 0)) (property "Value" "USBC" (at 0 -10.16 0))
		(symbol "USBC_1_1"
			(pin passive line (at 7.62 7.62 180) (length 2.54) (name "VBUS") (number "A4"))
			(pin bidirectional line (at 7.62 5.08 180) (length 2.54) (name "CC1") (number "A5"))
			(pin bidirectional line (at 7.62 2.54 180) (length 2.54) (name "CC2") (number "B5"))
			(pin passive line (at 0 -7.62 90) (length 2.54) (name "GND") (number "A1"))))
	(symbol "REG" (property "Reference" "U" (at 0 6.35 0)) (property "Value" "REG" (at 0 -8.89 0))
		(symbol "REG_1_1"
			(pin power_in line (at 0 -7.62 90) (length 2.54) (name "GND") (number "1"))
			(pin power_out line (at 7.62 0 180) (length 2.54) (name "VO") (number "2"))
			(pin power_in line (at -7.62 0 0) (length 2.54) (name "VI") (number "3"))))
	(symbol "GND" (power) (pin_numbers (hide yes))
		(property "Reference" "#PWR" (at 0 -6 0))
		(property "Value" "GND" (at 0 -4 0))
		(property "Description" "Power symbol, ground" (at 0 0 0))
		(symbol "GND_1_1" (pin power_in line (at 0 0 270) (length 0) (name "~") (number "1")))))
"##;

    /// KiCad's `Device` library, as much of it as the tests' passives need.
    pub const DEVICE: &str = r##"(kicad_symbol_lib (version 20241209) (generator "test")
	(symbol "R" (property "Reference" "R" (at 2.032 0 90)) (property "Value" "R" (at 0 0 90))
		(symbol "R_0_1" (rectangle (start -1.016 -2.54) (end 1.016 2.54)))
		(symbol "R_1_1" (pin passive line (at 0 3.81 270) (length 1.27) (name "~") (number "1")) (pin passive line (at 0 -3.81 90) (length 1.27) (name "~") (number "2"))))
	(symbol "C" (property "Reference" "C" (at 0.635 2.54 0) (effects (font (size 1.27 1.27)) (justify left))) (property "Value" "C" (at 0.635 -2.54 0) (effects (font (size 1.27 1.27)) (justify left)))
		(symbol "C_0_1" (polyline (pts (xy -2.032 -0.762) (xy 2.032 -0.762))) (polyline (pts (xy -2.032 0.762) (xy 2.032 0.762))))
		(symbol "C_1_1" (pin passive line (at 0 3.81 270) (length 2.794) (name "~") (number "1")) (pin passive line (at 0 -3.81 90) (length 2.794) (name "~") (number "2"))))
	(symbol "LED" (property "Reference" "D" (at 0 2.54 0)) (property "Value" "LED" (at 0 -2.54 0))
		(symbol "LED_0_1" (polyline (pts (xy -1.27 -1.27) (xy -1.27 1.27))) (polyline (pts (xy 1.27 -1.27) (xy 1.27 1.27) (xy -1.27 0) (xy 1.27 -1.27))))
		(symbol "LED_1_1" (pin passive line (at -3.81 0 0) (length 2.54) (name "K") (number "1")) (pin passive line (at 3.81 0 180) (length 2.54) (name "A") (number "2"))))
	(symbol "Crystal" (property "Reference" "Y" (at 0 3.81 0)) (property "Value" "Crystal" (at 0 -3.81 0))
		(symbol "Crystal_0_1" (rectangle (start -1.143 2.54) (end 1.143 -2.54)))
		(symbol "Crystal_1_1" (pin passive line (at -3.81 0 0) (length 1.27) (name "1") (number "1")) (pin passive line (at 3.81 0 180) (length 1.27) (name "2") (number "2")))))
"##;

    /// KiCad's `power` library, as much of it as a schematic drawn in a test needs.
    pub const POWER: &str = r##"(kicad_symbol_lib (version 20241209) (generator "test")
	(symbol "GND" (power) (pin_numbers (hide yes))
		(property "Reference" "#PWR" (at 0 -6.35 0) (hide yes))
		(property "Value" "GND" (at 0 -3.81 0))
		(symbol "GND_0_1" (polyline (pts (xy 0 0) (xy 0 -1.27) (xy 1.27 -1.27) (xy 0 -2.54) (xy -1.27 -1.27) (xy 0 -1.27))))
		(symbol "GND_1_1" (pin power_in line (at 0 0 270) (length 0) (name "~") (number "1"))))
	(symbol "+5V" (power) (pin_numbers (hide yes))
		(property "Reference" "#PWR" (at 0 -3.81 0) (hide yes))
		(property "Value" "+5V" (at 0 3.556 0))
		(symbol "+5V_0_1" (polyline (pts (xy -0.762 1.27) (xy 0 2.54))) (polyline (pts (xy 0 2.54) (xy 0.762 1.27))) (polyline (pts (xy 0 0) (xy 0 2.54))))
		(symbol "+5V_1_1" (pin power_in line (at 0 0 90) (length 0) (name "~") (number "1"))))
	(symbol "PWR_FLAG" (power) (pin_numbers (hide yes))
		(property "Reference" "#FLG" (at 0 1.905 0) (hide yes))
		(property "Value" "PWR_FLAG" (at 0 3.81 0))
		(symbol "PWR_FLAG_0_0" (polyline (pts (xy 0 0) (xy 0 1.27) (xy -1.016 1.905) (xy 0 2.54) (xy 1.016 1.905) (xy 0 1.27))))
		(symbol "PWR_FLAG_1_1" (pin power_out line (at 0 0 90) (length 0) (name "~") (number "1")))))
"##;

    pub const FOOTPRINT: &str = r#"(footprint "SOIC-8" (version 20241229) (generator "test") (layer "F.Cu")
	(descr "SOIC, 8 pins")
	(pad "1" smd roundrect (at -2.475 -1.905) (size 1.95 0.6) (layers "F.Cu" "F.Mask" "F.Paste"))
	(pad "2" smd roundrect (at -2.475 -0.635 90) (size 1.95 0.6) (layers "F.Cu" "F.Mask" "F.Paste"))
	(pad "10" thru_hole oval (at 3 0) (size 1.7 2.4) (drill oval 1.0 1.6) (layers "*.Cu" "*.Mask"))
	(pad "" np_thru_hole circle (at 0 0) (size 1 1) (drill 1) (layers "F&B.Cu" "*.Mask"))
	(fp_rect (start -3.7 -2.7) (end 4.1 2.7) (stroke (width 0.05) (type solid)) (fill no) (layer "F.CrtYd"))
	(fp_line (start -3 -2) (end 3 -2) (stroke (width 0.12) (type solid)) (layer "F.SilkS"))
	(zone (net 0) (net_name "") (layers "F.Cu" "B.Cu") (name "antenna") (hatch full 0.5)
		(keepout (tracks not_allowed) (vias not_allowed) (pads allowed) (copperpour not_allowed) (footprints allowed))
		(polygon (pts (xy -3.5 -6) (xy 3.5 -6) (xy 3.5 -3) (xy -3.5 -3)))))
"#;

    /// A project folder with the library above named by its own table
    /// (`mine`), and a stock folder with the same library as `Stock`.
    pub fn project(name: &str) -> (PathBuf, Libraries) {
        let root = std::env::temp_dir().join(format!("plumb-library-test-{name}-{}", std::process::id()));
        let (project, stock) = (root.join("project"), root.join("stock"));
        for d in [project.join("libs"), stock.join("symbols"), stock.join("footprints/Stock.pretty"), project.join("libs/mine.pretty")] {
            std::fs::create_dir_all(&d).expect("the folders");
        }
        std::fs::write(project.join("libs/mine.kicad_sym"), SYMBOLS).expect("write");
        std::fs::write(stock.join("symbols/Stock.kicad_sym"), SYMBOLS).expect("write");
        std::fs::write(stock.join("symbols/power.kicad_sym"), POWER).expect("write");
        std::fs::write(stock.join("symbols/Device.kicad_sym"), DEVICE).expect("write");
        std::fs::write(stock.join("footprints/Stock.pretty/SOIC-8.kicad_mod"), FOOTPRINT).expect("write");
        std::fs::write(project.join("libs/mine.pretty/SOIC-8.kicad_mod"), FOOTPRINT).expect("write");
        std::fs::write(project.join("sym-lib-table"), "(sym_lib_table (version 7)\n  (lib (name \"mine\")(type \"KiCad\")(uri \"${KIPRJMOD}/libs/mine.kicad_sym\")(options \"\")(descr \"\"))\n  (lib (name \"theirs\")(type \"KiCad\")(uri \"${KICAD10_SYMBOL_DIR}/Stock.kicad_sym\")(options \"\")(descr \"\")))\n").expect("write");
        std::fs::write(project.join("fp-lib-table"), "(fp_lib_table (version 7)\n  (lib (name \"mine\")(type \"KiCad\")(uri \"${KIPRJMOD}/libs/mine.pretty\")(options \"\")(descr \"\")))\n").expect("write");
        let libs = Libraries::with(&project, &[], Some(stock.join("symbols")), Some(stock.join("footprints")));
        (project, libs)
    }

    #[test]
    fn symbols_as_the_library_has_them() {
        let (_, libs) = project("symbols");
        // rows: library and symbol (by the project's table, by a table's KiCad variable, by the stock folder),
        // then the pins by number, the units, and one property
        for (lib, name, described) in [("mine", "CMP2", "open collector"), ("theirs", "CMP2", "open collector"), ("Stock", "CMP2", "open collector"), ("mine", "CMP2X", "the fast one")] {
            let s = libs.symbol(lib, name).unwrap_or_else(|e| panic!("{lib}:{name}: {e}"));
            let numbers: Vec<&str> = s.pins.iter().map(|p| p.number.as_str()).collect();
            assert_eq!(numbers, ["1", "2", "3", "4", "5", "6", "7", "8", "9", "10"], "{lib}:{name}: each pin once (the second drawing's are the same pins), 10 after 8");
            assert_eq!(s.units, 3, "{lib}:{name}");
            assert!(s.property("Description").contains(described), "{lib}:{name}: {}", s.property("Description"));
            assert_eq!(s.property("Value"), name);
            let pin = |n: &str| s.pins.iter().find(|p| p.number == n).expect("the pin");
            assert_eq!((pin("1").name.as_str(), pin("1").kind.as_str(), pin("1").unit), ("OUT", "open_collector", 1));
            assert_eq!(pin("1").alternates, ["ALERT"]);
            assert_eq!((pin("3").at, pin("3").angle, pin("3").length), ([-7.62, 2.54], 0.0, 2.54));
            assert_eq!((pin("8").kind.as_str(), pin("8").unit, pin("8").hidden), ("power_in", 3, false));
            assert!(pin("4").hidden && pin("10").hidden, "hidden pins, as KiCad 9 and as KiCad 7 wrote them");
            assert!(!pin("10").named() && pin("4").named());
            assert!(!s.power);
            // made whole: no parent named, the bodies under its own name
            assert!(s.tree.child("extends").is_none());
            let bodies: Vec<&str> = s.tree.all("symbol").filter_map(|b| b.arg(1)).collect();
            assert!(bodies.iter().all(|b| b.starts_with(&format!("{name}_"))) && bodies.len() == 5, "{lib}:{name}: {bodies:?}");
        }
        assert!(libs.symbol("mine", "GND").expect("GND").power);
        // what is not there says so, and says what is
        let e = libs.symbol("mine", "CMP").expect_err("no such symbol");
        assert!(e.contains("no symbol CMP") && e.contains("CMP2"), "{e}");
        let e = libs.symbol("Nowhere", "CMP2").expect_err("no such library");
        assert!(e.contains("no symbol library Nowhere") && e.contains("Nowhere.kicad_sym"), "{e}");
    }

    #[test]
    fn footprints_and_searches() {
        let (_, libs) = project("footprints");
        for lib in ["mine", "Stock"] {
            let f = libs.footprint(lib, "SOIC-8").unwrap_or_else(|e| panic!("{lib}: {e}"));
            assert_eq!(f.description, "SOIC, 8 pins");
            let pads: Vec<(&str, &str, Option<f64>)> = f.pads.iter().map(|p| (p.number.as_str(), p.kind.as_str(), p.drill)).collect();
            assert_eq!(pads, [("1", "smd", None), ("2", "smd", None), ("10", "thru_hole", Some(1.0)), ("", "np_thru_hole", Some(1.0))]);
            assert_eq!((f.pads[0].at, f.pads[0].size, f.pads[0].layers[0].as_str()), ([-2.475, -1.905], [1.95, 0.6], "F.Cu"));
        }
        assert!(libs.footprint("mine", "SOIC-9").expect_err("none").contains("no footprint SOIC-9"));
        // rows: the words, and what is found, in order
        let words = |s: &str| s.split_whitespace().map(str::to_string).collect::<Vec<_>>();
        let ids = |f: Vec<Found>| f.into_iter().map(|x| x.id).collect::<Vec<_>>();
        assert_eq!(ids(libs.search_symbols(&words("cmp2"))), ["mine:CMP2", "Stock:CMP2", "mine:CMP2X", "Stock:CMP2X", "theirs:CMP2", "theirs:CMP2X"], "by name: the shortest first");
        assert_eq!(ids(libs.search_symbols(&words("FAST comparator mine"))), ["mine:CMP2X"], "by description and keywords, whatever the case");
        assert_eq!(ids(libs.search_symbols(&words("ground"))), ["mine:GND", "Stock:GND", "theirs:GND"]);
        assert!(libs.search_symbols(&words("cmp2_1_1")).is_empty(), "a symbol's bodies are not symbols");
        assert_eq!(ids(libs.search_footprints(&words("soic 8"))), ["mine:SOIC-8", "Stock:SOIC-8"]);
        assert!(libs.search_footprints(&words("qfn")).is_empty());
        // a footprint's courtyard (what is drawn on the courtyard layer, not the silk) and its keep-out
        let f = libs.footprint("mine", "SOIC-8").expect("the footprint");
        assert_eq!(f.courtyard, Some([-3.7, -2.7, 4.1, 2.7]));
        let k: Vec<(Vec<&str>, Vec<&str>, [f64; 4])> = f.keepouts.iter().map(|k| (k.layers.iter().map(String::as_str).collect(), k.forbids.iter().map(String::as_str).collect(), k.area)).collect();
        assert_eq!(k, [(vec!["F.Cu", "B.Cu"], vec!["tracks", "vias", "copperpour"], [-3.5, -6.0, 3.5, -3.0])]);
        // nothing holds every word: what holds less. rows: the words, footprints or symbols, and for each near match what it is of and its first find
        let near = |footprints: bool, s: &str| libs.search_or_near(footprints, &words(s)).1.into_iter().map(|n| (n.words, n.how, n.found.first().map(|f| f.id.clone()).unwrap_or_default())).collect::<Vec<_>>();
        assert_eq!(near(true, "SW_SPST soic-8"), [("soic-8".to_string(), "this word alone", "mine:SOIC-8".to_string())], "a part number beside a word the library does not use");
        assert_eq!(near(false, "CMP2XQ9"), [("cmp2x".to_string(), "the start of the word", "mine:CMP2X".to_string())], "a part the library lacks: the longest start that finds something");
        assert_eq!(near(false, "74MP2X"), [("mp2x".to_string(), "the end of the word", "mine:CMP2X".to_string())], "and the longest end");
        assert_eq!(near(false, "zzzzzz"), [], "nothing like it");
        assert_eq!(near(false, "cmp2"), [], "found: no near matches");
    }

    #[test]
    fn numbers_in_counting_order() {
        let mut v = vec!["10", "2", "B1", "A10", "A2", "1", "EP"];
        v.sort_by(|a, b| natural(a, b));
        assert_eq!(v, ["1", "2", "10", "A2", "A10", "B1", "EP"]);
    }
}
