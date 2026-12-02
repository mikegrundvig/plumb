//! Rules about the length of each single track (track_segment_length).
//!
//! The search draws on a grid, so a route has short pieces: the stub from a
//! pad's centre to the grid, a one-cell jog. Where a rule sets a shortest
//! length, a short piece and its neighbour are replaced by one straight
//! track between their far ends, at whatever angle that takes, if it is
//! clear. Failing that, an end that joins nothing is run on, or a jog's
//! two ends are pulled back along its neighbours. A longest length is met
//! by cutting.

use crate::check;
use crate::geom::P;
use crate::job::*;
use crate::raster::*;

fn mm(a: P, b: P) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

fn same(a: P, b: P) -> bool {
    (a[0] - b[0]).abs() < 1e-9 && (a[1] - b[1]).abs() < 1e-9
}

impl<'a> Job<'a> {
    /// May a straight track of this net run from a to b at this width?
    /// Exact geometry, sampled every 0.01 mm with 0.005 mm to spare: clear
    /// of every fixed thing and every other net's route by what the rules
    /// ask there, inside the board, and all in one kind of place.
    pub fn line_ok(&self, routes: &[NetRoute], i: usize, layer: usize, a: P, b: P, width: f64) -> bool {
        let net = i as u16 + 1;
        let class = self.class_id[i];
        let g = &self.router.grid;
        let place = self.router.place[layer][g.cell_at(a)] as usize;
        let steps = (mm(a, b) / 0.01).ceil().max(1.0) as usize;
        let pts: Vec<P> = (0..=steps).map(|q| [a[0] + (b[0] - a[0]) * q as f64 / steps as f64, a[1] + (b[1] - a[1]) * q as f64 / steps as f64]).collect();
        let slot = (class * self.router.rule_layers + layer.min(self.router.rule_layers - 1)) * self.router.rule_places + place;
        if self.board.disallow.as_ref().map(|d| d.track[slot]).unwrap_or(false) {
            return false;
        }
        let edge = self.router.rule(&self.book.edge_track, class, layer, place) + width / 2.0 + 0.005;
        if pts.iter().any(|p| self.router.place[layer][g.cell_at(*p)] as usize != place || crate::geom::inside_distance(*p, &self.board.outline) < edge) {
            return false;
        }
        let (x0, y0, x1, y1) = (a[0].min(b[0]), a[1].min(b[1]), a[0].max(b[0]), a[1].max(b[1]));
        let clear = |o: &Obj| -> bool {
            if o.layers & (1 << layer) == 0 || o.owner == net {
                return true;
            }
            let need = 0.005
                + match o.kind {
                    Kind::Copper => width / 2.0 + self.router.rule(&o.rules.clr.track, class, layer, place),
                    Kind::Hole => width / 2.0 + self.router.rule(&o.rules.hole.track, class, layer, place),
                    Kind::Keepout { tracks: true, .. } => width / 2.0,
                    Kind::Keepout { .. } | Kind::Drawing => return true,
                };
            let bb = o.shape.bbox();
            if bb[0] > x1 + need || bb[2] < x0 - need || bb[1] > y1 + need || bb[3] < y0 - need {
                return true;
            }
            pts.iter().all(|p| o.shape.dist(*p) >= need)
        };
        self.objs.iter().all(&clear) && routes.iter().enumerate().filter(|(j, _)| *j != i).all(|(j, r)| r.lines().iter().all(|t| clear(&self.track_obj(j, t))) && r.vias.iter().all(|v| self.via_objs(j, v).iter().all(&clear)))
    }

    /// The net's tracks as the shape checks see them, designed copper included.
    fn check_lines(&self, i: usize, tracks: &[(usize, P, P, f64)]) -> Vec<check::Line> {
        let mut lines: Vec<check::Line> = self.board.tracks.iter().filter(|t| t.net == Some(i)).map(|t| check::Line { net: i, layer: t.layer, a: t.a, b: t.b, ours: false }).collect();
        lines.extend(tracks.iter().map(|t| check::Line { net: i, layer: t.0, a: t.1, b: t.2, ours: true }));
        lines
    }

