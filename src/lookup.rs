//! `plumb lookup`: what KiCad's libraries say. A symbol's pins, a
//! footprint's pads, or the symbols and footprints a few words find. So
//! whoever writes a netlist (an agent, most often) reads pin 12's name from
//! the library and does not write it from memory: a remembered pinout is
//! where a board that passes every rule and does not work comes from.

use crate::library::{Found, Libraries};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub const USAGE: &str = "usage: plumb lookup symbol|footprint <Library:Name | words ...> [--project folder] [--json]";

/// How far (mm) a footprint's body must lie to one side of its pads before that side is taken
/// for its opening.
const OPENS: f64 = 0.25;

/// How far a footprint's own drawing (fabrication layer and silkscreen) reaches past its
/// courtyard, where that is more than 0.3 mm, and the drawing's box.
pub fn drawn_past_courtyard(f: &crate::library::Footprint) -> Option<(f64, [f64; 4])> {
    let c = f.courtyard?;
    let d = [f.body, f.silk].into_iter().flatten().reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])?;
    let past = [c[0] - d[0], c[1] - d[1], d[2] - c[2], d[3] - c[3]].into_iter().fold(0.0, f64::max);
    (past > 0.3).then_some((past, d))
}

/// How many of a search's finds are given, and of each near match's.
const MOST: usize = 40;
const NEAR: usize = 8;

/// What the libraries a project in `project` sees say of `query`: for a
/// `Library:Name`, the symbol with its pins or the footprint with its pads;
/// for words, what holds them all.
pub fn answer(kind: &str, query: &str, project: &Path) -> Result<Value, String> {
    if kind != "symbol" && kind != "footprint" {
        return Err(format!("lookup takes symbol or footprint, not {kind}"));
    }
    let libs = Libraries::find(project);
    let query = query.trim();
    if query.is_empty() {
        return Err("nothing to look up".into());
    }
    if let Some((lib, name)) = query.split_once(':').filter(|(lib, name)| !lib.is_empty() && !name.is_empty() && !query.contains(' ')) {
        return if kind == "symbol" { symbol(&libs, lib, name) } else { footprint(&libs, lib, name) };
    }
    let words: Vec<String> = query.split_whitespace().map(str::to_string).collect();
    let (found, near) = libs.search_or_near(kind == "footprint", &words);
    let more = found.len().saturating_sub(MOST);
    let list = |found: Vec<Found>, most: usize| -> Vec<Value> { found.into_iter().take(most).map(|Found { id, description }| json!({"id": id, "description": description})).collect() };
    let mut out = json!({"query": query, "kind": kind, "found": list(found, MOST), "more": more});
    if !near.is_empty() {
        // nothing holds every word: what holds less of them, so a part the library names
        // otherwise is still found (and a part it lacks is told from one searched for badly)
        out["near"] = near.into_iter().map(|n| json!({"for": n.words, "how": n.how, "more": n.found.len().saturating_sub(NEAR), "found": list(n.found, NEAR)})).collect();
    }
    Ok(out)
}

fn symbol(libs: &Libraries, lib: &str, name: &str) -> Result<Value, String> {
    let s = libs.symbol(lib, name)?;
    let pins: Vec<Value> = s.pins.iter().map(|p| json!({"number": p.number, "name": p.name, "type": p.kind, "unit": p.unit, "hidden": p.hidden, "alternates": p.alternates})).collect();
    Ok(json!({
        "symbol": format!("{lib}:{name}"),
        "description": s.property("Description"),
        "reference": s.property("Reference"),
        "footprint": s.property("Footprint"),
        "footprint_filters": s.property("ki_fp_filters").split_whitespace().collect::<Vec<_>>(),
        "datasheet": s.property("Datasheet"),
        "units": s.units,
        "power": s.power,
        "pins": pins,
    }))
}

