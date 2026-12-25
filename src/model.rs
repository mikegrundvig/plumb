//! The board as tools/kicad_export.py writes it, and the result as
//! tools/kicad_import.py reads it.

use crate::geom::P;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Deserialize, Serialize, Clone)]
pub struct Board {
    pub layers: usize,
    pub outline: Vec<Vec<P>>,
    pub edge_clearance: f64,
    pub hole_clearance: f64,
    pub hole_to_hole: f64,
    /// The least drilled hole the board allows (KiCad's minimum through hole: the maker's, where
    /// one is named). 0 from an old export: nothing is asked.
    #[serde(default)]
    pub min_hole: f64,
    pub min_track: f64,
    pub classes: HashMap<String, Class>,
    pub nets: Vec<Net>,
    pub pads: Vec<Pad>,
    pub tracks: Vec<InTrack>,
    pub vias: Vec<InVia>,
    pub keepouts: Vec<Keepout>,
    #[serde(default)]
    pub zones: Vec<Zone>,
    /// The net classes in the order every per-class list uses.
    #[serde(default)]
    pub class_order: Vec<String>,
    /// What a routed track and via of each class keep from other things.
    #[serde(default)]
    pub class_rules: HashMap<String, ClassRules>,
    /// Copper to board edge per class.
    #[serde(default)]
    pub edge: Option<EdgeRules>,
    /// Custom rules the export could not read: named in the result.
    #[serde(default)]
    pub ignored_rules: Vec<String>,
    /// Differential pairs, as two net indices each.
    #[serde(default)]
    pub pairs: Vec<[usize; 2]>,
    /// How the per-class rule lists are laid out: a value per class, then
    /// per copper layer, then per kind of place (which of `regions` hold
    /// there). 1 and 1 when a list has just a value per class.
    #[serde(default = "one")]
    pub rule_layers: usize,
    #[serde(default = "one")]
    pub rule_places: usize,
    /// The areas the rules test for; at each cell each has an answer: 0 no,
    /// 1 yes, 2 on the edge.
    #[serde(default)]
    pub regions: Vec<Region>,
    /// The kinds of place: each a list of answers, one per region; a cell's
    /// place is its index here. Empty (an old export, a test): place = sum
    /// of answer * 3^k.
    #[serde(default)]
    pub places: Vec<Vec<u8>>,
    /// How near an area's outline counts as "on the edge", mm; absent =
    /// the widest track or via's half size plus a cell.
    #[serde(default)]
    pub region_reach: Option<f64>,
    /// Where a rule forbids a track, a via or a pour of each class.
    #[serde(default)]
    pub disallow: Option<Disallow>,
    /// Nets a skew rule ties together (other than differential pairs).
    #[serde(default)]
    pub skew_groups: Vec<SkewGroup>,
    /// The height of the stack between each two copper layers, as KiCad
    /// counts it into a via's length; empty = vias add nothing.
    #[serde(default)]
    pub layer_distance: Vec<Vec<f64>>,
    /// Per rule group whose track or via size is not the same everywhere:
    /// the sizes by layer and place.
    #[serde(default)]
    pub sizes: HashMap<String, Sizes>,
    /// Spokes a thermal pad must keep (the board's setting); 0 = not checked.
    #[serde(default)]
    pub min_spokes: usize,
    /// Drawings and text on copper layers: copper of no net.
    #[serde(default)]
    pub graphics: Vec<Graphic>,
    /// Drawings on other layers that a rule asks vias to keep clear of.
    #[serde(default)]
    pub via_graphics: Vec<ViaGraphic>,
    /// Openings drawn in the solder mask, by side (0 = front, the last
    /// copper layer = back): no track or via goes under one.
    #[serde(default)]
    pub mask_openings: Vec<MaskOpening>,
    /// The footprints, for a placement (`place`).
    #[serde(default)]
    pub footprints: Vec<Footprint>,
}

/// A footprint as placed: its origin, rotation (degrees, KiCad's sense),
/// side (the copper layer it sits on), whether it is locked, and its
/// courtyard polygons (absolute).
#[derive(Deserialize, Serialize, Clone)]
pub struct Footprint {
    #[serde(rename = "ref")]
    pub reference: String,
    pub at: P,
    pub rot: f64,
    pub side: usize,
    #[serde(default)]
    pub locked: bool,
    #[serde(default)]
    pub courtyard: Vec<Vec<P>>,
    /// What it draws on the courtyard layer of the side it is not on (a socket on the back whose
    /// switch stands on the front); most parts draw none.
    #[serde(default)]
    pub courtyard_other: Vec<Vec<P>>,
    /// The box round its body as the fabrication layer draws it, [x0, y0, x1, y1] where it
    /// stands; none drawn: None.
    #[serde(default)]
    pub body: Option<[f64; 4]>,
}

