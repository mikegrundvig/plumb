//! plumb: a grid router for KiCad boards.
//!
//! Reads a board dumped by tools/kicad_export.py, connects every net, keeps
//! every pour in one piece, and writes tracks and vias for
//! tools/kicad_import.py. KiCad's DRC is the judge of the result; this
//! program only tries to be conservative enough to pass it. README.md says
//! how it works; each module's header says what it holds.

mod check;
mod cli;
mod constraints;
mod coarse;
mod geom;
mod heap;
mod job;
mod length;
#[cfg(feature = "mcp")]
mod mcp;
mod model;
mod pair;
mod place;
#[macro_use]
mod prof;
mod pour;
mod raster;
mod review;
mod round;
mod rules;
mod run;
mod search;
mod setup;
mod shape;
mod spokes;
#[cfg(test)]
mod tests;
mod tries;
mod tune;
mod why;

const HELP: &str = "plumb: place, route and check KiCad boards; KiCad's DRC judges every result.

  plumb build circuit.net|circuit.kicad_sch [--intent f.toml] [--out board.kicad_pcb]
      a circuit into a board: footprints loaded and wired, outline, layers, pours, net classes
  plumb place board.kicad_pcb|circuit.net [--intent f.toml] [--check] [--fab maker] [router options]
      parts placed as the intent file allows, the board shrunk if asked, then routed and checked
  plumb route board.kicad_pcb [--intent f.toml] [--fab maker] [router options]
      routed in place and checked: KiCad's DRC, the review, the maker's limits
  plumb mcp
      the same as MCP tools on stdio (build with --features mcp)
  plumb board.json routed.json [router options]
      the router alone, on an exported board

Each command writes a JSON report beside the board. `plumb <command> --help` for its options;
README.md for the intent file and the report.";

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(|a| a == "route").unwrap_or(false) {
        std::process::exit(cli::route(&args[2..]));
    }
    if args.get(1).map(|a| a == "build").unwrap_or(false) {
        std::process::exit(cli::build(&args[2..]));
    }
    if args.get(1).map(|a| a == "place").unwrap_or(false) {
        std::process::exit(cli::place(&args[2..]));
    }
    if args.get(1).map(|a| a == "mcp").unwrap_or(false) {
        #[cfg(feature = "mcp")]
        std::process::exit(mcp::serve());
        #[cfg(not(feature = "mcp"))]
        {
            eprintln!("plumb: built without the MCP server (cargo build --release --features mcp)");
            std::process::exit(2);
        }
    }
    if args.len() < 3 || args.iter().any(|a| a == "--help" || a == "-h") {
        eprintln!("{HELP}");
        std::process::exit(if args.len() < 2 || args.iter().any(|a| a == "--help" || a == "-h") { 0 } else { 2 });
    }
    let board: model::Board = serde_json::from_str(&std::fs::read_to_string(&args[1]).expect("read board")).expect("parse board");
    if !board.ignored_rules.is_empty() && !args.iter().any(|a| a == "--allow-unread-rules") {
        eprintln!("plumb: this board has custom rules that were not read, so they would not be followed:");
        for r in &board.ignored_rules {
            eprintln!("  {r}");
        }
        eprintln!("Nothing was routed. (--allow-unread-rules routes anyway.)");
        std::process::exit(3);
    }
    let out = solve(&board, &args);
    std::fs::write(&args[2], serde_json::to_string(&out).unwrap()).expect("write result");
    summary(&out);
}

/// Route a board as the options say: one run, or with --tries the best of
/// several at once.
pub fn solve(board: &model::Board, args: &[String]) -> model::Output {
    // --tries N: N runs with different settings at once, the best kept
    // 21 settings by default (as many at once as fit in memory): on 72
    // generated boards with no via in a pad, 67 complete against 61 for one
    // run (2026-11-29); --tries 1 for the quick single run
    let tries = setup::arg(args, "--tries", 21.0) as usize;
    let out = if tries > 1 {
        let fit = tries::threads_that_fit(board, setup::pick_grid(board).min(setup::arg(args, "--grid", 1.0)));
        let cores = std::thread::available_parallelism().map(|c| c.get()).unwrap_or(1);
        let threads = (setup::arg(args, "--threads", 0.0) as usize).max(0);
        let threads = if threads > 0 { threads } else { cores.min(fit) };
        eprintln!("{} tries with different settings, {} at a time ({} cores, memory for {})", tries.min(tries::VARIANTS.len()), threads.min(tries), cores, fit);
        let t0 = std::time::Instant::now();
        let (out, best, lines) = tries::route(board, args, tries, threads);
        for l in &lines {
            eprintln!("{l}");
        }
        eprintln!("kept try {best}; all tries took {:.1} s", t0.elapsed().as_secs_f64());
        out
    } else {
        run::route(board, setup::options(args, board))
    };
    prof::report();
    out
}

/// What the run did and the verdict, on stderr.
pub fn summary(out: &model::Output) {
    eprintln!(
        "done: {} tracks ({:.0} mm), {} vias ({} stitches), {} stranded vias to remove, {} unconnected, {} pours split, {} islands unstitched, {} necked, {} narrowed, {} passes, {} rounds, {:.1} s",
        out.tracks.len(),
        out.track_mm,
        out.vias.len(),
        out.stitches,
        out.dropped_vias.len(),
        out.failed.len(),
        out.split_pours.len(),
        out.unstitched_islands,
        out.necks.len(),
        out.narrowed.len(),
        out.iterations,
        out.rounds,
        out.seconds
    );
    for b in &out.broken {
        eprintln!("  RULE NOT MET: {b}");
    }
    for b in &out.doubtful {
        eprintln!("  RULE IN DOUBT: {b}");
    }
    // the verdict, last, in KiCad's terms
    if out.missing == 0 && out.broken.is_empty() && out.doubtful.is_empty() {
        eprintln!("COMPLETE: every connection made, every rule met");
    } else if out.missing == 0 && out.broken.is_empty() {
        eprintln!("UNSURE: every connection made; {} thermal pad{} whose spokes the fill model cannot confirm (KiCad's DRC decides)", out.doubtful.len(), if out.doubtful.len() == 1 { "" } else { "s" });
    } else {
        eprintln!(
            "NOT COMPLETE: {} connection{} missing{}{}",
            out.missing,
            if out.missing == 1 { "" } else { "s" },
            if out.failed.is_empty() { String::new() } else { format!(" (nets: {})", out.failed.join(", ")) },
            if out.broken.is_empty() { String::new() } else { format!(", {} rule{} not met", out.broken.len(), if out.broken.len() == 1 { "" } else { "s" }) }
        );
    }
    for g in &out.gaps {
        eprintln!("  why: {}", g.why);
    }
    for k in &out.necks {
        eprintln!("  {}: {:.1} mm at {} mm{}", k.net, k.mm, k.width, if out.narrowed.contains(&k.net) { " (narrow away from its pads)" } else { "" });
    }
}
