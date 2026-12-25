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

const SCRIPTS: [(&str, &str); 14] = [
    ("kicad_export.py", include_str!("../tools/kicad_export.py")),
    ("kicad_build.py", include_str!("../tools/kicad_build.py")),
    ("kicad_fab.py", include_str!("../tools/kicad_fab.py")),
    ("fab_presets.json", include_str!("../tools/fab_presets.json")),
    ("kicad_place.py", include_str!("../tools/kicad_place.py")),
    ("kicad_import.py", include_str!("../tools/kicad_import.py")),
    ("kicad_silk.py", include_str!("../tools/kicad_silk.py")),
    ("kicad_fabfiles.py", include_str!("../tools/kicad_fabfiles.py")),
    ("kicad_probe.py", include_str!("../tools/kicad_probe.py")),
    ("kicad_rules.py", include_str!("../tools/kicad_rules.py")),
    ("kicad_items.py", include_str!("../tools/kicad_items.py")),
    ("kicad_versions.py", include_str!("../tools/kicad_versions.py")),
    ("kicad_rule_tables.py", include_str!("../tools/kicad_rule_tables.py")),
    ("pour_check.py", include_str!("../tools/pour_check.py")),
];

const USAGE: &str = "usage: plumb route board.kicad_pcb [--intent file.toml] [--fab maker] [--report file.json] [--work dir] [--python path] [--kicad-cli path] [--allow-unread-rules] [--whole-pours] [--silk] [router options]";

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
    /// The references put where they can be read (`--silk`; `place` does it
    /// unless `--keep-silk`): how many placed, made smaller, hidden.
    silk: Option<Value>,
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
        eprintln!("{USAGE}\n\nRoutes the board in place, beside its project and rule files, then KiCad's DRC, the review and,\nwith a maker (--fab or [fab] in the intent file), the maker's limits. Report: board.route.json.\n  --intent f.toml   currents, review limits, maker (default board.intent.toml beside it)\n  --fab maker       jlcpcb, pcbway, oshpark, aisler-hasl, aisler-enig, eurocircuits, seeed\n  --tries n         settings tried at once (default 21; 1 for one quick run)\n  --priority nets   route these first; --ignore nets: leave them; see README for the rest\n  --silk            put each reference where it can be read (off pads and other silk; hidden where there is no room)\n  --allow-unread-rules  route even if some custom rules cannot be followed\nExit 0 complete, 1 not complete, 2 bad command line, 3 refused, 4 a tool failed.");
        return 0;
    }
    let Some(board) = args.first().filter(|a| !a.starts_with("--")).map(PathBuf::from) else {
        eprintln!("{USAGE}");
        return 2;
    };
    if board.extension().and_then(|e| e.to_str()) != Some("kicad_pcb") || !board.exists() {
        eprintln!("plumb: {}", if board.exists() { format!("{} is not a KiCad board file", board.display()) } else { format!("there is no file {}", board.display()) });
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
        silk: None,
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
    report.seconds = (t0.elapsed().as_secs_f64() * 10.0).round() / 10.0;
    let text = report_text(&serde_json::to_value(&report).unwrap(), true);
    if let Err(e) = std::fs::write(&report_path, text) {
        eprintln!("plumb: cannot write {}: {e}", report_path.display());
        return 4;
    }
    println!("{}: {} (report: {})", report.verdict.to_uppercase(), report.summary, report_path.display());
    status
}

