//! Why a connection is missing, said so that whoever places the parts (a
//! person, or a program generating the board) can act on it: which pads are
//! left apart, and whether that is the placement's doing (no way through
//! even on a board with no other net routed) or congestion (a way exists,
//! and these nets hold it, here).

use crate::geom::{self, Shape, P};
use crate::job::{Job, NetRoute};
use crate::model::{Board, Gap, Move, Pad};
use crate::raster::{Grid, Kind, State};
use crate::search::DIRS;
use std::collections::HashMap;

/// At most this many gaps are explained per net.
const PER_NET: usize = 8;
/// How far from a blocked cell a part's pad, a keep-out or the edge counts as
/// hemming the piece in, beyond the track's half width (mm).
const NEAR: f64 = 0.5;
/// A piece that can reach more cells than this on the empty board is not shut in.
const POCKET: usize = 6000;

/// A pad as the reasons name it: "U1.3", or where it is if it has no reference.
fn label(pad: &Pad) -> String {
    match pad.at {
        Some(at) if pad.reference.is_empty() => format!("pad at ({:.2}, {:.2})", at[0], at[1]),
        _ => format!("{}.{}", pad.reference, pad.num),
    }
}

/// The pads with a net whose centre lies outside the board's outline (their
/// places in `board.pads`): no track may go there, so none of them can be
/// connected, whatever is moved round them.
pub fn pads_off_board(board: &Board) -> Vec<usize> {
    (0..board.pads.len()).filter(|&k| board.pads[k].net.is_some() && board.pads[k].at.is_some_and(|at| geom::inside_distance(at, &board.outline) < 0.0)).collect()
}

/// The pads the grid does not see at all: none of their copper is within the
/// outline's box, which is all the grid covers. Each is a piece of its net no
/// track can reach, and the pieces counted on the grid do not include it: the
/// connections missing for them (a net with nothing else on the board is short
/// one fewer than its pads out there), the nets, and a reason for each pad.
/// `skipped`: the nets left out of the routing by name.
pub fn off_the_grid(board: &Board, grid: &Grid, skipped: &[String]) -> (usize, Vec<usize>, Vec<Gap>) {
    let (x0, y0, x1, y1) = (grid.x0 - grid.g, grid.y0 - grid.g, grid.x0 + grid.w as f64 * grid.g, grid.y0 + grid.h as f64 * grid.g);
    let unseen = |pad: &Pad| pad.polys.values().all(|poly| {
        let bb = Shape::Poly(poly.clone()).bbox();
        bb[2] < x0 || bb[0] > x1 || bb[3] < y0 || bb[1] > y1
    });
    let (mut missing, mut nets, mut gaps) = (0, Vec::new(), Vec::new());
    for (i, net) in board.nets.iter().enumerate() {
        if skipped.contains(&net.name) {
            continue;
        }
        let mine = || board.pads.iter().filter(|p| p.net == Some(i));
        let out: Vec<&Pad> = mine().filter(|p| unseen(p)).collect();
        if out.is_empty() {
            continue;
        }
        let seen = net.pour || mine().count() > out.len() || board.tracks.iter().any(|t| t.net == Some(i)) || board.vias.iter().any(|v| v.net == Some(i));
        let short = out.len() - if seen { 0 } else { 1 };
        if short == 0 {
            continue;
        }
        missing += short;
        nets.push(i);
        for pad in &out[out.len() - short..] {
            let name = label(pad);
            let why = format!("{}: {name} lies outside the board's outline, where no track may go, so it cannot be joined to the rest of its net: move it onto the board, or correct the outline (the Edge.Cuts drawing)", net.name);
            gaps.push(Gap { net: net.name.clone(), from: vec![name], to: Vec::new(), cause: "placement".into(), at: pad.at.unwrap_or([0.0, 0.0]), layer: 0, through: Vec::new(), hemmed_by: vec!["board edge".into()], moves: Vec::new(), why });
        }
    }
    (missing, nets, gaps)
}

