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
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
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

/// How many runs fit in memory at once: the grid's cells times the layers
/// times about 70 bytes per run, against half the memory free now.
pub fn threads_that_fit(board: &Board, grid: f64) -> usize {
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for p in board.outline.iter().flatten() {
        (x0, y0, x1, y1) = (x0.min(p[0]), y0.min(p[1]), x1.max(p[0]), y1.max(p[1]));
    }
    let per_run = ((x1 - x0) / grid) * ((y1 - y0) / grid) * board.layers as f64 * 70.0;
    let free = std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|m| m.lines().find(|l| l.starts_with("MemAvailable:")).and_then(|l| l.split_whitespace().nth(1)).and_then(|kb| kb.parse::<f64>().ok()))
        .map(|kb| kb * 1024.0)
        .unwrap_or(4e9);
    ((free * 0.5 / per_run.max(1.0)) as usize).max(1)
}

/// Run the first `n` settings on up to `threads` threads; return the best
/// result, which setting gave it, and one line per run.
pub fn route(board: &Board, args: &[String], n: usize, threads: usize) -> (Output, usize, Vec<String>) {
    let n = n.clamp(1, VARIANTS.len());
    let next = AtomicUsize::new(0);
    let done: Mutex<Vec<Option<(Output, f64)>>> = Mutex::new((0..n).map(|_| None).collect());
    std::thread::scope(|s| {
        for _ in 0..threads.clamp(1, n) {
            s.spawn(|| {
                crate::prof::set_quiet(true);
                loop {
                    let k = next.fetch_add(1, Ordering::SeqCst);
                    if k >= n {
                        break;
                    }
                    let mut a: Vec<String> = args.to_vec();
                    a.extend(VARIANTS[k].iter().map(|s| s.to_string()));
                    let t0 = Instant::now();
                    let out = run::route(board, setup::options(&a, board));
                    done.lock().unwrap()[k] = Some((out, t0.elapsed().as_secs_f64()));
                }
            });
        }
    });
    let done: Vec<(Output, f64)> = done.into_inner().unwrap().into_iter().map(|r| r.expect("every run finished")).collect();
    let best = (0..n).min_by(|&a, &b| score(&done[a].0).partial_cmp(&score(&done[b].0)).unwrap().then(a.cmp(&b))).unwrap();
    let lines = done
        .iter()
        .enumerate()
        .map(|(k, (out, secs))| {
            let (miss, br, f, isl, cost) = score(out);
            let sp = out.split_pours.len();
            format!(
                "{} try {:>2} {:<36} {} missing, {} unconnected, {} pours split, {} rules not met, {} islands, {:.0} mm + {} vias, {:.1} s",
                if k == best { "*" } else { " " },
                k,
                if VARIANTS[k].is_empty() { "(defaults)".to_string() } else { VARIANTS[k].join(" ") },
                miss,
                f,
                sp,
                br,
                isl,
                cost - 4.0 * out.vias.len() as f64,
                out.vias.len(),
                secs
            )
        })
        .collect();
    let out = done.into_iter().nth(best).unwrap().0;
    (out, best, lines)
}
