//! `plumb route board.kicad_pcb`: the whole job in one command, for a
//! person or for a program that generates boards. Export (KiCad's Python),
//! route, import (pours refilled), KiCad's DRC, the pour check, and one
//! report file saying what happened in terms a program can act on.
//!
//! The board is routed in place, beside its project and rule files (KiCad
//! fills and checks by them); the unrouted board is kept in the work folder.
//! The Python half ships inside this binary and is written out to the work
//! folder each run, so the one file is the whole install beside KiCad.
//!
//! Exit status: 0 complete (KiCad finds nothing wrong), 1 routed but not
//! complete, 2 bad command line, 3 refused (a rule it cannot follow; nothing
//! routed), 4 a tool failed (KiCad's Python or kicad-cli missing, a crash).

use serde::Serialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

const SCRIPTS: [(&str, &str); 10] = [
    ("kicad_export.py", include_str!("../tools/kicad_export.py")),
    ("kicad_build.py", include_str!("../tools/kicad_build.py")),
    ("kicad_fab.py", include_str!("../tools/kicad_fab.py")),
    ("fab_presets.json", include_str!("../tools/fab_presets.json")),
    ("kicad_place.py", include_str!("../tools/kicad_place.py")),
    ("kicad_import.py", include_str!("../tools/kicad_import.py")),
    ("kicad_rules.py", include_str!("../tools/kicad_rules.py")),
    ("kicad_items.py", include_str!("../tools/kicad_items.py")),
    ("kicad_rule_tables.py", include_str!("../tools/kicad_rule_tables.py")),
    ("pour_check.py", include_str!("../tools/pour_check.py")),
];

const USAGE: &str = "usage: plumb route board.kicad_pcb [--intent file.toml] [--fab maker] [--report file.json] [--work dir] [--python path] [--kicad-cli path] [--allow-unread-rules] [--whole-pours] [router options]";

#[derive(Serialize)]
struct Report {
    /// "complete", "not complete", "refused" or "error".
    verdict: String,
    /// The same in a sentence.
    summary: String,
    board: String,
    /// Rules the board asks for that the router cannot follow (refused).
    refused_rules: Vec<String>,
    /// Sizes the rules changed from what a net class asked (a class's 0.15 mm
    /// tracks routed at the board's 0.2 mm minimum).
    notes: Vec<String>,
    /// What the router says it did and left: missing connections with why
    /// (`gaps`), rules not met or in doubt, necks, lengths, pairs.
    router: Option<Value>,
    /// What KiCad's DRC says (errors only), as kicad-cli reports it.
    drc: Option<Value>,
    /// Pours whose fill is in more than one piece joined only through
    /// tracks (KiCad counts them connected; a warning, not a failure, unless
    /// --whole-pours makes it one).
    pours_split: Vec<Value>,
    /// Where the work files are: the unrouted board, KiCad's DRC report.
    files: Value,
    seconds: f64,
    /// What a person checking the board would look at that the DRC does not
    /// (`review.rs`), and KiCad's own warning-level findings.
    review: Vec<crate::review::Check>,
    /// The board maker whose limits were applied, and what that changed.
    #[serde(skip_serializing_if = "Option::is_none")]
    fab: Option<Value>,
}

/// Run the command; returns the exit status.
pub fn route(args: &[String]) -> i32 {
    let t0 = Instant::now();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        eprintln!("{USAGE}\n\nRoutes the board in place, beside its project and rule files, then KiCad's DRC, the review and,\nwith a maker (--fab or [fab] in the intent file), the maker's limits. Report: board.route.json.\n  --intent f.toml   currents, review limits, maker (default board.intent.toml beside it)\n  --fab maker       jlcpcb, pcbway, oshpark, aisler-hasl, aisler-enig, eurocircuits\n  --tries n         settings tried at once (default 21; 1 for one quick run)\n  --priority nets   route these first; --ignore nets: leave them; see README for the rest\n  --allow-unread-rules  route even if some custom rules cannot be followed\nExit 0 complete, 1 not complete, 2 bad command line, 3 refused, 4 a tool failed.");
        return 0;
    }
    let Some(board) = args.first().filter(|a| !a.starts_with("--")).map(PathBuf::from) else {
        eprintln!("{USAGE}");
        return 2;
    };
    if board.extension().and_then(|e| e.to_str()) != Some("kicad_pcb") || !board.exists() {
        eprintln!("plumb: {} is not a KiCad board file", board.display());
        return 2;
    }
    let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let base = board.with_extension("");
    let stem = base.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let dir = board.parent().map(Path::to_path_buf).unwrap_or_default();
    let report_path = value("--report").map(PathBuf::from).unwrap_or_else(|| dir.join(format!("{stem}.route.json")));
    let work = value("--work").map(PathBuf::from).unwrap_or_else(|| dir.join(".plumb").join(&stem));
    let allow = args.iter().any(|a| a == "--allow-unread-rules");
    // what is left goes to the router
    let ours = ["--report", "--work", "--python", "--kicad-cli", "--intent", "--fab"];
    let flags = ["--whole-pours"];
    let mut router_args: Vec<String> = Vec::new();
    let mut k = 1;
    while k < args.len() {
        if ours.contains(&args[k].as_str()) {
            k += 2;
            continue;
        }
        if flags.contains(&args[k].as_str()) {
            k += 1;
            continue;
        }
        router_args.push(args[k].clone());
        k += 1;
    }

    let mut report = Report {
        verdict: "error".into(),
        summary: String::new(),
        board: board.display().to_string(),
        refused_rules: Vec::new(),
        notes: Vec::new(),
        router: None,
        drc: None,
        pours_split: Vec::new(),
        files: json!({}),
        seconds: 0.0,
        review: Vec::new(),
        fab: None,
    };
    let intent_path = value("--intent").map(PathBuf::from).unwrap_or_else(|| dir.join(format!("{stem}.intent.toml")));
    let intent = match std::fs::read_to_string(&intent_path) {
        Ok(t) => match crate::constraints::Constraints::parse(&t) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("plumb: the intent file {} cannot be read: {e}", intent_path.display());
                return 2;
            }
        },
        Err(_) if value("--intent").is_none() => crate::constraints::Constraints::default(),
        Err(e) => {
            eprintln!("plumb: cannot read {}: {e}", intent_path.display());
            return 2;
        }
    };
    let mut intent = intent;
    if let Some(m) = value("--fab") {
        intent.fab = Some(crate::constraints::Fab { maker: m });
    }
    let status = run(&board, &work, &router_args, allow, value("--python"), value("--kicad-cli"), &intent, None, &mut report);
    report.seconds = t0.elapsed().as_secs_f64();
    let text = serde_json::to_string_pretty(&report).unwrap();
    if let Err(e) = std::fs::write(&report_path, text) {
        eprintln!("plumb: cannot write {}: {e}", report_path.display());
        return 4;
    }
    println!("{}: {} (report: {})", report.verdict.to_uppercase(), report.summary, report_path.display());
    status
}

