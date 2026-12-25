//! The intent file (`board.intent.toml`): what the board's designer means
//! that KiCad's own files cannot say. What may move, where, and how big the
//! board may be (for `place`), and what the review should hold it to: the
//! current each net carries, how near a decoupling cap must be. Written by a
//! person or a program; a key it does not know, or a part or pad the board
//! does not have, stops the job.
//!
//! ```toml
//! [board]
//! width = 50          # mm, the outline from the input outline's top-left;
//! height = 36         # either left out: the input board's
//! shrink = true       # then smaller, `step` mm at a time (off the width, then the height, turn
//!                     # about), while it routes clean
//! step = 1.0
//! min_width = 20
//! min_height = 20
//! whole_pours = true  # done only with every pour one piece by vias and pads
//! tabs_fixed = false  # a breakaway tab beyond the bottom or right edge may slide along it
//! labels = true       # each connector's pins labelled on the silkscreen with their nets' names (the default)
//!
//! [[fixed]]           # exactly where they are on the input board
//! parts = ["J10", "J11"]
//!
//! [[at]]              # exactly here, and held there: the middle of the part's courtyard, mm from the
//! part = "D1"         # board's top-left corner (x to the right, y down). For a board built from a
//! x = 12.0            # circuit, whose parts arrive beside it, this is how a part is given its place
//! y = 8.0             # (an LED under its window, a connector where the case has its opening)
//! rotation = 90       # degrees, counter-clockwise as KiCad turns a part (default: as the part is)
//!
//! [[corner]]          # each as far from its two nearest edges as on the input:
//! parts = ["H1", "H2", "H3", "H4"]   # mounting holes ride the corners as the board shrinks
//!                     # (a part off the board on the input: flush in the corners, listed TL, TR, BL, BR)
//! corners = ["top-left", "top-right", "bottom-left", "bottom-right"]   # or which corner each takes,
//!                     # in the parts' order, flush in it (two holes at the bottom, three round a module)
//!
//! [[back]]            # on the back of the board: a board built from a circuit gets them there; on a
//! parts = ["C30"]     # board, they must already be (placing never turns a part over). How one lies: [[at]]
//!
//! [[grid]]            # parts on a regular layout, put there and held: LEDs in rows, pads in a line
//! parts = "D{}"       # {}: the part's number in the grid's order, from `start` (1); or a list:
//!                     # ["D3", "D1", "D7"], row by row
//! rows = 3            # rows and cols; with a list one of them is enough (the last row may be short).
//! cols = 3            # Or layout = "file.json": places from a KLE layout, as [[keyboard]] takes
//! pitch = [10.0, 8.0] # mm from one part's middle to the next, across and down (one number: both)
//! first = [6.0, 6.0]  # the first part's middle, mm from the board's top-left corner; left out: the
//!                     # grid is centred on the board (at the size the intent gives)
//! rotation = 0        # every part turned this much, degrees
//! [[grid.each]]       # a part that goes with each: its place from that part's middle
//! parts = "R{}"
//! at = [0.0, 3.0]
//!
//! [[keyboard]]        # a grid in a keyboard's words: switches and their parts where a key layout puts them
//! layout = "pad.json" # a KLE layout beside this file; or rows = 2 and cols = 3
//! pitch = 19.05       # mm a key unit
//! origin = [2.0, 2.0] # the layout's top-left corner, mm from the board's
//! switches = "SW{}"   # {}: the key's number in the layout's order, from `start` (1)
//! [[keyboard.each]]   # a part of every key: its place from the key's centre, turned with the key
//! parts = "D{}"
//! at = [0.0, 5.05]
//! rotation = 0
//!
//! [[facing]]          # this side of each part (as drawn in its footprint) faces out, on whichever edge suits
//! parts = ["BT1"]     # (a battery clip's opening, a cable connector's mouth)
//! side = "left"
//! edge = "bottom"     # on this edge of the board and no other (left out: whichever suits)
//! overhang = 0.0      # mm its courtyard may hang past the edge (else as on the input at an edge, or flush)
//!
//! [[group]]           # move together, keeping their layout
//! name = "buck"
//! parts = ["U3", "C13", "L1"]
//!
//! [[edge]]            # on an edge, as far from it as on the input, sliding along it
//! side = "bottom"     # top, bottom, left, right
//! parts = ["J1", "J2"]
//! overhang = 0.5      # mm the courtyard hangs past the edge (else as on the input; flush if off-board)
//!
//! [[near]]            # a pad of the part within `within` mm of that pad (centres); a number that
//!                     # names several pads (a pin and its tab): of the nearest of them
//! part = "C6"
//! to = "U2.5"
//! within = 2.0
//!
//! [[apart]]           # these parts at least this far from those, courtyard to courtyard (a sensor
//! parts = ["U3"]      # away from what warms it); with no `from`, the parts from each other
//! from = ["U2", "U1"] # (LEDs not in a cluster)
//! at_least = 10.0
//!
//! [[no_pour]]         # no pour under these parts (a sensor that wants no copper under it but
//! parts = ["U4"]      # its pads): a keep-out for pours over the courtyard, which goes with the part
//! margin = 0.5        # mm past the courtyard (default 0); layers = ["B.Cu"] for some layers only
//!
//! [[label]]           # a word on the silkscreen beside a part (a connector's pins are labelled
//! part = "SW1"        # with their nets' names without asking)
//! text = "RESET"
//!
//! [[rotations]]       # the rotations a part may take (default 0, 90, 180, 270)
//! parts = ["C1"]
//! allow = [270]
//!
//! [[current]]         # what these nets carry, for the review's track widths
//! nets = ["+9V", "MOTOR_*"]
//! amps = 1.5
//!
//! [review]
//! decap_within = 3.0  # mm, a small decoupling cap to the IC pin it serves
//! copper_oz = 1.0     # outer copper weight
//! temp_rise = 10.0    # deg C a track may warm at its current (IPC-2221)
//! rails = ["VMOT"]    # supply rails whose names do not say so
//!
//! [[accept]]          # a finding of the circuit review (`plumb review`) that is meant
//! rule = "open_drain_pull_up"
//! at = "U1.1"         # the pin or net, as the review names it
//! reason = "pulled up inside the microcontroller"
//!
//! [fab]               # who will make it: their limits are a floor on the rules
//! maker = "jlcpcb"    # jlcpcb, pcbway, oshpark, aisler-hasl, aisler-enig, eurocircuits, seeed
//!
//! [limits]            # the board's own minimums, mm: a floor on the rules as a maker's are (with a
//! min_track_width = 0.15            # maker named too, the larger of the two). Any of these; KiCad's
//! min_clearance = 0.15              # board setup takes them, so the router and the DRC both work to
//! min_via_diameter = 0.5            # them, and a net class under one is raised to it
//! min_through_hole_diameter = 0.3
//! min_via_annular_width = 0.1       # the least ring: what --via-shrink may shrink a via to
//! min_hole_clearance = 0.25
//! min_hole_to_hole = 0.25
//! min_copper_edge_clearance = 0.3
//! min_text_height = 0.8
//! min_text_thickness = 0.1
//!
//! # for a board built from a circuit (`build`, or `place` given a netlist):
//! # [board] width and height are then needed, layers (default 2) too
//! [[pour]]
//! net = "GND"
//! layers = ["B.Cu"]
//!
//! [[netclass]]        # sizes in mm; the Default class is "Default"
//! name = "Power"
//! nets = ["+12V", "VM*"]
//! track_width = 0.6
//! clearance = 0.2
//! ```

