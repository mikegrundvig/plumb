//! Regional repair. A connection negotiation, rescue and the last look all
//! left missing, because other nets hold its way: the routed copper in a
//! box round the place it is stuck is taken off, every net's alike, and the
//! nets that lost some are negotiated again from what they have left, with
//! the rest of the board as it is. Kept only if fewer connections are then
//! missing, no more pour copper is cut off and no pour's fill is in more
//! pieces than it was; else the board goes back exactly as it was. (The
//! last was added after the first batch run with it: two boards gained
//! connections and were left with a ground pour in pieces, 2026-12-03.)
//!
//! Its work is bounded by the run's own: it may route twice as many nets
//! again (soft routes) as the whole run had before it, so a run with it
//! costs up to about three times the run without. The bound is checked
//! between boxes, and a box that does not help costs as much as one that
//! does: on a heavy board no setting completes and every setting paid it in
//! full (PCBWorld's 0652, 2026-12-04: one run 265 s, its repair 577 s over
//! 14 boxes of which none helped, and the 21 together over 75 minutes). So
//! it also stops after `GIVE_UP` boxes in a row that did not help.
//!
//! Rescue moves whole nets, and only those on the one way it found; this
//! moves the part of every net that lies in the region, so the neighbours
//! can trade places. On the generated boards (2026-12-03) the same thing
//! done from outside (copper cut off in KiCad, the rest routed again)
//! completed two of the four boards a whole run left incomplete.

use crate::geom::P;
use crate::job::{Job, NetRoute};
use crate::raster::State;
use std::collections::HashMap;

/// Half the box's side, mm: each size tried in turn on what is still missing.
const BOXES: [f64; 3] = [3.0, 5.0, 8.0];

/// Boxes in a row that did not help before the repair stops. In 147 runs traced box by box (the
/// 21 settings on seven boards, 2026-12-04) a box that helped came after at most five that did
/// not; on a heavy board nothing completes, every box costs most of a minute and all fourteen
/// the budget allowed were tried for nothing (PCBWorld's 0652).
pub const GIVE_UP: usize = 6;

