//! Several whole routing runs at once, each with different cost settings,
//! and the best result kept (`--tries N`).
//!
//! The router is sensitive to its settings: what routes one board cleanly
//! leaves another with a net unconnected. Rather than pick settings by hand
//! per board, run a fixed list of them side by side on the machine's cores
//! and keep the best by a fixed score. Each run is the ordinary
//! deterministic router with its own memory; the list, the score and the
//! tie-break (the earlier setting) are fixed, so the same board and the same
//! N give the same answer on any machine, whatever the number of threads.

use crate::model::{Board, Output};
use crate::{run, setup};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// The settings tried, in order: the defaults first. Given after the
/// command line's own options, so an option named there holds in every run.
pub const VARIANTS: &[&[&str]] = &[
    &[],
    // pairs routed as one: better where there is room (StickHub), worse on a
    // crowded board (CM5), so a setting to try rather than the default
    &["--couple", "1"],
    &["--via-cost", "2"],
    &["--via-cost", "8"],
    &["--order", "longest"],
    &["--back-cost", "1.0"],
    &["--back-cost", "1.6"],
    &["--pres-growth", "1.3"],
    &["--pres-growth", "2.0"],
    &["--hist", "1.0"],
    &["--turn-cost", "0.2"],
    &["--neck-cost", "1.5"],
    &["--via-cost", "2", "--order", "longest"],
    &["--hist", "0.25"],
    &["--pres", "0.5"],
    &["--back-cost", "1.0", "--via-cost", "8"],
    &["--turn-cost", "0.8"],
    // a back layer that holds a pour is worth keeping signals off (interf_u:
    // 1.6 left one connection missing where the default left two)
    &["--back-cost", "2.0"],
    &["--back-cost", "1.6", "--via-cost", "2"],
    &["--back-cost", "2.5"],
    &["--back-cost", "1.6", "--pres-growth", "1.3"],
];

/// What a result is worth, lower better, compared in order: connections
/// missing (pours included, as KiCad counts them), rules not met, nets left
/// unconnected, fill islands left unstitched, then the copper (track mm, a
/// via counted as 4 mm).
pub fn score(out: &Output) -> (usize, usize, usize, usize, f64) {
    (out.missing, out.broken.len() + out.doubtful.len(), out.failed.len(), out.unstitched_islands, out.track_mm + 4.0 * out.vias.len() as f64)
}

/// The grid's cells on all the board's layers together, at this grid.
fn cells(board: &Board, grid: f64) -> f64 {
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for p in board.outline.iter().flatten() {
        (x0, y0, x1, y1) = (x0.min(p[0]), y0.min(p[1]), x1.max(p[0]), y1.max(p[1]));
    }
    ((x1 - x0) / grid) * ((y1 - y0) / grid) * board.layers as f64
}

/// How many runs fit in memory at once: the grid's cells times the layers
/// times about 70 bytes per run, against half the memory free now.
pub fn threads_that_fit(board: &Board, grid: f64) -> usize {
    let per_run = cells(board, grid) * 70.0;
    let free = std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|m| m.lines().find(|l| l.starts_with("MemAvailable:")).and_then(|l| l.split_whitespace().nth(1)).and_then(|kb| kb.parse::<f64>().ok()))
        .map(|kb| kb * 1024.0)
        .unwrap_or(4e9);
    ((free * 0.5 / per_run.max(1.0)) as usize).max(1)
}


/// The grid cells (all layers) the settings of one group of the first stage
/// have between them: about 40 GB of runs.
const GROUP_CELLS: f64 = 600e6;

/// How many of `n` settings run before the results are looked at: all of
/// them on a board of ordinary size, fewer on one so big that they could run
/// only a few at a time on any machine (see `route`). From the board and its
/// grid alone, not from the machine.
pub fn group_of(board: &Board, grid: f64, n: usize) -> usize {
    ((GROUP_CELLS / cells(board, grid).max(1.0)) as usize).clamp(1, n.max(1))
}

/// How many of the settings still short of a connection run again with the
/// repair at a time, best first.
const AGAIN: usize = 8;