impl Job<'_> {
    /// Each missing connection of the failed nets on the finished board `st`,
    /// then each piece of pour copper the fill does not join to its pour.
    pub fn why(&mut self, st: &State, failed: &[usize], routes: &mut [NetRoute], pour_raster: &HashMap<usize, (usize, Vec<usize>)>) -> Vec<Gap> {
        let mut out = Vec::new();
        for &i in failed {
            out.extend(self.why_net(st, i, routes));
        }
        let mut pours: Vec<usize> = pour_raster.keys().copied().collect();
        pours.sort();
        for i in pours {
            let (ri, zone_layers) = &pour_raster[&i];
            out.extend(self.why_pour(st, i, *ri, zone_layers, routes));
        }
        out
    }

    /// The pieces of a pour net's copper its fill leaves apart, each with the
    /// signals (or parts) that box it in.
    fn why_pour(&mut self, st: &State, i: usize, ri: usize, zone_layers: &[usize], routes: &[NetRoute]) -> Vec<Gap> {
        let net = i as u16 + 1;
        let name = self.board.nets[i].name.clone();
        let (n, gw, gh) = (self.router.grid.n, self.router.grid.w as i32, self.router.grid.h as i32);
        let whole = {
            let g = &self.router.grid;
            [[g.x0, g.y0, g.x0 + g.w as f64 * g.g, g.y0 + g.h as f64 * g.g]]
        };
        let view = self.pour_view(st, net, ri, zone_layers, true);
        let mut pieces: Vec<Vec<u32>> = self.router.components(&view, net, &whole).into_iter().filter(|p| p.iter().any(|&node| st.core[node as usize / n][node as usize % n] == net)).collect();
        if pieces.len() < 2 {
            return Vec::new();
        }
        pieces.sort_by_key(|p| std::cmp::Reverse(p.len()));
        let mut gaps = Vec::new();
        for piece in pieces.iter().skip(1).take(PER_NET) {
            let from = self.pads_on(i, &[piece]);
            let mine: std::collections::HashSet<u32> = piece.iter().copied().collect();
            let mut through: Vec<String> = Vec::new();
            let mut hemmed: Vec<String> = Vec::new();
            let mut looked = 0;
            let g = &self.router.grid;
            'cells: for &node in piece {
                let (l, c) = (node as usize / n, node as usize % n);
                let (x, y) = ((c % g.w) as i32, (c / g.w) as i32);
                for (dx, dy) in DIRS {
                    let (nx, ny) = (x + dx, y + dy);
                    if nx < 0 || ny < 0 || nx >= gw || ny >= gh {
                        continue;
                    }
                    let nc = (ny * gw + nx) as usize;
                    if mine.contains(&((l * n + nc) as u32)) || view.core[l][nc] == net {
                        continue;
                    }
                    looked += 1;
                    if looked > 2000 {
                        break 'cells;
                    }
                    let p = g.center(nc);
                    for (j, r) in routes.iter().enumerate() {
                        if j == i || self.board.nets[j].pour || through.contains(&self.board.nets[j].name) {
                            continue;
                        }
                        let near = r.tracks.iter().any(|t| t.0 == l && Shape::Seg(t.1, t.2, t.3 / 2.0).dist(p) < NEAR) || r.vias.iter().any(|v| v.3 <= l && l <= v.4 && Shape::Circle(v.0, v.1 / 2.0).dist(p) < NEAR);
                        if near {
                            through.push(self.board.nets[j].name.clone());
                        }
                    }
                    for pad in &self.board.pads {
                        if pad.net == Some(i) || pad.reference.is_empty() || hemmed.contains(&pad.reference) {
                            continue;
                        }
                        let Some(poly) = pad.polys.get(&l.to_string()) else { continue };
                        if Shape::Poly(poly.clone()).dist(p) < NEAR {
                            hemmed.push(pad.reference.clone());
                        }
                    }
                }
            }
            let (at, layer) = (g.center(piece[0] as usize % n), piece[0] as usize / n);
            let what = match from.len() {
                0 => format!("{name} copper"),
                1..=4 => format!("{name} at {}", from.join(", ")),
                k => format!("{name} at {} and {} more", from[..3].join(", "), k - 3),
            };
            let list = |v: &[String]| match v.len() {
                0..=6 => v.join(", "),
                k => format!("{} and {} more", v[..5].join(", "), k - 5),
            };
            let gap = if through.is_empty() {
                let why = format!("{what}: the {name} pour does not reach it around ({:.2}, {:.2}) on layer {layer}; hemmed in by {}: move parts apart or give it a via to another {name} layer", at[0], at[1], if hemmed.is_empty() { "fixed copper".to_string() } else { list(&hemmed) });
                Gap { net: name.clone(), from, to: vec![format!("{name} pour")], cause: "placement".into(), at, layer, through, hemmed_by: hemmed, moves: Vec::new(), why }
            } else {
                let why = format!("{what}: the {name} pour does not reach it around ({:.2}, {:.2}) on layer {layer}; boxed in by {}: route those around it, or give it a via to another {name} layer", at[0], at[1], list(&through));
                Gap { net: name.clone(), from, to: vec![format!("{name} pour")], cause: "congestion".into(), at, layer, through, hemmed_by: hemmed, moves: Vec::new(), why }
            };
            gaps.push(gap);
        }
        gaps
    }

    pub(crate) fn why_net(&mut self, st: &State, i: usize, routes: &mut [NetRoute]) -> Vec<Gap> {
        let net = i as u16 + 1;
        let name = self.board.nets[i].name.clone();
        let n = self.router.grid.n;
        let boxes = self.boxes(i, &routes[i]);
        let count = self.router.components(st, net, &boxes).len();
        let mut gaps = Vec::new();
        // each piece but the largest, joined to the rest
        for k in 0..count.saturating_sub(1).min(PER_NET) {
            let mut pieces = self.router.components(st, net, &boxes);
            if pieces.len() < 2 {
                break;
            }
            pieces.sort_by_key(|p| std::cmp::Reverse(p.len()));
            if k + 1 >= pieces.len() {
                break;
            }
            let src = pieces.remove(k + 1);
            let from = self.pads_on(i, &[&src]);
            let src_id = self.router.comp[src[0] as usize];
            self.mark_mate(i, routes);
            self.mark_neck(i);
            let (ti, vis) = (self.profiles[i][0].track_raster, self.profiles[i][0].via_rasters.clone());
            let stubs = self.stub_set(i, src_id, routes);
            self.router.via_left = self.via_budget(i, &routes[i]);
            self.router.turn_max = self.turn_max(i);
            // the way it would take if the other signals could move
            let mut found = None;
            for (narrow, narrow_w) in self.attempts(i) {
                if let Some(f) = self.router.search(&self.fixed, st, Some(st), net, ti, narrow, &vis, &src, src_id, &pieces, &stubs) {
                    found = Some((f, narrow, narrow_w));
                    break;
                }
            }
            let pads = |list: &[String]| match list.len() {
                0 => "its copper".to_string(),
                1..=4 => list.join(", "),
                k => format!("{} and {} more", list[..3].join(", "), k - 3),
            };
            // the piece it should join: where the way arrives, else the nearest
            let g = &self.router.grid;
            let end = found.as_ref().and_then(|(f, _, _)| f.path.last().copied());
            let target = match end {
                Some(e) => pieces.iter().position(|p| p.contains(&e)),
                None => None,
            }
            .unwrap_or_else(|| {
                let a = g.center(src[src.len() / 2] as usize % n);
                let far = |p: &Vec<u32>| p.iter().map(|&node| { let b = g.center(node as usize % n); (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) }).fold(f64::MAX, f64::min);
                (0..pieces.len()).min_by(|&x, &y| far(&pieces[x]).total_cmp(&far(&pieces[y]))).unwrap_or(0)
            });
            let to = self.pads_on(i, &[&pieces[target]]);
            let gap = match found {
                None => {
                    // which of the two is shut in: the piece it was tried from, or the one it should reach
                    let mine = self.hemmed(i, &src);
                    let theirs = if mine.3 { None } else { Some(self.hemmed(i, &pieces[target])).filter(|t| t.3) };
                    let (from, to, stuck) = if theirs.is_some() { (to, from, pieces[target].clone()) } else { (from, to, src.clone()) };
                    let (at, layer, hemmed, _) = theirs.unwrap_or(mine);
                    // a pad outside the outline: nothing hems it in, it is off the board
                    let off: Vec<String> = pads_off_board(self.board).into_iter().map(|k| &self.board.pads[k]).filter(|p| p.net == Some(i)).map(label).collect();
                    let off_of = |list: &[String]| list.iter().filter(|l| off.contains(l)).cloned().collect::<Vec<_>>();
                    let (from, to) = if off_of(&from).is_empty() && !off_of(&to).is_empty() { (to, from) } else { (from, to) };
                    let out_there = off_of(&from);
                    if !out_there.is_empty() {
                        let why = format!(
                            "{name}: {} {} outside the board's outline, where no track may go, so {} cannot be joined to {}: move {} onto the board, or correct the outline (the Edge.Cuts drawing)",
                            pads(&out_there),
                            if out_there.len() == 1 { "lies" } else { "lie" },
                            if out_there.len() == 1 { "it" } else { "they" },
                            pads(&to),
                            if out_there.len() == 1 { "it" } else { "them" }
                        );
                        let at = self.board.pads.iter().find(|p| p.net == Some(i) && label(p) == out_there[0]).and_then(|p| p.at).unwrap_or(at);
                        gaps.push(Gap { net: name.clone(), from, to, cause: "placement".into(), at, layer, through: Vec::new(), hemmed_by: vec!["board edge".into()], moves: Vec::new(), why });
                        continue;
                    }
                    let (moves, own_pitch) = self.moves(i, &stuck, layer, &hemmed);
                    let advice = if let Some(p) = own_pitch.filter(|_| moves.is_empty()) {
                        p
                    } else if moves.is_empty() {
                        "move parts apart, or add a layer".to_string()
                    } else {
                        moves.iter().map(|m| format!("move {} by ({:.2}, {:.2}) mm (its pad {} is {:.2} mm away, a track needs {:.2})", m.part, m.by[0], m.by[1], m.pad, m.gap_mm, m.need_mm)).collect::<Vec<_>>().join("; ")
                    };
                    let why = format!(
                        "{name}: {} cannot reach {} even with no other net routed; hemmed in by {} around ({:.2}, {:.2}) on layer {layer}: {advice}",
                        pads(&from),
                        pads(&to),
                        if hemmed.is_empty() { "fixed copper".to_string() } else { hemmed.join(", ") },
                        at[0],
                        at[1]
                    );
                    Gap { net: name.clone(), from, to, cause: "placement".into(), at, layer, through: Vec::new(), hemmed_by: hemmed, moves, why }
                }
                Some((f, narrow, narrow_w)) => {
                    // the first place the way meets another net
                    let mut first = None;
                    for (k, &node) in f.path.iter().enumerate() {
                        let (l, c) = (node as usize / n, node as usize % n);
                        let next = if k + 1 < f.path.len() { f.path[k + 1] as usize / n } else { l };
                        let via_blocked = next != l && !st.linked(net, l, next, c) && {
                            let v = st.via[vis[self.router.span_for[l][next]]].cells[c];
                            !(v == 0 || v == net)
                        };
                        if via_blocked || !self.router.cell_ok(st, net, l, c, ti, narrow) {
                            first = Some((self.router.grid.center(c), l));
                            break;
                        }
                    }
                    match first {
                        None => {
                            let (at, layer) = (self.router.grid.center(src[0] as usize % n), src[0] as usize / n);
                            let why = format!("{name}: {} to {}: the finished board has a free way the run did not take (more --tries may find it)", pads(&from), pads(&to));
                            Gap { net: name.clone(), from, to, cause: "missed".into(), at, layer, through: Vec::new(), hemmed_by: Vec::new(), moves: Vec::new(), why }
                        }
                        Some((at, layer)) => {
                            let through: Vec<String> = self.in_the_way(st, i, &f.path, narrow, narrow_w, routes).into_iter().map(|j| self.board.nets[j].name.clone()).collect();
                            let why = format!(
                                "{name}: {} to {}: the way runs through {} first at ({:.2}, {:.2}) on layer {layer}: give that area more room, or route those nets elsewhere first (--priority {name})",
                                pads(&from),
                                pads(&to),
                                if through.is_empty() { "other copper".to_string() } else { through.join(", ") },
                                at[0],
                                at[1]
                            );
                            Gap { net: name.clone(), from, to, cause: "congestion".into(), at, layer, through, hemmed_by: Vec::new(), moves: Vec::new(), why }
                        }
                    }
                }
            };
            gaps.push(gap);
        }
        gaps
    }

    /// For each part hemming a stuck piece in: how far its nearest pad is
    /// from the piece's own pads on that layer, and if that is less than a
    /// track of the net and its clearance either side need, the move that
    /// opens the gap (straight away from the piece, a cell to spare).
    /// The moves that would open a way, and, when the copper in the way is
    /// the net's own part's (a QFN's neighbouring pins), why no move can: a
    /// part cannot move away from its own pads (the agent's RP2040 at 0.2 /
    /// 0.2 mm was told to move 0.47 mm, 2026-12-01).
    fn moves(&self, i: usize, src: &[u32], layer: usize, hemmed: &[String]) -> (Vec<Move>, Option<String>) {
        let g = &self.router.grid;
        let n = g.n;
        let key = layer.to_string();
        let class = self.board.classes.get(&self.board.nets[i].class).copied();
        let Some(class) = class else { return (Vec::new(), None) };
        let narrowest = self.profiles[i].iter().map(|p| p.width).fold(class.track, f64::min);
        let need = narrowest + 2.0 * class.clearance + 2.0 * self.router.par.margin;
        // the net's pads on the stuck piece, on that layer
        let near_piece = |at: P| src.iter().any(|&node| {
            let c = g.center(node as usize % n);
            (c[0] - at[0]).abs() <= g.g && (c[1] - at[1]).abs() <= g.g
        });
        let own_pads: Vec<&crate::model::Pad> = self.board.pads.iter().filter(|p| p.net == Some(i) && p.at.map(near_piece).unwrap_or(false)).collect();
        let own: Vec<&Vec<P>> = own_pads.iter().filter_map(|p| p.polys.get(&key)).collect();
        if own.is_empty() {
            return (Vec::new(), None);
        }
        let mut out: Vec<Move> = Vec::new();
        let mut own_pitch = None;
        for part in hemmed {
            let mine = own_pads.iter().any(|p| &p.reference == part);
            let mut best: Option<(f64, P, P, String)> = None; // gap, from (own), to (theirs), pad
            for pad in self.board.pads.iter().filter(|p| &p.reference == part && p.net != Some(i)) {
                let Some(theirs) = pad.polys.get(&key) else { continue };
                for mine in &own {
                    // the nearest pair of points, vertex to shape both ways
                    for &q in theirs.iter() {
                        let d = Shape::Poly((*mine).clone()).dist(q);
                        if best.as_ref().map(|b| d < b.0).unwrap_or(true) {
                            let from = nearest_vertex(mine, q);
                            best = Some((d, from, q, pad.num.clone()));
                        }
                    }
                    for &q in mine.iter() {
                        let d = Shape::Poly(theirs.clone()).dist(q);
                        if best.as_ref().map(|b| d < b.0).unwrap_or(true) {
                            best = Some((d, q, nearest_vertex(theirs, q), pad.num.clone()));
                        }
                    }
                }
            }
            let Some((gap, from, to, num)) = best else { continue };
            if gap >= need {
                continue;
            }
            if mine {
                let round = |v: f64| (v * 100.0).round() / 100.0;
                own_pitch = Some(format!(
                    "its own part's pad {part}.{num} is {:.2} mm away, and a {:.2} mm track at {:.2} mm clearance needs more beside it: no move of another part helps; a narrower class or clearance for this net does, or, where the pad's other side is the board's edge, the part turned so the pad faces the board ([[rotations]])",
                    round(gap),
                    narrowest,
                    class.clearance
                ));
                continue;
            }
            let (dx, dy) = (to[0] - from[0], to[1] - from[1]);
            let len = (dx * dx + dy * dy).sqrt();
            if len < 1e-9 {
                continue;
            }
            let short = need - gap + g.g;
            let round = |v: f64| (v * 100.0).round() / 100.0;
            out.push(Move { part: part.clone(), pad: format!("{part}.{num}"), by: [round(dx / len * short), round(dy / len * short)], gap_mm: round(gap), need_mm: round(need) });
        }
        (out, own_pitch)
    }

    /// The net's pads that lie on any of these pieces, as "U1.3".
    fn pads_on(&self, i: usize, pieces: &[&Vec<u32>]) -> Vec<String> {
        let g = &self.router.grid;
        let n = g.n;
        let mut out: Vec<String> = Vec::new();
        for pad in self.board.pads.iter().filter(|p| p.net == Some(i)) {
            let Some(at) = pad.at else { continue };
            let on = pieces.iter().any(|piece| piece.iter().any(|&node| {
                let c = g.center(node as usize % n);
                (c[0] - at[0]).abs() <= g.g && (c[1] - at[1]).abs() <= g.g
            }));
            let label = label(pad);
            if on && !out.contains(&label) {
                out.push(label);
            }
        }
        out
    }

    /// What hems a piece in: the parts, keep-outs and edge beside the cells
    /// around it that no track of its net may use. Also a place and layer to
    /// point at: its first such cell.
    fn hemmed(&self, i: usize, src: &[u32]) -> (P, usize, Vec<String>, bool) {
        let net = i as u16 + 1;
        let g = &self.router.grid;
        let (n, w, h) = (g.n, g.w as i32, g.h as i32);
        let narrowest = self.profiles[i].last().unwrap_or(&self.profiles[i][0]);
        let raster = &self.fixed.track[narrowest.track_raster];
        let hw = raster.hw;
        // the pocket the piece can reach on the empty board, a layer at a time: every cell a track
        // of the net's narrowest width may stand on, out from the piece's own. Shut in: the pocket
        // ends before POCKET cells; open: the piece has the run of the board, and nothing hems it
        let mut seen: std::collections::HashSet<u32> = src.iter().copied().collect();
        let mut queue: std::collections::VecDeque<u32> = src.iter().copied().collect();
        let mut out: Vec<String> = Vec::new();
        let mut first: Option<(P, usize)> = None;
        let mut looked = 0;
        while let Some(node) = queue.pop_front() {
            if seen.len() > POCKET {
                break;
            }
            let (l, c) = (node as usize / n, node as usize % n);
            let (x, y) = ((c % g.w) as i32, (c / g.w) as i32);
            for (dx, dy) in DIRS {
                let (nx, ny) = (x + dx, y + dy);
                if nx < 0 || ny < 0 || nx >= w || ny >= h {
                    continue;
                }
                let nc = (ny * w + nx) as usize;
                let next = (l * n + nc) as u32;
                if seen.contains(&next) {
                    continue;
                }
                let v = raster.cells[l][nc];
                if v == 0 || v == net {
                    seen.insert(next);
                    queue.push_back(next);
                    continue;
                }
                looked += 1;
                if looked > 2000 {
                    continue;
                }
                let p = g.center(nc);
                first.get_or_insert((p, l));
                let reach = hw + NEAR;
                for pad in &self.board.pads {
                    if pad.net == Some(i) || pad.reference.is_empty() || out.contains(&pad.reference) {
                        continue;
                    }
                    let Some(polys) = pad.polys.get(&l.to_string()) else { continue };
                    if Shape::Poly(polys.clone()).dist(p) < reach {
                        out.push(pad.reference.clone());
                    }
                }
                if !out.iter().any(|s| s == "keep-out") && self.objs.iter().any(|o| matches!(o.kind, Kind::Keepout { .. }) && o.layers & (1 << l) != 0 && o.owner != net && o.shape.dist(p) < reach) {
                    out.push("keep-out".into());
                }
                if !out.iter().any(|s| s == "board edge") && geom::inside_distance(p, &self.board.outline) < reach + NEAR {
                    out.push("board edge".into());
                }
            }
        }
        let shut_in = seen.len() <= POCKET;
        let (at, layer) = first.unwrap_or_else(|| (g.center(src[0] as usize % n), src[0] as usize / n));
        (at, layer, out, shut_in)
    }
}

fn nearest_vertex(poly: &[P], q: P) -> P {
    *poly.iter().min_by(|a, b| geom::dist2(**a, q).total_cmp(&geom::dist2(**b, q))).unwrap_or(&q)
}