#[derive(Deserialize, Serialize, Clone)]
pub struct MaskOpening {
    pub side: usize,
    pub polys: Vec<Vec<P>>,
    /// The footprint it belongs to, if any (it moves with it).
    #[serde(default)]
    pub owner: Option<String>,
}

/// Sizes by layer, then place (index = layer * places + place): the track
/// width a rule sets there with the narrowest and widest it allows, and the
/// via's diameter and drill.
#[derive(Deserialize, Serialize, Clone, Default)]
pub struct Sizes {
    /// The gap a differential pair keeps, per layer (empty = the class's).
    #[serde(default)]
    pub pair_gap: Vec<f64>,
    pub track: Vec<f64>,
    pub min: Vec<f64>,
    pub max: Vec<f64>,
    pub via_d: Vec<f64>,
    pub via_drill: Vec<f64>,
}

/// The width a track takes at one place: its nominal width (the class width,
/// or a narrower fallback) bent to what the rules say there. `idx` is the
/// place's index into the size lists.
pub fn sized_width(sizes: Option<&Sizes>, class_track: f64, nominal: f64, idx: usize) -> f64 {
    let Some(s) = sizes.filter(|s| !s.track.is_empty()) else { return nominal };
    if nominal >= class_track - 1e-9 {
        return s.track[idx];
    }
    s.track[idx].min(nominal.max(s.min[idx])).min(s.max[idx])
}

#[derive(Deserialize, Serialize, Clone)]
pub struct Graphic {
    pub layer: usize,
    pub polys: Vec<Vec<P>>,
    #[serde(default)]
    pub rules: Option<ObjRules>,
    #[serde(default)]
    pub owner: Option<String>,
}

#[derive(Deserialize, Serialize, Clone)]
pub struct ViaGraphic {
    /// The copper layer on its side of the board: a via that reaches that
    /// layer goes through the drawing's layer too.
    pub side: usize,
    pub polys: Vec<Vec<P>>,
    /// How far a via of each class keeps its copper away, and its hole
    /// (rule lists).
    pub via_gap: Vec<f64>,
    pub via_hole_gap: Vec<f64>,
    #[serde(default)]
    pub owner: Option<String>,
}

fn one() -> usize {
    1
}

#[derive(Deserialize, Serialize, Clone)]
pub struct Region {
    /// Polygons per copper layer (layer index as text).
    pub polys: HashMap<String, Vec<Vec<P>>>,
    /// True if the test is "wholly inside", false if "touches".
    pub enclosed: bool,
}

#[derive(Deserialize, Serialize, Clone)]
pub struct Disallow {
    pub track: Vec<bool>,
    pub via: Vec<bool>,
    pub zone: Vec<bool>,
}

#[derive(Deserialize, Serialize, Clone)]
pub struct SkewGroup {
    pub max: f64,
    pub nets: Vec<usize>,
}

/// A value per kind of thing it is measured to, each a list by net class.
#[derive(Deserialize, Serialize, Clone, Default)]
pub struct ByItem {
    pub track: Vec<f64>,
    pub via: Vec<f64>,
    pub zone: Vec<f64>,
}

/// What one thing asks of a track, via or pour of each net class: copper
/// clearance, clearance to its hole, and hole to a via's hole.
#[derive(Deserialize, Serialize, Clone, Default)]
pub struct ObjRules {
    pub clr: ByItem,
    pub hole: ByItem,
    pub h2h: Vec<f64>,
    /// What a rule asks between this and a via of its own net: copper to
    /// copper, and hole to copper. 0 = nothing (the usual case).
    #[serde(default)]
    pub own_via: f64,
    #[serde(default)]
    pub own_hole_via: f64,
}

#[derive(Deserialize, Serialize, Clone)]
pub struct ClassRules {
    pub track: ObjRules,
    pub via: ObjRules,
}

#[derive(Deserialize, Serialize, Clone)]
pub struct EdgeRules {
    pub track: Vec<f64>,
    pub via: Vec<f64>,
}

