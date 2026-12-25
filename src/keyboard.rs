//! Parts put where the intent file says and held there: `[[grid]]` (parts
//! on rows and columns at a pitch, or on a layout file's places, with the
//! parts that go with each), `[[keyboard]]` (the same in a keyboard's
//! words: a key layout and a key pitch give every switch its place, and
//! each part that belongs to a key its place beside its switch), and
//! `[[at]]` (one part, exactly here). The rest of the board is placed
//! round them. Without this an agent designing a macro pad wrote its own
//! pcbnew script to put six switches on a grid (2026-12-01), and one
//! building a night light had no way to keep its LEDs out of a cluster
//! (2026-12-05).
//!
//! The KLE reader follows the format as keyboard-layout-editor.com
//! documents its "raw data": rows of key legends, with property objects
//! before a key that move the cursor (x, y), size the next key (w, h) or
//! turn what follows (r about rx, ry). Written here from that description.

use crate::constraints::{Constraints, Grid, Keyboard, Names, Parts};
use crate::geom::P;
use crate::model::Board;
use crate::place::{turn, Placer, Pose};
use serde_json::Value;
use std::path::Path;

/// A key: its centre in key units from the layout's top-left, and how far
/// it is turned, degrees clockwise as KLE gives it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Key {
    pub at: P,
    pub turned: f64,
}

/// The keys of a KLE layout, in the order the file lists them.
pub fn kle(text: &str) -> Result<Vec<Key>, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("not JSON: {e}"))?;
    let rows = v.as_array().ok_or("a KLE layout is a list of rows")?;
    let num = |o: &serde_json::Map<String, Value>, k: &str| o.get(k).and_then(Value::as_f64);
    let mut keys = Vec::new();
    // the cursor, the next key's size, and the turn in force with its centre
    let (mut x, mut y) = (0.0, 0.0);
    let (mut w, mut h) = (1.0, 1.0);
    let (mut r, mut rx, mut ry) = (0.0, 0.0, 0.0);
    for row in rows {
        let Some(items) = row.as_array() else { continue }; // the first entry may be the layout's own properties
        for item in items {
            match item {
                Value::Object(o) => {
                    if let Some(a) = num(o, "r") {
                        r = a;
                    }
                    // a new centre of rotation takes the cursor with it
                    if o.contains_key("rx") || o.contains_key("ry") {
                        rx = num(o, "rx").unwrap_or(rx);
                        ry = num(o, "ry").unwrap_or(ry);
                        x = rx;
                        y = ry;
                    }
                    x += num(o, "x").unwrap_or(0.0);
                    y += num(o, "y").unwrap_or(0.0);
                    w = num(o, "w").unwrap_or(w);
                    h = num(o, "h").unwrap_or(h);
                }
                Value::String(_) => {
                    let c = [x + w / 2.0, y + h / 2.0];
                    // turned clockwise about (rx, ry), y down
                    let (s, co) = r.to_radians().sin_cos();
                    let (dx, dy) = (c[0] - rx, c[1] - ry);
                    keys.push(Key { at: [rx + dx * co - dy * s, ry + dx * s + dy * co], turned: r });
                    x += w;
                    (w, h) = (1.0, 1.0);
                }
                _ => return Err("a KLE row holds key legends and property objects only".into()),
            }
        }
        y += 1.0;
        x = rx;
    }
    if keys.is_empty() {
        return Err("the layout has no keys".into());
    }
    Ok(keys)
}

/// The keys of a plain grid, row by row.
pub fn grid(rows: usize, cols: usize) -> Vec<Key> {
    (0..rows).flat_map(|r| (0..cols).map(move |c| Key { at: [c as f64 + 0.5, r as f64 + 0.5], turned: 0.0 })).collect()
}

/// "SW{}" with a number in it.
fn named(pattern: &str, n: usize) -> String {
    pattern.replace("{}", &n.to_string())
}

/// One layout to put parts on, however it was asked for: each place (mm from the board's
/// top-left corner, and how far the layout turns it, degrees clockwise as KLE has it), the part
/// for each, a turn for them all, and the parts that go with each (theirs, where from the
/// place, and their own turn).
struct Laid {
    what: &'static str,
    places: Vec<(P, f64)>,
    parts: Vec<String>,
    rotation: f64,
    each: Vec<(Vec<String>, P, f64)>,
}

/// A `[[keyboard]]` as a layout: its keys at the pitch from its origin, its switches by number.
fn keyboard(kb: &Keyboard, dir: &Path) -> Result<Laid, String> {
    let keys = keys_of(kb, dir)?;
    let name = |pattern: &str| (0..keys.len()).map(|i| named(pattern, kb.start + i)).collect::<Vec<_>>();
    Ok(Laid {
        what: "[[keyboard]]",
        places: keys.iter().map(|k| ([kb.origin[0] + k.at[0] * kb.pitch, kb.origin[1] + k.at[1] * kb.pitch], k.turned)).collect(),
        parts: name(&kb.switches),
        rotation: kb.rotation,
        each: kb.each.iter().map(|e| (name(&e.parts), e.at, e.rotation)).collect(),
    })
}