    /// Bring every track of the nets under a track_segment_length rule within
    /// it where that can be done. Returns how many short tracks were merged
    /// away and how many long ones cut.
    pub fn keep_lengths(&mut self, routes: &mut [NetRoute]) -> (usize, usize) {
        let (mut merged, mut cut) = (0, 0);
        for i in 0..self.board.nets.len() {
            let net = &self.board.nets[i];
            if let Some(least) = net.segment_min {
                let mut stuck: Vec<(P, P)> = Vec::new();
                for _ in 0..500 {
                    let tracks = routes[i].tracks.clone();
                    let Some(s) = (0..tracks.len()).find(|&k| mm(tracks[k].1, tracks[k].2) < least - 1e-9 && !stuck.contains(&(tracks[k].1, tracks[k].2))) else { break };
                    let short = tracks[s];
                    let mut done = false;
                    // straighten across either end of it
                    for (joint, keep) in [(short.1, short.2), (short.2, short.1)] {
                        // the joint must be a plain one: one other track of ours, nothing else of the net
                        let others: Vec<usize> = (0..tracks.len()).filter(|&k| k != s && tracks[k].0 == short.0 && (same(tracks[k].1, joint) || same(tracks[k].2, joint))).collect();
                        let busy = self.board.tracks.iter().any(|t| t.net == Some(i) && (same(t.a, joint) || same(t.b, joint)))
                            || self.board.vias.iter().any(|v| v.net == Some(i) && same(v.p, joint))
                            || routes[i].vias.iter().any(|v| same(v.0, joint))
                            || self.board.pads.iter().any(|p| p.net == Some(i) && p.at.map(|at| same(at, joint)).unwrap_or(false));
                        if others.len() != 1 || busy {
                            continue;
                        }
                        let next = tracks[others[0]];
                        let far = if same(next.1, joint) { next.2 } else { next.1 };
                        // the wider of the two widths where it fits, else the narrower,
                        // which then carries the whole of it: never below what the
                        // net's current needs (a short neck merged into a long run
                        // would make the whole run a neck)
                        let carry = net.carry.unwrap_or(0.0);
                        let Some(width) = [short.3.max(next.3), short.3.min(next.3)]
                            .into_iter()
                            .filter(|&w| w + 1e-9 >= carry)
                            .find(|&w| self.line_ok(routes, i, short.0, keep, far, w))
                        else {
                            continue;
                        };
                        let mut after: Vec<(usize, P, P, f64)> = (0..tracks.len()).filter(|&k| k != s && k != others[0]).map(|k| tracks[k]).collect();
                        let new = (short.0, keep, far, width);
                        after.push(new);
                        // not at the price of an angle the net's rule forbids
                        if let Some(angle) = net.angle_min {
                            if check::track_angles(self.board, &self.check_lines(i, &after)).iter().any(|a| a.ours && a.degrees < angle - 1e-6) {
                                continue;
                            }
                        }
                        routes[i].tracks = after;
                        merged += 1;
                        done = true;
                        break;
                    }
                    // or, where one end joins nothing (it stops inside its own copper: a
                    // pad, a wider track), run that end on until the track is long enough
                    if !done {
                        for (free, held) in [(short.1, short.2), (short.2, short.1)] {
                            let joins = |p: P| {
                                (0..tracks.len()).any(|k| k != s && tracks[k].0 == short.0 && (same(tracks[k].1, p) || same(tracks[k].2, p)))
                                    || self.board.tracks.iter().any(|t| t.net == Some(i) && (same(t.a, p) || same(t.b, p)))
                                    || self.board.vias.iter().any(|v| v.net == Some(i) && same(v.p, p))
                                    || routes[i].vias.iter().any(|v| same(v.0, p))
                                    || self.board.pads.iter().any(|pad| pad.net == Some(i) && pad.at.map(|at| same(at, p)).unwrap_or(false))
                            };
                            let len = mm(free, held);
                            if joins(free) || len < 1e-9 {
                                continue;
                            }
                            let reach = (least + 1e-4) / len;
                            let end = [held[0] + (free[0] - held[0]) * reach, held[1] + (free[1] - held[1]) * reach];
                            if !self.line_ok(routes, i, short.0, held, end, short.3) {
                                continue;
                            }
                            let mut after: Vec<(usize, P, P, f64)> = (0..tracks.len()).filter(|&k| k != s).map(|k| tracks[k]).collect();
                            after.push((short.0, held, end, short.3));
                            routes[i].tracks = after;
                            merged += 1;
                            done = true;
                            break;
                        }
                    }
                    // or, a jog between two tracks that both merges would push into something:
                    // pull its two ends back along its neighbours until it is long enough
                    if !done {
                        let plain = |p: P| -> Option<usize> {
                            let others: Vec<usize> = (0..tracks.len()).filter(|&k| k != s && tracks[k].0 == short.0 && (same(tracks[k].1, p) || same(tracks[k].2, p))).collect();
                            let busy = self.board.tracks.iter().any(|t| t.net == Some(i) && (same(t.a, p) || same(t.b, p)))
                                || self.board.vias.iter().any(|v| v.net == Some(i) && same(v.p, p))
                                || routes[i].vias.iter().any(|v| same(v.0, p))
                                || self.board.pads.iter().any(|pad| pad.net == Some(i) && pad.at.map(|at| same(at, p)).unwrap_or(false));
                            (others.len() == 1 && !busy).then(|| others[0])
                        };
                        if let (Some(ka), Some(kb)) = (plain(short.1), plain(short.2)) {
                            let (ta, tb) = (tracks[ka], tracks[kb]);
                            let (fa, fb) = (if same(ta.1, short.1) { ta.2 } else { ta.1 }, if same(tb.1, short.2) { tb.2 } else { tb.1 });
                            let (la, lb) = (mm(short.1, fa), mm(short.2, fb));
                            if ka != kb && (ta.3 - short.3).abs() < 1e-9 && (tb.3 - short.3).abs() < 1e-9 {
                                for step in 1..=40 {
                                    let d = step as f64 * 0.05;
                                    // the neighbours must stay long enough themselves
                                    if la - d < least || lb - d < least {
                                        break;
                                    }
                                    let ja = [short.1[0] + (fa[0] - short.1[0]) * d / la, short.1[1] + (fa[1] - short.1[1]) * d / la];
                                    let jb = [short.2[0] + (fb[0] - short.2[0]) * d / lb, short.2[1] + (fb[1] - short.2[1]) * d / lb];
                                    if mm(ja, jb) < least || !self.line_ok(routes, i, short.0, ja, jb, short.3) {
                                        continue;
                                    }
                                    let mut after: Vec<(usize, P, P, f64)> = (0..tracks.len()).filter(|&k| k != s && k != ka && k != kb).map(|k| tracks[k]).collect();
                                    after.extend([(short.0, fa, ja, short.3), (short.0, ja, jb, short.3), (short.0, jb, fb, short.3)]);
                                    if let Some(angle) = net.angle_min {
                                        if check::track_angles(self.board, &self.check_lines(i, &after)).iter().any(|a| a.ours && a.degrees < angle - 1e-6) {
                                            continue;
                                        }
                                    }
                                    routes[i].tracks = after;
                                    merged += 1;
                                    done = true;
                                    break;
                                }
                            }
                        }
                    }
                    if !done {
                        stuck.push((short.1, short.2));
                    }
                }
            }
            if let Some(most) = net.segment_max {
                let mut out = Vec::new();
                for t in &routes[i].tracks {
                    let len = mm(t.1, t.2);
                    let parts = if len > most + 1e-9 { (len / most).ceil() as usize } else { 1 };
                    if parts > 1 {
                        cut += 1;
                    }
                    let at = |k: usize| [t.1[0] + (t.2[0] - t.1[0]) * k as f64 / parts as f64, t.1[1] + (t.2[1] - t.1[1]) * k as f64 / parts as f64];
                    out.extend((0..parts).map(|k| (t.0, at(k), at(k + 1), t.3)));
                }
                routes[i].tracks = out;
            }
        }
        if merged > 0 || cut > 0 {
            crate::say!("track lengths: {} short tracks straightened away or run on, {} long ones cut", merged, cut);
        }
        (merged, cut)
    }
}