#[derive(Deserialize, Serialize, Clone, Copy)]
pub struct Class {
    pub track: f64,
    pub clearance: f64,
    pub via_d: f64,
    pub via_drill: f64,
    /// The gap between the two tracks of a differential pair, if set.
    #[serde(default)]
    pub pair_gap: Option<f64>,
    /// The width of each track of a differential pair where the two run
    /// together, if set.
    #[serde(default)]
    pub pair_width: Option<f64>,
    /// The narrowest track a rule allows this class, if one says.
    #[serde(default)]
    pub min_track: Option<f64>,
    /// The smallest via the board's setup or a rule allows this class, and the least ring
    /// asked round a via's hole, where the export says: what a via shrunk to fit may not go
    /// under (`setup::smaller_vias`).
    #[serde(default)]
    pub min_via: Option<f64>,
    #[serde(default)]
    pub min_ring: Option<f64>,
}

#[derive(Deserialize, Serialize, Clone)]
pub struct Net {
    pub name: String,
    /// The rule group it routes as (a net class, or part of one that some
    /// rule singles out).
    pub class: String,
    /// Its KiCad net class, when that differs from the group's name.
    #[serde(default)]
    pub net_class: Option<String>,
    pub pour: bool,
    /// The narrowest track its current allows (an intent file's [[current]],
    /// set by the CLI): it necks only close by its pads, and never below this
    /// along the run.
    #[serde(default)]
    pub carry: Option<f64>,
    /// The smallest via drill its current allows (set with `carry`): the
    /// router drills its vias at least this (`review::via_for`).
    #[serde(default)]
    pub carry_drill: Option<f64>,
    /// Length rules: shortest and longest it may be, and the most it may
    /// differ from its differential partner.
    #[serde(default)]
    pub length_min: Option<f64>,
    #[serde(default)]
    pub length_max: Option<f64>,
    /// The length a rule would like it to have.
    #[serde(default)]
    pub length_opt: Option<f64>,
    #[serde(default)]
    pub skew_max: Option<f64>,
    /// The most vias a rule lets it have, the ones already on the board
    /// counted in.
    #[serde(default)]
    pub via_max: Option<usize>,
    /// The sharpest angle a rule allows between two of its tracks that meet
    /// (180 = straight on, 90 = a square corner).
    #[serde(default)]
    pub angle_min: Option<f64>,
    /// The shortest and longest any single track of it may be, by a rule.
    #[serde(default)]
    pub segment_min: Option<f64>,
    #[serde(default)]
    pub segment_max: Option<f64>,
}

#[derive(Deserialize, Serialize, Clone)]
pub struct Pad {
    pub net: Option<usize>,
    /// Its footprint's reference and its own number ("U1", "3"), to name it.
    #[serde(default, rename = "ref")]
    pub reference: String,
    #[serde(default)]
    pub num: String,
    pub polys: HashMap<String, Vec<P>>,
    /// Its hole: centre and diameter; for a slot, the centre and the width.
    pub drill: Option<[f64; 3]>,
    /// A slot's two ends (the centres of its round ends): the hole is as
    /// wide as `drill` says all the way between them. None for a round hole.
    #[serde(default)]
    pub slot: Option<[P; 2]>,
    /// Whether its hole is plated (it joins the pad's layers). Unplated: a
    /// hole in the board and no more.
    #[serde(default = "yes")]
    pub plated: bool,
    #[serde(default)]
    pub at: Option<P>,
    /// How it meets a pour of its own net ("full", "thermal", "tht_thermal",
    /// "none"); absent = the zone decides.
    #[serde(default)]
    pub zone_connection: Option<String>,
    /// Direction of its first thermal spoke, degrees; the others are at 90.
    #[serde(default)]
    pub spoke_angle: f64,
    /// What the design rules ask around it; absent = its net class's.
    #[serde(default)]
    pub rules: Option<ObjRules>,
    /// Length inside the part from this pad to the die, which KiCad adds to
    /// the net's length.
    #[serde(default)]
    pub pad_to_die: f64,
    /// The layer of its footprint's side.
    #[serde(default)]
    pub side: usize,
    /// Its pin's electrical type where the board carries it ("input", "power_in", "passive").
    #[serde(default)]
    pub pin_type: Option<String>,
    /// A rule's thermal relief for this pad, over the zone's own.
    #[serde(default)]
    pub thermal_gap: Option<f64>,
    #[serde(default)]
    pub spoke_width: Option<f64>,
    /// Spokes it must keep where it meets its pour through a thermal relief.
    #[serde(default)]
    pub min_spokes: Option<usize>,
}

fn yes() -> bool {
    true
}

impl Pad {
    /// Whether copper of the pad's net is joined to the pad on this layer, as
    /// KiCad's connectivity has it: on every layer for a pad with a plated
    /// hole; for a pad with none (a surface pad, an edge connector's, an
    /// unplated hole with copper round it) on the first copper layer of its
    /// stack and no other, whatever copper it has there
    /// (connectivity_items.cpp: SMD, CONN and NPTH pads take the first layer).
    pub fn joins_on(&self, layer: usize) -> bool {
        if self.drill.is_some() && self.plated {
            return true;
        }
        self.polys.keys().filter_map(|k| k.parse::<usize>().ok()).min() == Some(layer)
    }
}