/// How many times the work of the quickest setting that completes the board another setting
/// may do before it is stopped and left out (`--stop-early`; 0: every setting runs to its end).
///
/// Every setting used to run to its end, so that the best copper of all could be kept: on the
/// 250 boards of the hard pool that some setting completes, the quickest complete setting
/// summed to 5,136 s and all of them to 19,720 s. From those times, stopping the rest at twice
/// the quickest takes 62% of the time for copper 0.3% over the best of all on average; at 1.5
/// times, 47% and 1.1% (worst board 10.7%); taking the first to complete, 31% and 5.6% (worst
/// 21%) (2026-12-04).
///
/// Counted in work (`Router::work`: steps of the searches), not seconds, so that the answer is
/// the same on any machine and with any number of threads. Why it is: let W be the least work
/// of any setting that completes the board. The setting that does it in W is never stopped
/// (the allowance is never under `ALLOWANCE` times W), so W is found whatever order the runs
/// end in; a setting whose whole run is within the allowance is never stopped either, and one
/// whose run is beyond it is left out whether it was stopped or happened to end first.
pub const ALLOWANCE: f64 = 2.0;

/// The allowance of work the runs of one board share: none until a setting completes the
/// board, then `times` its work, lowered by any that completes it in less.
#[derive(Clone)]
struct Allowance {
    most: Arc<AtomicU64>,
    times: f64,
}

impl Allowance {
    fn new(args: &[String], n: usize) -> Option<Allowance> {
        let times = setup::arg(args, "--stop-early", ALLOWANCE);
        (n > 1 && times >= 1.0).then(|| Allowance { most: Arc::new(AtomicU64::new(u64::MAX)), times })
    }

    /// A run has ended: if it completed the board with every rule met, the others may do
    /// `times` its work and no more.
    fn ended(&self, out: &Output) {
        if !out.stopped && matches!(score(out), (0, 0, 0, 0, _)) {
            self.most.fetch_min((out.work as f64 * self.times) as u64, Ordering::SeqCst);
        }
    }

    /// Is this run left out: stopped, or ended with more work done than the allowance came to?
    fn past(&self, out: &Output) -> bool {
        out.stopped || out.work > self.most.load(Ordering::SeqCst)
    }
}

/// One run of the first stage: its result without the repair, the seconds it
/// took, whether it stopped short of a connection where the repair would
/// start (`open`), and, where they are kept, the run as it stood there.
struct First<'a> {
    out: Output,
    secs: f64,
    open: bool,
    paused: Option<run::Paused<'a>>,
    /// Which setting it is, and the board it routed.
    k: usize,
    on: &'a Board,
}

/// `work(k)` for each k below `n`, up to `threads` at once; the results in order.
fn in_parallel<T: Send>(n: usize, threads: usize, work: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let next = AtomicUsize::new(0);
    let done: Mutex<Vec<Option<T>>> = Mutex::new((0..n).map(|_| None).collect());
    std::thread::scope(|s| {
        for _ in 0..threads.clamp(1, n.max(1)) {
            s.spawn(|| {
                crate::prof::set_quiet(true);
                loop {
                    let k = next.fetch_add(1, Ordering::SeqCst);
                    if k >= n {
                        break;
                    }
                    let r = work(k);
                    done.lock().unwrap()[k] = Some(r);
                }
            });
        }
    });
    done.into_inner().unwrap().into_iter().map(|r| r.expect("every run finished")).collect()
}

/// Run the first `n` settings on up to `threads` threads; return the best
/// result, which setting gave it, and one line per run.
///
/// Regional repair (`repair.rs`) is a second stage, not part of every run:
/// it can cost a run twice what it has spent again, and most boards have a
/// setting that completes them without it. So the settings run without it;
/// if the best is still short of a connection, the ones that have a net
/// unconnected go on with it from where they stood before it (kept from
/// the first stage; or, on a board too big to keep them all, the same run
/// again and then the repair: the same result), eight at a time, best
/// first, until one of them completes the board or there are none left;
/// each takes its repaired result if that scores better. Which
/// setting is the lucky one cannot be told beforehand: with only the best
/// eight run again and no more, a board that some other setting completes
/// stayed incomplete (gen0135, 2026-12-03); with all of them at once, a
/// board the first few complete waited for the slowest of all. One setting alone (`--tries 1`) does not repair.
/// `--repair 0` or `1` on the command line holds for every run, and there
/// is no second stage.
///
/// On a very big board the first stage itself goes in groups (`group_of`),
/// in order, and stops after the first group in which a setting completes
/// the board with every rule met: the later settings are not run, and the
/// lines returned are those of the settings that were. Such a board's runs
/// fit in memory only a few at a time, and all 21 took over an hour where
/// the first alone completed the board in four minutes (PCBWorld's 0620,
/// 350 x 190 mm on four layers, 2026-12-04).
#[cfg(test)]
pub fn route(board: &Board, args: &[String], n: usize, threads: usize) -> (Output, usize, Vec<String>) {
    route_keeping(board, args, n, threads, None)
}