#[allow(clippy::too_many_arguments)]
#[allow(clippy::too_many_arguments)]
fn run(board: &Path, work: &Path, router_args: &[String], allow: bool, python: Option<String>, cli: Option<String>, intent: &crate::constraints::Constraints, applied: Option<Value>, report: &mut Report) -> i32 {
    let fail = |report: &mut Report, why: String| {
        report.verdict = "error".into();
        report.summary = why;
        4
    };
    if let Err(e) = std::fs::create_dir_all(work.join("py")) {
        return fail(report, format!("cannot make the work folder {}: {e}", work.display()));
    }
    for (name, text) in SCRIPTS {
        if let Err(e) = std::fs::write(work.join("py").join(name), text) {
            return fail(report, format!("cannot write {name} into the work folder: {e}"));
        }
    }
    let python = match find_python(python) {
        Ok(p) => p,
        Err(e) => return fail(report, e),
    };
    let kicad_cli = match find_kicad_cli(cli) {
        Ok(p) => p,
        Err(e) => return fail(report, e),
    };
    let py = |script: &str| {
        let mut c = Command::new(&python);
        c.arg(work.join("py").join(script));
        c
    };
    let (board_json, routed_json, unrouted, drc_json) = (work.join("board.json"), work.join("routed.json"), work.join("unrouted.kicad_pcb"), work.join("drc.json"));
    report.files = json!({ "unrouted": unrouted, "drc": drc_json, "board_json": board_json, "routed_json": routed_json });
    if let Err(e) = std::fs::copy(board, &unrouted) {
        return fail(report, format!("cannot keep the unrouted board: {e}"));
    }

    // the board maker's limits as a floor on the rules, before anything reads them
    let mut fab_findings: Option<Vec<Value>> = None;
    if let Some(v) = applied {
        // applied already (by `place`, before its own export): its changes stand
        fab_findings = v.get("findings").and_then(Value::as_array).cloned();
        report.fab = Some(v);
    } else if let Some(f) = &intent.fab {
        let pro = board.with_extension("kicad_pro");
        let _ = std::fs::copy(&pro, work.join("original.kicad_pro"));
        let out = match py("kicad_fab.py").arg(board).arg(&f.maker).arg(work.join("py").join("fab_presets.json")).output() {
            Ok(o) => o,
            Err(e) => return fail(report, format!("cannot run the fab preset: {e}")),
        };
        let v: Value = serde_json::from_str(String::from_utf8_lossy(&out.stdout).lines().last().unwrap_or("")).unwrap_or(json!({ "error": String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or("the fab preset failed").to_string() }));
        if let Some(e) = v.get("error").and_then(Value::as_str) {
            report.verdict = "refused".into();
            report.summary = format!("the board maker's limits cannot be applied: {e}");
            return 3;
        }
        let n = v.get("changes").and_then(Value::as_array).map(Vec::len).unwrap_or(0);
        let f = v.get("fixed").and_then(Value::as_array).map(|a| a.iter().filter(|x| x["what"] != "ring not widened").count()).unwrap_or(0);
        eprintln!("fab: {} limits for {} layers ({}): {n} rule{} raised, {f} fix{} to the board", v["name"].as_str().unwrap_or(""), v["layers"], v["source"].as_str().unwrap_or(""), if n == 1 { "" } else { "s" }, if f == 1 { "" } else { "es" });
        fab_findings = v.get("findings").and_then(Value::as_array).cloned();
        report.fab = Some(v);
    }

    // export: a rule the router cannot follow stops the job here
    let mut export = py("kicad_export.py");
    export.arg(board).arg(&board_json);
    if allow {
        export.arg("--allow-unread-rules");
    }
    let out = match export.output() {
        Ok(o) => o,
        Err(e) => return fail(report, format!("cannot run {}: {e}", python.display())),
    };
    let said = |o: &std::process::Output| {
        let mut s = String::from_utf8_lossy(&o.stdout).to_string();
        s.push_str(&String::from_utf8_lossy(&o.stderr));
        s.lines().filter(|l| !l.contains("Debug: Adding")).collect::<Vec<_>>().join("\n")
    };
    let text = said(&out);
    if !text.is_empty() {
        eprintln!("{text}");
    }
    report.notes = text.lines().filter_map(|l| l.strip_prefix("note: ")).map(str::to_string).collect();
    if !out.status.success() {
        let refused: Vec<String> = text.lines().filter_map(|l| l.strip_prefix("RULE NOT FOLLOWED: ")).map(str::to_string).collect();
        if !refused.is_empty() {
            report.verdict = "refused".into();
            report.summary = format!("{} rule{} the router cannot follow; nothing was routed (--allow-unread-rules routes without them)", refused.len(), if refused.len() == 1 { "" } else { "s" });
            report.refused_rules = refused;
            return 3;
        }
        return fail(report, format!("the export failed: {}", text.lines().last().unwrap_or("")));
    }

    // route
    let parsed: Result<crate::model::Board, String> = std::fs::read_to_string(&board_json).map_err(|e| e.to_string()).and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string()));
    let mut b = match parsed {
        Ok(b) => b,
        Err(e) => return fail(report, format!("cannot read the exported board: {e}")),
    };
    crate::review::carry(&mut b, intent);
    let mut full: Vec<String> = vec!["plumb".into(), board_json.display().to_string(), routed_json.display().to_string()];
    full.extend(router_args.iter().cloned());
    let routed = crate::solve(&b, &full);
    crate::summary(&routed);
    if let Err(e) = std::fs::write(&routed_json, serde_json::to_string(&routed).unwrap()) {
        return fail(report, format!("cannot write the routing: {e}"));
    }
    let mut r = serde_json::to_value(&routed).unwrap();
    if let Value::Object(m) = &mut r {
        for heavy in ["tracks", "vias", "arcs", "net_lengths", "sharp", "off_length", "dropped_vias"] {
            m.remove(heavy);
        }
        m.insert("track_count".into(), json!(routed.tracks.len()));
        m.insert("via_count".into(), json!(routed.vias.len()));
    }
    report.router = Some(r);
    report.review = crate::review::review(&b, &routed, intent);
    if let Some(findings) = fab_findings {
        let n = findings.len();
        let maker = report.fab.as_ref().and_then(|f| f.get("name")).and_then(Value::as_str).unwrap_or("").to_string();
        let fixes = report.fab.as_ref().and_then(|f| f.get("fixed")).and_then(Value::as_array).map(|a| a.iter().filter(|x| x["what"] != "ring not widened").count()).unwrap_or(0);
        let fixed_note = if fixes > 0 { format!(" ({fixes} fix{} made: fab.fixed)", if fixes == 1 { "" } else { "es" }) } else { String::new() };
        report.review.push(crate::review::Check {
            check: "fab".into(),
            // a board made by this maker meets its limits, or is not done
            status: if n == 0 { "pass".into() } else { "fail".into() },
            summary: if n == 0 { format!("every footprint hole and pad ring within {maker}'s limits{fixed_note}") } else { format!("{n} footprint hole{} or pad ring{} outside {maker}'s limits that could not be fixed safely{fixed_note}", if n == 1 { "" } else { "s" }, if n == 1 { "" } else { "s" }) },
            items: findings,
        });
    }

    // import, pours refilled
    let out = match py("kicad_import.py").arg(board).arg(&routed_json).output() {
        Ok(o) => o,
        Err(e) => return fail(report, format!("cannot run the import: {e}")),
    };
    if !out.status.success() {
        return fail(report, format!("the import failed: {}", said(&out).lines().last().unwrap_or("")));
    }

    // KiCad's DRC, errors only, with the schematic where there is one
    let mut drc = Command::new(&kicad_cli);
    drc.args(["pcb", "drc", "--severity-error", "--format", "json", "--units", "mm", "--output"]).arg(&drc_json);
    let has_schematic = board.with_extension("kicad_sch").exists();
    if has_schematic {
        drc.arg("--schematic-parity");
    }
    drc.arg(board);
    if let Err(e) = drc.output() {
        return fail(report, format!("cannot run {}: {e}", kicad_cli.display()));
    }
    let d: Value = match std::fs::read_to_string(&drc_json).map_err(|e| e.to_string()).and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string())) {
        Ok(v) => v,
        Err(e) => return fail(report, format!("KiCad's DRC wrote no report: {e}")),
    };
    let count = |key: &str| d.get(key).and_then(Value::as_array).map(Vec::len).unwrap_or(0);
    let (violations, unconnected, parity) = (count("violations"), count("unconnected_items"), count("schematic_parity"));
    report.drc = Some(json!({
        "violations": d.get("violations").cloned().unwrap_or(json!([])),
        "unconnected": d.get("unconnected_items").cloned().unwrap_or(json!([])),
        "schematic_parity": if has_schematic { d.get("schematic_parity").cloned().unwrap_or(json!([])) } else { json!("not checked: no schematic beside the board") },
        "counts": { "violations": violations, "unconnected": unconnected, "schematic_parity": if has_schematic { json!(parity) } else { Value::Null } },
        "kicad_version": d.get("kicad_version").cloned().unwrap_or(Value::Null),
    }));

    // is each pour one piece
    if let Ok(out) = py("pour_check.py").arg(board).output() {
        report.pours_split = pours_split(&said(&out));
    }
    // KiCad's own warnings (silkscreen off the board or over pads, ...): the
    // errors above judge the board, these go to the review
    let warn_json = work.join("drc-warnings.json");
    if Command::new(&kicad_cli).args(["pcb", "drc", "--severity-warning", "--format", "json", "--units", "mm", "--output"]).arg(&warn_json).arg(board).output().is_ok() {
        if let Ok(w) = std::fs::read_to_string(&warn_json).map_err(|e| e.to_string()).and_then(|t| serde_json::from_str::<Value>(&t).map_err(|e| e.to_string())) {
            let mut kinds: Vec<(String, usize, Vec<Value>)> = Vec::new();
            let mut silk: Vec<Value> = Vec::new();
            for v in w.get("violations").and_then(Value::as_array).into_iter().flatten() {
                let t = v.get("type").and_then(Value::as_str).unwrap_or("?").to_string();
                // the footprint library checks are about the machine's library
                // set-up, not the board
                if t.starts_with("lib_footprint") {
                    continue;
                }
                // text under the maker's sizes: the maker's rules, so the fab check's
                if report.fab.is_some() && (t == "text_height" || t == "text_thickness") {
                    silk.push(json!({ "what": t, "description": v.get("description"), "items": v.get("items") }));
                    continue;
                }
                let first = json!({ "description": v.get("description"), "items": v.get("items") });
                match kinds.iter_mut().find(|k| k.0 == t) {
                    Some(k) => {
                        k.1 += 1;
                        if k.2.len() < 5 {
                            k.2.push(first);
                        }
                    }
                    None => kinds.push((t, 1, vec![first])),
                }
            }
            if !silk.is_empty() {
                let maker = report.fab.as_ref().and_then(|f| f.get("name")).and_then(Value::as_str).unwrap_or("").to_string();
                if let Some(c) = report.review.iter_mut().find(|c| c.check == "fab") {
                    let k = silk.len();
                    c.status = "fail".into();
                    c.summary = if c.items.is_empty() {
                        format!("{k} text{} under {maker}'s silkscreen sizes", if k == 1 { "" } else { "s" })
                    } else {
                        format!("{}; {k} text{} under its silkscreen sizes", c.summary, if k == 1 { "" } else { "s" })
                    };
                    c.items.extend(silk);
                }
            }
            let n: usize = kinds.iter().map(|k| k.1).sum();
            let items: Vec<Value> = kinds.iter().map(|(t, c, ex)| json!({ "type": t, "count": c, "first": ex })).collect();
            report.review.push(crate::review::Check {
                check: "kicad_warnings".into(),
                status: if n == 0 { "pass".into() } else { "warn".into() },
                summary: if n == 0 { "KiCad's DRC warns of nothing".into() } else { format!("KiCad's DRC warns: {}", kinds.iter().map(|(t, c, _)| format!("{c} {t}")).collect::<Vec<_>>().join(", ")) },
                items,
            });
        }
    }
    let (fails, warns) = (report.review.iter().filter(|c| c.status == "fail").count(), report.review.iter().filter(|c| c.status == "warn").count());
    // (a "skip" is a check with nothing to check: neither)
    let review_line = if fails + warns == 0 { "; review: all checks pass".to_string() } else { format!("; review: {fails} fail, {warns} warn") };

    // the router's own fill model is kept a little short of KiCad's fill, so
    // it may see pour copper apart that KiCad joins: a pour gap is kept only
    // where KiCad names one of its pads unconnected ("Pad 2 [GND] of C7"),
    // or, for copper with no pad, where KiCad has its net unconnected at all
    let mut loose_pads: Vec<String> = Vec::new();
    let mut loose_zones: Vec<String> = Vec::new(); // nets with a zone item: KiCad says not which piece
    let mut loose_at: Vec<(String, f64, f64)> = Vec::new(); // vias and tracks: where
    for u in d.get("unconnected_items").and_then(Value::as_array).into_iter().flatten() {
        for item in u.get("items").and_then(Value::as_array).into_iter().flatten() {
            let text = item.get("description").and_then(Value::as_str).unwrap_or("");
            let net = text.split_once('[').and_then(|(_, r)| r.split_once(']')).map(|(n, _)| n.to_string()).unwrap_or_default();
            if let Some((num, rest)) = text.strip_prefix("Pad ").and_then(|t| t.split_once(" [")) {
                if let Some((_, part)) = rest.split_once("] of ") {
                    loose_pads.push(format!("{}.{num}", part.split_whitespace().next().unwrap_or("")));
                }
            } else if text.starts_with("Zone ") {
                loose_zones.push(net);
            } else {
                let pos = item.get("pos");
                let x = pos.and_then(|p| p.get("x")).and_then(Value::as_f64).unwrap_or(f64::NAN);
                let y = pos.and_then(|p| p.get("y")).and_then(Value::as_f64).unwrap_or(f64::NAN);
                loose_at.push((net, x, y));
            }
        }
    }
    if let Some(Value::Array(gaps)) = report.router.as_mut().and_then(|r| r.get_mut("gaps")) {
        gaps.retain(|g| {
            let to: Vec<&str> = g.get("to").and_then(Value::as_array).map(|t| t.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
            if !to.iter().any(|t| t.ends_with(" pour")) {
                return true;
            }
            let net = g.get("net").and_then(Value::as_str).unwrap_or("");
            let from: Vec<&str> = g.get("from").and_then(Value::as_array).map(|t| t.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
            let at: Vec<f64> = g.get("at").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_f64).collect()).unwrap_or_default();
            let near = |x: f64, y: f64| at.len() == 2 && ((at[0] - x).powi(2) + (at[1] - y).powi(2)).sqrt() < 3.0;
            from.iter().any(|p| loose_pads.iter().any(|q| q == p)) || loose_zones.iter().any(|n| n == net) || loose_at.iter().any(|(n, x, y)| n == net && near(*x, *y))
        });
    }
    let gaps = report.router.as_ref().and_then(|r| r.get("gaps")).and_then(Value::as_array).map(Vec::len).unwrap_or(0);

    let whole = std::env::args().any(|a| a == "--whole-pours");
    let split = !report.pours_split.is_empty();
    let clean = violations == 0 && unconnected == 0 && parity == 0 && !(whole && split);
    // a maker was named: the board is done only within its limits
    let fab_short = report.review.iter().find(|c| c.check == "fab" && c.status == "fail").map(|c| c.summary.clone());
    if let (true, Some(why)) = (clean, &fab_short) {
        report.verdict = "not complete".into();
        report.summary = format!("KiCad's DRC finds nothing wrong, but {why} (review: fab){review_line}");
        return 1;
    }
    let mut kinds: Vec<(String, usize)> = Vec::new();
    for v in d.get("violations").and_then(Value::as_array).into_iter().flatten() {
        let t = v.get("type").and_then(Value::as_str).unwrap_or("?").to_string();
        match kinds.iter_mut().find(|k| k.0 == t) {
            Some(k) => k.1 += 1,
            None => kinds.push((t, 1)),
        }
    }
    if clean {
        report.verdict = "complete".into();
        report.summary = format!(
            "KiCad's DRC finds nothing wrong; {} tracks, {} vias{}",
            routed.tracks.len(),
            routed.vias.len(),
            if split { format!("; warning: {} pour{} in pieces joined only through tracks (pours_split)", report.pours_split.len(), if report.pours_split.len() == 1 { "" } else { "s" }) } else { String::new() }
        ) + &review_line;
        0
    } else {
        report.verdict = "not complete".into();
        let mut parts = Vec::new();
        if unconnected > 0 {
            parts.push(format!("{unconnected} unconnected"));
        }
        if violations > 0 {
            parts.push(format!("{violations} violation{} ({})", if violations == 1 { "" } else { "s" }, kinds.iter().map(|(t, n)| format!("{n} {t}")).collect::<Vec<_>>().join(", ")));
        }
        if parity > 0 {
            parts.push(format!("{parity} schematic parity"));
        }
        if split {
            parts.push(format!("{} pour{} in pieces joined only through tracks", report.pours_split.len(), if report.pours_split.len() == 1 { "" } else { "s" }));
        }
        report.summary = format!("KiCad's DRC: {}{}{}", parts.join(", "), if gaps > 0 { format!("; router.gaps says why for {gaps}") } else { String::new() }, review_line);
        1
    }
}