fn footprint(libs: &Libraries, lib: &str, name: &str) -> Result<Value, String> {
    let f = libs.footprint(lib, name)?;
    // (a slot that runs out of its pad's copper said with the pad, in the answer an agent reads:
    // `"size":[3.1,1.6],"slot":[0.8,2.3]` was read past, and the board placed; 2026-12-09)
    let slot_fault = |p: &crate::library::Pad| -> Option<String> {
        let s = p.slot?;
        let out = (s[0] - p.size[0]).max(s[1] - p.size[1]) / 2.0;
        let turned = (s[1] - p.size[0]).max(s[0] - p.size[1]) / 2.0;
        (out > 0.1 && p.kind == "thru_hole").then(|| format!("the slot runs {out:.2} mm out of this pad's copper: a fault of the footprint, which check_placement refuses{}", if turned <= 0.1 { format!(". With its two sizes the other way round, (drill oval {} {}), it lies inside the pad: most likely they are swapped in the file; the part's drawing says which way its tab lies", s[1], s[0]) } else { String::new() }))
    };
    let pads: Vec<Value> = f.pads.iter().map(|p| {
        let mut pad = json!({"number": p.number, "type": p.kind, "shape": p.shape, "at": p.at, "size": p.size, "drill": p.drill, "slot": p.slot, "layers": p.layers});
        if let Some(fault) = slot_fault(p) {
            pad["slot_fault"] = json!(fault);
        }
        pad
    }).collect();
    // where a thing lies in the footprint as it is drawn, from the middle of its courtyard (or
    // its pads): what `[[facing]]` and `[[edge]]` call its top, bottom, left and right
    let pad_box = f.pads.iter().fold(None, |b: Option<[f64; 4]>, p| {
        let o = b.unwrap_or([p.at[0], p.at[1], p.at[0], p.at[1]]);
        Some([o[0].min(p.at[0] - p.size[0] / 2.0), o[1].min(p.at[1] - p.size[1] / 2.0), o[2].max(p.at[0] + p.size[0] / 2.0), o[3].max(p.at[1] + p.size[1] / 2.0)])
    });
    let whole = f.courtyard.or(pad_box).unwrap_or([0.0; 4]);
    let toward = |a: &[f64; 4]| {
        let (dx, dy) = ((a[0] + a[2]) / 2.0 - (whole[0] + whole[2]) / 2.0, (a[1] + a[3]) / 2.0 - (whole[1] + whole[3]) / 2.0);
        // (as a share of the footprint's own size each way; y runs down)
        let (sx, sy) = (dx / (whole[2] - whole[0]).max(1e-9), dy / (whole[3] - whole[1]).max(1e-9));
        match (if sy <= -0.1 { "top" } else if sy >= 0.1 { "bottom" } else { "" }, if sx <= -0.1 { "left" } else if sx >= 0.1 { "right" } else { "" }) {
            ("", "") => "in the middle".to_string(),
            (v, "") => format!("at its {v}"),
            ("", h) => format!("at its {h}"),
            (v, h) => format!("at its {v} {h}"),
        }
    };
    let keepouts: Vec<Value> = f.keepouts.iter().map(|k| json!({"layers": k.layers, "forbids": k.forbids, "box": k.area, "where": toward(&k.area)})).collect();
    let pin1 = f.pads.iter().find(|p| p.number == "1").map(|p| toward(&[p.at[0], p.at[1], p.at[0], p.at[1]]));
    // Which side a part opens on (a socket's mouth, a holder's slot, a module's antenna end): the
    // side its body lies toward from its pads. A connector's pads are at its back and its body
    // runs forward to its mouth; a part whose pads are in the middle of its body has no such
    // side. Read from the drawing, so it is a likelihood: four agents read footprint files by
    // hand to choose `[[facing]] side`, and one lost a placement to a holder facing the wrong
    // way (2026-12-05).
    // (a maker's footprint converted from another tool draws its body on the silkscreen and
    // nothing on the fabrication layer: its silkscreen outline is taken then, where it is the
    // size of the part; a maker's USB-C socket had no opening said for want of a body, 2026-12-06)
    let from_silk = f.body.is_none();
    let outline = f.body.or(f.silk.filter(|s| pad_box.is_some_and(|p| (s[2] - s[0]).max(s[3] - s[1]) >= 0.5 * (p[2] - p[0]).max(p[3] - p[1]))));
    let opening = match (outline, pad_box) {
        (Some(b), Some(p)) => {
            let (dx, dy) = ((b[0] + b[2]) / 2.0 - (p[0] + p[2]) / 2.0, (b[1] + b[3]) / 2.0 - (p[1] + p[3]) / 2.0);
            let (side, by) = if dx.abs() > dy.abs() { (if dx > 0.0 { "right" } else { "left" }, dx.abs()) } else { (if dy > 0.0 { "bottom" } else { "top" }, dy.abs()) };
            // (slight: under a tenth of the body's own depth that way. A screw terminal's body
            // lies 0.3 mm of its 9.8 to one side of its pins and its wire mouths are not there;
            // a coin cell holder's lies 0.7 of 16 and its slot is; the drawing cannot tell them
            // apart, so it is said and the datasheet decides; 2026-12-06)
            let deep = if side == "left" || side == "right" { b[2] - b[0] } else { b[3] - b[1] };
            (by >= OPENS).then(|| json!({"side": side, "by": (by * 100.0).round() / 100.0, "of": (deep * 100.0).round() / 100.0, "slight": by < 0.1 * deep, "read_from": if from_silk { "its silkscreen outline (it draws no body)" } else { "its body as drawn" }}))
        }
        _ => None,
    };
    // A footprint KiCad names Vertical stands upright: its plug, shaft or cable comes from above
    // the board, and its body's lean from its pads is no mouth. A potentiometer drawn shaft
    // end-on was "opening side right", stood flush with an edge for it, and reported as having
    // its knob out of the front of the case; a vertical fan header the same (2026-12-09).
    let upright = f.name.split(['_', '-']).any(|w| w == "Vertical");
    let opening = if upright { None } else { opening };
    // (a lean too slight to go by is no side: it is given as which way the body leans, not as a
    // `side`, which was used as the answer and cost a placement; 2026-12-09)
    // (and a lean along the one row its pads stand in is toward an end of the row, where no wire
    // or plug enters a part: a screw terminal's "leans toward left" pointed along its pins, and
    // would have misled an agent that went by it; 2026-12-09)
    let along_row = |side: &str| {
        let span = |axis: usize| f.pads.iter().map(|p| p.at[axis]).fold(f64::MIN, f64::max) - f.pads.iter().map(|p| p.at[axis]).fold(f64::MAX, f64::min);
        f.pads.len() >= 2 && if side == "left" || side == "right" { span(1) < 0.5 && span(0) > 1.0 } else { span(0) < 0.5 && span(1) > 1.0 }
    };
    let slight = opening.as_ref().filter(|o| o["slight"] == json!(true)).map(|o| {
        let says = if along_row(o["side"].as_str().unwrap_or("")) {
            "nothing about where it opens: the lean is along its one row of pins, toward an end of the row, where nothing enters a part; what it takes (a wire, a plug) comes in across the row, from one of the two long sides or from above, and the datasheet says which. No side to give [[facing]] from this"
        } else {
            "nothing about where it opens: no side to give [[facing]] from this"
        };
        // (no direction given at all: "leans_toward": "top" was the back of a screw terminal,
        // and under two wordings that it says nothing it still cost a dozen calls to find that
        // out; what is left is how slight the lean is; 2026-12-10)
        json!({"by": o["by"], "of": o["of"], "read_from": o["read_from"], "says": says})
    });
    // a courtyard smaller than the part its own footprint draws: other parts are placed clear of
    // the courtyard, so the body may stand over them (a slide switch converted from another
    // tool's library, its body over a back header's joints; 2026-12-06)
    let short = drawn_past_courtyard(&f).map(|(past, d)| json!({"by": (past * 100.0).round() / 100.0, "drawn": d}));
    Ok(json!({
        "footprint": format!("{}:{}", f.lib, f.name),
        "courtyard_short_of_drawing": short,
        "description": f.description,
        "frame": "mm from the footprint's origin as it is drawn (unturned, on the front): x to the right, y down, so its top is the side of least y",
        "courtyard": f.courtyard.map(|c| json!({"box": c, "size": [c[2] - c[0], c[3] - c[1]]})),
        "keepouts": keepouts,
        "pad_1": pin1,
        // (a lean too slight to go by is no opening: it is said beside it, so that nothing reads a
        // side out of it. A terminal block's 0.3 mm toward its back was given as its mouth, 2026-12-06)
        "opening": opening.as_ref().filter(|o| o["slight"] != json!(true)),
        "opening_too_slight": slight,
        "upright": upright.then_some("its name says it stands upright (Vertical): what it takes, a plug, a cable, a shaft, comes square to the board from the side the part is on (from below, for a part on the back), and no side of it is a mouth to face out of an edge"),
        "body": f.body,
        "pads": pads,
    }))
}

