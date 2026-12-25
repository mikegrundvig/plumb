//! The fast stage of placement: many legal placements scored without
//! routing, by simulated annealing, so that only a short list is routed.
//!
//! The score was chosen by a study (2026-11-30): 40 placements of
//! each of seven boards, every one routed twice. What a placement leaves
//! missing tracked pads with no clear lane out (rank correlation 0.32-0.60
//! on every board), not wire length: on the tight boards the shorter
//! placements missed more (-0.5), and our packed start lost to random
//! scatters. Wire length and crossings tracked the copper used (0.6-0.9).
//! So: trapped pads first, then room round each part for its tracks
//! (`halo`), decoupling caps at their pins, then wire length and crossings
//! (Cypress, ISPD 2025, uses pin-pair crossings and density the same way).

use super::*;

/// How far straight out of a pad its lane is tested.
const LANE: f64 = 1.0;

/// The parts of the score, each lower is better.
#[derive(Clone, Copy, Debug, Default)]
pub struct Terms {
    pub trapped: f64,
    pub closed: f64,
    pub halo: f64,
    pub decap: f64,
    pub hpwl: f64,
    pub cross: f64,
}

/// One pad, relative to its footprint (unturned): its centre and its
/// shape's points on each copper layer.
struct PadGeo {
    part: Option<usize>,
    net: Option<usize>,
    centre: P,
    /// Its box's corners on each copper layer it is on (turning a box's
    /// corners gives the turned box exactly at quarter turns).
    layers: Vec<(usize, [P; 4])>,
    /// A track's half width and its clearance: the lane's half width.
    half: f64,
}

pub struct Scorer<'p, 'a> {
    pl: &'p Placer<'a>,
    f: [f64; 4],
    pads: Vec<PadGeo>,
    /// Nets of two or more pads, not poured: (net, its pads).
    signal: Vec<(usize, Vec<usize>)>,
    /// Pads that need a way out: on a net with another pad.
    routed: Vec<bool>,
    /// Each part's room for its tracks round its courtyard, mm.
    halo: Vec<f64>,
    /// Pairs of parts whose halos may overlap (a decap and its IC).
    halo_ok: Vec<(usize, usize)>,
    /// Weights, fixed for a board from the starting placement's size.
    hpwl0: f64,
    cross0: f64,
    area: f64,
}

impl<'p, 'a> Scorer<'p, 'a> {
    pub fn new(pl: &'p Placer<'a>, w: f64, h: f64, start: &[Pose]) -> Scorer<'p, 'a> {
        let input = pl.input;
        let mut degree = vec![0usize; input.nets.len()];
        for p in &input.pads {
            if let Some(n) = p.net {
                degree[n] += 1;
            }
        }
        let pads: Vec<PadGeo> = input
            .pads
            .iter()
            .map(|p| {
                let part = pl.by_ref.get(&p.reference).copied();
                let rel = |q: P| match part {
                    Some(k) => {
                        let f = &input.footprints[k];
                        turn([q[0] - f.at[0], q[1] - f.at[1]], -f.rot)
                    }
                    None => q,
                };
                let at = p.at.unwrap_or_else(|| centre(&bbox(&p.polys.values().flatten().copied().collect::<Vec<P>>())));
                let layers = p
                    .polys
                    .iter()
                    .filter_map(|(l, poly)| {
                        let l = l.parse::<usize>().ok().filter(|&l| l < input.layers)?;
                        let b = bbox(&poly.iter().map(|&q| rel(q)).collect::<Vec<P>>());
                        Some((l, [[b[0], b[1]], [b[2], b[1]], [b[2], b[3]], [b[0], b[3]]]))
                    })
                    .collect();
                let half = p.net.and_then(|n| input.classes.get(&input.nets[n].class)).map(|c| c.track / 2.0 + c.clearance).unwrap_or(0.35);
                PadGeo { part, net: p.net, centre: rel(at), layers, half }
            })
            .collect();
        let mut by_net: Vec<Vec<usize>> = vec![Vec::new(); input.nets.len()];
        for (i, p) in input.pads.iter().enumerate() {
            if let Some(n) = p.net {
                by_net[n].push(i);
            }
        }
        let signal: Vec<(usize, Vec<usize>)> = by_net.into_iter().enumerate().filter(|(n, v)| v.len() >= 2 && !input.nets[*n].pour).collect();
        let routed: Vec<bool> = input.pads.iter().map(|p| p.net.map(|n| degree[n] >= 2).unwrap_or(false)).collect();
        // room for tracks: a part with more signal pins needs more round it
        let halo: Vec<f64> = (0..input.footprints.len())
            .map(|k| {
                let pins = pl.pads_of[k].iter().filter(|&&i| input.pads[i].net.map(|n| degree[n] >= 2 && !input.nets[n].pour).unwrap_or(false)).count();
                (0.15 + 0.04 * pins as f64).min(1.2)
            })
            .collect();
        let mut halo_ok = Vec::new();
        for (cap, pin) in pl.decap_pin.iter().enumerate() {
            if let Some(&ic) = pin.and_then(|i| pl.by_ref.get(&input.pads[i].reference)) {
                halo_ok.push((cap.min(ic), cap.max(ic)));
            }
        }
        let f = pl.frame(w, h);
        let mut s = Scorer { pl, f, pads, signal, routed, halo, halo_ok, hpwl0: 1.0, cross0: 1.0, area: (w * h).max(1.0) };
        let t = s.terms(start);
        s.hpwl0 = t.hpwl.max(1.0);
        s.cross0 = t.cross.max(10.0);
        s
    }