use serde::{Deserialize, Serialize};

#[derive(Deserialize, Default, Clone)]
#[serde(deny_unknown_fields)]
pub struct Constraints {
    #[serde(default)]
    pub board: BoardSize,
    #[serde(default)]
    pub fixed: Vec<Parts>,
    #[serde(default)]
    pub corner: Vec<Corner>,
    /// Parts given their places outright (`At`): moved there and fixed (`keyboard::apply`).
    #[serde(default)]
    pub at: Vec<At>,
    /// Parts on the back: `build` puts them there; `place` checks a board has
    /// them there (it never turns a part over).
    #[serde(default)]
    pub back: Vec<Parts>,
    /// Key layouts: switches and the parts beside each put where the layout
    /// says, and held there (`keyboard.rs`).
    #[serde(default)]
    pub keyboard: Vec<Keyboard>,
    /// Parts on a regular layout (`Grid`): put there and held, as a keyboard's are.
    #[serde(default)]
    pub grid: Vec<Grid>,
    #[serde(default)]
    pub facing: Vec<Facing>,
    #[serde(default)]
    pub group: Vec<Group>,
    #[serde(default)]
    pub edge: Vec<Edge>,
    #[serde(default)]
    pub near: Vec<Near>,
    /// Parts kept at least a distance apart (`Apart`).
    #[serde(default)]
    pub apart: Vec<Apart>,
    /// Words written on the silkscreen beside a part (`Label`).
    #[serde(default)]
    pub label: Vec<Label>,
    /// Parts no pour may lie under (`NoPour`).
    #[serde(default)]
    pub no_pour: Vec<NoPour>,
    #[serde(default)]
    pub rotations: Vec<Rotations>,
    #[serde(default)]
    pub current: Vec<Current>,
    /// Findings of the circuit review that were looked at and are meant
    /// (`audit.rs`): each named by its rule and where, with the reason.
    #[serde(default)]
    pub accept: Vec<Accept>,
    #[serde(default)]
    pub review: ReviewLimits,
    #[serde(default)]
    pub fab: Option<Fab>,
    #[serde(default)]
    pub limits: Option<Limits>,
    /// For a board built from a circuit: pours and net classes. Read by
    /// tools/kicad_build.py; here only checked.
    #[serde(default)]
    #[allow(dead_code)]
    pub pour: Vec<Pour>,
    #[serde(default)]
    #[allow(dead_code)]
    pub netclass: Vec<NetClass>,
}