/// pour_check.py's lines, for each pour in more than one piece.
fn pours_split(text: &str) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for line in text.lines() {
        if let Some((net, rest)) = line.split_once(": ").filter(|_| !line.starts_with(' ')) {
            let groups = rest.split(" in ").nth(1).and_then(|g| g.split_whitespace().next()).and_then(|g| g.parse::<usize>().ok());
            if let Some(g) = groups.filter(|&g| g > 1) {
                out.push(json!({ "net": net, "pieces": g, "apart": [] }));
            }
        } else if let Some(rest) = line.trim_start().strip_prefix("apart: ") {
            if let Some(Value::Object(last)) = out.last_mut() {
                if let Some(Value::Array(a)) = last.get_mut("apart") {
                    a.push(json!(rest));
                }
            }
        }
    }
    out
}

/// A Python that has KiCad's pcbnew: the one named, $PLUMB_PYTHON, or
/// where KiCad installs its own.
fn find_python(named: Option<String>) -> Result<PathBuf, String> {
    let mut tries: Vec<PathBuf> = Vec::new();
    tries.extend(named.map(PathBuf::from));
    tries.extend(std::env::var_os("PLUMB_PYTHON").map(PathBuf::from));
    if cfg!(target_os = "macos") {
        tries.push("/Applications/KiCad/KiCad.app/Contents/Frameworks/Python.framework/Versions/Current/bin/python3".into());
    }
    if cfg!(windows) {
        for v in ["10.0", "9.0"] {
            tries.push(format!(r"C:\Program Files\KiCad\{v}\bin\python.exe").into());
        }
    }
    tries.push("python3".into());
    tries.push("python".into());
    for p in &tries {
        if Command::new(p).args(["-c", "import pcbnew"]).output().map(|o| o.status.success()).unwrap_or(false) {
            return Ok(p.clone());
        }
    }
    Err(format!("no Python with KiCad's pcbnew found (tried {}); name one with --python or PLUMB_PYTHON", tries.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")))
}

/// kicad-cli: the one named, $KICAD_CLI, on the path, or where KiCad
/// installs it.
fn find_kicad_cli(named: Option<String>) -> Result<PathBuf, String> {
    let mut tries: Vec<PathBuf> = Vec::new();
    tries.extend(named.map(PathBuf::from));
    tries.extend(std::env::var_os("KICAD_CLI").map(PathBuf::from));
    tries.push("kicad-cli".into());
    if cfg!(target_os = "macos") {
        tries.push("/Applications/KiCad/KiCad.app/Contents/MacOS/kicad-cli".into());
    }
    if cfg!(windows) {
        for v in ["10.0", "9.0"] {
            tries.push(format!(r"C:\Program Files\KiCad\{v}\bin\kicad-cli.exe").into());
        }
    }
    for p in &tries {
        if Command::new(p).arg("--version").output().map(|o| o.status.success()).unwrap_or(false) {
            return Ok(p.clone());
        }
    }
    Err(format!("kicad-cli not found (tried {}); name it with --kicad-cli or KICAD_CLI", tries.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")))
}

const PLACE_USAGE: &str = "usage: plumb place board.kicad_pcb|circuit.net|circuit.kicad_sch [--out board.kicad_pcb] [--intent file.toml] [--fab maker] [--report file.json] [--time s] [--anneal n] [--rounds n] [--threads n] [--seed n] [--work dir] [--python path] [--kicad-cli path] [--allow-unread-rules]";

/// `plumb place board.kicad_pcb`: the parts placed as the intent file
/// allows (board.intent.toml beside the board unless named), the
/// outline made as small as asked, then routed and judged as `route` does.
/// The board is changed in place; the unplaced one is kept in the work
/// folder. Report: board.place.json. Exit status as `route`, and 2 for a
/// constraints file that cannot be followed as written.
pub fn place(args: &[String]) -> i32 {
    let t0 = Instant::now();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        eprintln!("{PLACE_USAGE}\n\nMoves the parts as the intent file allows (or builds the board first from a circuit), shrinks the\noutline if asked, then routes and checks the result as `route` does. Report: board.place.json.\n  --intent f.toml   placement, review and maker intent (default board.intent.toml beside it)\n  --out f.kicad_pcb  the board to build from a circuit (default beside it)\n  --check           only say whether the placement as it starts is legal, and why not: no routing\n  --time s          the search's time budget, seconds (default 300; 0: none): then the best so far\n  --anneal n        annealing moves per chain before routing, one chain a thread (default 200000; 0: none)\n  --rounds n        rounds of routed candidates at each size (default 6); --threads n; --seed n\n  --fab maker       a board maker's limits as a floor on the rules\n  router options (--priority nets, ...) go to the router, in the search and at the end; the final\n  route takes one try, as the search judged the placement (--tries n for more at the end)\nProgress: one line a round; \"review\" there is the review's penalty for a complete candidate\n(lower is better: decaps far from pins, plane cuts, pairs apart, failing checks).");
        return 0;
    }
    let Some(first) = args.first().filter(|a| !a.starts_with("--")).map(PathBuf::from) else {
        eprintln!("{PLACE_USAGE}");
        return 2;
    };
    // a circuit: built into a board first (--out, else beside it)
    let circuit = matches!(first.extension().and_then(|e| e.to_str()), Some("net") | Some("kicad_sch"));
    let board = if circuit {
        let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
        let stem = first.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let dir = first.parent().map(Path::to_path_buf).unwrap_or_default();
        let out = value("--out").map(PathBuf::from).unwrap_or_else(|| dir.join(format!("{stem}.kicad_pcb")));
        let intent = value("--intent").or_else(|| value("--constraints")).map(PathBuf::from).unwrap_or_else(|| dir.join(format!("{stem}.intent.toml")));
        let python = match find_python(value("--python")) {
            Ok(p) => p,
            Err(e) => {
                println!("ERROR: {e}");
                return 4;
            }
        };
        let work = out.parent().map(Path::to_path_buf).unwrap_or_default().join(".plumb").join(out.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default());
        if let Err(e) = build_from_circuit(&first, &intent, &out, &work, &python, value("--kicad-cli")) {
            println!("ERROR: the board could not be built from {}: {e}", first.display());
            return 2;
        }
        // the intent file goes with the board
        let beside = out.with_extension("intent.toml");
        if beside != intent && value("--intent").is_none() && value("--constraints").is_none() {
            let _ = std::fs::copy(&intent, &beside);
        }
        out
    } else {
        first.clone()
    };
    let args: Vec<String> = if circuit {
        // the intent is named explicitly from here (the board's stem may differ from the circuit's)
        let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
        let dir = board.parent().map(Path::to_path_buf).unwrap_or_default();
        let given = value("--intent").or_else(|| value("--constraints"));
        let stem_intent = first.parent().map(Path::to_path_buf).unwrap_or(dir).join(format!("{}.intent.toml", first.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()));
        let mut a: Vec<String> = vec![board.display().to_string()];
        let mut k = 1;
        while k < args.len() {
            if ["--intent", "--constraints", "--out"].contains(&args[k].as_str()) {
                k += 2;
                continue;
            }
            a.push(args[k].clone());
            k += 1;
        }
        a.extend(["--intent".to_string(), given.unwrap_or_else(|| stem_intent.display().to_string())]);
        a
    } else {
        args.to_vec()
    };
    let args = &args[..];
    if board.extension().and_then(|e| e.to_str()) != Some("kicad_pcb") || !board.exists() {
        eprintln!("plumb: {} is not a KiCad board file", board.display());
        return 2;
    }
    let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let number = |name: &str, default: usize| value(name).and_then(|v| v.parse::<usize>().ok()).unwrap_or(default);
    let stem = board.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let dir = board.parent().map(Path::to_path_buf).unwrap_or_default();
    let named = value("--intent").or_else(|| value("--constraints"));
    let constraints_path = named.clone().map(PathBuf::from).unwrap_or_else(|| dir.join(format!("{stem}.intent.toml")));
    let report_path = value("--report").map(PathBuf::from).unwrap_or_else(|| dir.join(format!("{stem}.place.json")));
    let work = value("--work").map(PathBuf::from).unwrap_or_else(|| dir.join(".plumb").join(&stem));
    let allow = args.iter().any(|a| a == "--allow-unread-rules");
    let say = |verdict: &str, summary: String, extra: Value| -> Value {
        let mut v = json!({ "verdict": verdict, "summary": summary, "board": board.display().to_string(), "intent": constraints_path.display().to_string() });
        if let (Value::Object(m), Value::Object(e)) = (&mut v, extra) {
            m.extend(e);
        }
        v
    };
    let finish = |mut v: Value, status: i32| -> i32 {
        v["seconds"] = json!(t0.elapsed().as_secs_f64());
        if let Err(e) = std::fs::write(&report_path, serde_json::to_string_pretty(&v).unwrap()) {
            eprintln!("plumb: cannot write {}: {e}", report_path.display());
            return 4;
        }
        println!("{}: {} (report: {})", v["verdict"].as_str().unwrap_or("").to_uppercase(), v["summary"].as_str().unwrap_or(""), report_path.display());
        status
    };

    let constraints = match std::fs::read_to_string(&constraints_path) {
        Ok(t) => match crate::constraints::Constraints::parse(&t) {
            Ok(c) => c,
            Err(e) => return finish(say("error", format!("the constraints file cannot be read: {e}"), json!({})), 2),
        },
        Err(_) if named.is_none() => crate::constraints::Constraints::default(),
        Err(e) => return finish(say("error", format!("cannot read {}: {e}", constraints_path.display()), json!({})), 2),
    };
    if std::fs::create_dir_all(work.join("py")).is_err() {
        return finish(say("error", format!("cannot make the work folder {}", work.display()), json!({})), 4);
    }
    for (name, text) in SCRIPTS {
        if std::fs::write(work.join("py").join(name), text).is_err() {
            return finish(say("error", format!("cannot write {name} into the work folder"), json!({})), 4);
        }
    }
    let python = match find_python(value("--python")) {
        Ok(p) => p,
        Err(e) => return finish(say("error", e, json!({})), 4),
    };
    let unplaced = work.join("unplaced.kicad_pcb");
    let unplaced_json = work.join("unplaced.json");
    if let Err(e) = std::fs::copy(&board, &unplaced) {
        return finish(say("error", format!("cannot keep the unplaced board: {e}"), json!({})), 4);
    }
    // the board maker's limits first, so the search places against them
    let maker = value("--fab").or_else(|| constraints.fab.as_ref().map(|f| f.maker.clone()));
    let mut applied: Option<Value> = None;
    if let Some(m) = &maker {
        let _ = std::fs::copy(board.with_extension("kicad_pro"), work.join("original.kicad_pro"));
        match Command::new(&python).arg(work.join("py").join("kicad_fab.py")).arg(&board).arg(m).arg(work.join("py").join("fab_presets.json")).output() {
            Ok(o) => {
                let v: Value = serde_json::from_str(String::from_utf8_lossy(&o.stdout).lines().last().unwrap_or("")).unwrap_or(json!({ "error": "the fab preset failed" }));
                if let Some(e) = v.get("error").and_then(Value::as_str) {
                    return finish(say("refused", format!("the board maker's limits cannot be applied: {e}"), json!({})), 3);
                }
                applied = Some(v);
            }
            Err(e) => return finish(say("error", format!("cannot run the fab preset: {e}"), json!({})), 4),
        }
    }
    let mut export = Command::new(&python);
    export.arg(work.join("py").join("kicad_export.py")).arg(&board).arg(&unplaced_json);
    if allow {
        export.arg("--allow-unread-rules");
    }
    let out = match export.output() {
        Ok(o) => o,
        Err(e) => return finish(say("error", format!("cannot run {}: {e}", python.display()), json!({})), 4),
    };
    let text: String = [String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)].concat().lines().filter(|l| !l.contains("Debug: Adding")).collect::<Vec<_>>().join("\n");
    if !out.status.success() {
        let refused: Vec<String> = text.lines().filter_map(|l| l.strip_prefix("RULE NOT FOLLOWED: ")).map(str::to_string).collect();
        if !refused.is_empty() {
            return finish(say("refused", format!("{} rule(s) the router cannot follow; nothing was placed", refused.len()), json!({ "refused_rules": refused })), 3);
        }
        return finish(say("error", format!("the export failed: {}", text.lines().last().unwrap_or("")), json!({})), 4);
    }
    let mut input: crate::model::Board = match std::fs::read_to_string(&unplaced_json).map_err(|e| e.to_string()).and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string())) {
        Ok(b) => b,
        Err(e) => return finish(say("error", format!("cannot read the exported board: {e}"), json!({})), 4),
    };
    let mut constraints = constraints;
    if let Some(m) = value("--fab") {
        constraints.fab = Some(crate::constraints::Fab { maker: m });
    }
    crate::review::carry(&mut input, &constraints);
    let mut placer = match crate::place::Placer::new(&input, &constraints) {
        Ok(p) => p,
        Err(e) => return finish(say("error", e, json!({})), 2),
    };
    // the intent's net classes and pours make a board from a circuit; a board's own stand
    // (only where the board differs: one built from this intent and placed again matches it)
    if !circuit {
        let mut differ: Vec<String> = Vec::new();
        for nc in &constraints.netclass {
            match input.classes.get(&nc.name) {
                None => differ.push(format!("net class {} is not on the board", nc.name)),
                Some(c) => {
                    for (what, want, have) in [("track width", nc.track_width, c.track), ("clearance", nc.clearance, c.clearance)] {
                        if let Some(w) = want.filter(|w| (w - have).abs() > 1e-6) {
                            differ.push(format!("{} {what} is {have} on the board, not {w}", nc.name));
                        }
                    }
                }
            }
        }
        for pr in &constraints.pour {
            if !input.zones.iter().any(|z| input.nets.get(z.net).map(|n| n.name == pr.net).unwrap_or(false)) {
                differ.push(format!("the board has no {} pour", pr.net));
            }
        }
        if !differ.is_empty() {
            placer.notes.push(format!("[[netclass]] and [[pour]] are used only when a board is built from a circuit, and this board's own stand: {} (edit them in KiCad, or build again from the circuit)", differ.join("; ")));
        }
    }
    for n in &placer.notes {
        eprintln!("place: {n}");
    }
    // what fails every placement: refused before any search (KiCad's DRC
    // fails overlapping courtyards unless the project lowers that check)
    let courtyards = std::fs::read_to_string(board.with_extension("kicad_pro"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.pointer("/board/design_settings/rule_severities/courtyards_overlap").and_then(Value::as_str).map(|s| s == "error"))
        .unwrap_or(true);
    let blockers = placer.blockers(courtyards);
    // --check: is the placement it starts from legal, and why not? No routing.
    if args.iter().any(|a| a == "--check") {
        let (w, h) = placer.input_size();
        let (w, h) = (constraints.board.width.unwrap_or(w), constraints.board.height.unwrap_or(h));
        let as_is = placer.problems_as_placed(w, h);
        if !blockers.is_empty() {
            return finish(say("illegal", format!("no placement can work: {}", blockers.join("; ")), json!({ "blockers": blockers, "notes": placer.notes, "problems_as_placed": as_is })), 1);
        }
        return match placer.start(&constraints) {
            Ok(_) => finish(say("legal", format!("the parts can be placed at {w:.1} x {h:.1} mm under the intent file{}", if as_is.is_empty() { String::new() } else { format!(" (not as they stand: {} problem{})", as_is.len(), if as_is.len() == 1 { "" } else { "s" }) }), json!({ "notes": placer.notes, "problems_as_placed": as_is })), 0),
            Err(e) => finish(say("illegal", e, json!({ "problems_as_placed": as_is })), 1),
        };
    }
    if !blockers.is_empty() {
        for b in &blockers {
            eprintln!("place: {b}");
        }
        return finish(say("illegal", format!("no placement can work: {}", blockers.join("; ")), json!({ "blockers": blockers, "notes": placer.notes })), 1);
    }
    // what place does not know goes to the router (--priority, --tries, ...)
    let ours: [&str; 15] = ["--time", "--anneal", "--proxies", "--study", "--intent", "--constraints", "--out", "--report", "--rounds", "--threads", "--seed", "--work", "--python", "--kicad-cli", "--fab"];
    let mut router_args: Vec<String> = Vec::new();
    let mut k = 1;
    while k < args.len() {
        if ours.contains(&args[k].as_str()) {
            k += 2;
            continue;
        }
        if ["--allow-unread-rules", "--whole-pours", "--check"].contains(&args[k].as_str()) {
            k += 1;
            continue;
        }
        router_args.push(args[k].clone());
        k += 1;
    }
    // the search routes each candidate once; the final routing takes the router's own default tries
    let mut search_args: Vec<String> = router_args.clone();
    if let Some(i) = search_args.iter().position(|a| a == "--tries") {
        search_args.drain(i..(i + 2).min(search_args.len()));
    }
    let placer = placer.with_router_args(search_args.clone()).with_anneal(number("--anneal", 200000)).with_time(number("--time", 300) as f64);
    let cores = std::thread::available_parallelism().map(|c| c.get()).unwrap_or(1);
    let fit = crate::tries::threads_that_fit(&input, crate::setup::pick_grid(&input));
    let threads = number("--threads", cores.min(fit).max(1));
    let rounds = number("--rounds", 6);
    let seed = number("--seed", 1) as u64;
    eprintln!("place: {} parts, {} at a time, {} rounds a size", input.footprints.len(), threads, rounds);
    for (b, r) in placer.adopted() {
        eprintln!("place: the keep-out drawn at ({:.1}, {:.1})-({:.1}, {:.1}) moves with {r}, whose courtyard covers most of it", b[0], b[1], b[2], b[3]);
    }
    // --study n: n placements scored as the annealer scores them and routed twice each (work/study.csv)
    // --proxies n: the same placements, measured only (proxies.csv)
    let proxies_only = value("--proxies").and_then(|v| v.parse::<usize>().ok());
    if let Some(n) = value("--study").and_then(|v| v.parse::<usize>().ok()).or(proxies_only) {
        let rows = match placer.study(&constraints, n, threads, seed, proxies_only.is_none()) {
            Ok(r) => r,
            Err(e) => return finish(say("error", e, json!({})), 1),
        };
        let mut csv = String::from("label,cost,trapped,closed,halo,decap,hpwl,crossings,m1,b1,v1,len1,s1,place1,cong1,missed1,m2,b2,v2,len2,s2,place2,cong2,missed2\n");
        for r in &rows {
            let t = r.terms;
            csv += &format!("{},{:.2},{},{:.2},{:.2},{:.2},{:.2},{}", r.label, r.cost, t.trapped, t.closed, t.halo, t.decap, t.hpwl, t.cross);
            for x in &r.runs {
                csv += &format!(",{},{},{},{:.1},{:.1},{},{},{}", x.missing, x.broken, x.vias, x.track_mm, x.secs, x.causes[0], x.causes[1], x.causes[2]);
            }
            csv += "\n";
        }
        let path = work.join(if proxies_only.is_some() { "proxies.csv" } else { "study.csv" });
        let _ = std::fs::write(&path, csv);
        println!("study: {} placements, {}", rows.len(), path.display());
        return 0;
    }

    let placed = match placer.search(&constraints, threads, rounds, seed) {
        Ok(p) => p,
        Err(e) => return finish(say("not complete", e, json!({})), 1),
    };
    let (wi, hi) = placer.input_size();
    // PLUMB_PLACE_DUMP: the board as the placement saw it, to set against KiCad's export
    // (route it with `plumb dump.json out.json --tries 1`); and the chosen placement
    // judged again from that file, which must agree with the search
    if let Some(path) = std::env::var_os("PLUMB_PLACE_DUMP") {
        let b = placer.board_at(&placed.poses, placed.w, placed.h);
        let _ = std::fs::write(&path, serde_json::to_string(&b).unwrap());
        if let Ok(back) = std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|t| serde_json::from_str::<crate::model::Board>(&t).map_err(|e| e.to_string())) {
            let o = crate::run::route(&back, crate::setup::options(&search_args, &back));
            eprintln!("place dump: the search said {} missing; the dumped board routes {} missing", placed.out.missing, o.missing);
        }
    }
    let plan = placer.plan(&placed.poses, placed.w, placed.h);
    let plan_path = work.join("placement.json");
    if std::fs::write(&plan_path, serde_json::to_string_pretty(&plan).unwrap()).is_err() {
        return finish(say("error", "cannot write the placement".into(), json!({})), 4);
    }
    match Command::new(&python).arg(work.join("py").join("kicad_place.py")).arg(&board).arg(&plan_path).output() {
        Ok(o) if o.status.success() => {}
        Ok(o) => return finish(say("error", format!("writing the placement failed: {}", String::from_utf8_lossy(&o.stderr).lines().last().unwrap_or("")), json!({})), 4),
        Err(e) => return finish(say("error", format!("cannot run the placement writer: {e}"), json!({})), 4),
    }
    // routed and judged as `route` does
    let mut routed = Report { verdict: "error".into(), summary: String::new(), board: board.display().to_string(), refused_rules: Vec::new(), notes: Vec::new(), router: None, drc: None, pours_split: Vec::new(), files: json!({}), seconds: 0.0, review: Vec::new(), fab: None };
    // the final route as the search judged it: one try, unless more are asked for
    let mut final_args = router_args.clone();
    if !final_args.iter().any(|a| a == "--tries") {
        final_args.extend(["--tries".to_string(), "1".to_string()]);
    }
    let status = run(&board, &work, &final_args, allow, value("--python"), value("--kicad-cli"), &constraints, applied, &mut routed);
    // whole pours asked for: a pour in pieces is not complete
    let status = if constraints.board.whole_pours && status == 0 && !routed.pours_split.is_empty() {
        routed.verdict = "not complete".into();
        routed.summary = format!("{}; the constraints ask every pour whole", routed.summary);
        1
    } else {
        status
    };
    let near: Vec<Value> = placer.near_report(&placed.poses).into_iter().map(|(p, to, d, w)| json!({ "part": p, "to": to, "mm": round(d), "within": w })).collect();
    let tried: Vec<Value> = placed.tried.iter().map(|&(w, h, ok, missing, evals)| json!({ "width": w, "height": h, "complete": ok, "missing": if missing == usize::MAX { Value::Null } else { json!(missing) }, "candidates": evals })).collect();
    let verdict = routed.verdict.clone();
    // the search judges by the router; the verdict is KiCad's: say where they part
    let parted = match (placed.complete, verdict.as_str()) {
        (false, "complete") => "; the search never counted this size complete (a thermal spoke in doubt, or the copper it judged), but KiCad's DRC passes the board".to_string(),
        (true, v) if v != "complete" => "; the search counted this size complete by the router's own checks, but KiCad's DRC does not (see route.drc)".to_string(),
        _ => String::new(),
    };
    let summary = format!("{:.1} x {:.1} mm (input {:.1} x {:.1}); {}{}{parted}", placed.w, placed.h, wi, hi, routed.summary, placed.stopped.as_ref().map(|s| format!("; search stopped: {s}")).unwrap_or_default());
    let extra = json!({
        "size": { "width": placed.w, "height": placed.h },
        "input_size": { "width": wi, "height": hi },
        "tried": tried,
        "search": { "complete": placed.complete, "router_missing": placed.out.missing, "stopped": placed.stopped },
        "near": near,
        "notes": placer.notes,
        "keepouts_with_parts": plan["keepouts_with_parts"],
        "parts": plan["parts"],
        "route": serde_json::to_value(&routed).unwrap(),
        "files": { "unplaced": unplaced, "placement": plan_path },
    });
    finish(say(&verdict, summary, extra), status)
}