/// The answer as lines to read.
pub fn lines(v: &Value) -> Vec<String> {
    let text = |x: &Value| x.as_str().unwrap_or("").to_string();
    let mut out = Vec::new();
    if let Some(found) = v.get("found").and_then(Value::as_array) {
        let wide = found.iter().map(|f| text(&f["id"]).len()).max().unwrap_or(0);
        out.extend(found.iter().map(|f| format!("{:wide$}  {}", text(&f["id"]), text(&f["description"])).trim_end().to_string()));
        let more = v["more"].as_u64().unwrap_or(0);
        if more > 0 {
            out.push(format!("and {more} more: add a word"));
        }
        if found.is_empty() {
            out.push(format!("no {} holds every word of: {}", text(&v["kind"]), text(&v["query"])));
            for n in v.get("near").and_then(Value::as_array).into_iter().flatten() {
                let list = n["found"].as_array().cloned().unwrap_or_default();
                let more = n["more"].as_u64().unwrap_or(0);
                out.push(format!("  \"{}\" ({}) finds{}:", text(&n["for"]), text(&n["how"]), if more > 0 { format!(" {} and {more} more", list.len()) } else { String::new() }));
                out.extend(list.iter().map(|f| format!("    {}  {}", text(&f["id"]), text(&f["description"])).trim_end().to_string()));
            }
        }
    } else if let Some(pins) = v.get("pins").and_then(Value::as_array) {
        out.push(format!("{}  {}", text(&v["symbol"]), text(&v["description"])).trim_end().to_string());
        let units = v["units"].as_u64().unwrap_or(1);
        let mut about = vec![format!("reference {}", text(&v["reference"])), format!("{} pins", pins.len())];
        if units > 1 {
            about.push(format!("{units} units"));
        }
        if !text(&v["footprint"]).is_empty() {
            about.push(format!("footprint {}", text(&v["footprint"])));
        }
        let filters: Vec<String> = v["footprint_filters"].as_array().map(|a| a.iter().map(text).collect()).unwrap_or_default();
        if !filters.is_empty() {
            about.push(format!("fits {}", filters.join(" ")));
        }
        out.push(about.join("; "));
        let (wn, wm) = (pins.iter().map(|p| text(&p["number"]).len()).max().unwrap_or(3).max(3), pins.iter().map(|p| text(&p["name"]).len()).max().unwrap_or(4).max(4));
        out.push(format!("{:wn$}  {:wm$}  type", "pin", "name"));
        for p in pins {
            let mut tail = text(&p["type"]);
            if units > 1 {
                tail += &format!("  unit {}", p["unit"]);
            }
            if p["hidden"] == json!(true) {
                tail += "  hidden";
            }
            let also: Vec<String> = p["alternates"].as_array().map(|a| a.iter().map(text).collect()).unwrap_or_default();
            if !also.is_empty() {
                tail += &format!("  also {}", also.join(", "));
            }
            out.push(format!("{:wn$}  {:wm$}  {tail}", text(&p["number"]), text(&p["name"])));
        }
    } else if let Some(pads) = v.get("pads").and_then(Value::as_array) {
        out.push(format!("{}  {}", text(&v["footprint"]), text(&v["description"])).trim_end().to_string());
        let span = |b: &Value| format!("{:.2}, {:.2} to {:.2}, {:.2}", b[0].as_f64().unwrap_or(0.0), b[1].as_f64().unwrap_or(0.0), b[2].as_f64().unwrap_or(0.0), b[3].as_f64().unwrap_or(0.0));
        out.push("as drawn, mm from its origin, y down (its top is the side of least y):".to_string());
        match v.get("courtyard").filter(|c| !c.is_null()) {
            Some(c) => out.push(format!("  courtyard {} ({:.2} x {:.2} mm){}", span(&c["box"]), c["size"][0].as_f64().unwrap_or(0.0), c["size"][1].as_f64().unwrap_or(0.0), v["pad_1"].as_str().map(|w| format!("; pad 1 {w}")).unwrap_or_default())),
            None => out.push("  no courtyard drawn (placing takes the pads' box and a margin)".to_string()),
        }
        if let Some(s) = v.get("courtyard_short_of_drawing").filter(|s| !s.is_null()) {
            out.push(format!("  NOTE: the part as drawn reaches {:.2} mm past its courtyard ({}): parts are placed clear of the courtyard only, so its body may stand over a neighbour; an [[apart]] keeps them off", s["by"].as_f64().unwrap_or(0.0), span(&s["drawn"])));
        }
        match v.get("opening").filter(|o| !o.is_null()) {
            Some(o) => out.push(format!("  opens, most likely, at its {}: its body lies {:.2} mm that way of its pads (for [[facing]] side; the drawing only suggests it)", text(&o["side"]), o["by"].as_f64().unwrap_or(0.0))),
            None => match v.get("opening_too_slight").filter(|o| !o.is_null()) {
                Some(o) => out.push(format!("  which side it opens on is NOT told by its drawing: its body's middle lies only {:.2} mm off its pads', of {:.1} mm deep, which says nothing of a side (a screw terminal's wire mouths are on a long side whatever its body's middle is). Its datasheet's drawing says which side", o["by"].as_f64().unwrap_or(0.0), o["of"].as_f64().unwrap_or(0.0))),
                None if v.get("upright").is_some_and(|u| !u.is_null()) => out.push("  no side it opens on: it stands upright (Vertical in its name), and what it takes comes square to the board, from the side the part is on".to_string()),
                None => out.push("  no side it opens on: its pads are in the middle of its body".to_string()),
            },
        }
        let keepouts = v["keepouts"].as_array().cloned().unwrap_or_default();
        for k in &keepouts {
            let join = |x: &Value| x.as_array().map(|a| a.iter().map(text).collect::<Vec<_>>().join(", ")).unwrap_or_default();
            let layers = k["layers"].as_array().map(Vec::len).unwrap_or(0);
            let on = if layers > 2 || join(&k["layers"]).contains('*') { "every copper layer".to_string() } else { join(&k["layers"]) };
            out.push(format!("  keep-out {} on {on}: no {}; {}", text(&k["where"]), join(&k["forbids"]), span(&k["box"])));
        }
        out.push(if keepouts.is_empty() { "  no keep-out area in the footprint (one drawn as lines or words on a drawing layer keeps nothing out)".to_string() } else { "  a footprint's keep-out goes with the part: routing honours it wherever the part is placed".to_string() });
        let wn = pads.iter().map(|p| text(&p["number"]).len()).max().unwrap_or(3).max(3);
        out.push(format!("{:wn$}  {:12}  {:>16}  {:>13}  drill", "pad", "type", "at (mm)", "size (mm)"));
        for p in pads {
            let pair = |x: &Value| format!("{:.3}, {:.3}", x[0].as_f64().unwrap_or(0.0), x[1].as_f64().unwrap_or(0.0));
            // (a slot by its two sizes, along the pad's own x and y as `size` is; and said where
            // it runs out of its pad's copper, which is a slot drawn across its pad)
            let drill = match (p["slot"].as_array(), p["drill"].as_f64()) {
                (Some(s), _) => {
                    let (sx, sy) = (s[0].as_f64().unwrap_or(0.0), s[1].as_f64().unwrap_or(0.0));
                    let out = (sx - p["size"][0].as_f64().unwrap_or(0.0)).max(sy - p["size"][1].as_f64().unwrap_or(0.0)) / 2.0;
                    format!("slot {sx} x {sy}{}", if out > 0.1 { format!("  (runs {out:.2} mm out of its pad: a slot across its pad, a fault of the footprint)") } else { String::new() })
                }
                (None, Some(d)) => format!("{d}"),
                _ => String::new(),
            };
            out.push(format!("{:wn$}  {:12}  {:>16}  {:>13}  {drill}", text(&p["number"]), text(&p["type"]), pair(&p["at"]), pair(&p["size"])).trim_end().to_string());
        }
    }
    out
}

