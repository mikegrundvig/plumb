//! Keeping each pour in one piece: where it fills, stitching its islands,
//! and joining pads the fill does not reach.

use crate::geom::P;
use crate::job::*;
use crate::raster::*;
use crate::search::*;
use std::collections::HashMap;

/// What joining the pours came to.
#[derive(Default)]
pub struct Pours {
    /// Pour nets it could not get into one piece, with no signal to blame.
    pub split: Vec<usize>,
    /// Pour nets with a pad that signals have boxed in, and those signals.
    pub boxed: Vec<usize>,
    pub blockers: Vec<usize>,
    /// Stitch vias added, and islands worth a stitch that no via could reach.
    pub stitches: usize,
    pub unstitched: usize,
    /// Those islands, each with where it is.
    pub islands: Vec<crate::model::OutIsland>,
    /// Seeded pour vias found cut off and marked for removal.
    pub dropped: usize,
    /// A node inside each boxed-in piece's copper, with its net.
    pub boxed_at: Vec<(usize, u32)>,
}

impl<'a> Job<'a> {
    /// A state whose "copper" is where this pour can fill, for flooding:
    /// clear of foreign copper, and off its own pads' thermal gaps except
    /// along their spokes. `with_copper` adds the net's pads, tracks and vias
    /// on every layer.
    pub fn pour_view(&self, st: &State, net: u16, raster: usize, zone_layers: &[usize], with_copper: bool) -> State {
        let n = self.router.grid.n;
        let mut core = if with_copper { st.core.clone() } else { vec![vec![0u16; n]; self.router.layers] };
        let no_fill = self.no_fill.get(&(net as usize - 1));
        for (i, at, d) in &self.dropped {
            if *i as u16 + 1 != net || !with_copper {
                continue;
            }
            let (xa, ya, xb, yb) = self.router.grid.span([at[0] - d / 2.0, at[1] - d / 2.0, at[0] + d / 2.0, at[1] + d / 2.0], 0.0);
            for l in 0..self.router.layers {
                for y in ya..=yb {
                    for x in xa..=xb {
                        core[l][y * self.router.grid.w + x] = 0;
                    }
                }
            }
        }
        for &l in zone_layers {
            for c in 0..n {
                let v = st.track[raster].cells[l][c];
                if (v == 0 || v == net) && core[l][c] == 0 && !no_fill.map(|m| m.get(l, c)).unwrap_or(false) {
                    core[l][c] = net;
                }
            }
        }
        State { track: Vec::new(), via: Vec::new(), core, link: st.link.clone() }
    }

    /// How many pieces of pour copper the fill does not reach, over all pour
    /// nets: 0 when every pad and via of every pour net is joined.
    pub fn stranded_pour_copper(&mut self, st: &State, pour_raster: &HashMap<usize, (usize, Vec<usize>)>) -> usize {
        let n = self.router.grid.n;
        let g = &self.router.grid;
        let whole = [[g.x0, g.y0, g.x0 + g.w as f64 * g.g, g.y0 + g.h as f64 * g.g]];
        let mut stranded = 0;
        for (&i, (ri, zone_layers)) in pour_raster {
            let net = i as u16 + 1;
            let view = self.pour_view(st, net, *ri, zone_layers, true);
            let all = self.router.components(&view, net, &whole);
            let with_copper = all.iter().filter(|p| p.iter().any(|&node| st.core[node as usize / n][node as usize % n] == net)).count();
            stranded += with_copper.saturating_sub(1);
        }
        stranded
    }

    /// How many pieces the pours' fill is in beyond one each, over all pour
    /// nets: fill islands large enough to be worth a stitch that no via or
    /// plated hole ties to the rest. What KiCad's fill shows as a pour in
    /// pieces, whether or not tracks still join them.
    pub fn fill_islands(&mut self, st: &State, pour_raster: &HashMap<usize, (usize, Vec<usize>)>) -> usize {
        let g = &self.router.grid;
        let whole = [[g.x0, g.y0, g.x0 + g.w as f64 * g.g, g.y0 + g.h as f64 * g.g]];
        let min_cells = (self.router.par.stitch_min_area / (g.g * g.g)) as usize;
        let mut islands = 0;
        for (&i, (ri, zone_layers)) in pour_raster {
            let net = i as u16 + 1;
            let view = self.pour_view(st, net, *ri, zone_layers, false);
            let pieces = self.router.components(&view, net, &whole);
            islands += pieces.iter().filter(|p| p.len() >= min_cells).count().saturating_sub(1);
        }
        islands
    }