fn round(v: f64) -> f64 {
    crate::place::snap(v)
}

const BUILD_USAGE: &str = "usage: plumb build circuit.net|circuit.kicad_sch [--intent file.toml] [--out board.kicad_pcb]";

/// A circuit (a KiCad netlist, or a schematic exported to one) built into a
/// board: every footprint loaded and wired, beside the outline, with the
/// layers, pours and net classes the intent file gives. Returns what was
/// built, or why not.
fn build_from_circuit(input: &Path, intent: &Path, out: &Path, work: &Path, python: &Path, cli: Option<String>) -> Result<Value, String> {
    std::fs::create_dir_all(work.join("py")).map_err(|e| format!("cannot make the work folder {}: {e}", work.display()))?;
    for (name, text) in SCRIPTS {
        std::fs::write(work.join("py").join(name), text).map_err(|e| format!("cannot write {name}: {e}"))?;
    }
    let net = if input.extension().and_then(|e| e.to_str()) == Some("kicad_sch") {
        let kicad_cli = find_kicad_cli(cli)?;
        let net = work.join("circuit.net");
        let o = Command::new(&kicad_cli).args(["sch", "export", "netlist", "--format", "kicadsexpr", "--output"]).arg(&net).arg(input).output().map_err(|e| e.to_string())?;
        if !o.status.success() || !net.exists() {
            return Err(format!("the schematic's netlist could not be exported: {}", String::from_utf8_lossy(&o.stderr).lines().last().unwrap_or("")));
        }
        net
    } else {
        input.to_path_buf()
    };
    let o = Command::new(python).arg(work.join("py").join("kicad_build.py")).arg(&net).arg(intent).arg(out).output().map_err(|e| format!("cannot run {}: {e}", python.display()))?;
    let line = String::from_utf8_lossy(&o.stdout).lines().last().unwrap_or("").to_string();
    let v: Value = serde_json::from_str(&line).map_err(|_| format!("the build failed: {}", String::from_utf8_lossy(&o.stderr).lines().last().unwrap_or("")))?;
    match v.get("error").and_then(Value::as_str) {
        Some(e) => Err(e.to_string()),
        None => Ok(v),
    }
}