/// `plumb lookup symbol|footprint ...`. Exit 0 found, 1 not found, 2 a bad
/// command line.
pub fn run(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        eprintln!("{USAGE}\n\nA symbol's pins or a footprint's pads, as KiCad's libraries have them (the project's library tables,\nthe user's, then KiCad's own folders); or, given words, the symbols or footprints that hold them all.\n  plumb lookup symbol MCU_Microchip_ATmega:ATmega328P-A\n  plumb lookup symbol atmega328p\n  plumb lookup footprint Package_QFP:TQFP-32_7x7mm_P0.8mm\n  plumb lookup footprint tqfp 32 0.8");
        return 0;
    }
    let mut words: Vec<&str> = Vec::new();
    let mut project = PathBuf::from(".");
    let mut k = 0;
    while k < args.len() {
        match args[k].as_str() {
            "--project" => {
                let Some(p) = args.get(k + 1) else {
                    eprintln!("{USAGE}");
                    return 2;
                };
                project = PathBuf::from(p);
                k += 1;
            }
            "--json" => {}
            a if a.starts_with("--") => {
                eprintln!("plumb: lookup has no option {a}\n{USAGE}");
                return 2;
            }
            a => words.push(a),
        }
        k += 1;
    }
    if words.len() < 2 {
        eprintln!("{USAGE}");
        return 2;
    }
    match answer(words[0], &words[1..].join(" "), &project) {
        Ok(v) => {
            if args.iter().any(|a| a == "--json") {
                println!("{v}");
            } else {
                for line in lines(&v) {
                    println!("{line}");
                }
            }
            i32::from(v.get("found").and_then(Value::as_array).map(|f| f.is_empty()).unwrap_or(false))
        }
        Err(e) if e.starts_with("lookup takes") => {
            eprintln!("plumb: {e}\n{USAGE}");
            2
        }
        Err(e) => {
            println!("NOT FOUND: {e}");
            1
        }
    }
}