#[derive(Deserialize, Serialize, Clone)]
pub struct InTrack {
    pub net: Option<usize>,
    pub layer: usize,
    pub a: P,
    pub b: P,
    pub w: f64,
    #[serde(default)]
    pub rules: Option<ObjRules>,
}

#[derive(Deserialize, Serialize, Clone)]
pub struct InVia {
    pub net: Option<usize>,
    pub p: P,
    pub d: f64,
    pub drill: f64,
    /// First and last layer it joins; absent = a through via.
    #[serde(default)]
    pub layers: Option<[usize; 2]>,
    #[serde(default)]
    pub rules: Option<ObjRules>,
}

#[derive(Deserialize, Serialize, Clone)]
pub struct Keepout {
    pub layers: Vec<usize>,
    pub poly: Vec<P>,
    pub no_tracks: bool,
    pub no_vias: bool,
    #[serde(default)]
    pub no_fills: bool,
    /// The footprint it belongs to, if any (it moves with it).
    #[serde(default)]
    pub owner: Option<String>,
}

#[derive(Deserialize, Serialize, Clone)]
pub struct Zone {
    pub net: usize,
    pub layer: usize,
    pub clearance: f64,
    pub min_thickness: f64,
    #[serde(default)]
    pub pad_connection: Option<String>,
    #[serde(default)]
    pub thermal_gap: f64,
    #[serde(default)]
    pub spoke_width: f64,
    /// Where the zone is drawn; empty = the whole board.
    #[serde(default)]
    pub outline: Vec<P>,
    /// Every ring of its outline, cut-outs and further polygons included:
    /// a point is in the zone if it is inside an odd number of them. Empty
    /// = `outline` alone.
    #[serde(default)]
    pub rings: Vec<Vec<P>>,
}

impl Zone {
    /// Is this point inside the zone's outline?
    pub fn contains(&self, p: P) -> bool {
        if !self.rings.is_empty() {
            return self.rings.iter().filter(|r| crate::geom::in_poly(p, r)).count() % 2 == 1;
        }
        self.outline.is_empty() || crate::geom::in_poly(p, &self.outline)
    }
}

#[derive(Serialize)]
pub struct OutTrack {
    pub net: String,
    pub layer: usize,
    pub a: P,
    pub b: P,
    pub w: f64,
}

#[derive(Serialize)]
pub struct OutArc {
    pub net: String,
    pub layer: usize,
    pub start: P,
    pub mid: P,
    pub end: P,
    pub w: f64,
}

#[derive(Serialize)]
pub struct OutAngle {
    pub net: String,
    pub layer: usize,
    pub at: P,
    pub degrees: f64,
    /// At least one of the two tracks is the router's.
    pub ours: bool,
}

#[derive(Serialize)]
pub struct OutVia {
    pub net: String,
    pub p: P,
    pub d: f64,
    pub drill: f64,
    /// First and last layer it joins.
    pub layers: [usize; 2],
}