#[allow(clippy::too_many_arguments)]
#[allow(clippy::too_many_arguments)]
/// A report as text, what it says first: its verdict, its summary and, of a fab report, the
/// placement file to upload, then the rest in its usual order. serde_json writes an object's
/// keys by the alphabet, which put `summary` 14th of 17 in a fab report, behind 15,000 letters
/// of `assembly`, where the guide said "at the top" (2026-12-09).
pub(crate) fn report_text(v: &Value, pretty: bool) -> String {
    const FIRST: [&str; 7] = ["verdict", "ready", "summary", "placement_to_upload", "how_to_order", "placement_is", "state"];
    let whole = |x: &Value| if pretty { serde_json::to_string_pretty(x).unwrap_or_default() } else { serde_json::to_string(x).unwrap_or_default() };
    let Some(map) = v.as_object() else { return whole(v) };
    let keys = FIRST.iter().copied().filter(|k| map.contains_key(*k)).map(str::to_string).chain(map.keys().filter(|k| !FIRST.contains(&k.as_str())).cloned());
    let body: Vec<String> = keys.map(|k| format!("{}{}:{}{}", if pretty { "  " } else { "" }, serde_json::to_string(&k).unwrap_or_default(), if pretty { " " } else { "" }, whole(&map[&k]).replace('\n', "\n  "))).collect();
    if body.is_empty() {
        return "{}".into();
    }
    if pretty { format!("{{\n{}\n}}", body.join(",\n")) } else { format!("{{{}}}", body.join(",")) }
}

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
    // the board as this run found it; the unrouted copy is only replaced by a board with no
    // copper drawn (routing a routed board again used to write the routed one over it)
    let before = work.join("before.kicad_pcb");
    report.files = json!({ "before": before, "unrouted": unrouted, "drc": drc_json, "board_json": board_json, "routed_json": routed_json });
    if let Err(e) = std::fs::copy(board, &before) {
        return fail(report, format!("cannot keep the board as it was: {e}"));
    }

    // the board maker's limits as a floor on the rules, before anything reads them
    let mut fab_findings: Option<Vec<Value>> = None;
    if let Some(v) = applied {
        // applied already (by `place`, before its own export): its changes stand
        fab_findings = v.get("findings").and_then(Value::as_array).cloned();
        report.fab = Some(v);
    } else if intent.has_limits() {
        let pro = board.with_extension("kicad_pro");
        let _ = std::fs::copy(&pro, work.join("original.kicad_pro"));
        let out = match limits_command(&python, work, board, intent, false).and_then(|mut c| c.output().map_err(|e| format!("cannot run the fab preset: {e}"))) {
            Ok(o) => o,
            Err(e) => return fail(report, e),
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
    // pads outside the outline cannot be connected: said before the routing, as it is the outline
    // that wants looking at when there are many (an edge drawing KiCad builds into something else)
    let off = crate::why::pads_off_board(&b);
    if !off.is_empty() {
        let with_net = b.pads.iter().filter(|p| p.net.is_some()).count();
        let note = format!("{} of the board's {} connected pads lie outside its outline as KiCad builds it from Edge.Cuts: no track may reach them, so the board cannot be completed as it is", off.len(), with_net);
        eprintln!("note: {note}");
        report.notes.push(note);
    }
    let (had_tracks, had_vias) = (b.tracks.len(), b.vias.len());
    if had_tracks + had_vias == 0 || !unrouted.exists() {
        let _ = std::fs::copy(&before, &unrouted);
    }
    crate::review::carry(&mut b, intent);
    let mut full: Vec<String> = vec!["plumb".into(), board_json.display().to_string(), routed_json.display().to_string()];
    full.extend(router_args.iter().filter(|a| a.as_str() != "--silk" && a.as_str() != "--no-picture").cloned());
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
    if let Some(mut findings) = fab_findings {
        // (a pad too near a hole of its own footprint: the board's hole clearance is the maker's
        // by now, and this used to be said to be within limits while KiCad failed the board on it)
        findings.extend(crate::place::blockers::pads_near_own_holes(&b).into_iter().map(|f| json!({ "pad": format!("{}.{}", f.part, f.pad), "what": "pad to a hole of its own footprint", "mm": round(f.mm), "needs": f.needs, "pads": f.pads, "text": f.text() })));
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

    // references where they can be read (`place`, or --silk): after the copper, before the checks
    if router_args.iter().any(|a| a == "--silk") {
        let mut silk = py("kicad_silk.py");
        silk.arg(board);
        if intent.board.labels == Some(false) {
            silk.arg("--no-labels");
        }
        // the words the intent asks beside parts ([[label]])
        if !intent.label.is_empty() {
            let words: Vec<Value> = intent.label.iter().map(|l| json!({ "part": l.part, "text": l.text })).collect();
            let path = work.join("words.json");
            if let Err(e) = std::fs::write(&path, Value::Array(words).to_string()) {
                return fail(report, format!("cannot write the labels for the silkscreen: {e}"));
            }
            silk.arg("--words").arg(&path);
        }
        match silk.output() {
            Ok(o) if o.status.success() => {
                report.silk = String::from_utf8_lossy(&o.stdout).lines().rev().find(|l| l.starts_with('{')).and_then(|l| serde_json::from_str(l).ok());
                // a word that was asked for and is not on the board is said, not only listed
                for w in report.silk.as_ref().and_then(|s| s.get("words_not_written")).and_then(Value::as_array).into_iter().flatten() {
                    report.notes.push(format!("the [[label]] {:?} for {} is not on the board: {}", w["text"].as_str().unwrap_or(""), w["part"].as_str().unwrap_or(""), w["why"].as_str().unwrap_or("")));
                }
            }
            Ok(o) => return fail(report, format!("the silkscreen tidy failed: {}", said(&o).lines().last().unwrap_or(""))),
            Err(e) => return fail(report, format!("cannot run the silkscreen tidy: {e}")),
        }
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

    // pictures of the board as it now is, beside it (under half a second each; --no-picture for
    // batch runs): from the top; from the back where parts are there; and its schematic, where
    // there is one (drawn again only when the schematic is newer than its picture)
    if !router_args.iter().any(|a| a == "--no-picture") {
        let named = |suffix: &str| board.with_file_name(format!("{}{suffix}.png", board.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()));
        if crate::picture::board(&kicad_cli, board, "top", &named("")) {
            report.files["picture"] = json!(named("").display().to_string());
        }
        if b.footprints.iter().any(|f| f.side != 0) && crate::picture::board(&kicad_cli, board, "bottom", &named("-back")) {
            report.files["picture_back"] = json!(named("-back").display().to_string());
        }
        let sch = board.with_extension("kicad_sch");
        if has_schematic {
            let png = named("-schematic");
            let age = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
            let fresh = matches!((age(&png), age(&sch)), (Some(p), Some(s)) if p >= s);
            match if fresh { Ok(()) } else { crate::picture::schematic(&kicad_cli, &sch, &png, work) } {
                Ok(()) => report.files["schematic_picture"] = json!(png.display().to_string()),
                Err(e) => eprintln!("note: no picture of the schematic: {e}"),
            }
        }
    }

    // is each pour one piece
    if let Ok(out) = py("pour_check.py").arg(board).output() {
        report.pours_split = pours_split(&said(&out));
        // (one fact, said one way: the review's planes check judged the router's own picture
        // of the pours and said "every pour whole" beside this warning from KiCad's fill; 2026-12-06)
        if let (false, Some(planes)) = (report.pours_split.is_empty(), report.review.iter_mut().find(|c| c.check == "planes" && c.status == "pass")) {
            let said: Vec<String> = report.pours_split.iter().map(|p| format!("{} ({})", p["net"].as_str().unwrap_or(""), p["apart"].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join("; "))).collect();
            planes.status = "warn".into();
            planes.summary = format!("as KiCad fills them, {} pour{} a piece that joins the rest only through a track or a surface pad: {} (pours_split)", report.pours_split.len(), if report.pours_split.len() == 1 { " has" } else { "s have" }, said.join(", "));
        }
    }
    // KiCad's own warnings (silkscreen off the board or over pads, ...): the
    // errors above judge the board, these go to the review
    let warn_json = work.join("drc-warnings.json");
    if Command::new(&kicad_cli).args(["pcb", "drc", "--severity-warning", "--format", "json", "--units", "mm", "--output"]).arg(&warn_json).arg(board).output().is_ok() {
        if let Ok(w) = std::fs::read_to_string(&warn_json).map_err(|e| e.to_string()).and_then(|t| serde_json::from_str::<Value>(&t).map_err(|e| e.to_string())) {
            let mut kinds: Vec<(String, usize, Vec<Value>)> = Vec::new();
            let mut silk: Vec<Value> = Vec::new();
            // Parts the intent puts on an edge have their silkscreen at the edge, and where a mark
            // of it lies beyond the courtyard the edge cuts it: KiCad warns, the maker trims it,
            // and nothing is wrong. Said apart, and no warning of the review's (an agent's sensor
            // on the left edge, its pin 1 mark over it, 2026-12-05).
            let at_edge: Vec<&str> = intent.edge.iter().flat_map(|e| e.parts.iter()).chain(intent.facing.iter().flat_map(|f| f.parts.iter())).map(String::as_str).collect();
            let mut cut: Vec<String> = Vec::new();
            for v in w.get("violations").and_then(Value::as_array).into_iter().flatten() {
                let t = v.get("type").and_then(Value::as_str).unwrap_or("?").to_string();
                if t == "silk_edge_clearance" {
                    // ("Polygon of U3 on F.Silkscreen")
                    let part = v.get("items").and_then(Value::as_array).into_iter().flatten().filter_map(|i| i.get("description").and_then(Value::as_str)).find_map(|d| d.split(" of ").nth(1).and_then(|rest| rest.split_whitespace().next()).filter(|r| at_edge.contains(r)));
                    if let Some(r) = part {
                        if !cut.iter().any(|c| c == r) {
                            cut.push(r.to_string());
                        }
                        continue;
                    }
                }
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
            let mut items: Vec<Value> = kinds.iter().map(|(t, c, ex)| json!({ "type": t, "count": c, "first": ex })).collect();
            // (said apart from what KiCad warns of: "1 silk_over_copper (the silkscreen of J1 is cut by
            // the edge: expected)" read as if the one warning, a mark over another part's pad, were
            // the expected one, 2026-12-06)
            let edge_note = if cut.is_empty() { String::new() } else { format!("; not counted, as expected: the silkscreen of {} is cut by the edge the intent puts {} on, and the maker trims it", cut.join(", "), if cut.len() == 1 { "it" } else { "them" }) };
            if !cut.is_empty() {
                items.push(json!({ "type": "silk_edge_clearance", "expected": true, "parts": cut, "why": "parts the intent puts on an edge: their silkscreen is cut by it" }));
            }
            // A footprint's own drawing on the silkscreen cut by another part's pad: said by the
            // parts' names. It is most often the first part's pin-1 mark (a triangle or a dot
            // beside pad 1, outside its courtyard), and "Polygon of U2 ... Pad 1 of C1" was read
            // as an outline and called harmless in two reports of three (2026-12-09).
            let mut marks: Vec<String> = Vec::new();
            for (_, _, examples) in kinds.iter().filter(|k| k.0 == "silk_over_copper") {
                for ex in examples {
                    let said: Vec<&str> = ex["items"].as_array().into_iter().flatten().filter_map(|i| i["description"].as_str()).collect();
                    let drawing = said.iter().find_map(|d| ["Polygon of ", "Circle of ", "Arc of "].iter().find_map(|start| d.strip_prefix(start)).filter(|rest| rest.contains("Silkscreen")).and_then(|rest| rest.split_whitespace().next()));
                    let pad = said.iter().find_map(|d| d.strip_prefix("Pad ").and_then(|rest| rest.split(" of ").nth(1)).and_then(|rest| rest.split_whitespace().next()));
                    if let (Some(of), Some(by)) = (drawing, pad) {
                        if of != by {
                            marks.push(format!("a mark {of}'s footprint draws on the silkscreen is cut by a pad of {by}"));
                        }
                    }
                }
            }
            let mark_note = if marks.is_empty() { String::new() } else { format!(" ({}: a footprint's small polygon or circle there is most often its pin-1 mark, and the maker prints no silkscreen on a pad, so that mark may be gone from the board; {} moved off it keeps it)", marks.join("; "), if marks.len() == 1 { "the other part" } else { "the other parts" }) };
            report.review.push(crate::review::Check {
                check: "kicad_warnings".into(),
                status: if n == 0 { "pass".into() } else { "warn".into() },
                summary: if n == 0 { format!("KiCad's DRC warns of nothing{edge_note}") } else { format!("KiCad's DRC warns: {}{mark_note}{edge_note}", kinds.iter().map(|(t, c, _)| format!("{c} {t}")).collect::<Vec<_>>().join(", ")) },
                items,
            });
        }
    }
    let (fails, warns) = (report.review.iter().filter(|c| c.status == "fail").count(), report.review.iter().filter(|c| c.status == "warn").count());
    // (a "skip" is a check with nothing to check: neither)
    // (a check with nothing to measure is said: "all checks pass" over a current check that had no
    // currents given was repeated in a report as a pass; 2026-12-06)
    // (each with why, in a few words: "nothing to measure: current" read as a board with no
    // current to speak of, where no [[current]] had been given; 2026-12-08)
    let skipped: Vec<String> = report.review.iter().filter(|c| c.status == "skip").map(|c| match c.check.as_str() {
        "current" => "current (no [[current]] given)".to_string(),
        // (the nets that read as a pair and are not named as one are in the check's own text:
        // the line's "no nets named as one" hid them; 2026-12-09)
        "pairs" => match c.summary.split_once("; ").map(|x| x.1).filter(|rest| rest.contains("not named as one")) {
            Some(rest) => format!("pairs (no nets named as one; {rest})"),
            None => "pairs (no nets named as one)".to_string(),
        },
        "exposed_pads" => "exposed_pads (none found)".to_string(),
        "planes" => "planes (no pour)".to_string(),
        "decoupling" => "decoupling (no IC supply pin with a capacitor on its rail)".to_string(),
        other => other.to_string(),
    }).collect();
    let skips = if skipped.is_empty() { String::new() } else { format!(" ({} not run: {})", skipped.len(), skipped.join(", ")) };
    let review_line = if fails + warns > 0 { format!("; review: {fails} fail, {warns} warn{skips}") } else if skipped.is_empty() { "; review: all checks pass".to_string() } else { format!("; review: no check fails or warns{skips}") };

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
    // connectors whose pins are not labelled, and words asked for that are not written: in the
    // verdict line, since a board called complete with its hand-wired terminal unnamed read as done
    let bare_silk = {
        let names = |key: &str, field: &str| -> Vec<String> { report.silk.as_ref().and_then(|s| s.get(key)).and_then(Value::as_array).into_iter().flatten().filter_map(|x| x.get(field).and_then(Value::as_str)).map(str::to_string).collect() };
        // (not a connector whose pins are closer than a label is tall: nothing would label it)
        let pins: Vec<String> = report.silk.as_ref().and_then(|s| s.get("not_labelled")).and_then(Value::as_array).into_iter().flatten().filter(|x| x.get("tight").and_then(Value::as_bool) != Some(true)).filter_map(|x| x.get("part").and_then(Value::as_str)).map(str::to_string).collect();
        let words = names("words_not_written", "text");
        let mut said = Vec::new();
        if !pins.is_empty() {
            said.push(format!("pins NOT labelled on the silkscreen: {} (silk.not_labelled says why)", pins.join(", ")));
        }
        if !words.is_empty() {
            said.push(format!("words asked for and not written: {} (silk.words_not_written)", words.join(", ")));
        }
        // (a part whose reference is not printed: a person told to check pin 1 of U2 finds no U2
        // on the board, and it was said only in silk.hidden_parts; 2026-12-06)
        let hidden: Vec<String> = report.silk.as_ref().and_then(|s| s.get("hidden_parts")).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
        if !hidden.is_empty() {
            // (and which of them nothing else on the board tells apart: `hidden_alike`)
            let alike: Vec<String> = report.silk.as_ref().and_then(|s| s.get("hidden_alike")).and_then(Value::as_array).into_iter().flatten().take(3).filter_map(|g| g["parts"].as_array().map(|p| { let all: Vec<&str> = p.iter().filter_map(Value::as_str).collect(); if all.len() > 4 { format!("{} and {} more", all[..4].join(", "), all.len() - 4) } else { all.join(", ") } })).collect();
            let alike = if alike.is_empty() { String::new() } else { format!("; of those, parts of one package and different values, which only a printed reference tells apart on the board: {}", alike.join("; ")) };
            said.push(format!("references NOT printed for want of room: {} (a [[label]] with the reference as its text keeps room for one{alike})", hidden.join(", ")));
        }
        if said.is_empty() { String::new() } else { format!("; {}", said.join("; ")) }
    };
    if clean {
        report.verdict = "complete".into();
        report.summary = format!(
            "KiCad's DRC finds nothing wrong; {}{}",
            if had_tracks + had_vias > 0 {
                format!("{} tracks and {} vias added to the {} tracks and {} vias already there", routed.tracks.len(), routed.vias.len(), had_tracks, had_vias)
            } else {
                format!("{} tracks, {} vias", routed.tracks.len(), routed.vias.len())
            },
            if split { format!("; warning: {} pour{} in pieces joined only through tracks (pours_split)", report.pours_split.len(), if report.pours_split.len() == 1 { "" } else { "s" }) } else { String::new() }
        ) + &review_line + &bare_silk;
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

const PLACE_USAGE: &str = "usage: plumb place board.kicad_pcb|circuit.net|circuit.kicad_sch [--out board.kicad_pcb] [--intent file.toml] [--fab maker] [--report file.json] [--budget n] [--time s] [--width n] [--anneal n] [--rounds n] [--threads n] [--seed n] [--keep-silk] [--no-pin-check] [--work dir] [--python path] [--kicad-cli path] [--allow-unread-rules]";

/// `plumb place board.kicad_pcb`: the parts placed as the intent file
/// allows (board.intent.toml beside the board unless named), the
/// outline made as small as asked, then routed and judged as `route` does.
/// The board is changed in place; the unplaced one is kept in the work
/// folder. Report: board.place.json. Exit status as `route`, and 2 for a
/// constraints file that cannot be followed as written.
pub fn place(args: &[String]) -> i32 {
    let t0 = Instant::now();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        eprintln!("{PLACE_USAGE}\n\nMoves the parts as the intent file allows (or builds the board first from a circuit), shrinks the\noutline if asked, then routes and checks the result as `route` does. Report: board.place.json.\n  --intent f.toml   placement, review and maker intent (default board.intent.toml beside it)\n  --out f.kicad_pcb  the board to build from a circuit (default beside it)\n  --check           only say whether the placement as it starts is legal, and why not: no routing\n  --budget n        the search's budget in routed candidates: the same answer on any machine and under any load\n  --time s          or in seconds (default 300 when no budget is given; 0: none): then the best so far\n  --width n         candidates a round (default 16); --threads n: how many run at once (the answer does not depend on it)\n  --anneal n        annealing moves per chain before routing, one chain a thread (default 200000; 0: none)\n  --rounds n        rounds of routed candidates at each size (default 6); --threads n; --seed n\n  --fab maker       a board maker's limits as a floor on the rules\n  router options (--priority nets, ...) go to the router, in the search and at the end; the final\n  route takes one try, as the search judged the placement (--tries n for more at the end)\nProgress: one line a round; \"review\" there is the review's penalty for a complete candidate\n(lower is better: decaps far from pins, plane cuts, pairs apart, failing checks).");
        return 0;
    }
    let Some(first) = args.first().filter(|a| !a.starts_with("--")).map(PathBuf::from) else {
        eprintln!("{PLACE_USAGE}");
        return 2;
    };
    // (said first: a circuit that is not there was answered "there is no intent file", 2026-12-08)
    if !first.exists() {
        println!("ERROR: there is no file {}", first.display());
        return 2;
    }
    // a circuit: built into a board first (--out, else beside it)
    let mut check_report: Option<PathBuf> = None;
    // (what the build has to say that belongs in the placement's notes)
    let mut build_notes: Vec<String> = Vec::new();
    // (and what it says of the schematic it drew: KiCad's electrical rules check, things drawn one
    // over another, pins on no net. It was only in the build's own report, which no reply carried,
    // and three boards went out with ERC errors nobody had seen; 2026-12-06)
    let mut schematic: Option<Value> = None;
    let circuit = matches!(first.extension().and_then(|e| e.to_str()), Some("net") | Some("kicad_sch"));
    let board = if circuit {
        let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
        let stem = first.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let dir = first.parent().map(Path::to_path_buf).unwrap_or_default();
        let out = value("--out").map(PathBuf::from).unwrap_or_else(|| dir.join(format!("{stem}.kicad_pcb")));
        let intent = value("--intent").or_else(|| value("--constraints")).map(PathBuf::from).unwrap_or_else(|| dir.join(format!("{stem}.intent.toml")));
        // the intent file read before anything is built: a wrong key must not leave a board behind
        if let Ok(text) = std::fs::read_to_string(&intent) {
            if let Err(e) = crate::constraints::Constraints::parse(&text) {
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
        // --check builds its own copy in the work folder: a board placed and routed
        // under that name stays as it is (a trial run lost 117 tracks to a check)
        let checking = args.iter().any(|a| a == "--check");
        let built_for = out.clone();
        let out = if checking { work.join("check").join(out.file_name().unwrap_or_default()) } else { out };
        if checking {
            let _ = std::fs::create_dir_all(work.join("check"));
        } else if out.exists() {
            // placing again: the board that was there is kept
            let _ = std::fs::create_dir_all(&work);
            let _ = std::fs::copy(&out, work.join("previous.kicad_pcb"));
        }
        check_report = checking.then(|| built_for.with_extension("place.json"));
        match build_from_circuit(&first, &intent, &out, &work, &python, value("--kicad-cli"), !args.iter().any(|a| a == "--no-pin-check")) {
            Err(e) => {
                println!("ERROR: the board could not be built from {}: {e}", first.display());
                return 2;
            }
            Ok(built) => {
                // the schematic drawn beside the board, where things lie one over another on it:
                // said here, since it was only in the build's own report and a symbol drawn over
                // a pin's labels went to a person unseen (2026-12-06)
                schematic = Some(built["schematic"].clone());
                // (what the builder had to do to load a footprint: drawings KiCad cannot read left out)
                build_notes.extend(built["notes"].as_array().into_iter().flatten().filter_map(|n| n.as_str().map(str::to_string)));
                let errors = built["schematic"]["erc"]["errors"].as_u64().unwrap_or(0);
                if errors > 0 {
                    let first: Vec<String> = built["schematic"]["erc"]["first"].as_array().into_iter().flatten().filter(|f| f["severity"] == json!("error")).filter_map(|f| f["description"].as_str().map(|d| { let about: Vec<&str> = f["about"].as_array().into_iter().flatten().filter_map(Value::as_str).collect(); if about.is_empty() { d.to_string() } else { format!("{d} ({}{})", about.join(" and "), if about.iter().any(|x| x.contains("#FLG")) { "; #FLG is the power flag this drawing puts on each supply net, so the finding is that the other pin, typed as an output by its symbol, is wired to a supply net" } else { "" }) } })).take(3).collect();
                    build_notes.push(format!("KiCad's electrical rules check of the schematic drawn beside the board finds {errors} error{}: {} (schematic.erc; they do not stop the board)", if errors == 1 { "" } else { "s" }, first.join("; ")));
                }
                let past: Vec<&str> = built["drawn_past_courtyard"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                if !past.is_empty() {
                    build_notes.push(format!("drawn past its own courtyard: {}. Parts are placed clear of courtyards only, so such a part's body may stand over a neighbour: an [[apart]] keeps others off, or the footprint's courtyard is redrawn (lookup_part on the footprint gives both boxes)", past.join(", ")));
                }
                let over: Vec<&str> = built["schematic"]["overlaps"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                if !over.is_empty() {
                    build_notes.push(format!("the schematic drawn beside the board has {} one over another: {}{} (the circuit in it is the same; it reads less cleanly there, and the picture shows where)", if over.len() == 1 { "1 pair of things".to_string() } else { format!("{} pairs of things", over.len()) }, over.iter().take(4).cloned().collect::<Vec<_>>().join("; "), if over.len() > 4 { format!("; and {} more (schematic.overlaps in {})", over.len() - 4, out.with_extension("build.json").file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default()) } else { String::new() }));
                }
            }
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
        // a check's report and work folder stay beside the circuit, not beside its own copy of the board
        if let Some(r) = check_report.filter(|_| value("--report").is_none()) {
            a.extend(["--report".to_string(), r.display().to_string()]);
            if value("--work").is_none() {
                a.extend(["--work".to_string(), board.parent().and_then(Path::parent).map(|w| w.display().to_string()).unwrap_or_default()]);
            }
        }
        a
    } else {
        args.to_vec()
    };
    let args = &args[..];
    if board.extension().and_then(|e| e.to_str()) != Some("kicad_pcb") || !board.exists() {
        eprintln!("plumb: {}", if board.exists() { format!("{} is not a KiCad board file", board.display()) } else { format!("there is no file {}", board.display()) });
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
        if let Some(drawn) = &schematic {
            v["schematic"] = drawn.clone();
        }
        v
    };
    let finish = |mut v: Value, status: i32| -> i32 {
        v["seconds"] = json!((t0.elapsed().as_secs_f64() * 10.0).round() / 10.0);
        if let Err(e) = std::fs::write(&report_path, report_text(&v, true)) {
            eprintln!("plumb: cannot write {}: {e}", report_path.display());
            return 4;
        }
        println!("{}: {} (report: {})", v["verdict"].as_str().unwrap_or("").to_uppercase(), v["summary"].as_str().unwrap_or(""), report_path.display());
        status
    };

    let constraints = match std::fs::read_to_string(&constraints_path) {
        Ok(t) => match crate::constraints::Constraints::parse(&t) {
            Ok(c) => c,
            Err(e) => return finish(say("error", format!("the intent file {} cannot be read: {e}", constraints_path.display()), json!({})), 2),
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
    let mut constraints = constraints;
    if let Some(m) = value("--fab") {
        constraints.fab = Some(crate::constraints::Fab { maker: m });
    }
    let mut applied: Option<Value> = None;
    if constraints.has_limits() {
        let _ = std::fs::copy(board.with_extension("kicad_pro"), work.join("original.kicad_pro"));
        // (a board just built from a circuit has its parts in a pile: nothing is measured between one
        // footprint and another until they are placed)
        let mut preset = match limits_command(&python, &work, &board, &constraints, circuit) {
            Ok(c) => c,
            Err(e) => return finish(say("error", e, json!({})), 4),
        };
        match preset.output() {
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
    let input: crate::model::Board = match std::fs::read_to_string(&unplaced_json).map_err(|e| e.to_string()).and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string())) {
        Ok(b) => b,
        Err(e) => return finish(say("error", format!("cannot read the exported board: {e}"), json!({})), 4),
    };
    // a key layout: its switches and their parts put where it says, and held there
    // (the parts [[at]] gives a rotation, before those entries are worked into the board)
    let turned: Vec<(String, f64)> = constraints.at.iter().filter_map(|a| a.rotation.map(|r| (a.part.clone(), r))).collect();
    let (mut input, constraints) = match crate::keyboard::apply(&input, &constraints, constraints_path.parent().unwrap_or(Path::new("."))) {
        Ok(x) => x,
        Err(e) => return finish(say("error", e, json!({})), 2),
    };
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
        for b in &constraints.no_pour {
            for p in &b.parts {
                if !input.keepouts.iter().any(|k| k.no_fills && k.owner.as_deref() == Some(p.as_str())) {
                    differ.push(format!("{p} carries no keep-out for pours"));
                }
            }
        }
        if !differ.is_empty() {
            placer.notes.push(format!("[[netclass]], [[pour]] and [[no_pour]] are used only when a board is built from a circuit, and this board's own stand: {} (edit them in KiCad, or build again from the circuit)", differ.join("; ")));
        }
    }
    placer.notes.extend(build_notes);
    // (said before any routing: found by the review after a whole placement, it cost a second
    // placement, a check and a review; 2026-12-11)
    let unpaired = crate::review::pairs_not_named(&input);
    if !unpaired.is_empty() {
        placer.notes.push(format!(
            "{} read as {} and are not named as KiCad names one (X+ and X-, or X_P and X_N), so each net is routed and judged alone, not as a pair. To have them routed as a pair, name them so in the circuit (the two nets alike but for that ending) and build the board again; left as they are, nothing else changes",
            unpaired.join(", "),
            if unpaired.len() == 1 { "a pair" } else { "pairs" }
        ));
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
    // The parts have no room together with the room labels take beside some of them, and have
    // room without it: what the intent asks for stands, and the labels take what room is left.
    // One part's room at a time first, so one connector hemmed in does not cost the others
    // theirs (it did, and the note blamed the board's size at 80 x 60 mm; 2026-12-06).
    let strict = if blockers.is_empty() && !placer.label_parts().is_empty() { placer.start(&constraints).err() } else { None };
    // (first with the parts held near a pin let into that pin's part's label room, the rest of
    // the room kept: a capacitor held to a socket's pin stands clear of the pins' names where
    // the board lets it, and where it does not the names lose that one spot and no more)
    let mut strict = strict;
    let mut strict_found = false;
    // (each step by the quick ways first, then by the last: `Placer::ways`)
    for quick in [true, false] {
    if strict.is_some() {
        if let Ok((loose, held)) = crate::place::Placer::new(&input, &constraints).map(|p| { let (p, held) = p.with_held_parts_in_label_rooms(); (p.ways(if quick { crate::place::Ways::Quick } else { crate::place::Ways::Last }), held) }) {
            if !held.is_empty() && loose.start(&constraints).is_ok() {
                let mut notes = placer.notes.clone();
                notes.push(format!(
                    "no room at this size for every part held near a connector's pin to stand clear of the room that connector's pin names take ({}): they may stand in it, as their `near` asks, and the names are written where room is left (a placement's report says which are not: silk.not_labelled). A larger `within`, or the connector somewhere with board on both its sides, keeps the room clear",
                    held.iter().map(|(d, pin, within)| format!("{d}, within {within} mm of {pin}")).collect::<Vec<_>>().join("; ")
                ));
                placer = loose.ways(crate::place::Ways::All);
                placer.notes = notes;
                eprintln!("place: {}", placer.notes.last().unwrap());
                strict = None;
            }
        }
    }
    if let Some(said) = strict.clone() {
        let strict = said;
        let kept = placer.label_parts();
        let mut tries: Vec<Vec<String>> = kept.iter().map(|k| vec![k.clone()]).collect();
        if kept.len() > 1 {
            tries.push(kept.clone());
        }
        let mut done = false;
        for dropped in tries {
            let Ok(bare) = crate::place::Placer::new(&input, &constraints).map(|p| p.with_held_parts_in_label_rooms().0.without_label_room_of(&dropped).ways(if quick { crate::place::Ways::Quick } else { crate::place::Ways::Last })) else { break };
            if bare.start(&constraints).is_ok() {
                let mut notes = placer.notes.clone();
                let others: Vec<&String> = kept.iter().filter(|k| !dropped.contains(k)).collect();
                // (what had no spot and what stood in its way, without the advice a refusal
                // carries: the placement is legal, and "a `within` of 3.5 or more has room" under
                // a legal verdict was followed, the capacitor loosened past the review's limit
                // for a label's sake; 2026-12-09)
                let ran_into = strict.strip_prefix("no room for the parts at ").and_then(|r| r.split_once(": ")).map(|r| r.1).unwrap_or(&strict);
                let ran_into = [": with what holds it", ": nothing holds", ": the parts placed before it", ". What holds", ". Loosening", ". Which to loosen"].iter().filter_map(|m| ran_into.find(m)).min().map(|at| &ran_into[..at]).unwrap_or(ran_into);
                notes.push(format!(
                    "the parts have no room at this size together with the room labels take beside {}: placed without keeping it there{}, so {} labelled only where room is left (a placement's report says which are not, and why: silk.not_labelled, silk.words_not_written). What the room ran into, with it kept: {}. The parts fit as they are held, so nothing held needs loosening for the placement: it is the room for the word that does not fit, and a larger board, or the word beside another part, keeps it",
                    dropped.join(", "),
                    if others.is_empty() { String::new() } else { format!(" ({} keep{} theirs)", others.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", "), if others.len() == 1 { "s" } else { "" }) },
                    if dropped.len() == 1 { "it is" } else { "they are" },
                    ran_into
                ));
                placer = bare.ways(crate::place::Ways::All);
                placer.notes = notes;
                eprintln!("place: {}", placer.notes.last().unwrap());
                done = true;
                break;
            }
        }
        if done {
            strict_found = true;
        }
    }
    if strict_found {
        break;
    }
    }
    // --check: is the placement it starts from legal, and why not? No routing.
    if args.iter().any(|a| a == "--check") {
        let (w, h) = placer.input_size();
        let (w, h) = (constraints.board.width.unwrap_or(w), constraints.board.height.unwrap_or(h));
        // (a board just built from a circuit has no placement to find fault with: its parts lie
        // in a pile off the board, and "not as they stand: 1 problem" beside "legal" read as a
        // fault on four runs; 2026-12-06)
        let as_is = if circuit { Vec::new() } else { placer.problems_as_placed(w, h) };
        if !blockers.is_empty() {
            return finish(say("illegal", format!("no placement can work: {}", blockers.join("; ")), json!({ "blockers": blockers, "notes": placer.notes, "problems_as_placed": as_is })), 1);
        }
        return match placer.start(&constraints) {
            Ok(poses) => finish(say("legal", format!("the parts can be placed at {w:.1} x {h:.1} mm under the intent file{}{}", if as_is.is_empty() { String::new() } else { format!(" (not as they stand: {} problem{})", as_is.len(), if as_is.len() == 1 { "" } else { "s" }) }, if unpaired.is_empty() { String::new() } else { format!("; {} will be routed each alone, not as a pair: not named as one (notes)", unpaired.join(", ")) }), json!({ "notes": placer.notes, "problems_as_placed": as_is, "turned_parts": placer.pad_one_of_turned(&turned, &poses, w, h), "turned_parts_is": "where pad 1 of each part given a rotation by [[at]] lands, seen from the front: mm from the board's top-left corner, and which way from the part's middle" })), 0),
            Err(e) => finish(say("illegal", e, json!({ "notes": placer.notes, "problems_as_placed": as_is })), 1),
        };
    }
    if !blockers.is_empty() {
        for b in &blockers {
            eprintln!("place: {b}");
        }
        return finish(say("illegal", format!("no placement can work: {}", blockers.join("; ")), json!({ "blockers": blockers, "notes": placer.notes })), 1);
    }
    // what place does not know goes to the router (--priority, --tries, ...)
    let ours: [&str; 17] = ["--budget", "--width", "--time", "--anneal", "--proxies", "--study", "--intent", "--constraints", "--out", "--report", "--rounds", "--threads", "--seed", "--work", "--python", "--kicad-cli", "--fab"];
    let mut router_args: Vec<String> = Vec::new();
    let mut k = 1;
    while k < args.len() {
        if ours.contains(&args[k].as_str()) {
            k += 2;
            continue;
        }
        if ["--allow-unread-rules", "--whole-pours", "--check", "--keep-silk", "--silk", "--no-pin-check"].contains(&args[k].as_str()) {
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
    // the search's budget: routed candidates (--budget: the same answer on any machine), or seconds
    // (--time, default 300 when no budget is given: how far it gets then depends on the machine)
    let budget = value("--budget").and_then(|v| v.parse::<usize>().ok());
    let seconds = number("--time", if budget.is_some() { 0 } else { 300 }) as f64;
    let cores = std::thread::available_parallelism().map(|c| c.get()).unwrap_or(1);
    let fit = crate::tries::threads_that_fit(&input, crate::setup::pick_grid(&input));
    // how wide the search is (candidates a round), and how many of them run at once: the first
    // does not follow the second, or the answer would depend on the machine's cores
    let workers = number("--threads", cores.min(fit).max(1));
    let threads = number("--width", 16);
    let placer = placer.with_router_args(search_args.clone()).with_anneal(number("--anneal", 200000)).with_time(seconds).with_budget(budget).with_workers(workers);
    let rounds = number("--rounds", 6);
    let seed = number("--seed", 1) as u64;
    eprintln!("place: {} parts, {} candidates a round on {} thread{}, {} rounds a size", input.footprints.len(), threads, workers, if workers == 1 { "" } else { "s" }, rounds);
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

    // each complete size is kept as it is found, placed and ready to route: a run stopped
    // partway leaves .plumb/<board>/best-so-far.kicad_pcb (with its project and rule files)
    let sizes: std::sync::Arc<std::sync::Mutex<Vec<(Vec<crate::place::Pose>, f64, f64)>>> = Default::default();
    let keep = {
        let (board, work, python, sizes) = (board.clone(), work.clone(), python.clone(), sizes.clone());
        move |pl: &crate::place::Placer, poses: &[crate::place::Pose], w: f64, h: f64| {
            if let Ok(mut s) = sizes.lock() {
                s.push((poses.to_vec(), w, h));
            }
            let kept = work.join("best-so-far.kicad_pcb");
            let plan = work.join("best-so-far.json");
            if std::fs::write(&plan, serde_json::to_string(&pl.plan(poses, w, h)).unwrap()).is_err() || std::fs::copy(&board, &kept).is_err() {
                return;
            }
            for ext in ["kicad_pro", "kicad_dru"] {
                let _ = std::fs::copy(board.with_extension(ext), kept.with_extension(ext));
            }
            match Command::new(&python).arg(work.join("py").join("kicad_place.py")).arg(&kept).arg(&plan).output() {
                Ok(o) if o.status.success() => eprintln!("place: {w:.1} x {h:.1} mm kept, placed and unrouted, as {}", kept.display()),
                _ => {
                    let _ = std::fs::rename(&kept, work.join("best-so-far.failed.kicad_pcb"));
                }
            }
        }
    };
    let placer = placer.with_on_complete(keep);
    let placed = match placer.search(&constraints, threads, rounds, seed) {
        Ok(p) => p,
        // no room at the size asked: illegal, as `--check` calls it
        Err(e) => return finish(say("illegal", e, json!({})), 1),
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
    // The size the search ends on was judged by the router's own checks, and the verdict is
    // KiCad's. Where KiCad fails it (a thermal relief it counts fewer spokes on than the
    // router's model does), the size before it that the search counted complete is placed and
    // judged in its stead, once: two shrinks ended "not complete" on a board whose next size up
    // passed, and each cost its agent a second run of minutes to find that out (2026-12-09).
    let pristine = work.join("before-placement.kicad_pcb");
    let have_pristine = std::fs::copy(&board, &pristine).is_ok();
    let mut placed = placed;
    let mut stepped_back: Option<(f64, f64, String)> = None;
    let (mut routed, status, plan, plan_path) = loop {
    let mut applied = applied.clone();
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
    let mut routed = Report { verdict: "error".into(), summary: String::new(), board: board.display().to_string(), refused_rules: Vec::new(), notes: Vec::new(), silk: None, router: None, drc: None, pours_split: Vec::new(), files: json!({}), seconds: 0.0, review: Vec::new(), fab: None };
    // the final route as the search judged it: one try, unless more are asked for
    let mut final_args = router_args.clone();
    if !final_args.iter().any(|a| a == "--tries") {
        final_args.extend(["--tries".to_string(), "1".to_string()]);
    }
    // the parts moved, so their references are put where they can be read (--keep-silk: left as drawn)
    if !args.iter().any(|a| a == "--keep-silk") {
        final_args.push("--silk".to_string());
    }
    // the maker's limits measured again where the parts now stand: what was found between two parts
    // before they moved is not what is there (pw0409: two pad holes 18 mm apart on the placed board
    // were reported 0.49 mm into each other, as they lay in the pile the board was built with, and a
    // board KiCad passes was called not complete for it, 2026-12-05). The rules it raised stand.
    if let Some(first) = applied.as_mut() {
        let mut again = match limits_command(&python, &work, &board, &constraints, false) {
            Ok(c) => c,
            Err(e) => return finish(say("error", e, json!({})), 4),
        };
        match again.output() {
            Ok(o) => {
                let v: Value = serde_json::from_str(String::from_utf8_lossy(&o.stdout).lines().last().unwrap_or("")).unwrap_or(json!({ "error": "the fab preset failed" }));
                if let Some(e) = v.get("error").and_then(Value::as_str) {
                    return finish(say("error", format!("the board maker's limits could not be measured on the placed board: {e}"), json!({})), 4);
                }
                first["findings"] = v.get("findings").cloned().unwrap_or(json!([]));
                let mut fixed: Vec<Value> = first.get("fixed").and_then(Value::as_array).cloned().unwrap_or_default();
                for f in v.get("fixed").and_then(Value::as_array).into_iter().flatten() {
                    if !fixed.contains(f) {
                        fixed.push(f.clone());
                    }
                }
                first["fixed"] = Value::Array(fixed);
            }
            Err(e) => return finish(say("error", format!("cannot run the fab preset: {e}"), json!({})), 4),
        }
    }
    let status = run(&board, &work, &final_args, allow, value("--python"), value("--kicad-cli"), &constraints, applied, &mut routed);
    if placed.complete && routed.verdict == "not complete" && stepped_back.is_none() && have_pristine {
        let earlier = sizes.lock().ok().and_then(|s| s.iter().rev().find(|x| (x.1 - placed.w).abs() > 1e-9 || (x.2 - placed.h).abs() > 1e-9).cloned());
        if let Some((poses, w, h)) = earlier {
            if std::fs::copy(&pristine, &board).is_ok() {
                let why = routed.summary.split(';').next().unwrap_or("").trim().to_string();
                eprintln!("place: {:.1} x {:.1} mm, the smallest size the search counted complete, does not pass KiCad ({why}): the size before it, {w:.1} x {h:.1} mm, is placed and judged in its stead", placed.w, placed.h);
                stepped_back = Some((placed.w, placed.h, why));
                (placed.poses, placed.w, placed.h) = (poses, w, h);
                continue;
            }
        }
    }
    break (routed, status, plan, plan_path);
    };
    // whole pours asked for: a pour in pieces is not complete
    let status = if constraints.board.whole_pours && status == 0 && !routed.pours_split.is_empty() {
        routed.verdict = "not complete".into();
        routed.summary = format!("{}; the constraints ask every pour whole", routed.summary);
        1
    } else {
        status
    };
    let apart: Vec<Value> = placer.apart_report(&placed.poses).into_iter().map(|(a, b, d, least)| json!({ "parts": [a, b], "mm": (d * 100.0).round() / 100.0, "at_least": least })).collect();
    let near: Vec<Value> = placer.near_report(&placed.poses).into_iter().map(|(p, to, d, w)| json!({ "part": p, "to": to, "mm": (d * 100.0).round() / 100.0, "within": w })).collect();
    let tried: Vec<Value> = placed.tried.iter().map(|&(w, h, ok, missing, evals)| json!({ "width": w, "height": h, "complete": ok, "missing": if missing == usize::MAX { Value::Null } else { json!(missing) }, "candidates": evals })).collect();
    let verdict = routed.verdict.clone();
    // the search judges by the router; the verdict is KiCad's: say where they part
    let back = stepped_back.as_ref().map(|(w, h, why)| (format!("{w:.1} x {h:.1} mm"), why.as_str()));
    let parted = match (placed.complete, verdict.as_str()) {
        (true, "complete") if back.is_some() => {
            let (size, why) = back.clone().unwrap();
            format!("; a smaller size, {size}, was counted complete by the router's own checks and did not pass KiCad ({why}), so the size before it is the result: this one")
        }
        (false, "complete") => "; the search never counted this size complete (a thermal spoke in doubt, or the copper it judged), but KiCad's DRC passes the board".to_string(),
        (true, v) if v != "complete" => {
            // (and the way on: the size before it that the search counted complete, if any)
            let before = placed.tried.iter().rev().find(|t| t.2 && ((t.0 - placed.w).abs() > 1e-9 || (t.1 - placed.h).abs() > 1e-9));
            let before = if back.is_some() { None } else { before };
            // (the same fault at both sizes is not the size's: a pad starved of spokes at 40 x 30
            // and again at 41 x 30 was reported as a size that did not pass, and nothing said the
            // next size up would fail too; 2026-12-09)
            let same = back.as_ref().is_some_and(|(_, why)| routed.summary.split(';').next().unwrap_or("").trim() == *why);
            let not_size = if same { ": the same fault at both sizes, so the size is not its cause and a larger board will likely show it too. route.drc names where it is; a starved thermal is a pad with fewer spokes into its pour than KiCad asks, cured by moving the part its pad belongs to (`[[at]]`) or what crowds it, or by `connect = \"solid\"` on that pour, which joins every pad of the pour without spokes" } else { "" };
            format!("; the search counted this size complete by the router's own checks, but KiCad's DRC does not (see route.drc){}{not_size}{}", back.as_ref().map(|(size, why)| format!(", nor the smaller size the search ended on, {size} ({why})")).unwrap_or_default(), match before {
                Some(t) => format!(": the size before it that the search counted complete was {:.1} x {:.1} mm; given as the intent's width and height with `shrink = false`, that is the next thing to try", t.0, t.1),
                None => String::new(),
            })
        }
        _ => String::new(),
    };
    let summary = format!("{:.1} x {:.1} mm (input {:.1} x {:.1}); {}{}{parted}", placed.w, placed.h, wi, hi, routed.summary, placed.stopped.as_ref().map(|s| format!("; the search: {s}")).unwrap_or_default());
    let extra = json!({
        "size": { "width": placed.w, "height": placed.h },
        "input_size": { "width": wi, "height": hi },
        "tried": tried,
        "search": { "complete": placed.complete, "router_missing": placed.out.missing, "stopped": placed.stopped, "candidates": placer.spent() },
        "stepped_back": stepped_back.as_ref().map(|(w, h, why)| json!({ "from": { "width": w, "height": h }, "why": why, "is": "the smallest size the search counted complete did not pass KiCad, so the size before it was placed and judged in its stead" })),
        "near": near,
        "apart": apart,
        "notes": placer.notes,
        // (where each part stands in the frame `[[at]]` takes: its courtyard's middle, mm from the
        // board's top-left; `parts` below are footprint origins in KiCad's sheet frame, whose
        // top-left corner of the board is `board_origin`)
        "at": placer.places(&placed.poses),
        "board_origin": placer.origin(),
        "keepouts_with_parts": plan["keepouts_with_parts"],
        // (a footprint's own keep-out, a module's antenna area: it is part of the part, goes where the
        // part goes and is honoured there; said so that an empty list above is not read as "none counts")
        "keepouts_in_footprints": input.keepouts.iter().filter_map(|k| k.owner.clone()).collect::<std::collections::BTreeSet<String>>(),
        "parts": plan["parts"],
        "route": serde_json::to_value(&routed).unwrap(),
        "files": { "unplaced": unplaced, "placement": plan_path },
    });
    finish(say(&verdict, summary, extra), status)
}

fn round(v: f64) -> f64 {
    crate::place::snap(v)
}

const BUILD_USAGE: &str = "usage: plumb build circuit.net|circuit.kicad_sch [--intent file.toml] [--out board.kicad_pcb] [--no-pin-check]";

/// A circuit (a KiCad netlist, or a schematic exported to one) built into a
/// board: every footprint loaded and wired, beside the outline, with the
/// layers, pours and net classes the intent file gives. Returns what was
/// built, or why not.
/// The command that puts the floor under a board's rules (`kicad_fab.py`): the maker's limits if one
/// is named, the intent file's own `[limits]` if it has them, the larger where both speak. `unplaced`:
/// the board was just built from a circuit, and nothing is measured between one footprint and another.
fn limits_command(python: &Path, work: &Path, board: &Path, intent: &crate::constraints::Constraints, unplaced: bool) -> Result<Command, String> {
    let mut c = Command::new(python);
    c.arg(work.join("py").join("kicad_fab.py")).arg(board).arg(intent.fab.as_ref().map(|f| f.maker.as_str()).unwrap_or("-")).arg(work.join("py").join("fab_presets.json"));
    if unplaced {
        c.arg("unplaced");
    }
    if let Some(own) = intent.limits.as_ref().filter(|l| !l.given().is_empty()) {
        let path = work.join("limits.json");
        std::fs::write(&path, serde_json::to_string(own).map_err(|e| e.to_string())?).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        c.arg("--limits").arg(path);
    }
    Ok(c)
}

fn build_from_circuit(input: &Path, intent: &Path, out: &Path, work: &Path, python: &Path, cli: Option<String>, pin_check: bool) -> Result<Value, String> {
    if !input.exists() {
        return Err(format!("there is no file {}", input.display()));
    }
    // (said here, in words: the build script's own complaint was a Python traceback)
    if !intent.exists() {
        return Err(format!("there is no intent file {}: a board built from a circuit takes its size from one ([board] width, height in mm, and layers; `guide placing` has the rest)", intent.display()));
    }
    std::fs::create_dir_all(work.join("py")).map_err(|e| format!("cannot make the work folder {}: {e}", work.display()))?;
    for (name, text) in SCRIPTS {
        std::fs::write(work.join("py").join(name), text).map_err(|e| format!("cannot write {name}: {e}"))?;
    }
    let net = if input.extension().and_then(|e| e.to_str()) == Some("kicad_sch") {
        let kicad_cli = find_kicad_cli(cli.clone())?;
        let net = work.join("circuit.net");
        let o = Command::new(&kicad_cli).args(["sch", "export", "netlist", "--format", "kicadsexpr", "--output"]).arg(&net).arg(input).output().map_err(|e| e.to_string())?;
        if !o.status.success() || !net.exists() {
            return Err(format!("the schematic's netlist could not be exported: {}", String::from_utf8_lossy(&o.stderr).lines().last().unwrap_or("")));
        }
        net
    } else {
        input.to_path_buf()
    };
    // a schematic beside the board that Plumb did not write is never replaced
    let from_netlist = input.extension().and_then(|e| e.to_str()) != Some("kicad_sch");
    let beside = out.with_extension("kicad_sch");
    if from_netlist && beside.exists() && !crate::schematic::ours(&beside) {
        return Err(format!("{} is there and Plumb did not write it: the circuit's schematic would replace it. Move it, or build from it (plumb build {})", beside.display(), beside.display()));
    }
    // the circuit reviewed against the symbols its parts name, before there is a board (a netlist
    // that cannot be read is left to the build, which says what is wrong with it)
    let mut review = json!({"skipped": true});
    // each pin's type as its symbol gives it, to ride on the board's pads: the board review tells
    // an IC's supply pin from an input tied to a rail by it, and an agent's netlist gives none
    let mut types = serde_json::Map::new();
    let mut past_courtyard: Vec<String> = Vec::new();
    if let Some(circuit) = std::fs::read_to_string(&net).ok().and_then(|t| crate::netlist::Circuit::read(&t).ok()).filter(|_| pin_check) {
        let libs = crate::library::Libraries::find(input.parent().unwrap_or(Path::new("")));
        for (part, symbol) in circuit.parts.iter().zip(crate::pins::load(&circuit, &libs).0) {
            for pin in symbol.iter().flat_map(|s| s.0.pins.iter()).filter(|p| !p.kind.is_empty()) {
                types.insert(format!("{}.{}", part.reference, pin.number), json!(pin.kind));
            }
            // a part whose footprint draws itself past its own courtyard: parts are placed clear of
            // courtyards only (a maker's switch footprint with its courtyard 1 mm off its body, and
            // nothing said until a person looked; 2026-12-06). Half a millimetre or more: stock
            // footprints draw a line 0.3 or 0.4 mm past theirs (a TSSOP's, a key switch's)
            if let Some((past, _)) = part.footprint.split_once(':').and_then(|(l, n)| libs.footprint(l, n).ok()).and_then(|f| crate::lookup::drawn_past_courtyard(&f)).filter(|(past, _)| *past >= 0.5) {
                past_courtyard.push(format!("{} by {past:.1} mm", part.reference));
            }
        }
        let meant = std::fs::read_to_string(intent).ok().and_then(|t| crate::constraints::Constraints::parse(&t).ok()).unwrap_or_default();
        let a = crate::audit::audit(&circuit, &libs, &meant.accept, &meant.review.rails);
        for line in a.lines().iter().filter(|l| l.starts_with("warning") || l.starts_with("note")) {
            eprintln!("{line}");
        }
        if !a.errors.is_empty() {
            return Err(format!(
                "the circuit and its symbols disagree on {} (nothing is built; `plumb lookup symbol Library:Name` lists a symbol's pins; --no-pin-check builds the circuit as written):\n  {}",
                if a.errors.len() == 1 { "1 pin".to_string() } else { format!("{} pins", a.errors.len()) },
                a.errors.iter().map(|e| e.text.as_str()).collect::<Vec<_>>().join("\n  ")
            ));
        }
        review = a.json();
    }
    let types_path = work.join("pin-types.json");
    std::fs::write(&types_path, Value::Object(types).to_string()).map_err(|e| format!("cannot write {}: {e}", types_path.display()))?;
    let o = Command::new(python).arg(work.join("py").join("kicad_build.py")).arg(&net).arg(intent).arg(out).arg("--types").arg(&types_path).output().map_err(|e| format!("cannot run {}: {e}", python.display()))?;
    let line = String::from_utf8_lossy(&o.stdout).lines().last().unwrap_or("").to_string();
    let mut v: Value = serde_json::from_str(&line).map_err(|_| format!("the build failed: {}", String::from_utf8_lossy(&o.stderr).lines().last().unwrap_or("")))?;
    if let Some(e) = v.get("error").and_then(Value::as_str) {
        return Err(e.to_string());
    }
    // the circuit drawn, beside the board (a schematic given is the schematic)
    if from_netlist {
        if let Some(circuit) = std::fs::read_to_string(&net).ok().and_then(|t| crate::netlist::Circuit::read(&t).ok()) {
            let libs = crate::library::Libraries::find(input.parent().unwrap_or(Path::new("")));
            let kicad_cli = find_kicad_cli(cli.clone()).ok();
            let drawn = crate::schematic::write(&circuit, &libs, input, out, kicad_cli.as_deref(), work);
            if drawn["written"] == json!(false) {
                eprintln!("note: {}", drawn["why"].as_str().unwrap_or(""));
            }
            v["schematic"] = drawn;
        }
    }
    // what was built, beside the board
    v["review"] = review;
    v["drawn_past_courtyard"] = json!(past_courtyard);
    let _ = std::fs::write(out.with_extension("build.json"), serde_json::to_string_pretty(&v).unwrap_or_default() + "\n");
    Ok(v)
}

const PROBE_USAGE: &str = "usage: plumb probe board.kicad_pcb items.json [--apply] [--report file.json] [--python path] [--kicad-cli path]";

/// `plumb probe board.kicad_pcb items.json`: would these tracks and vias
/// be legal on this board? They are drawn on a copy and KiCad's DRC is set
/// against the board's as it stands. `--apply` then draws a legal set on the
/// board; an illegal one is never written. Exit 0 legal, 1 illegal, 2 bad
/// command line or items, 4 a tool failed.
pub fn probe(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        eprintln!("{PROBE_USAGE}\n\nitems.json: {{\"tracks\": [{{\"net\", \"layer\", \"from\": [x, y], \"to\": [x, y], \"width\"}}], \"vias\": [{{\"net\", \"at\": [x, y], \"diameter\", \"drill\"}}]}}\n(mm, the board's own coordinates). Drawn on a copy, pours refilled, KiCad's DRC compared with the board's as it\nstands: LEGAL if they add no violation. --apply draws a legal set on the board. Report: board.probe.json.");
        return 0;
    }
    // the board and the items file: what is neither an option nor an option's value
    let mut plain: Vec<&String> = Vec::new();
    let mut k = 0;
    while k < args.len() {
        if ["--report", "--python", "--kicad-cli"].contains(&args[k].as_str()) {
            k += 2;
            continue;
        }
        if !args[k].starts_with("--") {
            plain.push(&args[k]);
        }
        k += 1;
    }
    let (Some(board), Some(items)) = (plain.first().map(PathBuf::from), plain.get(1).map(PathBuf::from)) else {
        eprintln!("{PROBE_USAGE}");
        return 2;
    };
    if board.extension().and_then(|e| e.to_str()) != Some("kicad_pcb") || !board.exists() {
        eprintln!("plumb: {}", if board.exists() { format!("{} is not a KiCad board file", board.display()) } else { format!("there is no file {}", board.display()) });
        return 2;
    }
    let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let stem = board.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let dir = board.parent().map(Path::to_path_buf).unwrap_or_default();
    let report_path = value("--report").map(PathBuf::from).unwrap_or_else(|| dir.join(format!("{stem}.probe.json")));
    let work = dir.join(".plumb").join(&stem);
    let tools = (|| -> Result<(PathBuf, PathBuf), String> {
        let python = find_python(value("--python"))?;
        let kicad_cli = find_kicad_cli(value("--kicad-cli"))?;
        std::fs::create_dir_all(work.join("py")).map_err(|e| format!("cannot make the work folder {}: {e}", work.display()))?;
        for (name, text) in SCRIPTS {
            std::fs::write(work.join("py").join(name), text).map_err(|e| format!("cannot write {name}: {e}"))?;
        }
        Ok((python, kicad_cli))
    })();
    let (python, kicad_cli) = match tools {
        Ok(t) => t,
        Err(e) => {
            println!("ERROR: {e}");
            return 4;
        }
    };
    let mut cmd = Command::new(&python);
    cmd.arg(work.join("py").join("kicad_probe.py")).arg(&board).arg(&items).arg(work.join("probe")).arg(&kicad_cli);
    if args.iter().any(|a| a == "--apply") {
        cmd.arg("--apply");
    }
    let o = match cmd.output() {
        Ok(o) => o,
        Err(e) => {
            println!("ERROR: cannot run {}: {e}", python.display());
            return 4;
        }
    };
    let line = String::from_utf8_lossy(&o.stdout).lines().rev().find(|l| l.starts_with('{')).unwrap_or("").to_string();
    let Ok(mut v) = serde_json::from_str::<Value>(&line) else {
        println!("ERROR: the probe failed: {}", String::from_utf8_lossy(&o.stderr).lines().last().unwrap_or(""));
        return 4;
    };
    v["board"] = json!(board.display().to_string());
    if let Some(e) = v.get("error").and_then(Value::as_str).map(str::to_string) {
        v["verdict"] = json!("error");
        let _ = std::fs::write(&report_path, report_text(&v, true));
        println!("ERROR: {e} (report: {})", report_path.display());
        return 2;
    }
    let legal = v["legal"].as_bool().unwrap_or(false);
    v["verdict"] = json!(if legal { "legal" } else { "illegal" });
    let _ = std::fs::write(&report_path, report_text(&v, true));
    let open = format!("unconnected {} -> {}", v["unconnected_before"], v["unconnected_after"]);
    if legal {
        println!(
            "LEGAL: {} item{} add no violation; {open}; {} (report: {})",
            v["items"],
            if v["items"] == 1 { "" } else { "s" },
            if v["written"].as_bool().unwrap_or(false) { "written to the board" } else { "not written (--apply writes them)" },
            report_path.display()
        );
        0
    } else {
        let new = v["new_violations"].as_array().cloned().unwrap_or_default();
        let kinds: Vec<String> = new.iter().filter_map(|x| x["type"].as_str().map(str::to_string)).collect();
        println!("ILLEGAL: {} new violation{} ({}); nothing written (report: {})", new.len(), if new.len() == 1 { "" } else { "s" }, kinds.join(", "), report_path.display());
        1
    }
}

const FAB_USAGE: &str = "usage: plumb fab board.kicad_pcb [--fab maker] [--out dir] [--parts parts.json] [--report file.json] [--python path] [--kicad-cli path]";

/// `plumb fab board.kicad_pcb`: the files a board maker takes (Gerbers,
/// drill, a zip of those, a placement file, a BOM), in `<board>-fab/`, for a
/// board KiCad's DRC passes; for any other, nothing, and why. The maker
/// (`--fab`, else the intent file's) chooses the columns of the placement
/// file and the BOM and which part number they go by (`fabfiles`); with no
/// maker, or one with no columns of its own, a neutral pair is written.
/// Rotation and origin are judged for JLCPCB alone, whose footprints they
/// are judged from. Exit 0 ready, 1 not ready, 2 bad command line, 4 a tool
/// failed.
pub fn fab(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        eprintln!("{FAB_USAGE}\n\nWrites the files a board maker takes into <board>-fab/ (Gerbers, drill, <board>-gerbers.zip, a placement\nfile and a BOM), only for a board KiCad's DRC passes with nothing unconnected. Report: board.fab.json.\n  --fab maker   whose columns the placement file and BOM carry: jlcpcb, pcbway, seeed; any other maker, or none,\n                gets a neutral pair (KiCad's position columns, a BOM with Manufacturer and MPN). Default: the intent file's maker;\n                `none` for the neutral pair whatever the intent names\n  --out dir     where the files go (default <board>-fab beside the board)");
        return 0;
    }
    let Some(board) = args.first().filter(|a| !a.starts_with("--")).map(PathBuf::from) else {
        eprintln!("{FAB_USAGE}");
        return 2;
    };
    if board.extension().and_then(|e| e.to_str()) != Some("kicad_pcb") || !board.exists() {
        eprintln!("plumb: {}", if board.exists() { format!("{} is not a KiCad board file", board.display()) } else { format!("there is no file {}", board.display()) });
        return 2;
    }
    let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let stem = board.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let dir = board.parent().map(Path::to_path_buf).unwrap_or_default();
    let out = value("--out").map(PathBuf::from).unwrap_or_else(|| dir.join(format!("{stem}-fab")));
    let report_path = value("--report").map(PathBuf::from).unwrap_or_else(|| dir.join(format!("{stem}.fab.json")));
    let work = dir.join(".plumb").join(&stem);
    // the maker: named, else the intent file's, else none (the neutral files)
    let maker = value("--fab").or_else(|| {
        std::fs::read_to_string(dir.join(format!("{stem}.intent.toml"))).ok().and_then(|t| crate::constraints::Constraints::parse(&t).ok()).and_then(|c| c.fab.map(|f| f.maker))
    });
    let tools = (|| -> Result<(PathBuf, PathBuf), String> {
        let python = find_python(value("--python"))?;
        let kicad_cli = find_kicad_cli(value("--kicad-cli"))?;
        std::fs::create_dir_all(work.join("py")).map_err(|e| format!("cannot make the work folder {}: {e}", work.display()))?;
        for (name, text) in SCRIPTS {
            std::fs::write(work.join("py").join(name), text).map_err(|e| format!("cannot write {name}: {e}"))?;
        }
        Ok((python, kicad_cli))
    })();
    let (python, kicad_cli) = match tools {
        Ok(t) => t,
        Err(e) => {
            println!("ERROR: {e}");
            return 4;
        }
    };
    let o = match Command::new(&python).arg(work.join("py").join("kicad_fabfiles.py")).arg(&board).arg(&out).arg(maker.clone().unwrap_or_default()).arg(&kicad_cli).output() {
        Ok(o) => o,
        Err(e) => {
            println!("ERROR: cannot run {}: {e}", python.display());
            return 4;
        }
    };
    let line = String::from_utf8_lossy(&o.stdout).lines().rev().find(|l| l.starts_with('{')).unwrap_or("").to_string();
    let Ok(mut v) = serde_json::from_str::<Value>(&line) else {
        println!("ERROR: the fab files could not be written: {}", String::from_utf8_lossy(&o.stderr).lines().last().unwrap_or(""));
        return 4;
    };
    v["board"] = json!(board.display().to_string());
    v["maker"] = json!(maker);
    let ready = v["ready"].as_bool().unwrap_or(false);
    v["verdict"] = json!(if ready { "ready" } else { "not ready" });
    // the placement file and the parts list, in the maker's columns
    let made = crate::fabfiles::maker(maker.as_deref());
    let judged = made.columns == crate::fabfiles::Columns::Jlcpcb;
    let rows: Vec<crate::fabfiles::Row> = v["rows"].as_array().into_iter().flatten().filter_map(crate::fabfiles::Row::read).collect();
    if let Some(o) = v.as_object_mut() {
        o.remove("rows");
        o.remove("name");
    }
    if ready {
        let (cpl, bom) = (out.join(format!("{stem}-cpl.csv")), out.join(format!("{stem}-bom.csv")));
        if let Err(e) = std::fs::write(&cpl, crate::fabfiles::placement(&rows, made.columns)).and_then(|_| std::fs::write(&bom, crate::fabfiles::bom(&rows, made.columns))) {
            println!("ERROR: the placement file and the parts list could not be written in {}: {e}", out.display());
            return 4;
        }
        v["placement"] = json!(cpl.display().to_string());
        v["bom"] = json!(bom.display().to_string());
        v["columns"] = json!(made.columns_are);
        // (a board with no parts, a cover or a panel, is ordered by its Gerbers alone: nothing
        // about part numbers or a placement is true of it)
        v["maker_note"] = json!(if rows.is_empty() { "The board has no parts to fit: the Gerber zip is all a maker needs of it. The placement file and the parts list are written empty.".to_string() } else { made.note.clone() });
        v["how_to_order"] = json!(if rows.is_empty() { "Upload the Gerber zip alone: the board has no parts to fit." } else { made.order });
        v["without_part_number"] = json!(crate::fabfiles::without_part_number(&rows, made.columns));
        v["part_number_is"] = json!(made.part_number_is);
    }
    // the parts to be put on it, against its footprints: what is known of each part number comes in a
    // parts file (--parts, or board.parts.json beside the board)
    let mut assembly = String::new();
    if ready {
        let parts_path = value("--parts").map(PathBuf::from).or_else(|| Some(dir.join(format!("{stem}.parts.json"))).filter(|p| p.exists()));
        let parts: Option<Value> = match &parts_path {
            Some(p) => match std::fs::read_to_string(p).map_err(|e| e.to_string()).and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string())) {
                Ok(v) => Some(v),
                Err(e) => {
                    println!("ERROR: the parts file {} cannot be read: {e}", p.display());
                    return 2;
                }
            },
            None => None,
        };
        // package matches a person has looked at: [[accept]] rule = "package" in the intent file
        let by_hand: Vec<(String, String)> = std::fs::read_to_string(dir.join(format!("{stem}.intent.toml")))
            .ok()
            .and_then(|t| crate::constraints::Constraints::parse(&t).ok())
            .map(|c| c.accept.iter().filter(|a| a.rule == crate::assembly::ACCEPT).map(|a| (a.at.clone(), a.reason.clone())).collect())
            .unwrap_or_default();
        // parts a person says have no polarity: [[accept]] rule = "no_polarity"
        let no_polarity: Vec<(String, String)> = std::fs::read_to_string(dir.join(format!("{stem}.intent.toml")))
            .ok()
            .and_then(|t| crate::constraints::Constraints::parse(&t).ok())
            .map(|c| c.accept.iter().filter(|a| a.rule == crate::assembly::ACCEPT_NO_POLARITY).map(|a| (a.at.clone(), a.reason.clone())).collect())
            .unwrap_or_default();
        // two-ended parts a person says are numbered alike on both footprints: [[accept]] rule = "polarity_by_numbers"
        let by_numbers: Vec<(String, String)> = std::fs::read_to_string(dir.join(format!("{stem}.intent.toml")))
            .ok()
            .and_then(|t| crate::constraints::Constraints::parse(&t).ok())
            .map(|c| c.accept.iter().filter(|a| a.rule == crate::assembly::ACCEPT_BY_NUMBERS).map(|a| (a.at.clone(), a.reason.clone())).collect())
            .unwrap_or_default();
        // each part's symbol as the netlist beside the board has it, where there is one: what a
        // polarity "judged by the pins' names" rests on depends on whose symbol named them
        if let Some(circuit) = std::fs::read_to_string(dir.join(format!("{stem}.net"))).ok().and_then(|t| crate::netlist::Circuit::read(&t).ok()) {
            for line in v["lines"].as_array_mut().into_iter().flatten() {
                let refs: Vec<String> = line["refs"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
                let symbols: serde_json::Map<String, Value> = refs.iter().filter_map(|r| circuit.parts.iter().find(|p| &p.reference == r).and_then(|p| p.symbol.as_ref()).map(|(lib, part)| (r.clone(), json!(format!("{lib}:{part}"))))).collect();
                line["symbols"] = Value::Object(symbols);
            }
        }
        // (a path in the parts file that is not a whole path is taken from the board's folder)
        let mut a = crate::assembly::check_for(&v["lines"], parts.as_ref(), &by_hand, &no_polarity, &by_numbers, &dir, crate::assembly::keys_for(maker.as_deref()));
        // (rotation, origin and polarity are judged from JLCPCB's own footprints and say how
        // JLCPCB reads a placement: for any other maker they are not findings, and are not given)
        if !judged {
            crate::fabfiles::rotation_not_judged(&mut a, maker.as_deref());
        }
        assembly = crate::assembly::summary(&a);
        // a second placement file with what the assembly match found written in, beside KiCad's own
        if !judged {
            v["placement_for_maker"] = json!({ "file": Value::Null, "why": "rotations and places are judged for JLCPCB alone (assembly.rotation.note): the placement file is KiCad's as it stands" });
        } else if let Some(cpl) = v["placement"].as_str().map(PathBuf::from) {
            if let Some((path, changes, left)) = maker_placement(&cpl, &a) {
                let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                // The parts the file has as KiCad has them because nothing was judged for them
                // (no maker's footprint given), by name: beside a part that was turned they read
                // as looked at and found right (two SOT-23s, one turned by its maker's footprint,
                // the other's never installed and left: `left_as_kicad: []`; 2026-12-09). One
                // that shares its footprint with a part that was turned or moved is said so.
                let footprint_of = |r: &str| v["lines"].as_array().into_iter().flatten().find(|l| l["refs"].as_array().is_some_and(|x| x.iter().any(|y| y == r))).and_then(|l| l["footprint"].as_str()).unwrap_or("").to_string();
                let mut not_judged: Vec<Value> = Vec::new();
                let mut alike: Vec<String> = Vec::new();
                // (and a part with a polarity whose way round is not judged: it stood in
                // polarity_not_judged and not here, and the list read as whole; 2026-12-09)
                for list in ["without_maker_footprint_parts", "not_judged", "polarity_not_judged"] {
                    for e in a["rotation"][list].as_array().into_iter().flatten() {
                        for r in e["refs"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                            if not_judged.iter().any(|x| x["ref"] == r) {
                                continue;
                            }
                            let fp = footprint_of(r);
                            // (not the part itself: one moved to the maker's origin and not judged
                            // for its way round was said to be "as BZ1, which was moved: BZ1 likely
                            // needs the same, and is NOT changed", with its row changed; 2026-12-09)
                            let own = changes.iter().find(|c| c["ref"] == r);
                            let same: Vec<&Value> = changes.iter().filter(|c| c["ref"] != r && !fp.is_empty() && footprint_of(c["ref"].as_str().unwrap_or("")) == fp).collect();
                            let why = match list {
                                "not_judged" => e["why"].as_str().unwrap_or("its maker's footprint could not be judged").to_string(),
                                "polarity_not_judged" => "a part with a polarity, and which way round it goes for the maker is not judged (assembly.rotation.polarity_not_judged says why, and where each end is on the board; a part that has none, a piezo disc, takes [[accept]] rule = \"no_polarity\" at its reference, with the reason; one whose pad 1 is seen to be the same end on the maker's footprint takes rule = \"polarity_by_numbers\")".to_string(),
                                _ => "no maker's footprint given for it".to_string(),
                            };
                            let mut item = json!({ "ref": r, "footprint": fp, "why": why });
                            // (what its pad numbers would have the row turned by, where they say a
                            // turn: unwritten, and said in the summary itself. A holder moved onto
                            // its pads and left 180 degrees round read as right; 2026-12-09)
                            let numbers = (list == "polarity_not_judged").then(|| e["by_numbers"].as_i64()).flatten().filter(|deg| *deg != 0);
                            let unturned = numbers.map(|deg| format!("by its pad numbers the row wants {deg} degrees added, NOT written: if the maker's pad 1 is the same end as KiCad's, the part is the wrong way round in this file, and [[accept]] rule = \"polarity_by_numbers\" at {r} writes the turn"));
                            if let Some(c) = own {
                                let (dx, dy) = (c["dx"].as_f64().unwrap_or(0.0), c["dy"].as_f64().unwrap_or(0.0));
                                item["moved_in_the_file"] = c.clone();
                                alike.push(format!("{r} (its place IS moved in the file as judged, {dx:+.2}, {dy:+.2} mm; its way round is not judged{})", unturned.map(|u| format!(": {u}")).unwrap_or_default()));
                            } else if let Some(u) = unturned {
                                alike.push(format!("{r} ({u})"));
                            } else if let Some(c) = same.first() {
                                item["same_footprint_changed"] = json!(same);
                                let (turn, dx, dy) = (c["turn"].as_f64().unwrap_or(0.0), c["dx"].as_f64().unwrap_or(0.0), c["dy"].as_f64().unwrap_or(0.0));
                                let what = [(turn != 0.0).then(|| format!("turned {turn:.0}")), (dx != 0.0 || dy != 0.0).then(|| format!("moved {dx:+.2}, {dy:+.2} mm"))].into_iter().flatten().collect::<Vec<_>>().join(" and ");
                                alike.push(format!("{r} (on {fp}, as {}, which was {what}: {r} likely needs the same, and is NOT changed)", c["ref"].as_str().unwrap_or("")));
                            }
                            not_judged.push(item);
                        }
                    }
                }
                let unjudged = if not_judged.is_empty() {
                    String::new()
                } else {
                    format!("; {} part{} in it stand{} turned as KiCad has {}, NOT judged (placement_for_maker.not_judged){}", not_judged.len(), if not_judged.len() == 1 { "" } else { "s" }, if not_judged.len() == 1 { "s" } else { "" }, if not_judged.len() == 1 { "it" } else { "them" }, if alike.is_empty() { String::new() } else { format!(": of those {}", alike.join("; ")) })
                };
                // (the parts on the back whose judged turn or move is not written, by name and
                // by how much)
                let on_back: Vec<String> = left.iter().map(|c| {
                    let (turn, dx, dy) = (c["turn"].as_f64().unwrap_or(0.0), c["dx"].as_f64().unwrap_or(0.0), c["dy"].as_f64().unwrap_or(0.0));
                    let one_of = c["turn_one_of"].as_array().map(|f| format!("a turn of {} degrees, which of them not judged (rotation.not_judged)", f.iter().filter_map(Value::as_i64).map(|d| d.to_string()).collect::<Vec<_>>().join(" or ")));
                    let what = [one_of.or_else(|| (turn != 0.0).then(|| format!("a turn of {turn:.0} degrees"))), (dx != 0.0 || dy != 0.0).then(|| format!("a move of {:.2} mm", dx.hypot(dy)))].into_iter().flatten().collect::<Vec<_>>().join(" and ");
                    format!("{} ({what})", c["ref"].as_str().unwrap_or(""))
                }).collect();
                let unwritten = if on_back.is_empty() { String::new() } else { format!("; on the back and NOT changed in it, though judged: {} (how a maker reads a bottom part is not proven here, so each is set by hand in the maker's bottom preview: assembly.origin_offset gives a move in the bottom view's own left and right; assembly.rotation.turned gives how far a turn is, and which way round it adds on the bottom is tried there, one way and then the other)", on_back.join(", ")) };
                assembly += &format!("{}upload {name} as the placement file, not the plain one: it has the {} judged turn{} or move{} written in (unproven against the maker's preview: check there, and turn a part that looks wrong in the preview itself; the plain file undoes every correction){unwritten}{unjudged}", if assembly.is_empty() { "" } else { "; " }, changes.len(), if changes.len() == 1 { "" } else { "s" }, if changes.len() == 1 { "" } else { "s" });
                v["placement_for_maker"] = json!({
                    "file": path,
                    "upload": name,
                    "changed": changes,
                    "left_as_kicad": left,
                    "left_as_kicad_is": "parts on the back that were judged turned or moved and are not changed in the file, each with the turn and move judged for it, as `changed` has them (the maker's rule for the bottom is not proven here)",
                    "not_judged": not_judged,
                    "note": "Upload this file as the placement file, not the plain one. It is KiCad's placement file with the turns (assembly.rotation.turned) and moves (assembly.origin_offset) written in, for parts on the front; every other row is KiCad's. It rests on the maker reading a rotation and an origin as its own footprints draw them, which matches the corrections people publish for most packages and has not been set against the maker's preview here: so look at the preview. A part that looks wrong there is turned or moved there, in the preview, that part alone; going back to the plain file undoes every other correction. `not_judged` names the parts nothing was judged for: those rows are KiCad's, right or not.",
                });
            } else {
                // (said, so that no second file is not read as a step that failed)
                let judged = a["rotation"]["judged"].as_u64().unwrap_or(0);
                let found = a["rotation"]["turned"].as_array().map(Vec::len).unwrap_or(0) + a["origin_offset"].as_array().map(Vec::len).unwrap_or(0);
                let why = if judged == 0 { "no part's rotation was judged (no maker's footprint given), so there is nothing to write in" } else if found == 0 { "every part judged lies as KiCad's, origin and turn: the placement file needs nothing written in" } else { "the parts judged turned or moved are all on the back, which are left as KiCad's: which way a maker adds a turn to a part on the bottom is its own rule, not proven here, and a turn written in the wrong way is worse than none. assembly.rotation.turned and assembly.origin_offset say each part's turn and move; set them in the maker's bottom preview" };
                v["placement_for_maker"] = json!({ "file": Value::Null, "why": why });
                if judged > 0 {
                    assembly += &format!("{}no second placement file for the maker: {why}", if assembly.is_empty() { "" } else { "; " });
                }
            }
        }
        // (a second placement file left by an earlier run, for another maker or before a part's
        // footprint changed, is not this run's: beside the new files it would be taken for theirs)
        if v["placement_for_maker"]["file"].is_null() {
            let _ = std::fs::remove_file(out.join(format!("{stem}-cpl-maker.csv")));
        }
        v["assembly"] = a;
        // (which placement file goes to the maker, at the top beside `placement`: that key named
        // KiCad's own file alone, against placement_for_maker further down; 2026-12-09)
        // (none where the maker takes none, or the board has no parts: a file named here is a file
        // a person uploads)
        let upload = v["placement_for_maker"]["file"].as_str().map(str::to_string).or_else(|| v["placement"].as_str().map(str::to_string)).filter(|_| made.takes_placement && !rows.is_empty());
        if upload.is_none() {
            v["placement_to_upload_why"] = json!(if rows.is_empty() { "the board has no parts to place" } else { "this maker takes no placement file (how_to_order says what it does take); the one written is for a person to read" });
        }
        v["placement_to_upload"] = json!(upload);
        v["placement_is"] = json!(if judged { "KiCad's own placement file, rotations and places as KiCad has them; placement_to_upload is the one for the maker: the second file with the judged turns and moves written in where one was made (placement_for_maker), else this one" } else if made.takes_placement { "the placement file, rotations and places as KiCad has them (maker_note says what is known of how this maker reads one); placement_to_upload names the same file" } else { "the placement file, rotations and places as KiCad has them: written for a person to read, since this maker takes none (how_to_order)" });
    }
    // (the verdict line in the report too: over MCP the verdict was a bare "ready", and what
    // the line says of the assembly was only in the text; 2026-12-09)
    let said = if ready {
        let no_number = v["without_part_number"].as_array().map(|a| a.len()).unwrap_or(0);
        // (what a part with no number means is the maker's: JLCPCB fits only what has one, and
        // PCBWay takes a resistor or capacitor by its value and package)
        let no_number_said = match made.columns {
            _ if no_number == 0 => String::new(),
            crate::fabfiles::Columns::Jlcpcb => format!("; {no_number} parts have no LCSC number (a field of the part named LCSC)"),
            crate::fabfiles::Columns::Pcbway => format!("; {no_number} part{} no manufacturer's part number (a field of the part named MPN; PCBWay takes a resistor or capacitor by value and package, any other part needs one: without_part_number)", if no_number == 1 { " has" } else { "s have" }),
            crate::fabfiles::Columns::Seeed => format!("; {no_number} part{} no manufacturer's part number (a field of the part named MPN; Seeed's list takes no line without one: without_part_number)", if no_number == 1 { " has" } else { "s have" }),
            crate::fabfiles::Columns::Neutral => format!("; {no_number} part{} no part number (a field of the part named MPN, or LCSC: without_part_number)", if no_number == 1 { " has" } else { "s have" }),
        };
        // (whose columns, and for a maker other than JLCPCB that the rotations are KiCad's own)
        let columns = if judged {
            String::new()
        } else if !made.takes_placement {
            // (said in the verdict line: one report gave a person "Files for AISLER: <folder>"
            // and no more, which gets bare boards; 2026-12-10)
            format!(" ({} columns; this maker is NOT ordered from by uploading the placement file and parts list: how_to_order says how)", made.columns_are)
        } else {
            format!(" ({} columns; rotations as KiCad has them, not judged for this maker: maker_note; how_to_order says what to upload)", made.columns_are)
        };
        // (with no parts file nothing is known of any part number, and that is not news)
        let assembly = if v["assembly"]["given"] == json!(true) && !assembly.is_empty() { format!("; assembly: {assembly}") } else { String::new() };
        format!(
            "READY: {} Gerber and drill files, {} parts in the placement file and BOM{columns}, in {}{}{assembly}",
            v["gerbers"].as_array().map(|a| a.len()).unwrap_or(0),
            v["parts"],
            out.display(),
            no_number_said,
        )
    } else {
        format!("NOT READY: {}; nothing written", v["why"].as_str().unwrap_or("the board is not finished"))
    };
    v["summary"] = json!(said);
    let _ = std::fs::write(&report_path, report_text(&v, true));
    println!("{said} (report: {})", report_path.display());
    if ready { 0 } else { 1 }
}

/// A line of a CSV file as its fields (quoted fields with commas and doubled quotes read).
fn csv_fields(line: &str) -> Vec<String> {
    let (mut out, mut cur, mut quoted) = (Vec::new(), String::new(), false);
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, quoted) {
            ('"', true) if chars.peek() == Some(&'"') => {
                cur.push('"');
                chars.next();
            }
            ('"', _) => quoted = !quoted,
            (',', false) => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    out.push(cur);
    out
}

/// The placement file with what the assembly match judged written in: `<name>-maker.csv` beside
/// it, each front part's rotation with its judged turn added and its place moved by its
/// maker's origin. Asked for by four agents in each of two rounds, whose people were copying
/// the report's figures into the maker's preview by hand (2026-12-06). KiCad's own file stays.
/// Parts on the back are left as KiCad has them (which way a turn adds there is the maker's own
/// rule) and listed. None where nothing was judged to change.
/// Returns the file, what changed (ref, turn, dx, dy), and the back parts left alone.
fn maker_placement(cpl: &Path, assembly: &Value) -> Option<(PathBuf, Vec<Value>, Vec<Value>)> {
    let text = std::fs::read_to_string(cpl).ok()?;
    let mut lines = text.lines();
    let header = lines.next()?;
    let names = csv_fields(header);
    let col = |want: &[&str]| names.iter().position(|n| want.contains(&n.as_str()));
    let (c_ref, c_x, c_y, c_rot, c_side) = (col(&["Designator", "Ref"])?, col(&["Mid X", "PosX"])?, col(&["Mid Y", "PosY"])?, col(&["Rotation", "Rot"])?, col(&["Layer", "Side"])?);
    // what was judged, by reference
    let mut turns: Vec<(String, f64)> = Vec::new();
    for t in assembly["rotation"]["turned"].as_array().into_iter().flatten() {
        for r in t["refs"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            turns.push((r.to_string(), t["turn"].as_f64().unwrap_or(0.0)));
        }
    }
    let mut moves: Vec<(String, f64, f64)> = Vec::new();
    for o in assembly["origin_offset"].as_array().into_iter().flatten() {
        for m in o["moves"].as_array().into_iter().flatten() {
            moves.push((m["ref"].as_str().unwrap_or("").to_string(), m["dx"].as_f64().unwrap_or(0.0), m["dy"].as_f64().unwrap_or(0.0)));
        }
    }
    if turns.is_empty() && moves.is_empty() {
        return None;
    }
    let quote = |f: &str| if f.contains(',') || f.contains('"') { format!("\"{}\"", f.replace('"', "\"\"")) } else { f.to_string() };
    let (mut out, mut changed, mut left) = (vec![header.to_string()], Vec::new(), Vec::new());
    for line in lines {
        let mut f = csv_fields(line);
        if f.len() <= c_ref.max(c_x).max(c_y).max(c_rot).max(c_side) {
            out.push(line.to_string());
            continue;
        }
        let name = f[c_ref].clone();
        let turn = turns.iter().find(|t| t.0 == name).map(|t| t.1).unwrap_or(0.0);
        let by = moves.iter().find(|m| m.0 == name).map(|m| (m.1, m.2)).unwrap_or((0.0, 0.0));
        if turn == 0.0 && by == (0.0, 0.0) {
            out.push(line.to_string());
            continue;
        }
        if f[c_side] != "top" {
            // (with what was judged for it, as `changed` has its rows: the summary named no
            // such part, and two reports left out a socket's 24 mm; 2026-12-09)
            // (a part that fits at several turns and at none as KiCad has it: its turn is one of
            // those, not 0. A socket that "needs 90 or 270" stood here with "turn": 0.0; 2026-12-09)
            let one_of = assembly["rotation"]["not_judged"].as_array().into_iter().flatten().find(|u| u["refs"].as_array().is_some_and(|r| r.iter().any(|x| x.as_str() == Some(name.as_str())))).and_then(|u| u["fits_at"].as_array()).filter(|f| !f.iter().any(|d| d.as_i64() == Some(0))).cloned();
            left.push(match one_of {
                Some(fits) if turn == 0.0 => json!({ "ref": name, "turn": Value::Null, "turn_one_of": fits, "dx": by.0, "dy": by.1 }),
                _ => json!({ "ref": name, "turn": turn, "dx": by.0, "dy": by.1 }),
            });
            out.push(line.to_string());
            continue;
        }
        let (x, y, rot) = (f[c_x].parse::<f64>().ok()?, f[c_y].parse::<f64>().ok()?, f[c_rot].parse::<f64>().ok()?);
        f[c_x] = format!("{:.4}", x + by.0);
        f[c_y] = format!("{:.4}", y + by.1);
        f[c_rot] = format!("{:.2}", (rot + turn).rem_euclid(360.0));
        changed.push(json!({ "ref": name, "turn": turn, "dx": by.0, "dy": by.1 }));
        out.push(f.iter().map(|x| quote(x)).collect::<Vec<_>>().join(","));
    }
    if changed.is_empty() {
        return None;
    }
    let path = cpl.with_file_name(format!("{}-maker.csv", cpl.file_stem()?.to_string_lossy()));
    let end = if text.contains("\r\n") { "\r\n" } else { "\n" };
    std::fs::write(&path, out.join(end) + end).ok()?;
    Some((path, changed, left))
}

/// `plumb build`: a circuit and its intent into a board, the parts
/// beside it for `place`.
pub fn build(args: &[String]) -> i32 {
    let Some(input) = args.first().filter(|a| !a.starts_with("--")).map(PathBuf::from) else {
        eprintln!("{BUILD_USAGE}");
        return 2;
    };
    if !input.exists() {
        println!("ERROR: there is no file {}", input.display());
        return 2;
    }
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
    match build_from_circuit(&input, &intent, &out, &work, &python, value("--kicad-cli"), !args.iter().any(|a| a == "--no-pin-check")) {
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