/// A pour drawn over the whole board on these layers ("F.Cu", "B.Cu",
/// "In1.Cu", ...).
#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
pub struct Pour {
    pub net: String,
    pub layers: Vec<String>,
    /// How pads meet it: "solid", "thermal", or "tht_thermal" (the default:
    /// surface pads solid, through-hole pads on spokes).
    pub connect: Option<String>,
    /// Its clearance to other copper, mm (default: the Default class's).
    pub clearance: Option<f64>,
}

/// A net class: the nets it takes (names, wildcards allowed) and its sizes
/// in mm; what it leaves out is the Default class's.
#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
pub struct NetClass {
    pub name: String,
    #[serde(default)]
    pub nets: Vec<String>,
    pub track_width: Option<f64>,
    pub clearance: Option<f64>,
    pub via_diameter: Option<f64>,
    pub via_drill: Option<f64>,
}

/// Who will make the board: their published limits become a floor on the
/// board's rules (`tools/fab_presets.json`, `tools/kicad_fab.py`).
#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Fab {
    pub maker: String,
}

/// The board's own minimums, mm: a floor on its rules, applied as a maker's
/// published limits are (`tools/kicad_fab.py`): written into KiCad's board
/// setup, never lowering what is there. The names are KiCad's own (the
/// project file's board-setup rules).
#[derive(Deserialize, Serialize, Clone, Default)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_track_width: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_clearance: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_via_diameter: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_through_hole_diameter: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_via_annular_width: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_hole_clearance: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_hole_to_hole: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_copper_edge_clearance: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_text_height: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_text_thickness: Option<f64>,
}

impl Limits {
    /// Each limit given, by its name.
    pub fn given(&self) -> Vec<(String, f64)> {
        let v = serde_json::to_value(self).unwrap_or_default();
        v.as_object().map(|o| o.iter().filter_map(|(k, x)| Some((k.clone(), x.as_f64()?))).collect()).unwrap_or_default()
    }
}