/// `route`, with whether the first stage's runs are kept for the second said outright
/// (`None`: where they fit in memory). The answer is the same either way; only the time differs.
#[cfg(test)]
pub fn route_keeping(board: &Board, args: &[String], n: usize, threads: usize, keep: Option<bool>) -> (Output, usize, Vec<String>) {
    let group = group_of(board, setup::pick_grid(board).min(setup::arg(args, "--grid", 1.0)), n.clamp(1, VARIANTS.len()));
    route_in_groups(board, args, n, threads, keep, group)
}

/// `route_keeping`, with the size of the first stage's groups said outright.
#[cfg(test)]
pub fn route_in_groups(board: &Board, args: &[String], n: usize, threads: usize, keep: Option<bool>, group: usize) -> (Output, usize, Vec<String>) {
    let (out, best, lines, _) = route_boards(board, Breakouts::No, args, n, threads, keep, group);
    (out, best, lines)
}

/// How a board's breakouts (breakout.rs) come into the settings.
pub enum Breakouts<'a> {
    /// Not at all.
    No,
    /// Every setting routes this board: the one with the breakouts on it. For measuring.
    Every(&'a Board),
    /// When the board has shown it needs them. Every setting routes the board as it is; if none
    /// completes it, the board this makes (the one with the breakouts on it; None: it has none)
    /// is routed by the settings `with_breakout` names, and the best of all is kept. A board
    /// some setting completes is routed exactly as without breakouts, to the second.
    IfShort(&'a (dyn Fn() -> Option<Board> + Sync)),
}

/// Which settings route the board again from its breakouts when no setting completed it as it
/// is: every third. A breakout is as good as its window's own routing and no better: what the
/// window left unconnected, every setting routed from it inherits (PCBWorld's 0588: all 21 at
/// exactly one missing, 2026-12-04), so the settings differ little and a few are enough.
pub fn with_breakout(k: usize) -> bool {
    k % 3 == 2
}

/// Which runs of the first stage go on to the repair, in the order given (best first). `stood`
/// is each run as the first stage left it: connections missing, whether it is short of a
/// connection where the repair would start (a run that is not has nothing for it to do), and
/// whether it routed the board with the breakouts on it.
///
/// Where breakouts were made, a run of the board as it is goes on only if no run from the
/// breakouts stands ahead of it (fewer connections missing). The repair is the dear part of a
/// board no setting completes: on PCBWorld's 0588 the 21 runs of the board as it is took 100 to
/// 270 s each with it, and none came out ahead of the seven from the breakouts, which took 9 to
/// 17 s each (2026-12-05). It seldom completes a board by itself: of 260 boards of the hard
/// pool, one (0601) was completed only by it.
///
/// What this gives up: a run of the board as it is that the repair would have completed, on a
/// board whose breakouts are ahead after the first stage and still do not complete it.
pub fn for_repair(stood: &[(usize, bool, bool)], order: &[usize]) -> Vec<usize> {
    let ahead = stood.iter().filter(|s| s.2).map(|s| s.0).min();
    order
        .iter()
        .copied()
        .filter(|&i| {
            let (missing, open, broken_out) = stood[i];
            open && (broken_out || ahead.map_or(true, |a| missing <= a))
        })
        .collect()
}

/// `route` on a board that may have breakouts. Returns as `route` does, and whether the result
/// kept is of the board with the breakouts on it.
pub fn route_mixed(board: &Board, with: Breakouts, args: &[String], n: usize, threads: usize) -> (Output, usize, Vec<String>, bool) {
    let group = group_of(board, setup::pick_grid(board).min(setup::arg(args, "--grid", 1.0)), n.clamp(1, VARIANTS.len()));
    route_boards(board, with, args, n, threads, None, group)
}

/// One setting's first stage on a board: its result without the repair, its seconds, whether
/// it stopped short of a connection where the repair would start, and (`keep`) the run as it
/// stood there.
fn first_run<'b>(on: &'b Board, options: &[String], keep: bool, allow: &Option<Allowance>) -> (Output, f64, bool, Option<run::Paused<'b>>) {
    let t0 = Instant::now();
    let mut opt = setup::options(options, on);
    opt.allow = allow.as_ref().map(|a| a.most.clone());
    let repair = opt.repair;
    let paused = run::begin(on, opt);
    let open = !paused.failed.is_empty();
    let (out, paused) = if keep && open { (run::finish(paused.clone(), false), Some(paused)) } else { (run::finish(paused, repair), None) };
    if let Some(a) = allow {
        a.ended(&out);
    }
    // (a run stopped past its allowance has nothing to go on from)
    let (open, paused) = if out.stopped { (false, None) } else { (open, paused) };
    (out, t0.elapsed().as_secs_f64(), open, paused)
}

