//! One whole routing run: negotiate the signals, join the pours, and
//! gather the result.

use crate::geom::P;
use crate::job::NetRoute;
use crate::model::*;
use crate::setup::{self, Options};
use std::time::Instant;

/// Route a board. Progress goes to stderr; the result comes back.
pub fn route(board: &Board, opt: Options) -> Output {
    let t0 = Instant::now();
    let (max_iters, max_rounds, tidy_passes, round) = (opt.max_iters, opt.max_rounds, opt.tidy_passes, opt.round);
    let skipped: Vec<String> = (0..board.nets.len()).filter(|&i| !board.nets[i].pour && setup::named(board, i, &opt.ignore)).map(|i| board.nets[i].name.clone()).collect();
    let fanout_first = opt.fanout_first;
    let (mut job, order, pour_raster) = setup::prepare(board, opt, t0);

    // negotiate the signals, join the pours; while signals box a pour pad
    // in, take them out, give the pad its way, and negotiate them again
    let mut routes = vec![NetRoute::default(); board.nets.len()];
    if fanout_first {
        // every pour pad its way to the pour while nothing is in the way
        let mut st = job.rebuild(&routes);
        let p = crate::prof::time("fanout", || job.join_pours(&mut st, &mut routes, &pour_raster));
        crate::say!("fanout: pour pads joined to their pours before the signals ({} stitches, {} left boxed in)", p.stitches, p.boxed.len() + p.split.len());
    }
    let mut queue = order.clone();
    let mut failed: Vec<usize> = Vec::new();
    let mut stitches = 0;
    let mut rounds = 0;
    let (split, unstitched) = loop {
        rounds += 1;
        job.refix(&routes);
        let (mut st, f, settled) = crate::prof::time("negotiate", || job.negotiate(None, &mut routes, queue.clone(), max_iters));
        failed.retain(|i| !queue.contains(i));
        failed.extend(f);

        let mut pours = crate::prof::time("join_pours", || job.join_pours(&mut st, &mut routes, &pour_raster));
        stitches += pours.stitches;
        crate::say!(
            "round {}: {} nets unconnected{}, {} pour pads boxed in by {} nets ({} passes so far, {:.1} s)",
            rounds,
            failed.len(),
            if failed.is_empty() { String::new() } else { format!(" ({})", failed.iter().map(|&i| board.nets[i].name.clone()).collect::<Vec<_>>().join(", ")) },
            pours.boxed.len(),
            pours.blockers.len(),
            job.iterations,
            t0.elapsed().as_secs_f64()
        );
        // another round only helps where negotiation settles: one that did not
        // ends no better for being run again (interf_u: 5 unconnected after the
        // first round, 10 after the fourth). One that stalled but left nothing
        // unconnected still gets the round that frees its boxed-in pour pads
        // (the carrier with no vias in pads: four ground pads, 2026-11-29).
        if pours.blockers.is_empty() || rounds >= max_rounds || (!settled && !failed.is_empty()) {
            pours.split.extend(pours.boxed);
            break (pours.split, pours.unstitched);
        }
        for &j in &pours.blockers {
            routes[j] = NetRoute::default();
        }
        job.rebuild_into(&mut st, &routes);
        job.anchor(&mut st, &mut routes, &pour_raster, &pours.boxed_at);
        stitches += job.join_pours(&mut st, &mut routes, &pour_raster).stitches;
        queue = order.iter().copied().filter(|i| pours.blockers.contains(i)).collect();
    };
    // nets negotiation left unconnected: move what is in their way
    failed = crate::prof::time("rescue", || job.rescue(&mut routes, failed, &pour_raster));
    // tidy the signals, never at a pour's expense, then stitch whatever
    // fill islands the tidier tracks leave
    let (mut split, mut unstitched) = (split, unstitched);
    if tidy_passes > 0 {
        let [was, now] = crate::prof::time("tidy", || job.tidy(&mut routes, &order, tidy_passes, &pour_raster));
        crate::say!("tidied: {} tracks, {:.0} mm, {} vias -> {} tracks, {:.0} mm, {} vias ({:.1} s)", was.0, was.1, was.2, now.0, now.1, now.2, t0.elapsed().as_secs_f64());
    }
    // a last look for nets still unconnected: the tidy (and rescue's moves)
    // can leave a free way that nothing tried again (StickHub, 2026-11-29)
    if !failed.is_empty() {
        failed = crate::prof::time("last look", || job.last_look(&mut routes, failed, &pour_raster));
    }
    // single-track length rules: short pieces straightened away, long ones cut
    if board.nets.iter().any(|n| n.segment_min.is_some() || n.segment_max.is_some()) {
        job.keep_lengths(&mut routes);
    }
    // length rules: meanders go in after the tidy (which would take them out
    // again) and before the last look at the pours (which they may cut)
    let mut lengths = job.tune_lengths(&mut routes);
    for l in &lengths {
        let short = l.min.map(|m| l.mm < m - 1e-6).unwrap_or(false);
        let long = l.max.map(|m| l.mm > m + 1e-6).unwrap_or(false);
        crate::say!("  {}: {:.2} mm{}{}{}", l.net, l.mm, l.min.map(|m| format!(", at least {m}")).unwrap_or_default(), l.max.map(|m| format!(", at most {m}")).unwrap_or_default(), if short { "  TOO SHORT: no room for more" } else if long { "  TOO LONG" } else { "" });
    }
    let mut pairs = job.match_pairs(&mut routes);
    // arcs: round the corners; a net held to a length loses a little at each,
    // so it is tuned again and the new corners rounded, until nothing changes
    let mut arcs_drawn = 0;
    if round > 0.0 {
        for _ in 0..5 {
            let st = job.rebuild(&routes);
            let drawn = job.round_corners(&st, &mut routes, round);
            arcs_drawn += drawn;
            if drawn == 0 {
                break;
            }
            lengths = job.tune_lengths(&mut routes);
            pairs = job.match_pairs(&mut routes);
        }
        crate::say!("rounded {} corners to {} mm or what fits ({:.1} s)", arcs_drawn, round, t0.elapsed().as_secs_f64());
    }
    for p in &pairs {
        let over = p.skew_max.map(|m| p.skew_mm > m + 1e-6).unwrap_or(false);
        let verdict = if over { "  TOO FAR APART: no room to lengthen" } else { "" };
        crate::say!("  pair {} / {}: {:.0} % side by side, {:.2} mm apart in length{}{}", p.nets[0], p.nets[1], p.side_by_side * 100.0, p.skew_mm, p.skew_max.map(|m| format!(", at most {m}")).unwrap_or_default(), verdict);
    }
    if tidy_passes > 0 || !lengths.is_empty() || !pairs.is_empty() || arcs_drawn > 0 {
        let mut st = job.rebuild(&routes);
        let mut pours = job.join_pours(&mut st, &mut routes, &pour_raster);
        stitches += pours.stitches;
        pours.split.extend(pours.boxed);
        (split, unstitched) = (pours.split, pours.unstitched);
    }
    // thermal pads keep their spokes
    let mut broken: Vec<String> = Vec::new();
    let mut doubtful: Vec<String> = Vec::new();
    {
        let mut st = job.rebuild(&routes);
        for (line, sure) in job.keep_spokes(&mut st, &mut routes, &pour_raster) {
            if sure {
                broken.push(line);
            } else {
                doubtful.push(line);
            }
        }
    }
    // the shape rules, checked as KiCad checks them
    let mut lines: Vec<crate::check::Line> = board.tracks.iter().filter_map(|t| t.net.map(|net| crate::check::Line { net, layer: t.layer, a: t.a, b: t.b, ours: false })).collect();
    for (i, r) in routes.iter().enumerate() {
        lines.extend(r.tracks.iter().map(|t| crate::check::Line { net: i, layer: t.0, a: t.1, b: t.2, ours: true }));
    }
    let mut sharp: Vec<OutAngle> = Vec::new();
    if board.nets.iter().any(|n| n.angle_min.is_some()) {
        for a in crate::check::track_angles(board, &lines) {
            let Some(min) = board.nets[a.net].angle_min else { continue };
            if a.degrees < min - 1e-6 {
                if a.ours {
                    broken.push(format!("track_angle: {} turns {:.0}° at ({:.3}, {:.3}) on layer {}, the rule asks {:.0}°", board.nets[a.net].name, a.degrees, a.at[0], a.at[1], a.layer, min));
                }
                sharp.push(OutAngle { net: board.nets[a.net].name.clone(), layer: a.layer, at: a.at, degrees: a.degrees, ours: a.ours });
            }
        }
    }
    // KiCad's track_segment_length test: each track and each arc on its own, whole nanometres
    let mut off_length: Vec<[P; 2]> = Vec::new();
    for (i, net) in board.nets.iter().enumerate() {
        if net.segment_min.is_none() && net.segment_max.is_none() {
            continue;
        }
        let nm = |a: P, b: P| (((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt() * 1e6).round();
        let off = |len: f64| net.segment_min.map(|m| len < (m * 1e6).round()).unwrap_or(false) || net.segment_max.map(|m| len > (m * 1e6).round()).unwrap_or(false);
        for t in board.tracks.iter().filter(|t| t.net == Some(i)) {
            if off(nm(t.a, t.b)) {
                off_length.push([t.a, t.b]);
            }
        }
        for t in &routes[i].tracks {
            if off(nm(t.1, t.2)) {
                off_length.push([t.1, t.2]);
                broken.push(format!("track_segment_length: {} has a {:.3} mm track at ({:.3}, {:.3}) on layer {}", net.name, nm(t.1, t.2) / 1e6, t.1[0], t.1[1], t.0));
            }
        }
        for a in &routes[i].arcs {
            let len: f64 = a.pts.windows(2).map(|w| nm(w[0], w[1])).sum();
            if off(len) {
                broken.push(format!("track_segment_length: {} has a {:.3} mm arc at ({:.3}, {:.3}) on layer {}", net.name, len / 1e6, a.start[0], a.start[1], a.layer));
            }
        }
    }
    let used_rounds = rounds;

    // what is still missing, every net and pour counted
    let missing = {
        let st = job.rebuild(&routes);
        let pours_short = job.stranded_pour_copper(&st, &pour_raster);
        let nets_short: usize = failed
            .iter()
            .map(|&i| {
                let boxes = job.boxes(i, &routes[i]);
                job.router.components(&st, i as u16 + 1, &boxes).len().saturating_sub(1)
            })
            .sum();
        pours_short + nets_short
    };

    // why each missing connection is missing
    let gaps = if missing == 0 { Vec::new() } else { let st = job.rebuild(&routes); crate::prof::time("why", || job.why(&st, &failed, &mut routes, &pour_raster)) };

    let name = |i: usize| board.nets[i].name.clone();
    let mut out = Output { tracks: Vec::new(), vias: Vec::new(), arcs: Vec::new(), failed: failed.iter().map(|&i| name(i)).collect(), narrowed: Vec::new(), ignored_rules: board.ignored_rules.clone(), skipped, lengths, pairs, net_lengths: (0..board.nets.len()).filter(|&i| !routes[i].tracks.is_empty() || !routes[i].arcs.is_empty() || board.tracks.iter().any(|t| t.net == Some(i))).map(|i| (board.nets[i].name.clone(), job.net_length(i, &routes[i]))).collect(), necks: Vec::new(), stitches, dropped_vias: job.dropped.iter().map(|d| OutDropped { net: board.nets[d.0].name.clone(), p: d.1 }).collect(), unstitched_islands: unstitched, missing, doubtful, split_pours: split.iter().map(|&i| name(i)).collect(), broken, sharp, off_length, gaps, iterations: job.iterations, rounds: used_rounds, seconds: 0.0, track_mm: 0.0 };
    for (i, r) in routes.iter().enumerate() {
        for t in &r.tracks {
            out.track_mm += ((t.2[0] - t.1[0]).powi(2) + (t.2[1] - t.1[1]).powi(2)).sqrt();
            out.tracks.push(OutTrack { net: name(i), layer: t.0, a: t.1, b: t.2, w: t.3 });
        }
        for a in &r.arcs {
            out.track_mm += a.pts.windows(2).map(|w| ((w[1][0] - w[0][0]).powi(2) + (w[1][1] - w[0][1]).powi(2)).sqrt()).sum::<f64>();
            out.arcs.push(OutArc { net: name(i), layer: a.layer, start: a.start, mid: a.mid, end: a.end, w: a.width });
        }
        for v in &r.vias {
            out.vias.push(OutVia { net: name(i), p: v.0, d: v.1, drill: v.2, layers: [v.3, v.4] });
        }
        if r.narrowed {
            out.narrowed.push(name(i));
        }
        let class_w = board.classes[&board.nets[i].class].track;
        let thin: Vec<&(usize, P, P, f64)> = r.tracks.iter().filter(|t| t.3 < class_w - 1e-9).collect();
        if !thin.is_empty() {
            let mm = thin.iter().map(|t| ((t.2[0] - t.1[0]).powi(2) + (t.2[1] - t.1[1]).powi(2)).sqrt()).sum();
            let width = thin.iter().map(|t| t.3).fold(f64::MAX, f64::min);
            out.necks.push(Neck { net: name(i), mm, width });
        }
    }
    out.seconds = t0.elapsed().as_secs_f64();
    out
}