/// A `[[grid]]` as a layout, on a board `w` x `h`: rows and columns at its pitch (or a layout
/// file's places), the first part's middle at `first`, or the whole centred on the board.
fn grid_of(g: &Grid, dir: &Path, w: f64, h: f64) -> Result<Laid, String> {
    let [dx, dy] = g.pitch.across_down();
    if !(dx > 0.0 && dy > 0.0) {
        return Err(format!("[[grid]]: a pitch of {dx} x {dy} mm is no pitch"));
    }
    let listed = match &g.parts {
        Names::List(l) => Some(l.len()),
        Names::Pattern(_) => None,
    };
    // the places, from the first: row by row, or as the layout file has them
    let mut places: Vec<(P, f64)> = match (&g.layout, g.rows, g.cols, listed) {
        (Some(file), None, None, _) => {
            let path = dir.join(file);
            let text = std::fs::read_to_string(&path).map_err(|e| format!("[[grid]]: cannot read the layout {}: {e}", path.display()))?;
            kle(&text).map_err(|e| format!("[[grid]]: {}: {e}", path.display()))?.iter().map(|k| ([k.at[0] * dx, k.at[1] * dy], k.turned)).collect()
        }
        (None, rows, cols, n) => {
            // (with the parts listed, one of rows and cols is enough: the last row may be short)
            let (rows, cols, n) = match (rows, cols, n) {
                (Some(r), Some(c), n) if r > 0 && c > 0 => (r, c, n.unwrap_or(r * c)),
                (None, Some(c), Some(n)) if c > 0 => (n.div_ceil(c), c, n),
                (Some(r), None, Some(n)) if r > 0 => (r, n.div_ceil(r), n),
                _ => return Err("[[grid]] takes rows and cols (one of them is enough where the parts are listed), or a layout file".into()),
            };
            if n > rows * cols {
                return Err(format!("[[grid]]: {n} parts are named for {rows} x {cols} places"));
            }
            (0..n).map(|i| ([(i % cols) as f64 * dx, (i / cols) as f64 * dy], 0.0)).collect()
        }
        _ => return Err("[[grid]] takes a layout file, or rows and cols, not both".into()),
    };
    if places.is_empty() {
        return Err("[[grid]]: no places".into());
    }
    // where it stands: the first part's middle where it is said, else the whole centred on the board
    let by = match g.first {
        Some(first) => [first[0] - places[0].0[0], first[1] - places[0].0[1]],
        None => {
            let (x0, x1) = places.iter().fold((f64::MAX, f64::MIN), |a, p| (a.0.min(p.0[0]), a.1.max(p.0[0])));
            let (y0, y1) = places.iter().fold((f64::MAX, f64::MIN), |a, p| (a.0.min(p.0[1]), a.1.max(p.0[1])));
            [w / 2.0 - (x0 + x1) / 2.0, h / 2.0 - (y0 + y1) / 2.0]
        }
    };
    for p in &mut places {
        p.0 = [p.0[0] + by[0], p.0[1] + by[1]];
    }
    let n = places.len();
    let each = g.each.iter().map(|e| Ok((e.parts.of(g.start, n).map_err(|why| format!("[[grid.each]]: {why}"))?, e.at, e.rotation))).collect::<Result<Vec<_>, String>>()?;
    Ok(Laid { what: "[[grid]]", places, parts: g.parts.of(g.start, n).map_err(|why| format!("[[grid]]: {why}"))?, rotation: g.rotation, each })
}