    /// The score: what the study found matters, most first.
    pub fn cost(&self, t: &Terms) -> f64 {
        10.0 * t.trapped + 2.0 * t.closed + 200.0 * t.halo / self.area + 1.0 * t.decap + 20.0 * t.hpwl / self.hpwl0 + 10.0 * t.cross / self.cross0
    }

    fn abs(&self, poses: &[Pose], trig: &[(f64, f64)], part: Option<usize>, q: P) -> P {
        match part {
            Some(k) => {
                let (s, c) = trig[k];
                [poses[k].at[0] + q[0] * c - q[1] * s, poses[k].at[1] + q[0] * s + q[1] * c]
            }
            None => q,
        }
    }

    pub fn terms(&self, poses: &[Pose]) -> Terms {
        let pl = self.pl;
        let layers = pl.input.layers;
        let mut t = Terms::default();
        // as `turn` does it: degrees, the same sense
        let trig: Vec<(f64, f64)> = poses.iter().map(|p| { let a = turn([1.0, 0.0], p.rot); (a[1], a[0]) }).collect();
        let centres: Vec<P> = self.pads.iter().map(|p| self.abs(poses, &trig, p.part, p.centre)).collect();
        // lanes out of each pad; the pad boxes on a grid of GRID mm cells per layer
        const GRID: f64 = 2.0;
        let f = self.f;
        let (gx, gy) = ((((f[2] - f[0]) / GRID).ceil() as usize).max(1) + 2, (((f[3] - f[1]) / GRID).ceil() as usize).max(1) + 2);
        let cell = |x: f64, y: f64| -> (usize, usize) { ((((x - f[0]) / GRID).floor() + 1.0).clamp(0.0, (gx - 1) as f64) as usize, (((y - f[1]) / GRID).floor() + 1.0).clamp(0.0, (gy - 1) as f64) as usize) };
        // every pad box on a layer, then each grid cell's boxes as one flat list (counted, then filled)
        let mut boxes: Vec<Vec<(usize, [f64; 4])>> = vec![Vec::new(); layers];
        for (i, p) in self.pads.iter().enumerate() {
            for (l, pts) in &p.layers {
                let a = pts.map(|q| self.abs(poses, &trig, p.part, q));
                let b = [a.iter().map(|q| q[0]).fold(f64::MAX, f64::min), a.iter().map(|q| q[1]).fold(f64::MAX, f64::min), a.iter().map(|q| q[0]).fold(f64::MIN, f64::max), a.iter().map(|q| q[1]).fold(f64::MIN, f64::max)];
                boxes[*l].push((i, b));
            }
        }
        let cells = gx * gy;
        let mut start = vec![0u32; layers * (cells + 1)];
        for l in 0..layers {
            let st = &mut start[l * (cells + 1)..(l + 1) * (cells + 1)];
            for &(_, b) in &boxes[l] {
                let (c0, r0) = cell(b[0], b[1]);
                let (c1, r1) = cell(b[2], b[3]);
                for r in r0..=r1 {
                    for c in c0..=c1 {
                        st[r * gx + c + 1] += 1;
                    }
                }
            }
            for c in 0..cells {
                st[c + 1] += st[c];
            }
        }
        let total: usize = (0..layers).map(|l| start[l * (cells + 1) + cells] as usize).sum();
        let mut flat = vec![0u32; total];
        let mut base = vec![0usize; layers];
        for l in 1..layers {
            base[l] = base[l - 1] + start[(l - 1) * (cells + 1) + cells] as usize;
        }
        let mut fill: Vec<u32> = start.clone();
        for l in 0..layers {
            for (at, &(_, b)) in boxes[l].iter().enumerate() {
                let (c0, r0) = cell(b[0], b[1]);
                let (c1, r1) = cell(b[2], b[3]);
                for r in r0..=r1 {
                    for c in c0..=c1 {
                        let slot = &mut fill[l * (cells + 1) + r * gx + c];
                        flat[base[l] + *slot as usize] = at as u32;
                        *slot += 1;
                    }
                }
            }
        }
        let in_cell = |l: usize, c: usize| {
            let (a, b) = (start[l * (cells + 1) + c] as usize, start[l * (cells + 1) + c + 1] as usize);
            &flat[base[l] + a..base[l] + b]
        };
        let e = pl.input.edge_clearance;
        for l in 0..layers {
            for &(i, b) in &boxes[l] {
                if !self.routed[i] {
                    continue;
                }
                let (half, net) = (self.pads[i].half, self.pads[i].net);
                let c = centre(&b);
                let lanes = [
                    [b[2], c[1] - half, b[2] + LANE, c[1] + half],
                    [b[0] - LANE, c[1] - half, b[0], c[1] + half],
                    [c[0] - half, b[3], c[0] + half, b[3] + LANE],
                    [c[0] - half, b[1] - LANE, c[0] + half, b[1]],
                ];
                let mut open = 0;
                for ln in &lanes {
                    if ln[0] < f[0] + e || ln[1] < f[1] + e || ln[2] > f[2] - e || ln[3] > f[3] - e {
                        continue;
                    }
                    let (c0, r0) = cell(ln[0], ln[1]);
                    let (c1, r1) = cell(ln[2], ln[3]);
                    let mut hit = false;
                    'look: for r in r0..=r1 {
                        for c in c0..=c1 {
                            for &at in in_cell(l, r * gx + c) {
                                let (j, o) = boxes[l][at as usize];
                                if j != i && self.pads[j].net != net && o[0] < ln[2] && o[2] > ln[0] && o[1] < ln[3] && o[3] > ln[1] {
                                    hit = true;
                                    break 'look;
                                }
                            }
                        }
                    }
                    if hit {
                        continue;
                    }
                    open += 1;
                }
                t.closed += (4 - open) as f64 / 4.0;
                if open == 0 {
                    t.trapped += 1.0;
                }
            }
        }
        // room round each part: its courtyard grown by its halo, overlaps summed
        let n = poses.len();
        let grown: Vec<[f64; 4]> = (0..n).map(|k| {
            let b = pl.court_box(k, poses[k]);
            let g = self.halo[k];
            [b[0] - g, b[1] - g, b[2] + g, b[3] + g]
        }).collect();
        for a in 0..n {
            for b in a + 1..n {
                let (x, y) = (grown[a][2].min(grown[b][2]) - grown[a][0].max(grown[b][0]), grown[a][3].min(grown[b][3]) - grown[a][1].max(grown[b][1]));
                // parts on opposite sides share no room (their holes aside, which legality keeps clear)
                if x > 0.0 && y > 0.0 && !self.halo_ok.contains(&(a, b)) && pl.input.footprints[a].side == pl.input.footprints[b].side {
                    t.halo += x * y;
                }
            }
        }
        // decoupling caps at their pins: distance past half the review's limit
        let within = pl.intent.review.decap_within * 0.5;
        for (k, pin) in pl.decap_pin.iter().enumerate() {
            if let Some(pin) = *pin {
                let d = pl.pads_of[k].iter().map(|&i| dist(centres[i], centres[pin])).fold(f64::MAX, f64::min);
                t.decap += (d - within).max(0.0);
            }
        }
        // wire length, and the crossings of each net's tree with the others'
        let mut segs: Vec<(usize, P, P)> = Vec::new();
        for (net, pins) in &self.signal {
            let pts: Vec<P> = pins.iter().map(|&i| centres[i]).collect();
            let b = bbox(&pts);
            t.hpwl += (b[2] - b[0]) + (b[3] - b[1]);
            let m = pts.len();
            let mut inside = vec![false; m];
            let mut best: Vec<(f64, usize)> = (0..m).map(|j| (dist(pts[j], pts[0]), 0)).collect();
            inside[0] = true;
            for _ in 1..m {
                let mut j = usize::MAX;
                for c in 0..m {
                    if !inside[c] && (j == usize::MAX || best[c].0 < best[j].0) {
                        j = c;
                    }
                }
                inside[j] = true;
                segs.push((*net, pts[best[j].1], pts[j]));
                for c in 0..m {
                    if !inside[c] {
                        let d = dist(pts[c], pts[j]);
                        if d < best[c].0 {
                            best[c] = (d, j);
                        }
                    }
                }
            }
        }
        let sb: Vec<[f64; 4]> = segs.iter().map(|s| [s.1[0].min(s.2[0]), s.1[1].min(s.2[1]), s.1[0].max(s.2[0]), s.1[1].max(s.2[1])]).collect();
        for i in 0..segs.len() {
            for j in i + 1..segs.len() {
                if segs[i].0 != segs[j].0 && sb[i][0] <= sb[j][2] && sb[j][0] <= sb[i][2] && sb[i][1] <= sb[j][3] && sb[j][1] <= sb[i][3] && cross(segs[i].1, segs[i].2, segs[j].1, segs[j].2) {
                    t.cross += 1.0;
                }
            }
        }
        t
    }
}

