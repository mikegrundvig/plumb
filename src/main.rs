//! plumb: a grid router for KiCad boards.
//!
//! Reads a board dumped by tools/kicad_export.py, connects every net, keeps
//! every pour in one piece, and writes tracks and vias for
//! tools/kicad_import.py. KiCad's DRC is the judge of the result; this
//! program only tries to be conservative enough to pass it. README.md says
//! how it works; each module's header says what it holds.

mod assembly;
mod audit;
mod breakout;
mod check;
mod cli;
mod constraints;
mod coarse;
mod fabfiles;
mod geom;
mod guide;
mod heap;
mod job;
mod keyboard;
mod length;
mod library;
mod lookup;
#[cfg(feature = "mcp")]
mod jobs;
mod picture;
#[cfg(feature = "mcp")]
mod mcp;
mod model;
mod netlist;
mod pair;
mod patterns;
mod pins;
mod place;
#[macro_use]
mod prof;
mod pour;
mod raster;
mod repair;
mod review;
mod round;
mod rules;
mod run;
mod schematic;
mod search;
mod sexpr;
mod setup;
mod shape;
mod sheet;
mod spokes;
#[cfg(test)]
mod tests;
mod tries;
mod tune;
mod why;

const HELP: &str = "plumb: place, route and check KiCad boards; KiCad's DRC judges every result.

  plumb lookup symbol|footprint Library:Name | words ...
      a symbol's pins or a footprint's pads from KiCad's libraries, or the parts the words find
  plumb review circuit.net [--intent f.toml]
      the circuit against KiCad's symbols, before there is a board: wrong pins, floating inputs,
      open-drain outputs with no pull-up, outputs tied together
  plumb build circuit.net|circuit.kicad_sch [--intent f.toml] [--out board.kicad_pcb]
      a circuit into a board: reviewed first (errors stop it), footprints loaded and wired,
      outline, layers, pours, net classes
  plumb place board.kicad_pcb|circuit.net [--intent f.toml] [--check] [--fab maker] [router options]
      parts placed as the intent file allows, the board shrunk if asked, then routed and checked
  plumb route board.kicad_pcb [--intent f.toml] [--fab maker] [router options]
      routed in place and checked: KiCad's DRC, the review, the maker's limits
  plumb fab board.kicad_pcb [--fab maker] [--out folder]
      the maker's files (Gerbers, drill, placement, parts list) for a board KiCad passes
  plumb probe board.kicad_pcb items.json [--apply]
      would these tracks and vias be legal here? KiCad's DRC on a copy says
  plumb guide [topic]
      the order of work, and the reference by topic (what the MCP server tells an agent)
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
    if args.get(1).map(|a| a == "fab").unwrap_or(false) {
        std::process::exit(cli::fab(&args[2..]));
    }
    if args.get(1).map(|a| a == "probe").unwrap_or(false) {
        std::process::exit(cli::probe(&args[2..]));
    }
    if args.get(1).map(|a| a == "guide").unwrap_or(false) {
        std::process::exit(guide::run(&args[2..]));
    }
    if args.get(1).map(|a| a == "review").unwrap_or(false) {
        std::process::exit(audit::run(&args[2..]));
    }
    if args.get(1).map(|a| a == "lookup").unwrap_or(false) {
        std::process::exit(lookup::run(&args[2..]));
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

/// Route a board as the options say. With `--breakout 1` the pins of each
/// dense part are broken out (breakout.rs) when the board has shown it needs
/// that: every setting routes the board as it is, and only if none completes
/// it are the breakouts made and some settings routed from them
/// (`tries::Breakouts::IfShort`). `--breakout 2`: the breakouts first and
/// every setting from them, for measuring. If the result kept is of the
/// board with the breakouts on it, what it uses of them is written into it.
pub fn solve(board: &model::Board, args: &[String]) -> model::Output {
    let mode = setup::arg(args, "--breakout", 0.0);
    if mode >= 2.0 {
        let found = breakout::find(board, args);
        if !found.tracks.is_empty() || !found.vias.is_empty() {
            let with = breakout::apply(board, &found);
            let (mut out, _) = solve_with(board, tries::Breakouts::Every(&with), args);
            breakout::finish(board, &mut out, found);
            return out;
        }
    } else if mode != 0.0 {
        let found: std::sync::Mutex<Option<breakout::Breakout>> = std::sync::Mutex::new(None);
        let make = || {
            let f = breakout::find(board, args);
            let with = (!f.tracks.is_empty() || !f.vias.is_empty()).then(|| breakout::apply(board, &f));
            *found.lock().unwrap() = Some(f);
            with
        };
        let (mut out, used) = solve_with(board, tries::Breakouts::IfShort(&make), args);
        if used {
            breakout::finish(board, &mut out, found.into_inner().unwrap().unwrap_or_default());
        }
        return out;
    }
    solve_plain(board, args)
}

/// One run, or with --tries the best of several at once.
pub fn solve_plain(board: &model::Board, args: &[String]) -> model::Output {
    solve_with(board, tries::Breakouts::No, args).0
}

/// `solve_plain`, or with the board's breakouts as `with` says: the result,
/// and whether it is of the board with the breakouts on it.
fn solve_with(board: &model::Board, with: tries::Breakouts, args: &[String]) -> (model::Output, bool) {
    // --tries N: N runs with different settings at once, the best kept
    // 21 settings by default (as many at once as fit in memory): on 72
    // generated boards with no via in a pad, 67 complete against 61 for one
    // run (2026-11-29); --tries 1 for the quick single run
    let tries = setup::arg(args, "--tries", 21.0) as usize;
    let (out, used) = if tries > 1 {
        let fit = tries::threads_that_fit(board, setup::pick_grid(board).min(setup::arg(args, "--grid", 1.0)));
        let cores = std::thread::available_parallelism().map(|c| c.get()).unwrap_or(1);
        let threads = (setup::arg(args, "--threads", 0.0) as usize).max(0);
        let threads = if threads > 0 { threads } else { cores.min(fit) };
        let n = tries.min(tries::VARIANTS.len());
        let group = tries::group_of(board, setup::pick_grid(board).min(setup::arg(args, "--grid", 1.0)), n);
        let groups = if group < n { format!("; a board this big: {group} of them first, more only if none of those completes it") } else { String::new() };
        let from = match with {
            tries::Breakouts::Every(_) => "; every one from the breakouts",
            tries::Breakouts::IfShort(_) => "; if none completes the board, its dense parts are broken out and some settings routed from there",
            tries::Breakouts::No => "",
        };
        eprintln!("{} tries with different settings, {} at a time ({} cores, memory for {}){}{}", n, threads.min(tries), cores, fit, groups, from);
        let t0 = std::time::Instant::now();
        let (out, best, lines, used) = tries::route_mixed(board, with, args, tries, threads);
        for l in &lines {
            eprintln!("{l}");
        }
        eprintln!("kept try {best}{}; all tries took {:.1} s", if used { " from the breakouts" } else { "" }, t0.elapsed().as_secs_f64());
        (out, used)
    } else {
        // one run alone: the board as it is; with breakouts asked for and a connection missing,
        // the board with them too, and the better of the two
        match with {
            tries::Breakouts::Every(b) => (run::route(b, setup::options(args, b)), true),
            tries::Breakouts::No => (run::route(board, setup::options(args, board)), false),
            tries::Breakouts::IfShort(make) => {
                let out = run::route(board, setup::options(args, board));
                match if out.missing > 0 { make() } else { None } {
                    Some(b) => {
                        let again = run::route(&b, setup::options(args, &b));
                        if tries::score(&again).partial_cmp(&tries::score(&out)) == Some(std::cmp::Ordering::Less) { (again, true) } else { (out, false) }
                    }
                    None => (out, false),
                }
            }
        }
    };
    prof::report();
    (out, used)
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
    for v in &out.shrunk_vias {
        eprintln!("  {}: a {} mm via at ({:.3}, {:.3}), shrunk to fit (its class's is {} mm)", v.net, v.d, v.p[0], v.p[1], v.class_d);
    }
    for n in &out.notes {
        eprintln!("  note: {n}");
    }
}
