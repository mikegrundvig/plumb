//! What the design rules ask between any two things on the board.
//!
//! tools/kicad_export.py works the answers out (net classes, pad overrides
//! and the board's custom rule file) and writes them per fixed object and
//! per net class; this module hands them to the rasters. A board file
//! without them (an old export, a test) gets the plain net-class rules.

use crate::model::*;
use std::collections::HashMap;

#[derive(Clone)]
pub struct Rulebook {
    /// Net class name -> index into every per-class list below.
    pub ids: HashMap<String, usize>,
    pub classes: Vec<Class>,
    /// What a routed track of each class keeps from other things, and a via.
    pub track: Vec<ObjRules>,
    pub via: Vec<ObjRules>,
    /// Copper to board edge, for a track and a via of each class.
    pub edge_track: Vec<f64>,
    pub edge_via: Vec<f64>,
    hole_clearance: f64,
    hole_to_hole: f64,
}

impl Rulebook {
    pub fn new(board: &Board) -> Rulebook {
        let mut names = board.class_order.clone();
        if names.is_empty() {
            names = board.classes.keys().cloned().collect();
            names.sort();
        }
        let classes: Vec<Class> = names.iter().map(|n| board.classes[n]).collect();
        let n = classes.len();
        let mut book = Rulebook {
            ids: names.iter().enumerate().map(|(k, name)| (name.clone(), k)).collect(),
            classes,
            track: Vec::new(),
            via: Vec::new(),
            edge_track: board.edge.as_ref().map(|e| e.track.clone()).unwrap_or(vec![board.edge_clearance; n]),
            edge_via: board.edge.as_ref().map(|e| e.via.clone()).unwrap_or(vec![board.edge_clearance; n]),
            hole_clearance: board.hole_clearance,
            hole_to_hole: board.hole_to_hole,
        };
        for (k, name) in names.iter().enumerate() {
            let own = book.classes[k].clearance;
            let given = board.class_rules.get(name);
            book.track.push(given.map(|r| r.track.clone()).unwrap_or_else(|| book.plain(own)));
            book.via.push(given.map(|r| r.via.clone()).unwrap_or_else(|| book.plain(own)));
        }
        book
    }

    /// The class index of a net.
    pub fn class_of(&self, board: &Board, net: usize) -> usize {
        self.ids[&board.nets[net].class]
    }

    /// The rules of something whose own clearance is `own` and that no
    /// custom rule mentions: the larger of the two classes' clearances, and
    /// the board's hole rules.
    pub fn plain(&self, own: f64) -> ObjRules {
        let clr: Vec<f64> = self.classes.iter().map(|c| c.clearance.max(own)).collect();
        let hole = vec![self.hole_clearance; self.classes.len()];
        ObjRules {
            clr: ByItem { track: clr.clone(), via: clr.clone(), zone: clr },
            hole: ByItem { track: hole.clone(), via: hole.clone(), zone: hole },
            h2h: vec![self.hole_to_hole; self.classes.len()],
            own_via: 0.0,
            own_hole_via: 0.0,
        }
    }

    /// The rules of a fixed thing: what the export gave it, else plain.
    pub fn of(&self, given: &Option<ObjRules>, own: f64) -> ObjRules {
        given.clone().unwrap_or_else(|| self.plain(own))
    }
}