fn cross(a: P, b: P, c: P, d: P) -> bool {
    let o = |p: P, q: P, r: P| (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0]);
    let (d1, d2, d3, d4) = (o(c, d, a), o(c, d, b), o(a, b, c), o(a, b, d));
    ((d1 > 1e-12 && d2 < -1e-12) || (d1 < -1e-12 && d2 > 1e-12)) && ((d3 > 1e-12 && d4 < -1e-12) || (d3 < -1e-12 && d4 > 1e-12))
}

impl<'a> Placer<'a> {
    /// Is the placement still legal after these parts moved (the rest was)?
    fn legal_after(&self, poses: &[Pose], moved: &[usize], f: &[f64; 4]) -> bool {
        let n = poses.len();
        let off = self.slide(poses, f);
        // a tab moved: the outline moved, so every part is checked against it
        if moved.iter().any(|&k| self.slide_axis[k].is_some()) {
            if !self.slide_ok(off, f) || !(0..n).all(|k| self.pinned(k) || self.inside(k, poses[k], f, off)) {
                return false;
            }
        }
        for &k in moved {
            if !self.pinned(k) && !self.inside(k, poses[k], f, off) {
                return false;
            }
            let b = self.court_box(k, poses[k]);
            for o in 0..n {
                // (two parts that both moved are tested against each other too, once: two that
                // changed places may not fit each other's, and one may stand in the room the
                // other keeps for its pin labels)
                if o == k || (moved.contains(&o) && o < k) {
                    continue;
                }
                let pair = (k.min(o), k.max(o));
                if (overlap(&b, &self.court_box(o, poses[o])) && !self.allowed.contains(&pair) && self.collide(k, poses[k], o, poses[o])) || self.too_near(k, poses[k], &b, o, poses[o], &self.court_box(o, poses[o])) {
                    return false;
                }
            }
        }
        // near constraints that involve a moved part, either way
        for &(k, pad, _) in &self.near {
            let target = self.by_ref.get(&self.input.pads[pad].reference).copied();
            if (moved.contains(&k) || target.map(|t| moved.contains(&t)).unwrap_or(false)) && !self.near_ok(k, poses) {
                return false;
            }
        }
        if self.input.keepouts.iter().any(|z| z.no_tracks) {
            let kos = self.track_keepouts(poses);
            for &k in moved {
                if !self.pads_clear(k, poses, &kos) {
                    return false;
                }
            }
            let mine: Vec<(u32, Vec<P>, Option<usize>)> = kos.iter().filter(|z| z.2.map(|o| moved.contains(&o)).unwrap_or(false)).cloned().collect();
            if !mine.is_empty() && !(0..n).all(|o| self.pinned(o) || moved.contains(&o) || self.pads_clear(o, poses, &mine)) {
                return false;
            }
        }
        true
    }