/// A finding of the circuit review that is meant.
#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Accept {
    pub rule: String,
    /// The pin (`U1.1`) or net the finding is at, as the review gives it.
    pub at: String,
    pub reason: String,
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Current {
    pub nets: Vec<String>,
    pub amps: f64,
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct ReviewLimits {
    #[serde(default = "decap_within")]
    pub decap_within: f64,
    #[serde(default = "one")]
    pub copper_oz: f64,
    #[serde(default = "temp_rise")]
    pub temp_rise: f64,
    /// Supply rails whose names do not say so (the review knows +3V3, VCC, 5V, ...).
    #[serde(default)]
    pub rails: Vec<String>,
}

impl Default for ReviewLimits {
    fn default() -> Self {
        ReviewLimits { decap_within: decap_within(), copper_oz: 1.0, temp_rise: temp_rise(), rails: Vec::new() }
    }
}

fn decap_within() -> f64 {
    3.0
}

fn temp_rise() -> f64 {
    10.0
}

#[derive(Deserialize, Default, Clone)]
#[serde(deny_unknown_fields)]
pub struct BoardSize {
    pub width: Option<f64>,
    pub height: Option<f64>,
    #[serde(default)]
    pub shrink: bool,
    #[serde(default = "one")]
    pub step: f64,
    #[serde(default)]
    pub min_width: f64,
    #[serde(default)]
    pub min_height: f64,
    /// Every pour one piece joined by vias and plated pads, not through
    /// tracks: a size counts as done only then (KiCad counts a pour joined
    /// through a track as connected; some boards do not).
    #[serde(default)]
    pub whole_pours: bool,
    /// A breakaway tab (outline beyond the body's bottom or right edge, with
    /// its parts) stays where it is along its edge; by default it may slide
    /// along it.
    #[serde(default)]
    pub tabs_fixed: bool,
    /// Copper layers, for a board built from a circuit (`build`); default 2.
    /// Read by tools/kicad_build.py; here only checked.
    #[allow(dead_code)]
    pub layers: Option<usize>,
    /// Whether each connector's pins are labelled on the silkscreen with their nets' names
    /// where the silkscreen is tidied (`place`, or `--silk`). Left out: yes.
    pub labels: Option<bool>,
}

fn one() -> f64 {
    1.0
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Keyboard {
    /// A KLE layout file (keyboard-layout-editor.com's JSON), beside the intent file.
    pub layout: Option<String>,
    /// Or a plain grid.
    pub rows: Option<usize>,
    pub cols: Option<usize>,
    /// mm a key unit (19.05: Cherry MX and most others).
    #[serde(default = "key_pitch")]
    pub pitch: f64,
    /// Where the layout's top-left corner is, mm from the board's.
    #[serde(default)]
    pub origin: [f64; 2],
    /// The switches' references, {} the key's number in the layout's order: "SW{}".
    pub switches: String,
    /// The first key's number.
    #[serde(default = "first_key")]
    pub start: usize,
    /// Every switch turned this much more, degrees.
    #[serde(default)]
    pub rotation: f64,
    /// Parts that belong to each key.
    #[serde(default)]
    pub each: Vec<KeyPart>,
}

fn key_pitch() -> f64 {
    19.05
}

fn first_key() -> usize {
    1
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct KeyPart {
    /// Their references, numbered as the switches: "D{}".
    pub parts: String,
    /// Where each stands from its key's centre, mm, in the key's own frame
    /// (turned with a turned key).
    pub at: [f64; 2],
    #[serde(default)]
    pub rotation: f64,
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Parts {
    pub parts: Vec<String>,
}

/// Parts held to the board's corners.
#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Corner {
    pub parts: Vec<String>,
    /// Which corner each part takes, in the parts' order: "top-left", "top-right",
    /// "bottom-left", "bottom-right". Left out: a part on the board keeps the corner it is
    /// nearest; parts off it take the corners nobody named, in that order.
    #[serde(default)]
    pub corners: Option<Vec<String>>,
}

/// Parts on a regular layout: rows and columns at a pitch, or the places of a layout file,
/// each part's middle on its place. `[[keyboard]]` is the same thing in a keyboard's words.
#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Grid {
    pub parts: Names,
    /// The first part's number, for a pattern.
    #[serde(default = "first_key")]
    pub start: usize,
    pub rows: Option<usize>,
    pub cols: Option<usize>,
    /// A KLE layout file beside the intent file, in place of rows and cols: its keys are the places.
    pub layout: Option<String>,
    /// mm from one part's middle to the next: across and down, or one number for both (a layout
    /// file: mm a unit).
    pub pitch: Pitch,
    /// The first part's middle, mm from the board's top-left corner. Left out: the grid is
    /// centred on the board.
    pub first: Option<[f64; 2]>,
    /// Every part turned this much, degrees.
    #[serde(default)]
    pub rotation: f64,
    #[serde(default)]
    pub each: Vec<GridPart>,
}

/// Parts by a pattern with their number in it ("D{}"), or one by one.
#[derive(Deserialize, Clone)]
#[serde(untagged)]
pub enum Names {
    Pattern(String),
    List(Vec<String>),
}

impl Names {
    /// The `n` parts, the pattern's numbered from `start`.
    pub fn of(&self, start: usize, n: usize) -> Result<Vec<String>, String> {
        match self {
            Names::Pattern(p) if p.contains("{}") => Ok((0..n).map(|i| p.replace("{}", &(start + i).to_string())).collect()),
            Names::Pattern(p) => Err(format!("parts = \"{p}\" has no {{}} for the part's number (a list names them one by one)")),
            Names::List(l) if l.len() == n => Ok(l.clone()),
            Names::List(l) => Err(format!("{} parts are named for {n} places", l.len())),
        }
    }
}

/// A grid's pitch: one number for both ways, or across and down.
#[derive(Deserialize, Clone, Copy)]
#[serde(untagged)]
pub enum Pitch {
    Both(f64),
    Each([f64; 2]),
}

impl Pitch {
    pub fn across_down(&self) -> [f64; 2] {
        match *self {
            Pitch::Both(p) => [p, p],
            Pitch::Each(p) => p,
        }
    }
}

/// A part that goes with each part of a grid: where it stands from that part's middle (turned
/// with it, where a layout turns it).
#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct GridPart {
    pub parts: Names,
    pub at: [f64; 2],
    #[serde(default)]
    pub rotation: f64,
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Group {
    /// For the reader of the file; the placement does not use it.
    #[serde(default)]
    #[allow(dead_code)]
    pub name: String,
    pub parts: Vec<String>,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Top,
    Bottom,
    Left,
    Right,
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Edge {
    pub side: Side,
    pub parts: Vec<String>,
    /// How far (mm) the courtyard hangs past the edge: a module's antenna
    /// keep-out, a connector's mouth. Left out: as on the input board, or
    /// flush for a part the input left off the board.
    pub overhang: Option<f64>,
}

/// Parts with a side that must face out of the board (a battery clip's
/// opening, a cable connector's mouth), on whichever edge suits.
#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Facing {
    pub parts: Vec<String>,
    /// The part's own side, as drawn in its footprint (rotation 0).
    pub side: Side,
    /// How far (mm) its courtyard may hang past the edge (else as on the
    /// input if it stands at an edge facing out there, or flush).
    pub overhang: Option<f64>,
    /// The one edge of the board it faces out on. Left out: whichever suits.
    pub edge: Option<Side>,
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Near {
    pub part: String,
    pub to: String,
    pub within: f64,
}

/// A part's place, given outright: the middle of its courtyard, mm from the board's top-left
/// corner, and its rotation (none: as it is).
#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct At {
    pub part: String,
    pub x: f64,
    pub y: f64,
    pub rotation: Option<f64>,
}

/// Parts kept apart: each of `parts` at least `at_least` mm from each of `from`, measured
/// between their courtyards' boxes; with no `from`, each of `parts` from every other of them.
#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Apart {
    pub parts: Vec<String>,
    #[serde(default)]
    pub from: Vec<String>,
    pub at_least: f64,
}

/// A word or two on the silkscreen beside a part: RESET by a button, ON by a switch, DRY by an
/// LED. A board nobody labelled is one whose buttons its user has to look up; agents made
/// text-only footprints to say them (2026-12-06). A connector's pins are labelled without asking
/// (`[board] labels`); this is for the parts whose meaning no net's name gives.
#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Label {
    pub part: String,
    pub text: String,
}