/// The board with every part of a `[[keyboard]]` or a `[[grid]]` where its layout puts it and
/// every `[[at]]` part where it is said to go, and the intent with those parts fixed. `dir`:
/// where a layout file is looked for (the intent file's folder). A part's place is its
/// courtyard's centre: a stock Cherry MX footprint has its origin at a pin, not at the switch's
/// middle.
pub fn apply(board: &Board, c: &Constraints, dir: &Path) -> Result<(Board, Constraints), String> {
    if c.keyboard.is_empty() && c.grid.is_empty() && c.at.is_empty() {
        return Ok((board.clone(), c.clone()));
    }
    // the parts as they are, to move them as a placement does
    let mut bare = c.clone();
    bare.keyboard.clear();
    bare.grid.clear();
    bare.at.clear();
    let placer = Placer::new(board, &bare)?;
    let origin = placer.origin();
    let (w, h) = placer.input_size();
    let mut poses = placer.input_poses();
    let mut held: Vec<String> = Vec::new();
    let index = |r: &str| board.footprints.iter().position(|f| f.reference == r);
    // a footprint's courtyard centre from its origin, unturned
    let middle = |k: usize| -> P {
        let f = &board.footprints[k];
        // (both sides' courtyards, as the placement's own box of the part has them: the place a report gives is the place [[at]] takes)
        let pts: Vec<P> = if f.courtyard.iter().chain(&f.courtyard_other).flatten().next().is_some() { f.courtyard.iter().chain(&f.courtyard_other).flatten().copied().collect() } else { board.pads.iter().filter(|p| p.reference == f.reference).filter_map(|p| p.at).collect() };
        if pts.is_empty() {
            return [0.0, 0.0];
        }
        let (x0, x1) = pts.iter().fold((f64::MAX, f64::MIN), |a, p| (a.0.min(p[0]), a.1.max(p[0])));
        let (y0, y1) = pts.iter().fold((f64::MAX, f64::MIN), |a, p| (a.0.min(p[1]), a.1.max(p[1])));
        turn([(x0 + x1) / 2.0 - f.at[0], (y0 + y1) / 2.0 - f.at[1]], -f.rot)
    };
    // A key switch's centre is its stem's hole: the one unplated round hole of 3 mm or more
    // that is larger than every other hole of the part (4 mm on an MX switch, its pegs 1.7 and a
    // hot-swap socket's 3). The courtyard's middle is the same place on a switch alone, and is
    // not on one drawn with its socket, which hangs off one side: a pad of keys stood 2.51 mm
    // off the grid asked for (2026-12-08). A footprint with no such hole: its courtyard's middle.
    let key_middle = |k: usize| -> P {
        let f = &board.footprints[k];
        let holes: Vec<&crate::model::Pad> = board.pads.iter().filter(|p| p.reference == f.reference && p.drill.is_some()).collect();
        let size = |p: &crate::model::Pad| p.drill.map(|d| d[2]).unwrap_or(0.0);
        let stem = holes.iter().filter(|p| !p.plated && p.slot.is_none() && size(p) >= 3.0).max_by(|a, b| size(a).total_cmp(&size(b)));
        match stem {
            Some(s) if holes.iter().filter(|p| size(p) > size(s) - 0.2).count() == 1 => {
                let d = s.drill.expect("a hole");
                turn([d[0] - f.at[0], d[1] - f.at[1]], -f.rot)
            }
            _ => middle(k),
        }
    };
    let mut laid: Vec<Laid> = Vec::new();
    for kb in &c.keyboard {
        laid.push(keyboard(kb, dir)?);
    }
    for g in &c.grid {
        laid.push(grid_of(g, dir, w, h)?);
    }
    for l in &laid {
        for (i, &(at, turned)) in l.places.iter().enumerate() {
            // KiCad turns counter-clockwise for a positive angle, KLE clockwise
            let key_rot = -turned;
            let centre = [origin[0] + at[0], origin[1] + at[1]];
            let mut put = |reference: &str, offset: P, rot: f64, what: &str, key: bool| -> Result<(), String> {
                let k = index(reference).ok_or_else(|| format!("{}: the layout has {} places, but there is no {reference} on the board ({what})", l.what, l.places.len()))?;
                if held.iter().any(|h| h == reference) {
                    return Err(format!("{}: {reference} is given a place twice", l.what));
                }
                let want = [centre[0] + turn(offset, key_rot)[0], centre[1] + turn(offset, key_rot)[1]];
                let m = turn(if key { key_middle(k) } else { middle(k) }, rot);
                poses[k] = Pose { at: [want[0] - m[0], want[1] - m[1]], rot: crate::place::norm(rot) };
                held.push(reference.to_string());
                Ok(())
            };
            put(&l.parts[i], [0.0, 0.0], key_rot + l.rotation, "its parts", l.what == "[[keyboard]]")?;
            for (parts, offset, rot) in &l.each {
                put(&parts[i], *offset, key_rot + rot, "each", false)?;
            }
        }
    }
    // parts given their places outright: the courtyard's middle at (x, y) from the board's top-left
    for a in &c.at {
        let k = index(&a.part).ok_or_else(|| format!("[[at]]: there is no {} on the board", a.part))?;
        if held.contains(&a.part) {
            return Err(format!("[[at]]: {} is given a place twice", a.part));
        }
        if !(a.x >= 0.0 && a.x <= w && a.y >= 0.0 && a.y <= h) {
            return Err(format!("[[at]]: {} at ({}, {}) is off the board, which is {w:.1} x {h:.1} mm (x and y are from its top-left corner)", a.part, a.x, a.y));
        }
        let rot = a.rotation.unwrap_or(board.footprints[k].rot);
        let m = turn(middle(k), rot);
        poses[k] = Pose { at: [origin[0] + a.x - m[0], origin[1] + a.y - m[1]], rot: crate::place::norm(rot) };
        held.push(a.part.clone());
    }
    let moved = placer.board_at(&poses, w, h);
    let mut fixed = bare;
    fixed.fixed.push(Parts { parts: held });
    Ok((moved, fixed))
}

fn keys_of(kb: &Keyboard, dir: &Path) -> Result<Vec<Key>, String> {
    match (&kb.layout, kb.rows, kb.cols) {
        (Some(file), None, None) => {
            let path = dir.join(file);
            let text = std::fs::read_to_string(&path).map_err(|e| format!("[[keyboard]]: cannot read the layout {}: {e}", path.display()))?;
            kle(&text).map_err(|e| format!("[[keyboard]]: {}: {e}", path.display()))
        }
        (None, Some(r), Some(c)) if r > 0 && c > 0 => Ok(grid(r, c)),
        _ => Err("[[keyboard]] takes a layout file, or rows and cols".into()),
    }
}