    /// Anneal from a legal placement: `moves` tries, each a part (or group)
    /// shifted, turned or swapped with another, kept only while legal, taken
    /// by the Metropolis rule on the score. Returns the best seen and its score.
    pub fn anneal(&self, scorer: &Scorer, start: &[Pose], w: f64, h: f64, moves: usize, seed: u64) -> (Vec<Pose>, f64) {
        let f = self.frame(w, h);
        let n = start.len();
        let mut rng = Rng(seed);
        // units: each group once (by its first part), every other part that may move
        let units: Vec<usize> = (0..n).filter(|&k| match self.kind[k] {
            Kind::Follow => self.slide_axis[k].is_some_and(|a| self.slide_lead[a] == Some(k)),
            Kind::Fixed | Kind::Corner => false,
            Kind::Group(g) => self.groups[g][0] == k,
            _ => true,
        }).collect();
        let singles: Vec<usize> = units.iter().copied().filter(|&k| self.kind[k] == Kind::Free).collect();
        if units.is_empty() {
            return (start.to_vec(), scorer.cost(&scorer.terms(start)));
        }
        let mut cur = start.to_vec();
        let mut cost = scorer.cost(&scorer.terms(&cur));
        let (mut best, mut best_cost) = (cur.clone(), cost);
        let diag = (w * w + h * h).sqrt();
        // the starting temperature: the mean rise of a few random legal moves
        let mut t0 = 0.0;
        let mut seen = 0;
        let mut probe_rng = Rng(seed ^ 0x5151);
        for _ in 0..200 {
            if let Some((next, _)) = self.step(&cur, &units, &singles, diag * 0.3, &f, &mut probe_rng) {
                let d = scorer.cost(&scorer.terms(&next)) - cost;
                if d > 0.0 {
                    t0 += d;
                    seen += 1;
                }
            }
        }
        let t0 = if seen > 0 { t0 / seen as f64 } else { 1.0 };
        let t_end = t0 * 1e-3;
        for m in 0..moves {
            let frac = m as f64 / moves.max(1) as f64;
            let temp = t0 * (t_end / t0).powf(frac);
            let reach = (diag * 0.3 * (1.0 - frac)).max(0.2);
            let Some((next, _)) = self.step(&cur, &units, &singles, reach, &f, &mut rng) else { continue };
            let c = scorer.cost(&scorer.terms(&next));
            if c <= cost || rng.unit() < ((cost - c) / temp).exp() {
                cur = next;
                cost = c;
                if cost < best_cost {
                    best = cur.clone();
                    best_cost = cost;
                }
            }
        }
        (best, best_cost)
    }