/// `plumb build`: a circuit and its intent into a board, the parts
/// beside it for `place`.
pub fn build(args: &[String]) -> i32 {
    let Some(input) = args.first().filter(|a| !a.starts_with("--")).map(PathBuf::from) else {
        eprintln!("{BUILD_USAGE}");
        return 2;
    };
    let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let stem = input.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let dir = input.parent().map(Path::to_path_buf).unwrap_or_default();
    let intent = value("--intent").map(PathBuf::from).unwrap_or_else(|| dir.join(format!("{stem}.intent.toml")));
    let out = value("--out").map(PathBuf::from).unwrap_or_else(|| dir.join(format!("{stem}.kicad_pcb")));
    match std::fs::read_to_string(&intent).map_err(|e| e.to_string()).and_then(|t| crate::constraints::Constraints::parse(&t)) {
        Ok(_) => {}
        Err(e) => {
            println!("ERROR: the intent file {} cannot be read: {e}", intent.display());
            return 2;
        }
    }
    let python = match find_python(value("--python")) {
        Ok(p) => p,
        Err(e) => {
            println!("ERROR: {e}");
            return 4;
        }
    };
    let work = out.parent().map(Path::to_path_buf).unwrap_or_default().join(".plumb").join(out.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default());
    match build_from_circuit(&input, &intent, &out, &work, &python, value("--kicad-cli")) {
        Ok(v) => {
            println!("BUILT: {} parts, {} nets, {} layers, {} x {} mm (board: {})", v["parts"], v["nets"], v["layers"], v["size"][0], v["size"][1], out.display());
            0
        }
        Err(e) => {
            println!("ERROR: {e}");
            2
        }
    }
}