/// No pour under these parts: a keep-out for pours over each part's courtyard, on every copper
/// layer or those named, that goes where the part goes. A humidity sensor whose maker asks for no
/// copper under it but its pads; a part that must not take the heat a ground pour carries. The
/// knowledge that a part wants it is its datasheet's, and whoever read it says so here: four
/// rounds of agents had no way to (a sensor with the ground pour under it, 2026-12-06). A board
/// built from a circuit only: on a board that is there already, draw the keep-out in KiCad.
#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct NoPour {
    pub parts: Vec<String>,
    /// mm past the courtyard (default 0).
    #[serde(default)]
    pub margin: f64,
    /// The copper layers it holds on (default: all). (Read by the builder, from the file.)
    #[serde(default)]
    #[allow(dead_code)]
    pub layers: Vec<String>,
}

/// The most letters a `[[label]]` may have: it is a word beside a part, not a sentence.
pub const LABEL_MOST: usize = 16;

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Rotations {
    pub parts: Vec<String>,
    pub allow: Vec<f64>,
}

impl Constraints {
    pub fn parse(text: &str) -> Result<Constraints, String> {
        let c: Constraints = toml::from_str(text).map_err(|e| e.to_string())?;
        // a limit is a size: a negative one, or one of metres, is a slip of the hand
        for (name, v) in c.limits.iter().flat_map(|l| l.given()) {
            if !(v.is_finite() && (0.0..=10.0).contains(&v)) {
                return Err(format!("[limits] {name} = {v}: a size in mm, from 0 to 10"));
            }
        }
        for b in &c.no_pour {
            if !(b.margin.is_finite() && (0.0..=20.0).contains(&b.margin)) {
                return Err(format!("[[no_pour]] margin = {}: mm past the courtyard, from 0 to 20", b.margin));
            }
        }
        for l in &c.label {
            let n = l.text.chars().count();
            if n == 0 || n > LABEL_MOST || l.text.chars().any(|ch| ch.is_control() || ch == '"' || ch == '\\') {
                return Err(format!("[[label]] for {}: text = {:?} is not a word or two of at most {LABEL_MOST} letters", l.part, l.text));
            }
        }
        Ok(c)
    }

    /// Is there a floor to put under the board's rules: a maker's limits, or its own?
    pub fn has_limits(&self) -> bool {
        self.fab.is_some() || self.limits.as_ref().map(|l| !l.given().is_empty()).unwrap_or(false)
    }
}