impl Job<'_> {
    /// How many connections these nets are missing: each net's pieces, less one.
    fn missing(&mut self, st: &State, nets: &[usize], routes: &[NetRoute]) -> usize {
        nets.iter()
            .map(|&i| {
                let boxes = self.boxes(i, &routes[i]);
                self.router.components(st, i as u16 + 1, &boxes).len().saturating_sub(1)
            })
            .sum()
    }

    /// Every net the run routes, and any other handed on as unconnected: what a box is judged
    /// over. Not only the nets it cut: the negotiation may push out a net whose track merely
    /// passes through the box, and that net's loss counts.
    fn judged(&self, failed: &[usize]) -> Vec<usize> {
        let mut all = self.order.clone();
        all.extend(failed.iter().copied().filter(|i| !self.order.contains(i)));
        all
    }

    /// Returns the nets still unconnected.
    pub fn repair(&mut self, routes: &mut [NetRoute], mut failed: Vec<usize>, max_iters: usize, tidy_passes: usize, pour_raster: &HashMap<usize, (usize, Vec<usize>)>) -> Vec<usize> {
        // what it may spend: as many soft routes as the run has had so far
        let (start, budget) = (self.soft_routes, (2 * self.soft_routes).max(100));
        if std::env::var_os("PLUMB_PROFILE").is_some() {
            crate::say!("repair: {} nets unconnected, {} soft routes so far, {} more allowed", failed.len(), start, budget);
        }
        let mut st = self.rebuild(routes);
        // (pour copper cut off from its pour, and the pieces the pours' fill is in)
        let mut pours = (self.stranded_pour_copper(&st, pour_raster), self.fill_islands(&st, pour_raster));
        // a box that did not help is not tried again for a place inside it: (half its side, the box)
        let mut tried: Vec<(f64, [f64; 4])> = Vec::new();
        // round the nets still unconnected, for as long as some box helps
        let mut idle = 0;
        let mut helped = true;
        while helped && !failed.is_empty() {
            helped = false;
            'nets: for i in failed.clone() {
                if !failed.contains(&i) || routes[i].coupled {
                    continue;
                }
                // where its way first runs into another net (a gap that is the placement's has no box that helps)
                let places: Vec<P> = self.why_net(&st, i, routes).into_iter().filter(|g| g.cause == "congestion").map(|g| g.at).collect();
                for at in places {
                    // the box round a place grows before the next place is looked at
                    for half in BOXES {
                        if self.soft_routes - start >= budget || idle >= GIVE_UP {
                            return failed;
                        }
                        if tried.iter().any(|(h, b)| *h == half && at[0] >= b[0] && at[0] <= b[2] && at[1] >= b[1] && at[1] <= b[3]) {
                            continue;
                        }
                        let b = [at[0] - half, at[1] - half, at[0] + half, at[1] + half];
                        self.repair_boxes += 1;
                        if let Some(now) = self.repair_box(&mut st, routes, &failed, i, b, max_iters, pour_raster, &mut pours) {
                            crate::say!("  repaired round ({:.1}, {:.1}), {} mm either way: connections missing {} -> {}", at[0], at[1], half, now.1, now.2);
                            // what was cut may have left ends and detours: tidied like the rest
                            self.tidy(routes, &now.0, tidy_passes, pour_raster);
                            self.rebuild_into(&mut st, routes);
                            failed = self.judged(&failed).into_iter().filter(|&j| self.missing(&st, &[j], routes) > 0).collect();
                            helped = true;
                            idle = 0;
                            continue 'nets;
                        }
                        tried.push((half, b));
                        idle += 1;
                    }
                }
            }
        }
        failed
    }

    /// One box: the copper in it off, the nets that lost some negotiated again. Kept (and the
    /// nets cut, with the connections missing before and after, returned) only on strict
    /// progress with the pours no worse (`pours`: copper cut off, fill islands); else
    /// everything is put back as it was.
    #[allow(clippy::too_many_arguments)]
    fn repair_box(&mut self, st: &mut State, routes: &mut [NetRoute], failed: &[usize], i: usize, b: [f64; 4], max_iters: usize, pour_raster: &HashMap<usize, (usize, Vec<usize>)>, pours: &mut (usize, usize)) -> Option<(Vec<usize>, usize, usize)> {
        let inside = |p: P| p[0] >= b[0] && p[0] <= b[2] && p[1] >= b[1] && p[1] <= b[3];
        let snapshot: Vec<NetRoute> = routes.to_vec();
        let iterations = self.iterations;
        let judged = self.judged(failed);
        let was = self.missing(st, &judged, routes);
        // the copper in the box comes off: every signal's but a coupled pair's (a pour net's
        // vias and links stay: signals go round them)
        let mut cut: Vec<usize> = vec![i];
        for (j, r) in routes.iter_mut().enumerate() {
            if self.board.nets[j].pour || r.coupled {
                continue;
            }
            let had = (r.tracks.len(), r.vias.len());
            r.tracks.retain(|t| !(inside(t.1) || inside(t.2)));
            r.vias.retain(|v| !inside(v.0));
            if had != (r.tracks.len(), r.vias.len()) && !cut.contains(&j) {
                cut.push(j);
            }
        }
        let queue: Vec<usize> = self.order.iter().copied().filter(|j| cut.contains(j)).collect();
        let (st2, _, _) = self.negotiate(Some(std::mem::take(st)), routes, queue, max_iters);
        *st = st2;
        let mut is = self.missing(st, &judged, routes);
        let mut now = (self.stranded_pour_copper(st, pour_raster), self.fill_islands(st, pour_raster));
        if is < was && (now.0 > pours.0 || now.1 > pours.1) {
            // pour copper the new tracks cut off, or fill they cut in two: joined and stitched the usual way
            self.join_pours(st, routes, pour_raster);
            now = (self.stranded_pour_copper(st, pour_raster), self.fill_islands(st, pour_raster));
            is = self.missing(st, &judged, routes);
        }
        if std::env::var_os("PLUMB_PROFILE").is_some() {
            crate::say!("  repair {}: box ({:.1}, {:.1}) to ({:.1}, {:.1}), {} nets cut, connections missing {} -> {}, pour copper cut off {} -> {}, fill islands {} -> {}, {} soft routes so far", self.board.nets[i].name, b[0], b[1], b[2], b[3], cut.len(), was, is, pours.0, now.0, pours.1, now.1, self.soft_routes);
        }
        if is < was && now.0 <= pours.0 && now.1 <= pours.1 {
            *pours = now;
            return Some((cut, was, is));
        }
        routes.clone_from_slice(&snapshot);
        self.rebuild_into(st, routes);
        self.iterations = iterations;
        None
    }
}
