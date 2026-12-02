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
//! shrink = true       # then smaller, `step` mm at a time, while it routes clean
//! step = 1.0
//! min_width = 20
//! min_height = 20
//! whole_pours = true  # done only with every pour one piece by vias and pads
//! tabs_fixed = false  # a breakaway tab beyond the bottom or right edge may slide along it
//!
//! [[fixed]]           # exactly where they are on the input board
//! parts = ["J10", "J11"]
//!
//! [[corner]]          # each as far from its two nearest edges as on the input:
//! parts = ["H1", "H2", "H3", "H4"]   # mounting holes ride the corners as the board shrinks
//!                     # (a part off the board on the input: flush in the corners, listed TL, TR, BL, BR)
//!
//! [[back]]            # on the back of the board: a board built from a circuit gets them there (flipped
//! parts = ["C30"]     # left to right); on a board, they must already be (placing never turns a part over)
//!
//! [[facing]]          # this side of each part (as drawn in its footprint) faces out, on whichever edge suits
//! parts = ["BT1"]     # (a battery clip's opening, a cable connector's mouth)
//! side = "left"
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
//! [[near]]            # a pad of the part within `within` mm of that pad (centres)
//! part = "C6"
//! to = "U2.5"
//! within = 2.0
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
//! [fab]               # who will make it: their limits are a floor on the rules
//! maker = "jlcpcb"    # jlcpcb, pcbway, oshpark, aisler-hasl, aisler-enig, eurocircuits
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

use serde::Deserialize;

#[derive(Deserialize, Default, Clone)]
#[serde(deny_unknown_fields)]
pub struct Constraints {
    #[serde(default)]
    pub board: BoardSize,
    #[serde(default)]
    pub fixed: Vec<Parts>,
    #[serde(default)]
    pub corner: Vec<Parts>,
    /// Parts on the back: `build` puts them there; `place` checks a board has
    /// them there (it never turns a part over).
    #[serde(default)]
    pub back: Vec<Parts>,
    #[serde(default)]
    pub facing: Vec<Facing>,
    #[serde(default)]
    pub group: Vec<Group>,
    #[serde(default)]
    pub edge: Vec<Edge>,
    #[serde(default)]
    pub near: Vec<Near>,
    #[serde(default)]
    pub rotations: Vec<Rotations>,
    #[serde(default)]
    pub current: Vec<Current>,
    #[serde(default)]
    pub review: ReviewLimits,
    #[serde(default)]
    pub fab: Option<Fab>,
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
}

fn one() -> f64 {
    1.0
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Parts {
    pub parts: Vec<String>,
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
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Near {
    pub part: String,
    pub to: String,
    pub within: f64,
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Rotations {
    pub parts: Vec<String>,
    pub allow: Vec<f64>,
}

impl Constraints {
    pub fn parse(text: &str) -> Result<Constraints, String> {
        toml::from_str(text).map_err(|e| e.to_string())
    }
}