    /// One random legal move, or none if the one tried was not legal.
    fn step(&self, cur: &[Pose], units: &[usize], singles: &[usize], reach: f64, f: &[f64; 4], rng: &mut Rng) -> Option<(Vec<Pose>, Vec<usize>)> {
        let mut next = cur.to_vec();
        let roll = rng.unit();
        let k = units[rng.pick(units.len())];
        let moved: Vec<usize> = if roll < 0.15 && self.kind[k] == Kind::Free && self.rotations[k].len() > 1 {
            next[k].rot = self.rotations[k][rng.pick(self.rotations[k].len())];
            if next[k].rot == cur[k].rot {
                return None;
            }
            vec![k]
        } else if roll < 0.3 && singles.len() >= 2 && self.kind[k] == Kind::Free {
            let o = singles[rng.pick(singles.len())];
            if o == k {
                return None;
            }
            // swap where the two stand (their courtyards' centres)
            let (ck, co) = (centre(&self.court_box(k, cur[k])), centre(&self.court_box(o, cur[o])));
            next[k].at = [cur[k].at[0] + co[0] - ck[0], cur[k].at[1] + co[1] - ck[1]];
            next[o].at = [cur[o].at[0] + ck[0] - co[0], cur[o].at[1] + ck[1] - co[1]];
            vec![k, o]
        } else if matches!(self.kind[k], Kind::Facing(_)) && roll < 0.4 {
            // a facing part to another edge, turned to face out there, somewhere along it
            let edges = [Side::Top, Side::Bottom, Side::Left, Side::Right];
            // (the one edge the intent names for it, where it names one)
            let e = match self.facing_on[k] {
                Some(e) => e,
                None => edges[rng.pick(4)],
            };
            let b = self.body(f);
            let along = [rng.range(b[0], b[2]), rng.range(b[1], b[3])];
            next[k] = self.facing_pose(k, e, along, f);
            if next[k] == cur[k] {
                return None;
            }
            vec![k]
        } else {
            let (mut dx, mut dy) = (rng.range(-reach, reach), rng.range(-reach, reach));
            match self.edge_side(k, cur[k]) {
                Some(Side::Top) | Some(Side::Bottom) => dy = 0.0,
                Some(Side::Left) | Some(Side::Right) => dx = 0.0,
                None => {}
            }
            match self.kind[k] {
                Kind::Follow if self.slide_axis[k] == Some(0) => dy = 0.0,
                Kind::Follow => dx = 0.0,
                _ => {}
            }
            let unit = self.unit_of(k);
            for &m in &unit {
                next[m].at = [cur[m].at[0] + dx, cur[m].at[1] + dy];
            }
            unit
        };
        if self.legal_after(&next, &moved, f) {
            Some((next, moved))
        } else {
            None
        }
    }
}