#[derive(Serialize)]
pub struct Output {
    /// The work the run did: steps of its searches. The same on any machine.
    pub work: u64,
    /// The run was stopped past its allowance of work (`tries.rs`): nothing else here means anything.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub stopped: bool,
    pub tracks: Vec<OutTrack>,
    pub vias: Vec<OutVia>,
    /// Rounded corners.
    pub arcs: Vec<OutArc>,
    /// Nets left with unconnected pads.
    pub failed: Vec<String>,
    /// Nets that could only be routed with narrow track away from their pads.
    pub narrowed: Vec<String>,
    /// Narrow track near pads, per net: mm of track below the class width.
    pub necks: Vec<Neck>,
    /// Stitch vias added to join pour islands.
    pub stitches: usize,
    /// Pour vias already on the board that the routing cut off from their
    /// pour: the importer removes them.
    pub dropped_vias: Vec<OutDropped>,
    /// Pour islands big enough to matter that no via could reach.
    pub unstitched_islands: usize,
    /// Those islands, each with where it is (`unstitched_islands` is how many).
    pub islands: Vec<OutIsland>,
    /// Connections still missing, as KiCad would count the gaps: for each
    /// net, its copper's separate pieces less one, the pour's pieces with
    /// copper in them included. 0 = complete.
    pub missing: usize,
    /// Rules the result may not meet by KiCad's judgement (the fill model and
    /// KiCad's fill can differ in the details): one line each.
    pub doubtful: Vec<String>,
    /// Custom rules that were not understood and so not followed.
    pub ignored_rules: Vec<String>,
    /// Nets left alone because the command line said to.
    pub skipped: Vec<String>,
    /// Every net with a length rule: how long it came out, and its bounds.
    pub lengths: Vec<Length>,
    /// The length of every net with copper, as KiCad's DRC would measure it.
    pub net_lengths: Vec<(String, f64)>,
    /// Every differential pair: how much of it runs side by side, and how
    /// far apart the two lengths are.
    pub pairs: Vec<Pair>,
    /// Pour nets the router could not get into one piece.
    pub split_pours: Vec<String>,
    /// Rules the result does not meet, one line each: named so nobody has
    /// to find out from the DRC.
    pub broken: Vec<String>,
    /// Every place two tracks of a net meet at less than its rule's angle,
    /// designed copper included (tools/shape_check.py compares with KiCad).
    pub sharp: Vec<OutAngle>,
    /// Every track (designed ones too) outside its net's segment length
    /// rule: its two ends.
    pub off_length: Vec<[P; 2]>,
    /// Why each missing connection is missing, for whoever places the
    /// parts to act on (src/why.rs).
    pub gaps: Vec<Gap>,
    /// Vias smaller than their class's, taken where the class's did not fit (`--via-shrink`).
    pub shrunk_vias: Vec<OutShrunk>,
    /// What there is to say about the run that is neither a fault nor a rule.
    pub notes: Vec<String>,
    /// Negotiation passes, and rounds of freeing boxed-in pour pads.
    pub iterations: usize,
    pub rounds: usize,
    pub seconds: f64,
    pub track_mm: f64,
}

/// A piece of a pour's fill that no via could join to the rest: whose, on which layer, about
/// where, how big, and why no via went in.
#[derive(Serialize, Clone)]
pub struct OutIsland {
    pub net: String,
    pub layer: usize,
    pub at: P,
    pub mm2: f64,
    pub why: String,
}

/// A via smaller than its class's: where, how big, and what the class asks.
#[derive(Serialize, Clone)]
pub struct OutShrunk {
    pub net: String,
    pub p: P,
    pub d: f64,
    pub class_d: f64,
}

/// One connection the router could not make, and why.
#[derive(Serialize)]
pub struct Gap {
    pub net: String,
    /// The pads on the piece of copper left apart ("U1.3"), and on the rest
    /// of the net it should join.
    pub from: Vec<String>,
    pub to: Vec<String>,
    /// "placement": no way through even with no other net on the board, so
    /// parts (or keep-outs, or the edge) must move or a layer be added;
    /// "congestion": a way exists, but other nets hold it; "missed": the
    /// finished board has a free way the run did not take.
    pub cause: String,
    /// Where it is stuck (placement), or the first place the way runs into
    /// another net (congestion), and on which copper layer.
    pub at: P,
    pub layer: usize,
    /// Congestion: the nets whose copper is on the way.
    pub through: Vec<String>,
    /// Placement: what hems the piece in: parts by reference, "keep-out",
    /// "board edge".
    pub hemmed_by: Vec<String>,
    /// Placement: parts that, moved this far, would leave a track room to
    /// pass beside the stuck copper (each gap judged on its own).
    pub moves: Vec<Move>,
    /// The same in one plain sentence.
    pub why: String,
}

/// Move a part by `by` (mm, board coordinates): the gap between its pad
/// `pad` and the stuck copper is `gap_mm`, and a track with its clearance on
/// both sides needs `need_mm`.
#[derive(Serialize)]
pub struct Move {
    pub part: String,
    pub pad: String,
    pub by: P,
    pub gap_mm: f64,
    pub need_mm: f64,
}

#[derive(Serialize)]
pub struct OutDropped {
    pub net: String,
    pub p: P,
}

#[derive(Serialize)]
pub struct Pair {
    pub nets: [String; 2],
    /// Share of the shorter net's routed length that runs at the pair's pitch
    /// beside the other, 0 to 1.
    pub side_by_side: f64,
    pub skew_mm: f64,
    pub skew_max: Option<f64>,
}

#[derive(Serialize)]
pub struct Length {
    pub net: String,
    pub mm: f64,
    pub min: Option<f64>,
    pub max: Option<f64>,
}

#[derive(Serialize)]
pub struct Neck {
    pub net: String,
    pub mm: f64,
    pub width: f64,
    /// The box the narrowed lengths lie in (x0, y0, x1, y1; mm, as the board has them).
    #[serde(default)]
    pub within: Option<[f64; 4]>,
}