    /// Give a boxed-in piece of pour copper a connection of its own, now that
    /// the signals around it are out: a track to other copper of its net or
    /// a via to the pour on another layer. Without this the freed pad just
    /// rejoins the fill, the signals come back the same way, and it is boxed
    /// in again. The fill on the piece's own layer is ignored so that the
    /// search has to draw something.
    pub fn anchor(&mut self, st: &mut State, routes: &mut [NetRoute], pour_raster: &HashMap<usize, (usize, Vec<usize>)>, at: &[(usize, u32)]) {
        let n = self.router.grid.n;
        let g = &self.router.grid;
        let whole = [[g.x0, g.y0, g.x0 + g.w as f64 * g.g, g.y0 + g.h as f64 * g.g]];
        for &(i, node) in at {
            let Some((ri, zone_layers)) = pour_raster.get(&i) else { continue };
            let net = i as u16 + 1;
            let layer = node as usize / n;
            let mut view = self.pour_view(st, net, *ri, zone_layers, true);
            for c in 0..n {
                if view.core[layer][c] == net && st.core[layer][c] != net {
                    view.core[layer][c] = 0;
                }
            }
            self.mark_neck(i);
            self.router.mark_pair(&[], &[]);
            let all = self.router.components(&view, net, &whole);
            let src_id = self.router.comp[node as usize];
            let (src, pieces): (Vec<_>, Vec<_>) = all.into_iter().partition(|p| self.router.comp[p[0] as usize] == src_id);
            if let Some(src) = src.first() {
                self.connect(st, Some(&view), i, src, src_id, &pieces, routes);
            }
        }
    }