fn route_boards(plain: &Board, with: Breakouts, args: &[String], n: usize, threads: usize, keep: Option<bool>, group: usize) -> (Output, usize, Vec<String>, bool) {
    // (the board with the breakouts on it, made here if it is made at all: declared before the
    // runs that may come to stand on it)
    let made: Option<Board>;
    let board = match with {
        Breakouts::Every(b) => b,
        _ => plain,
    };
    let n = n.clamp(1, VARIANTS.len());
    let named = args.iter().any(|a| a == "--repair");
    // (the first naming of an option holds: ours goes before the command line's own, which has none)
    let line = |k: usize, repair: Option<&str>| -> Vec<String> {
        let mut a: Vec<String> = repair.map(|r| vec!["--repair".to_string(), r.to_string()]).unwrap_or_default();
        a.extend(args.iter().cloned());
        a.extend(VARIANTS[k].iter().map(|s| s.to_string()));
        a
    };
    let staged = n > 1 && !named;
    // The first stage. A run still short of a connection where the repair would start is kept
    // as it stands there (`keep`: where the board is small enough for all of them in memory
    // beside the runs going on), so the second stage goes on from it and does not route the
    // board again to get there. A run kept and a run routed again give the same result.
    let keep = staged && keep.unwrap_or_else(|| threads_that_fit(board, setup::pick_grid(board).min(setup::arg(args, "--grid", 1.0))) >= n + threads);
    let allow = Allowance::new(args, n);
    let first = |k: usize, on| first_run(on, &line(k, None), keep, &allow);
    let mut done: Vec<First> = Vec::new();
    while done.len() < n {
        let from = done.len();
        done.extend(in_parallel(group.clamp(1, n - from), threads, |j| first(from + j, board)).into_iter().enumerate().map(|(j, (out, secs, open, paused))| First { out, secs, open, paused, k: from + j, on: board }));
        // (complete with every rule met: nothing a later setting could better but the copper)
        if done.iter().any(|f| matches!(score(&f.out), (0, 0, 0, 0, _))) {
            break;
        }
    }
    // No setting completes the board as it is: now its breakouts, if it has any, and the
    // settings that route from them.
    let short = done.iter().all(|f| score(&f.out).0 > 0);
    made = match with {
        Breakouts::IfShort(make) if short => make(),
        _ => None,
    };
    if let Some(b) = made.as_ref() {
        let ks: Vec<usize> = (0..n).filter(|&k| with_breakout(k)).collect();
        done.extend(in_parallel(ks.len(), threads, |j| first(ks[j], b)).into_iter().enumerate().map(|(j, (out, secs, open, paused))| First { out, secs, open, paused, k: ks[j], on: b }));
    }
    let n = done.len();
    // The runs past the allowance are left out of everything from here: what one of them holds
    // is half a run, or a whole one that only a quicker machine's luck let end. (There are
    // some only where a setting completed the board, so the second stage has none of them.)
    let past: Vec<bool> = done.iter().map(|f| allow.as_ref().map_or(false, |a| a.past(&f.out))).collect();
    // (the setting whose work the allowance is counted from: the quickest to complete the board)
    let mut quickest: Option<usize> = (0..n).filter(|&i| !past[i] && matches!(score(&done[i].out), (0, 0, 0, 0, _))).min_by_key(|&i| (done[i].out.work, i)).map(|i| done[i].k);
    let mut order: Vec<usize> = (0..n).filter(|&i| !past[i]).collect();
    order.sort_by(|&a, &b| score(&done[a].out).partial_cmp(&score(&done[b].out)).unwrap().then(a.cmp(&b)));
    let mut repaired: Vec<usize> = Vec::new();
    let mut unrepaired: Vec<usize> = Vec::new();
    let mut held: Vec<usize> = Vec::new();
    if staged && score(&done[order[0]].out).0 > 0 {
        // (which runs go on: `for_repair`; one that does not is not kept either)
        let stood: Vec<(usize, bool, bool)> = done.iter().map(|f| (score(&f.out).0, f.open, !std::ptr::eq(f.on, board))).collect();
        let picks = for_repair(&stood, &order);
        for i in 0..n {
            if done[i].open && !picks.contains(&i) {
                done[i].paused = None;
                held.push(i);
            }
        }
        // the best first, AGAIN at a time, and no further once one of them has completed the board:
        // a board the first few complete does not wait for the slowest of all (a number fixed here,
        // not the threads there happen to be, so the answer is the same on any machine)
        for batch in picks.chunks(AGAIN) {
            let kept: Vec<Mutex<Option<run::Paused>>> = batch.iter().map(|&i| Mutex::new(done[i].paused.take())).collect();
            let todo: Vec<(usize, &Board)> = batch.iter().map(|&i| (done[i].k, done[i].on)).collect();
            let again = in_parallel(batch.len(), threads, |j| {
                let t0 = Instant::now();
                let out = match kept[j].lock().unwrap().take() {
                    Some(paused) => run::finish(paused, true),
                    None => {
                        let mut opt = setup::options(&line(todo[j].0, Some("1")), todo[j].1);
                        opt.allow = allow.as_ref().map(|a| a.most.clone());
                        run::route(todo[j].1, opt)
                    }
                };
                if let Some(a) = &allow {
                    a.ended(&out);
                }
                (out, t0.elapsed().as_secs_f64())
            });
            if let Some(a) = &allow {
                quickest = batch.iter().zip(&again).filter(|(_, (out, _))| !a.past(out) && matches!(score(out), (0, 0, 0, 0, _))).min_by_key(|(&i, (out, _))| (out.work, i)).map(|(&i, _)| done[i].k).or(quickest);
            }
            for (i, (out, secs)) in batch.iter().copied().zip(again) {
                done[i].secs += secs;
                // (a repair past the allowance one beside it set: left out, the run as it stood kept)
                if allow.as_ref().map_or(false, |a| a.past(&out)) {
                    unrepaired.push(i);
                    continue;
                }
                if score(&out).partial_cmp(&score(&done[i].out)) == Some(std::cmp::Ordering::Less) {
                    done[i].out = out;
                    repaired.push(i);
                }
            }
            if batch.iter().any(|&i| score(&done[i].out).0 == 0) {
                break;
            }
        }
    }
    // (which runs are of the board with the breakouts on it)
    let broken_out: Vec<bool> = done.iter().map(|f| matches!(with, Breakouts::Every(_)) || !std::ptr::eq(f.on, plain)).collect();
    let done: Vec<(Output, f64, usize)> = done.into_iter().map(|f| (f.out, f.secs, f.k)).collect();
    let best = (0..n).filter(|&i| !past[i]).min_by(|&a, &b| score(&done[a].0).partial_cmp(&score(&done[b].0)).unwrap().then(a.cmp(&b))).expect("the quickest setting is never past its own allowance");
    let times = allow.as_ref().map_or(0.0, |a| a.times);
    let beyond = format!("past {times} times the work of try {}", quickest.map_or("?".to_string(), |k| k.to_string()));
    let lines = done
        .iter()
        .enumerate()
        .map(|(i, (out, secs, k))| {
            let (miss, br, f, isl, cost) = score(out);
            let sp = out.split_pours.len();
            let name = if VARIANTS[*k].is_empty() { "(defaults)".to_string() } else { VARIANTS[*k].join(" ") };
            // (a run left out says nothing of its copper: what it holds is not a result, and
            // whether it was stopped or ended first is the machine's doing)
            if past[i] {
                return format!("  try {k:>2} {name:<36} left out: {beyond}{}", if broken_out[i] { ", from the breakouts" } else { "" });
            }
            format!(
                "{} try {:>2} {:<36} {} missing, {} unconnected, {} pours split, {} rules not met, {} islands, {:.0} mm + {} vias, {:.1} s{}{}{}{}",
                if i == best { "*" } else { " " },
                k,
                name,
                miss,
                f,
                sp,
                br,
                isl,
                cost - 4.0 * out.vias.len() as f64,
                out.vias.len(),
                secs,
                format!(", {:.1} M steps", out.work as f64 / 1e6),
                if repaired.contains(&i) { ", a region routed again".to_string() } else if unrepaired.contains(&i) { format!(", its repair left out: {beyond}") } else { String::new() },
                if held.contains(&i) { ", left as it stood: the breakouts are ahead" } else { "" },
                if broken_out[i] { ", from the breakouts" } else { "" }
            )
        })
        .collect();
    let used = broken_out[best];
    let (out, _, k) = done.into_iter().nth(best).unwrap();
    (out, k, lines, used)
}