    /// Keep each pour net in one piece. First the fill alone: an island that
    /// no via or plated hole ties to the rest gets a stitch via where both
    /// layers' fill overlap. Then the copper: islands that still strand a
    /// pad are joined with a track or a via. Returns what it found.
    pub fn join_pours(&mut self, st: &mut State, routes: &mut [NetRoute], pour_raster: &HashMap<usize, (usize, Vec<usize>)>) -> Pours {
        let n = self.router.grid.n;
        let gw = self.router.grid.w;
        let g = &self.router.grid;
        let whole = [[g.x0, g.y0, g.x0 + g.w as f64 * g.g, g.y0 + g.h as f64 * g.g]];
        let min_cells = (self.router.par.stitch_min_area / (g.g * g.g)) as usize;
        let mut found = Pours::default();
        let mut nets: Vec<&usize> = pour_raster.keys().collect();
        nets.sort();
        for &i in nets {
            let (ri, zone_layers) = &pour_raster[&i];
            let net = i as u16 + 1;
            // stitches are through vias: the last kind
            let through = self.router.spans.len() - 1;
            let vi = self.profiles[i][0].via_rasters[through];
            let vis = self.profiles[i][0].via_rasters.clone();

            // 1. stitch the fill
            let mut given_up: Vec<u32> = Vec::new();
            for _ in 0..200 {
                let view = self.pour_view(st, net, *ri, zone_layers, false);
                let mut islands = self.router.components(&view, net, &whole);
                islands.sort_by_key(|p| std::cmp::Reverse(p.len()));
                let Some(island) = islands.iter().skip(1).find(|p| p.len() >= min_cells && !given_up.contains(&p[0])) else {
                    break;
                };
                let id = self.router.comp[island[0] as usize];
                let main = self.router.comp[islands[0][0] as usize];
                // a cell of the island over another piece of the fill, where a via fits
                let (mut sx, mut sy) = (0.0, 0.0);
                for &node in island {
                    let c = node as usize % n;
                    sx += (c % gw) as f64;
                    sy += (c / gw) as f64;
                }
                let (mx, my) = (sx / island.len() as f64, sy / island.len() as f64);
                let mut pick: Option<(bool, f64, usize)> = None;
                for &node in island {
                    let (l, c) = (node as usize / n, node as usize % n);
                    if !(st.via[vi].cells[c] == 0 || st.via[vi].cells[c] == net) {
                        continue;
                    }
                    for &l2 in zone_layers {
                        let other = l2 * n + c;
                        if l2 == l || self.router.comp_seen[other] != self.router.comp_epoch || self.router.comp[other] == id {
                            continue;
                        }
                        let to_main = self.router.comp[other] == main;
                        let d = ((c % gw) as f64 - mx).powi(2) + ((c / gw) as f64 - my).powi(2);
                        // onto the main piece first, then nearest the island's middle
                        if pick.map(|(pm, pd, _)| (to_main && !pm) || (to_main == pm && d < pd)).unwrap_or(true) {
                            pick = Some((to_main, d, c));
                        }
                    }
                }
                let Some((_, _, c)) = pick else {
                    // say why: is there fill of another piece under it, and does a via fit anywhere
                    let via_fits = island.iter().filter(|&&node| st.via[vi].cells[node as usize % n] == 0 || st.via[vi].cells[node as usize % n] == net).count();
                    let over_other = island
                        .iter()
                        .filter(|&&node| {
                            let (l, c) = (node as usize / n, node as usize % n);
                            zone_layers.iter().any(|&l2| l2 != l && self.router.comp_seen[l2 * n + c] == self.router.comp_epoch && self.router.comp[l2 * n + c] != id)
                        })
                        .count();
                    let at = self.router.grid.center((my as usize) * gw + mx as usize);
                    crate::say!(
                        "  no stitch for a {} island of {:.0} mm2 around ({:.1}, {:.1}) on layer {}: a via fits in {:.0} mm2 of it, other fill lies under {:.0} mm2",
                        self.board.nets[i].name,
                        island.len() as f64 * self.router.grid.g * self.router.grid.g,
                        at[0],
                        at[1],
                        island[0] as usize / n,
                        via_fits as f64 * self.router.grid.g * self.router.grid.g,
                        over_other as f64 * self.router.grid.g * self.router.grid.g
                    );
                    found.islands.push(crate::model::OutIsland {
                        net: self.board.nets[i].name.clone(),
                        layer: island[0] as usize / n,
                        at,
                        mm2: island.len() as f64 * self.router.grid.g * self.router.grid.g,
                        why: (if via_fits == 0 { "a via fits nowhere in it" } else if over_other == 0 { "no other piece of the pour lies over or under it" } else { "no via fits where another piece of the pour lies over or under it" }).to_string(),
                    });
                    given_up.push(island[0]);
                    continue;
                };
                let (d, drill) = self.via_here(i, self.router.place[0][c] as usize);
                let v = (self.router.grid.center(c), d, drill, 0, self.router.layers - 1);
                for o in self.via_objs(i, &v) {
                    self.router.apply(st, &o);
                }
                routes[i].vias.push(v);
                found.stitches += 1;
            }
            found.unstitched += given_up.len();

            // 2. join whatever still strands the net's copper
            self.router.mark_pair(&[], &[]);
            self.mark_neck(i);
            // pieces that could not be joined: set aside, so the others are still
            // tried (one failure used to end the joining for the whole net)
            let mut set_aside: Vec<u32> = Vec::new();
            for _ in 0..200 {
                let view = self.pour_view(st, net, *ri, zone_layers, true);
                let all = self.router.components(&view, net, &whole);
                // islands with none of the net's copper do not matter, except the
                // biggest: that is the plane the pads are meant to reach
                let biggest = all.iter().map(|p| p.len()).max().unwrap_or(0);
                let (mut pieces, empty): (Vec<_>, Vec<_>) = all.into_iter().partition(|p| p.len() == biggest || p.iter().any(|&node| st.core[node as usize / n][node as usize % n] == net));
                for p in &empty {
                    for &node in p {
                        self.router.comp[node as usize] = NOT_A_TARGET;
                    }
                }
                if pieces.len() <= 1 {
                    break;
                }
                pieces.sort_by_key(|p| p.len());
                let Some(k) = pieces.iter().position(|p| !set_aside.iter().any(|node| p.contains(node))) else { break };
                if pieces.len() - set_aside.len().min(pieces.len()) <= 1 && k == pieces.len() - 1 {
                    break; // only the main piece is left untried
                }
                let src = pieces.remove(k);
                let src_id = self.router.comp[src[0] as usize];
                // Both ends on copper that will be there: the net's own copper, or
                // the main body of the pour. Not on a scrap of modelled fill (beside
                // a pad's spokes, say): KiCad may fill none there, and a track ending
                // on it ends on nothing (U9 C10 on interf_u, 2026-11-27).
                let main = pieces.iter().max_by_key(|p| p.len()).map(|p| self.router.comp[p[0] as usize]);
                let sure = |job: &Self, node: u32| st.core[node as usize / n][node as usize % n] == net || Some(job.router.comp[node as usize]) == main;
                let src: Vec<u32> = src.iter().copied().filter(|&node| sure(self, node)).collect();
                for p in &pieces {
                    for &node in p {
                        if !sure(self, node) {
                            self.router.comp[node as usize] = NOT_A_TARGET;
                        }
                    }
                }
                if src.is_empty() {
                    set_aside.push(pieces[0][0]);
                    continue;
                }
                if !self.connect(st, Some(&view), i, &src, src_id, &pieces, routes) {
                    // a piece that is only stitch vias (seeded on the board or
                    // ours) is not worth saving: drop them and look again
                    let in_piece = |job: &Self, p: P| {
                        let g = &job.router.grid;
                        let c = (((p[1] - g.y0) / g.g).round() as usize).min(g.h - 1) * g.w + (((p[0] - g.x0) / g.g).round() as usize).min(g.w - 1);
                        (0..job.router.layers).any(|l| job.router.comp_seen[l * n + c] == job.router.comp_epoch && job.router.comp[l * n + c] == src_id)
                    };
                    let has_pad = self.board.pads.iter().any(|p| p.net == Some(i) && p.at.map(|at| in_piece(self, at)).unwrap_or(true));
                    let has_track = self.board.tracks.iter().any(|t| t.net == Some(i) && (in_piece(self, t.a) || in_piece(self, t.b)));
                    if !has_pad && !has_track {
                        let seeded: Vec<(usize, P, f64)> = self.board.vias.iter().filter(|v| v.net == Some(i) && in_piece(self, v.p)).map(|v| (i, v.p, v.d)).filter(|d| !self.dropped.contains(d)).collect();
                        let ours: Vec<P> = routes[i].vias.iter().map(|v| v.0).filter(|p| in_piece(self, *p)).collect();
                        let our_tracks = routes[i].tracks.iter().filter(|t| in_piece(self, t.1) || in_piece(self, t.2)).count();
                        if !seeded.is_empty() || !ours.is_empty() || our_tracks > 0 {
                            found.dropped += seeded.len();
                            self.dropped.extend(seeded);
                            let before = routes[i].vias.len();
                            routes[i].vias.retain(|v| !ours.contains(&v.0));
                            found.stitches = found.stitches.saturating_sub(before - routes[i].vias.len());
                            let keep: Vec<_> = routes[i].tracks.iter().filter(|t| !(in_piece(self, t.1) || in_piece(self, t.2))).cloned().collect();
                            routes[i].tracks = keep;
                            self.rebuild_into(st, routes);
                            continue;
                        }
                    }
                    {
                        let g = &self.router.grid;
                        let c = src[0] as usize % n;
                        let copper = src.iter().filter(|&&node| st.core[node as usize / n][node as usize % n] == net).count();
                        crate::say!(
                            "  {} copper around ({:.1}, {:.1}) on layer {} has no way to its pour ({:.1} mm2 of copper, {:.1} mm2 with the fill it sits in)",
                            self.board.nets[i].name,
                            g.center(c)[0],
                            g.center(c)[1],
                            src[0] as usize / n,
                            copper as f64 * g.g * g.g,
                            src.len() as f64 * g.g * g.g
                        );
                    }
                    // which signals box it in?
                    self.refix(routes);
                    self.router.pres = self.router.par.pres0 as f32;
                    let ti = self.profiles[i][0].track_raster;
                    let mut hit = Vec::new();
                    self.router.via_left = None;
                    self.router.turn_max = self.turn_max(i);
                    for (narrow, narrow_w) in self.attempts(i) {
                        let path = {
                            let now: &State = st;
                            self.router.search(&self.fixed, &view, Some(now), net, ti, narrow, &vis, &src, src_id, &pieces, &StubSet::default())
                        };
                        if let Some(found) = path {
                            hit = self.in_the_way(st, i, &found.path, narrow, narrow_w, routes);
                            if !hit.is_empty() {
                                break;
                            }
                        }
                    }
                    if hit.is_empty() {
                        if !found.split.contains(&i) {
                            found.split.push(i);
                        }
                    } else {
                        if !found.boxed.contains(&i) {
                            found.boxed.push(i);
                        }
                        if let Some(&node) = src.iter().find(|&&node| st.core[node as usize / n][node as usize % n] == net) {
                            found.boxed_at.push((i, node));
                        }
                        for j in hit {
                            if !found.blockers.contains(&j) {
                                found.blockers.push(j);
                            }
                        }
                    }
                    set_aside.push(src[0]);
                    continue;
                }
            }
        }
        found
    }
}
