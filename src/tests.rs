//! Scenario tests: small boards routed end to end, then checked the way a
//! DRC would (every track clear of every other net's copper).

use crate::geom::{Shape, P};
use crate::model::*;
use crate::{run, setup};
use serde_json::{json, Value};

const CLEARANCE: f64 = 0.2;

/// A copper rectangle on one layer; `net` None = an obstacle with no net.
fn pad(net: Option<usize>, layer: usize, cx: f64, cy: f64, w: f64, h: f64) -> Value {
    let (x0, y0, x1, y1) = (cx - w / 2.0, cy - h / 2.0, cx + w / 2.0, cy + h / 2.0);
    json!({"net": net, "polys": {layer.to_string(): [[x0, y0], [x1, y0], [x1, y1], [x0, y1]]}, "drill": null, "at": [cx, cy]})
}

/// A 20 x 10 mm two-layer board with these nets (all in one class with
/// the given track width), pads, keep-outs and zones.
fn board(nets: &[(&str, bool)], track: f64, pads: Vec<Value>, keepouts: Vec<Value>, zones: Vec<Value>) -> Board {
    let nets: Vec<Value> = nets.iter().map(|(name, pour)| json!({"name": name, "class": "Default", "pour": pour})).collect();
    serde_json::from_value(json!({
        "layers": 2,
        "outline": [[[0.0, 0.0], [20.0, 0.0], [20.0, 10.0], [0.0, 10.0]]],
        "edge_clearance": 0.3, "hole_clearance": 0.25, "hole_to_hole": 0.25, "min_track": 0.2,
        "classes": {"Default": {"track": track, "clearance": CLEARANCE, "via_d": 0.8, "via_drill": 0.4}},
        "nets": nets, "pads": pads, "tracks": [], "vias": [], "keepouts": keepouts, "zones": zones,
    }))
    .expect("board")
}

fn route(board: &Board) -> Output {
    let out = run::route(board, setup::options(&[], board));
    // (every fill island counted as unreached is listed with where it is)
    assert_eq!(out.islands.len(), out.unstitched_islands, "islands listed and islands counted");
    out
}

/// The smallest gap between any routed track or via and copper of another
/// net: other nets' tracks and vias, and every pad not on the track's net.
fn smallest_gap(board: &Board, out: &Output) -> f64 {
    let mut shapes: Vec<(Option<&str>, Option<usize>, Shape)> = Vec::new(); // net, layer (None = all), shape
    for p in &board.pads {
        for (l, poly) in &p.polys {
            shapes.push((p.net.map(|i| board.nets[i].name.as_str()), Some(l.parse().unwrap()), Shape::Poly(poly.clone())));
        }
    }
    for t in &out.tracks {
        shapes.push((Some(t.net.as_str()), Some(t.layer), Shape::Seg(t.a, t.b, t.w / 2.0)));
    }
    for v in &out.vias {
        for layer in v.layers[0]..=v.layers[1] {
            shapes.push((Some(v.net.as_str()), Some(layer), Shape::Circle(v.p, v.d / 2.0)));
        }
    }
    let mut gap = f64::MAX;
    let mut probe = |net: &str, layer: Option<usize>, p: P, half: f64| {
        for (other, l, shape) in &shapes {
            if *other == Some(net) || (layer.is_some() && l.is_some() && layer != *l) {
                continue;
            }
            gap = gap.min(shape.dist(p) - half);
        }
    };
    for t in &out.tracks {
        let len = ((t.b[0] - t.a[0]).powi(2) + (t.b[1] - t.a[1]).powi(2)).sqrt();
        let steps = (len / 0.02).ceil().max(1.0) as usize;
        for k in 0..=steps {
            let f = k as f64 / steps as f64;
            probe(&t.net, Some(t.layer), [t.a[0] + f * (t.b[0] - t.a[0]), t.a[1] + f * (t.b[1] - t.a[1])], t.w / 2.0);
        }
    }
    for v in &out.vias {
        for layer in v.layers[0]..=v.layers[1] {
            probe(&v.net, Some(layer), v.p, v.d / 2.0);
        }
    }
    gap
}

/// The smallest gap between the holes of any two routed vias, whatever
/// their nets (KiCad's hole-to-hole rule holds inside a net too).
fn closest_holes(out: &Output) -> f64 {
    let mut gap = f64::MAX;
    for (k, a) in out.vias.iter().enumerate() {
        for b in &out.vias[k + 1..] {
            let d = ((a.p[0] - b.p[0]).powi(2) + (a.p[1] - b.p[1]).powi(2)).sqrt();
            gap = gap.min(d - a.drill / 2.0 - b.drill / 2.0);
        }
    }
    gap
}

fn length(out: &Output, net: &str) -> f64 {
    out.tracks.iter().filter(|t| t.net == net).map(|t| ((t.b[0] - t.a[0]).powi(2) + (t.b[1] - t.a[1]).powi(2)).sqrt()).sum()
}

/// What a scenario expects of its result, beyond "everything connected and
/// nothing closer than the clearance".
struct Expect {
    vias: std::ops::RangeInclusive<usize>,
    necks: std::ops::RangeInclusive<usize>,
    /// Longest the first net's tracks may be, mm.
    max_length: f64,
}

#[test]
fn signals_route_clear_of_everything() {
    let a = |x: f64, y: f64| pad(Some(0), 0, x, y, 1.0, 1.0);
    let b = |x: f64, y: f64| pad(Some(1), 0, x, y, 1.0, 1.0);
    let wall = |layer: usize| pad(None, layer, 10.0, 5.0, 1.0, 9.0);
    let keepout = json!({"layers": [0, 1], "poly": [[8.0, 0.0], [12.0, 0.0], [12.0, 7.0], [8.0, 7.0]], "no_tracks": true, "no_vias": true});
    // name, nets, class track width, pads, keep-outs, expectation
    let rows: Vec<(&str, Vec<(&str, bool)>, f64, Vec<Value>, Vec<Value>, Expect)> = vec![
        ("straight shot", vec![("A", false)], 0.25, vec![a(4.0, 5.0), a(16.0, 5.0)], vec![], Expect { vias: 0..=0, necks: 0..=0, max_length: 12.5 }),
        ("around a wall on the front", vec![("A", false)], 0.25, vec![a(4.0, 5.0), a(16.0, 5.0), pad(None, 0, 10.0, 4.0, 1.0, 6.0)], vec![], Expect { vias: 0..=0, necks: 0..=0, max_length: 16.0 }),
        ("under a wall that spans the front", vec![("A", false)], 0.25, vec![a(4.0, 5.0), a(16.0, 5.0), wall(0)], vec![], Expect { vias: 2..=2, necks: 0..=0, max_length: 13.5 }),
        ("around a keep-out on both layers", vec![("A", false)], 0.25, vec![a(4.0, 5.0), a(16.0, 5.0)], vec![keepout], Expect { vias: 0..=0, necks: 0..=0, max_length: 17.0 }),
        ("two nets that cross", vec![("A", false), ("B", false)], 0.25, vec![a(4.0, 5.0), a(16.0, 5.0), b(10.0, 1.5), b(10.0, 8.5)], vec![], Expect { vias: 0..=2, necks: 0..=0, max_length: 16.0 }),
        (
            "a wide track necks into a pad between neighbours",
            vec![("A", false), ("B", false)],
            1.0,
            vec![pad(Some(0), 0, 4.0, 5.0, 0.4, 1.0), pad(Some(0), 0, 16.0, 5.0, 1.5, 1.5), pad(Some(1), 0, 3.3, 5.0, 0.4, 1.0), pad(Some(1), 0, 4.7, 5.0, 0.4, 1.0), pad(Some(1), 0, 4.0, 2.0, 2.0, 0.6)],
            vec![],
            Expect { vias: 0..=4, necks: 1..=2, max_length: 40.0 },
        ),
        (
            // the pad sits between two neighbours at 0.5 mm pitch and a quarter cell off the
            // grid: a 0.3 mm track fits only if it leaves dead centre, which no grid cell is
            "a full-width track leaves an off-grid fine-pitch pad through its exact entry",
            vec![("A", false)],
            0.3,
            vec![pad(Some(0), 0, 4.0125, 5.0, 0.25, 1.0), pad(Some(0), 0, 16.0, 5.0, 1.5, 1.5), pad(None, 0, 3.5125, 5.0, 0.25, 1.0), pad(None, 0, 4.5125, 5.0, 0.25, 1.0)],
            vec![],
            Expect { vias: 0..=0, necks: 0..=0, max_length: 14.5 },
        ),
    ];
    for (name, nets, track, pads, keepouts, want) in rows {
        let board = board(&nets, track, pads, keepouts, vec![]);
        let out = route(&board);
        assert!(out.failed.is_empty(), "{name}: unconnected {:?}", out.failed);
        assert!(out.narrowed.is_empty(), "{name}: narrowed away from pads {:?}", out.narrowed);
        let gap = smallest_gap(&board, &out);
        assert!(gap >= CLEARANCE - 1e-6, "{name}: copper {gap:.3} mm from another net");
        assert!(want.vias.contains(&out.vias.len()), "{name}: {} vias", out.vias.len());
        assert!(closest_holes(&out) >= 0.25 - 1e-6, "{name}: two via holes {:.3} mm apart", closest_holes(&out));
        let necks: Vec<String> = out.necks.iter().map(|k| format!("{} {:.2} mm at {}", k.net, k.mm, k.width)).collect();
        assert!(want.necks.contains(&out.necks.len()), "{name}: necks {necks:?}");
        assert!(length(&out, "A") <= want.max_length, "{name}: A is {:.1} mm long", length(&out, "A"));
        for k in &board.keepouts {
            for t in &out.tracks {
                let mid = [(t.a[0] + t.b[0]) / 2.0, (t.a[1] + t.b[1]) / 2.0];
                assert!(!crate::geom::in_poly(mid, &k.poly), "{name}: a track runs through the keep-out");
            }
        }
    }
}

#[test]
fn a_pour_cut_in_two_is_stitched_back() {
    // S runs edge to edge across the front and cuts the front ground pour in
    // two; each half holds a ground pad; the back pour is whole.
    let zone = |layer: usize| json!({"net": 1, "layer": layer, "clearance": 0.2, "min_thickness": 0.2, "pad_connection": "full"});
    let pads = vec![pad(Some(0), 0, 0.9, 5.0, 1.0, 1.0), pad(Some(0), 0, 19.1, 5.0, 1.0, 1.0), pad(Some(1), 0, 10.0, 2.0, 1.0, 1.0), pad(Some(1), 0, 10.0, 8.0, 1.0, 1.0)];
    let board = board(&[("S", false), ("GND", true)], 0.25, pads, vec![], vec![zone(0), zone(1)]);
    let out = route(&board);
    assert!(out.failed.is_empty(), "unconnected {:?}", out.failed);
    assert!(out.split_pours.is_empty(), "pours left split {:?}", out.split_pours);
    assert!(out.stitches >= 2, "{} stitch vias: each half of the front pour needs one onto the back", out.stitches);
    assert!(out.vias.iter().all(|v| v.net == "GND"), "the signal should not need a via");
    assert!(smallest_gap(&board, &out) >= CLEARANCE - 1e-6);
}

#[test]
fn the_same_board_routes_the_same_way_twice() {
    let pads = vec![pad(Some(0), 0, 4.0, 5.0, 1.0, 1.0), pad(Some(0), 0, 16.0, 5.0, 1.0, 1.0), pad(Some(1), 0, 10.0, 1.5, 1.0, 1.0), pad(Some(1), 0, 10.0, 8.5, 1.0, 1.0)];
    let board = board(&[("A", false), ("B", false)], 0.25, pads, vec![], vec![]);
    let (one, two) = (route(&board), route(&board));
    let key = |o: &Output| o.tracks.iter().map(|t| (t.net.clone(), t.layer, t.a, t.b)).collect::<Vec<_>>();
    assert_eq!(key(&one), key(&two));
    // and read back from its own JSON to the last bit, coordinates that are not
    // short decimals included (a placed part's pads: the placement search judges
    // a board in memory, the final routing reads it from a file)
    let mut odd = board.clone();
    for p in &mut odd.pads {
        for poly in p.polys.values_mut() {
            for q in poly.iter_mut() {
                *q = [q[0] * 1.000_000_1 + 1e-7 / 3.0, q[1] * 0.999_999_9 + 1e-7 / 7.0];
            }
        }
    }
    let back: Board = serde_json::from_str(&serde_json::to_string(&odd).unwrap()).unwrap();
    let same = |a: &Board, b: &Board| a.pads.iter().zip(&b.pads).all(|(p, q)| p.polys.iter().all(|(l, poly)| q.polys.get(l).map(|o| o.iter().zip(poly).all(|(x, y)| x[0].to_bits() == y[0].to_bits() && x[1].to_bits() == y[1].to_bits())).unwrap_or(false)));
    assert!(same(&odd, &back), "a coordinate changed in the JSON round trip");
    assert_eq!(key(&route(&odd)), key(&route(&back)));
}

#[test]
fn a_rule_that_asks_more_room_around_one_pad_is_kept() {
    // the same detour twice: a bare obstacle, then the obstacle with a rule
    // asking 0.6 mm from any track (as a custom rule in the board's rule
    // file would, through the export)
    let wide_berth = json!({"clr": {"track": [0.6], "via": [0.6], "zone": [0.6]}, "hole": {"track": [0.25], "via": [0.25], "zone": [0.25]}, "h2h": [0.25]});
    for (rules, least) in [(Value::Null, CLEARANCE), (wide_berth, 0.6)] {
        let mut obstacle = pad(None, 0, 10.0, 4.0, 1.0, 6.0);
        obstacle["rules"] = rules;
        let pads = vec![pad(Some(0), 0, 4.0, 5.0, 1.0, 1.0), pad(Some(0), 0, 16.0, 5.0, 1.0, 1.0), obstacle];
        let board = board(&[("A", false)], 0.25, pads, vec![], vec![]);
        let out = route(&board);
        assert!(out.failed.is_empty());
        let wall = Shape::Poly(board.pads[2].polys["0"].clone());
        let nearest = out.tracks.iter().filter(|t| t.layer == 0).map(|t| (0..=100).map(|k| wall.dist([t.a[0] + (t.b[0] - t.a[0]) * k as f64 / 100.0, t.a[1] + (t.b[1] - t.a[1]) * k as f64 / 100.0]) - t.w / 2.0).fold(f64::MAX, f64::min)).fold(f64::MAX, f64::min);
        assert!(nearest >= least - 1e-6, "track {nearest:.3} mm from the obstacle, rule asks {least}");
        // and it does not just stay far away: the plain case hugs closer than the rule would allow
        if least == CLEARANCE {
            assert!(nearest < 0.6, "the plain detour should pass closer than 0.6 mm, got {nearest:.3}");
        }
    }
}

#[test]
fn a_blind_via_is_used_only_when_allowed() {
    // four layers. A's pads are on the front and on the first inner layer;
    // the two layers below carry solid copper of no net, so a through via has
    // nowhere to land. Only a via from the front to the first inner layer fits.
    let pads = vec![pad(Some(0), 0, 4.0, 5.0, 1.0, 1.0), pad(Some(0), 1, 16.0, 5.0, 1.0, 1.0), pad(None, 2, 10.0, 5.0, 19.0, 9.0), pad(None, 3, 10.0, 5.0, 19.0, 9.0)];
    let make = || {
        let b = board(&[("A", false)], 0.25, pads.clone(), vec![], vec![]);
        // the helper builds two layers; this board has four
        Board { layers: 4, ..b }
    };
    // via kinds allowed, does it route, the layers its via joins
    let rows: [(&[&str], bool, [usize; 2]); 2] = [(&[], false, [0, 0]), (&["--via-spans", "0-1"], true, [0, 1])];
    for (args, routes, layers) in rows {
        let b = make();
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let out = run::route(&b, setup::options(&args, &b));
        assert_eq!(out.failed.is_empty(), routes, "via kinds {args:?}: unconnected {:?}", out.failed);
        if routes {
            assert_eq!(out.vias.len(), 1, "via kinds {args:?}");
            assert_eq!(out.vias[0].layers, layers, "via kinds {args:?}");
            assert!(smallest_gap(&b, &out) >= CLEARANCE - 1e-6);
        }
    }
}

#[test]
fn a_net_with_a_length_rule_is_meandered_up_to_it() {
    // a 12 mm straight shot; walls above and below at `room` mm leave more or less space
    let rows: [(&str, f64, f64, bool); 3] = [
        // name, shortest allowed, room either side of the track, can it be met
        ("plenty of room", 20.0, 4.0, true),
        ("a long way to go", 45.0, 4.0, true),
        ("walled in", 20.0, 0.6, false),
    ];
    for (name, want, room, can) in rows {
        let wall = |y: f64| pad(None, 0, 10.0, y, 14.0, 0.2);
        let pads = vec![pad(Some(0), 0, 4.0, 5.0, 1.0, 1.0), pad(Some(0), 0, 16.0, 5.0, 1.0, 1.0), wall(5.0 - room), wall(5.0 + room)];
        let mut b = board(&[("A", false)], 0.25, pads, vec![], vec![]);
        b.nets[0].length_min = Some(want);
        let out = route(&b);
        assert!(out.failed.is_empty(), "{name}");
        let got = out.lengths[0].mm;
        assert!((got - length(&out, "A")).abs() < 1e-6, "{name}: the report says {got}, the tracks add up to {}", length(&out, "A"));
        if can {
            assert!(got >= want && got < want + 0.3, "{name}: {got:.2} mm for a rule of at least {want}");
        } else {
            assert!(got < want, "{name}: {got:.2} mm should not have fitted");
        }
        let gap = smallest_gap(&b, &out);
        assert!(gap >= CLEARANCE - 1e-6, "{name}: copper {gap:.3} mm from another net");
    }
}

#[test]
fn a_differential_pair_runs_side_by_side_and_within_its_skew() {
    // two nets whose pads sit 2 mm apart at either end of the board; one pitch is 0.45 mm
    let pads = vec![pad(Some(0), 0, 3.0, 4.0, 0.6, 0.6), pad(Some(0), 0, 17.0, 4.0, 0.6, 0.6), pad(Some(1), 0, 3.0, 6.0, 0.6, 0.6), pad(Some(1), 0, 17.0, 6.0, 0.6, 0.6)];
    // what the pair is told, the least and most of it that runs side by side, the most skew allowed
    let rows: [(&str, &[&str], f64, f64, Option<f64>); 4] = [
        ("routed as one", &["--couple", "1"], 0.9, 1.0, None),
        ("the second drawn beside the first", &[], 0.7, 1.0, None),
        ("left alone (a cell beside the partner costs the same as any)", &["--pair-gain", "1"], 0.0, 0.1, None),
        ("routed as one and matched in length", &["--couple", "1"], 0.5, 1.0, Some(0.2)),
    ];
    for (name, args, least, most, skew) in rows {
        let mut b = board(&[("D+", false), ("D-", false)], 0.25, pads.clone(), vec![], vec![]);
        b.pairs = vec![[0, 1]];
        b.nets[0].skew_max = skew;
        b.nets[1].skew_max = skew;
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let out = run::route(&b, setup::options(&args, &b));
        assert!(out.failed.is_empty(), "{name}");
        let pair = &out.pairs[0];
        assert!(pair.side_by_side >= least && pair.side_by_side <= most, "{name}: {:.0} % side by side", pair.side_by_side * 100.0);
        if let Some(skew) = skew {
            assert!(pair.skew_mm <= skew + 1e-6, "{name}: lengths {:.2} mm apart, rule {skew}", pair.skew_mm);
        }
        let gap = smallest_gap(&b, &out);
        assert!(gap >= CLEARANCE - 1e-6, "{name}: copper {gap:.3} mm from another net");
    }
}

#[test]
fn a_rule_that_depends_on_where_the_track_is() {
    // An obstacle in the middle of the board. A rule (as the export would have
    // worked it out) asks 1.0 mm from it for a track inside the area that covers
    // the upper half of the board, and the usual 0.2 mm elsewhere. Lists run
    // class, layer, place; place 0 = clear of the area, 1 = in it, 2 = on its edge.
    let area = vec![[0.0, 0.0], [20.0, 0.0], [20.0, 5.0], [0.0, 5.0]];
    let by_place = |outside: f64, inside: f64| vec![outside, inside, inside, outside, inside, inside];
    let rules = json!({"clr": {"track": by_place(0.2, 1.0), "via": by_place(0.2, 1.0), "zone": by_place(0.2, 1.0)},
                       "hole": {"track": by_place(0.25, 0.25), "via": by_place(0.25, 0.25), "zone": by_place(0.25, 0.25)}, "h2h": by_place(0.25, 0.25)});
    // name, where the wall that closes one side ends (y; the area is y < 5), the room the track must leave
    let rows: [(&str, f64, f64); 2] = [("the upper side walled off: it passes below, outside the area", 1.5, 0.2), ("the lower side walled off: it passes above, through the area", 8.5, 1.0)];
    for (name, wall_y, room) in rows {
        let mut obstacle = pad(None, 0, 10.0, 5.0, 1.0, 1.0);
        obstacle["rules"] = rules.clone();
        // a wall from the obstacle towards one edge of the board closes that side, on both layers
        let wall = |layer: usize| pad(None, layer, 10.0, (wall_y + 5.0) / 2.0 + if wall_y > 5.0 { 0.75 } else { -0.75 }, 0.4, (wall_y - 5.0).abs() + 1.5);
        let pads = vec![pad(Some(0), 0, 4.0, 5.0, 1.0, 1.0), pad(Some(0), 0, 16.0, 5.0, 1.0, 1.0), obstacle, wall(0), wall(1)];
        let mut b = board(&[("A", false)], 0.25, pads, vec![], vec![]);
        b.rule_layers = 2;
        b.rule_places = 3;
        b.regions = vec![serde_json::from_value(json!({"enclosed": false, "polys": {"0": [area], "1": [area]}})).unwrap()];
        let out = route(&b);
        assert!(out.failed.is_empty(), "{name}: unconnected");
        let obstacle = Shape::Poly(b.pads[2].polys["0"].clone());
        let nearest = out.tracks.iter().filter(|t| t.layer == 0).map(|t| (0..=200).map(|k| obstacle.dist([t.a[0] + (t.b[0] - t.a[0]) * k as f64 / 200.0, t.a[1] + (t.b[1] - t.a[1]) * k as f64 / 200.0]) - t.w / 2.0).fold(f64::MAX, f64::min)).fold(f64::MAX, f64::min);
        assert!(nearest >= room - 1e-6, "{name}: track {nearest:.3} mm from the obstacle, the rule asks {room}");
        assert!(nearest < room + 0.5, "{name}: {nearest:.3} mm is further than the rule would explain");
        // no single track lies partly in the area and partly well clear of it
        for t in &out.tracks {
            let (ya, yb) = (t.a[1].min(t.b[1]), t.a[1].max(t.b[1]));
            assert!(!(ya < 4.5 && yb > 5.5), "{name}: one track runs from y {ya} to {yb}, across the area's edge");
        }
    }
}

#[test]
fn priorities_ignored_nets_and_preferred_directions() {
    // A runs left to right, B top to bottom: they cross in the middle
    let pads = || vec![pad(Some(0), 0, 4.0, 5.0, 1.0, 1.0), pad(Some(0), 0, 16.0, 5.0, 1.0, 1.0), pad(Some(1), 0, 10.0, 1.5, 1.0, 1.0), pad(Some(1), 0, 10.0, 8.5, 1.0, 1.0)];
    let run = |args: &[&str]| {
        let b = board(&[("A", false), ("B", false)], 0.25, pads(), vec![], vec![]);
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let out = run::route(&b, setup::options(&args, &b));
        assert!(out.failed.is_empty(), "{args:?}: unconnected {:?}", out.failed);
        assert!(smallest_gap(&b, &out) >= CLEARANCE - 1e-6, "{args:?}");
        out
    };
    let vias_of = |out: &Output, net: &str| out.vias.iter().filter(|v| v.net == net).count();
    let on_back = |out: &Output, net: &str| out.tracks.iter().filter(|t| t.net == net && t.layer == 1).map(|t| ((t.b[0] - t.a[0]).powi(2) + (t.b[1] - t.a[1]).powi(2)).sqrt()).sum::<f64>();

    // the net named as priority keeps the straight line; the other one gives way
    for (first, other, straight) in [("A", "B", 11.0), ("B", "A", 6.0)] {
        let out = run(&["--priority", first]);
        assert!(length(&out, first) <= straight + 0.2 && vias_of(&out, first) == 0, "priority {first}: {:.1} mm, {} vias", length(&out, first), vias_of(&out, first));
        let others_straight = if other == "A" { 11.0 } else { 6.0 };
        assert!(vias_of(&out, other) > 0 || length(&out, other) > others_straight + 0.2, "priority {first}: {other} did not give way");
    }

    // an ignored net is left alone and is nobody's failure
    let out = run(&["--ignore", "B"]);
    assert_eq!(out.skipped, vec!["B".to_string()]);
    assert!(out.tracks.iter().all(|t| t.net == "A"));

    // front layer for runs along x, back for runs along y: B's vertical run moves to the back
    let plain = run(&["--ignore", "A"]);
    assert!(vias_of(&plain, "B") == 0 && on_back(&plain, "B") == 0.0, "with no preference B stays on the front");
    let steered = run(&["--ignore", "A", "--directions", "h,v", "--against-cost", "8"]);
    assert!(vias_of(&steered, "B") == 2 && on_back(&steered, "B") > 4.0, "B: {} vias, {:.1} mm on the back", vias_of(&steered, "B"), on_back(&steered, "B"));
}

#[test]
fn a_via_count_rule_limits_the_vias_a_net_takes() {
    // A wall across the whole front layer: the net has to go round the back, two vias.
    // the most vias the rule allows (None = no rule), is it routed, vias used
    let rows: [(Option<usize>, bool, usize); 3] = [(None, true, 2), (Some(2), true, 2), (Some(1), false, 0)];
    for (max, routed, vias) in rows {
        let pads = vec![pad(Some(0), 0, 4.0, 5.0, 1.0, 1.0), pad(Some(0), 0, 16.0, 5.0, 1.0, 1.0), pad(None, 0, 10.0, 5.0, 1.0, 10.0)];
        let mut b = board(&[("A", false)], 0.25, pads, vec![], vec![]);
        b.nets[0].via_max = max;
        let out = route(&b);
        assert_eq!(out.failed.is_empty(), routed, "at most {max:?} vias: routed?");
        assert_eq!(out.vias.len(), vias, "at most {max:?} vias: vias used");
    }
}

#[test]
fn a_track_takes_the_width_a_rule_sets_where_it_is() {
    // The upper half of the board is an area where a rule asks for 0.15 mm
    // track (at most 0.16); elsewhere the class's 0.25. Net A lies in the
    // area, net B outside it. Size lists run layer, then place (0 = clear of
    // the area, 1 = in it, 2 = on its edge, where the narrow width suits both).
    let area = vec![[0.0, 0.0], [20.0, 0.0], [20.0, 5.0], [0.0, 5.0]];
    let pads = vec![pad(Some(0), 0, 4.0, 2.0, 1.0, 1.0), pad(Some(0), 0, 16.0, 2.0, 1.0, 1.0), pad(Some(1), 0, 4.0, 8.0, 1.0, 1.0), pad(Some(1), 0, 16.0, 8.0, 1.0, 1.0)];
    let mut b = board(&[("A", false), ("B", false)], 0.25, pads, vec![], vec![]);
    b.rule_layers = 2;
    b.rule_places = 3;
    b.regions = vec![serde_json::from_value(json!({"enclosed": false, "polys": {"0": [area], "1": [area]}})).unwrap()];
    let twice = |v: [f64; 3]| [v, v].concat();
    b.sizes.insert("Default".into(), Sizes { pair_gap: vec![], track: twice([0.25, 0.15, 0.15]), min: twice([0.2, 0.1, 0.2]), max: twice([1e9, 0.16, 0.16]), via_d: twice([0.8; 3]), via_drill: twice([0.4; 3]) });
    let out = route(&b);
    assert!(out.failed.is_empty(), "unconnected: {:?}", out.failed);
    assert!(smallest_gap(&b, &out) >= CLEARANCE - 1e-6);
    for t in &out.tracks {
        let want = if t.net == "A" { 0.15 } else { 0.25 };
        assert!((t.w - want).abs() < 1e-9, "net {} has a {} mm track from {:?} to {:?}, wanted {want}", t.net, t.w, t.a, t.b);
    }
}

#[test]
fn a_thermal_pad_short_of_spokes_gets_a_track_into_its_pour() {
    // A ground pad on a thermal relief in a ground pour, with two of its four
    // spokes blocked by foreign copper. Asked for two spokes it is left alone;
    // asked for three it gets one track out between the spokes.
    for (need, tracks) in [(2, 0), (3, 1)] {
        let mut ground = pad(Some(0), 0, 10.0, 5.0, 1.0, 1.0);
        ground["zone_connection"] = json!("thermal");
        ground["spoke_angle"] = json!(0.0);
        ground["min_spokes"] = json!(need);
        let pads = vec![ground, pad(None, 0, 11.2, 5.0, 0.4, 0.4), pad(None, 0, 8.8, 5.0, 0.4, 0.4)];
        let zone = json!({"net": 0, "layer": 0, "clearance": 0.2, "min_thickness": 0.25, "pad_connection": "thermal", "thermal_gap": 0.5, "spoke_width": 0.5, "outline": []});
        let b = board(&[("GND", true)], 0.25, pads, vec![], vec![zone]);
        let out = route(&b);
        assert!(out.broken.is_empty(), "{need} spokes: {:?}", out.broken);
        assert_eq!(out.tracks.len(), tracks, "{need} spokes asked: tracks added");
        assert!(smallest_gap(&b, &out) >= CLEARANCE - 1e-6);
    }
}

#[test]
fn track_angles_are_measured_as_kicad_measures_them() {
    use crate::check::{track_angles, Line};
    // one pad at (10, 5): a meeting point inside it is not measured
    let b = board(&[("A", false)], 0.25, vec![pad(Some(0), 0, 10.0, 5.0, 1.0, 1.0)], vec![], vec![]);
    let line = |layer: usize, a: P, b: P| Line { net: 0, layer, a, b, ours: true };
    // what it shows, the two tracks, the angle expected (None = not measured)
    let rows: [(&str, Line, Line, Option<f64>); 8] = [
        ("a straight run", line(0, [0.0, 0.0], [2.0, 0.0]), line(0, [2.0, 0.0], [4.0, 0.0]), Some(180.0)),
        ("a square corner", line(0, [0.0, 0.0], [2.0, 0.0]), line(0, [2.0, 0.0], [2.0, 2.0]), Some(90.0)),
        ("a 45° turn", line(0, [0.0, 0.0], [2.0, 0.0]), line(0, [2.0, 0.0], [4.0, 2.0]), Some(135.0)),
        ("doubling back at 45°", line(0, [0.0, 0.0], [2.0, 0.0]), line(0, [2.0, 0.0], [0.0, 2.0]), Some(45.0)),
        ("a T, square", line(0, [0.0, 0.0], [4.0, 0.0]), line(0, [2.0, 0.0], [2.0, 2.0]), Some(90.0)),
        ("a T at 45°: the wide side counts 90° less", line(0, [0.0, 0.0], [4.0, 0.0]), line(0, [2.0, 0.0], [0.0, 2.0]), Some(45.0)),
        ("a corner inside a pad", line(0, [8.0, 5.0], [10.0, 5.0]), line(0, [10.0, 5.0], [10.0, 7.0]), None),
        ("tracks on two layers ending at one point", line(0, [0.0, 0.0], [2.0, 0.0]), line(1, [2.0, 0.0], [2.0, 2.0]), None),
    ];
    for (name, x, y, want) in rows {
        let got = track_angles(&b, &[x, y]);
        match want {
            None => assert!(got.is_empty(), "{name}: measured {:?}", got.first().map(|a| a.degrees)),
            Some(degrees) => {
                assert_eq!(got.len(), 1, "{name}: measured {} times", got.len());
                assert!((got[0].degrees - degrees).abs() < 1e-6, "{name}: {} degrees, expected {degrees}", got[0].degrees);
            }
        }
    }
}

#[test]
fn shape_rules_for_tracks_are_kept() {
    // Two pads set so that the shortest way has an acute or a square corner
    // and a short jog; the walls leave room to do better.
    // what the net's rules ask: (sharpest angle, shortest track, longest track)
    let rows: [(Option<f64>, Option<f64>, Option<f64>); 4] = [(None, None, None), (Some(90.0), None, None), (Some(100.0), Some(0.4), None), (None, Some(0.4), Some(3.0))];
    for (angle, least, most) in rows {
        let pads = vec![pad(Some(0), 0, 3.0, 2.03, 1.0, 1.0), pad(Some(0), 0, 16.0, 8.02, 1.0, 1.0), pad(None, 0, 9.0, 3.0, 1.0, 5.0), pad(None, 0, 12.0, 7.5, 1.0, 4.0)];
        let mut b = board(&[("A", false)], 0.25, pads, vec![], vec![]);
        b.nets[0].angle_min = angle;
        b.nets[0].segment_min = least;
        b.nets[0].segment_max = most;
        let out = route(&b);
        let asked = format!("angle {angle:?}, track length {least:?} to {most:?}");
        assert!(out.failed.is_empty(), "{asked}: unconnected");
        assert!(out.broken.is_empty(), "{asked}: {:?}", out.broken);
        assert!(smallest_gap(&b, &out) >= CLEARANCE - 1e-6, "{asked}: too close to other copper");
        for t in &out.tracks {
            let len = ((t.b[0] - t.a[0]).powi(2) + (t.b[1] - t.a[1]).powi(2)).sqrt();
            assert!(least.map(|m| len >= m - 1e-6).unwrap_or(true) && most.map(|m| len <= m + 1e-6).unwrap_or(true), "{asked}: a {len:.3} mm track");
        }
    }
}

#[test]
fn several_tries_at_once_give_the_same_answer_on_any_number_of_threads() {
    // the scenario board from the first test: a wall to go round, two nets
    let pads = vec![pad(Some(0), 0, 3.0, 3.0, 1.0, 1.0), pad(Some(0), 0, 17.0, 7.0, 1.0, 1.0), pad(Some(1), 0, 3.0, 7.0, 1.0, 1.0), pad(Some(1), 0, 17.0, 3.0, 1.0, 1.0), pad(None, 0, 10.0, 5.0, 1.0, 6.0)];
    let b = board(&[("A", false), ("B", false)], 0.25, pads, vec![], vec![]);
    let summary = |threads: usize| {
        let (out, best, _) = crate::tries::route(&b, &[], 6, threads);
        (best, out.tracks.iter().map(|t| format!("{} {} {:?} {:?} {}", t.net, t.layer, t.a, t.b, t.w)).collect::<Vec<_>>(), out.vias.len())
    };
    let one = summary(1);
    for threads in [2, 3, 6] {
        assert_eq!(summary(threads), one, "{threads} threads chose differently from one");
    }
    let (out, _, lines) = crate::tries::route(&b, &[], 6, 3);
    assert!(out.failed.is_empty());
    assert_eq!(lines.len(), 6);
    assert!(smallest_gap(&b, &out) >= CLEARANCE - 1e-6);
}

#[test]
fn a_track_necks_to_the_boards_own_minimum_and_no_further() {
    // a pad between neighbours at 0.4 mm pitch, 0.2 mm clearance: only a track of
    // 0.18 mm or less leaves it, and the board allows 0.15
    let pads = vec![pad(Some(0), 0, 4.0, 5.0, 0.2, 1.0), pad(Some(0), 0, 16.0, 5.0, 1.0, 1.0), pad(None, 0, 3.6, 5.0, 0.2, 1.0), pad(None, 0, 4.4, 5.0, 0.2, 1.0)];
    // options, whether it routes
    let rows: [(&[&str], bool); 2] = [(&[], true), (&["--min-width", "0.2"], false)];
    for (args, routes) in rows {
        let mut b = board(&[("A", false)], 0.25, pads.clone(), vec![], vec![]);
        b.min_track = 0.15;
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let out = run::route(&b, setup::options(&args, &b));
        assert_eq!(out.failed.is_empty(), routes, "{args:?}: unconnected {:?}", out.failed);
        if routes {
            assert!(out.tracks.iter().all(|t| t.w >= 0.15 - 1e-9), "{args:?}: a track under the board's minimum");
            assert!(out.necks.iter().any(|k| (k.width - 0.15).abs() < 1e-9), "{args:?}: no neck at 0.15 mm");
            let gap = smallest_gap(&b, &out);
            assert!(gap >= CLEARANCE - 1e-6, "{args:?}: copper {gap:.3} mm from another net");
        }
    }
}

#[test]
fn a_net_with_a_current_necks_only_at_pins_too_narrow_for_it() {
    use crate::constraints::Constraints;
    use crate::review::{carry, review};
    // 1.5 A wants 0.53 mm (IPC-2221, 10 deg C, 1 oz outer); the class is 0.6 mm
    let intent = Constraints::parse("[[current]]\nnets = [\"A\"]\namps = 1.5\n").expect("intent");
    let wall = |l: usize| vec![pad(None, l, 4.75, 2.275, 0.5, 4.55), pad(None, l, 4.75, 7.725, 0.5, 4.55)];
    // a wide pad with a 0.9 mm gap in a wall 0.95 mm beside it: a 0.25 mm neck
    // gets through, the current's 0.53 mm does not
    let beside_a_wide_pad = [vec![pad(Some(0), 0, 3.0, 5.0, 1.6, 3.5), pad(Some(0), 0, 17.0, 5.0, 1.6, 3.5)], wall(0), wall(1)].concat();
    // a 0.2 mm pin between neighbours at 0.4 mm pitch: only a neck leaves it
    let a_fine_pin = vec![pad(Some(0), 0, 4.0, 5.0, 0.2, 1.0), pad(Some(0), 0, 16.0, 5.0, 1.0, 1.0), pad(None, 0, 3.6, 5.0, 0.2, 1.0), pad(None, 0, 4.4, 5.0, 0.2, 1.0)];
    // (what, pads, with the current, routes)
    let rows = [
        ("beside a wide pad, no current given", beside_a_wide_pad.clone(), false, true),
        ("beside a wide pad, 1.5 A", beside_a_wide_pad, true, false),
        ("out of a fine pin, 1.5 A", a_fine_pin, true, true),
    ];
    for (what, pads, with_current, routes) in rows {
        let mut b = board(&[("A", false)], 0.6, pads, vec![], vec![]);
        b.min_track = 0.15;
        if with_current {
            carry(&mut b, &intent);
        }
        let out = route(&b);
        assert_eq!(out.failed.is_empty(), routes, "{what}: unconnected {:?}", out.failed);
        if routes && with_current {
            let checks = review(&b, &out, &intent);
            let current = checks.iter().find(|c| c.check == "current").expect("current check");
            assert_eq!(current.status, "pass", "{what}: a neck along the run");
        }
    }
}

#[test]
fn no_track_or_via_goes_under_an_opening_in_the_solder_mask() {
    // a logo opened in the mask across the straight way, on the front or the back
    let logo = vec![vec![[8.0, 1.5], [12.0, 1.5], [12.0, 8.5], [8.0, 8.5]]];
    for side in [0usize, 1] {
        let mut b = board(&[("A", false)], 0.25, vec![pad(Some(0), 0, 4.0, 5.0, 1.0, 1.0), pad(Some(0), 0, 16.0, 5.0, 1.0, 1.0)], vec![], vec![]);
        b.mask_openings = vec![MaskOpening { side, polys: logo.clone(), owner: None }];
        let out = route(&b);
        assert!(out.failed.is_empty(), "side {side}: unconnected");
        for t in out.tracks.iter().filter(|t| t.layer == side) {
            let seg = Shape::Seg(t.a, t.b, t.w / 2.0);
            let poly = Shape::Poly(logo[0].clone());
            let steps = 50;
            let inside = (0..=steps).any(|k| {
                let f = k as f64 / steps as f64;
                crate::geom::in_poly([t.a[0] + f * (t.b[0] - t.a[0]), t.a[1] + f * (t.b[1] - t.a[1])], &logo[0])
            });
            assert!(!inside && seg.dist([10.0, 5.0]) > 0.0 && poly.dist(t.a) > 0.0, "side {side}: a track under the opening");
        }
        for v in &out.vias {
            assert!(!crate::geom::in_poly(v.p, &logo[0]), "side {side}: a via under the opening");
        }
    }
}

#[test]
fn a_missing_connection_says_why_and_what_to_move() {
    // a named pad: footprint reference and number
    let named = |net: Option<usize>, layer: usize, cx: f64, cy: f64, w: f64, h: f64, r: &str, num: &str| {
        let mut v = pad(net, layer, cx, cy, w, h);
        v["ref"] = json!(r);
        v["num"] = json!(num);
        v
    };
    let no_vias = json!({"layers": [0, 1], "poly": [[0.0, 0.0], [20.0, 0.0], [20.0, 10.0], [0.0, 10.0]], "no_tracks": false, "no_vias": true});
    let no_back = json!({"layers": [1], "poly": [[0.0, 0.0], [20.0, 0.0], [20.0, 10.0], [0.0, 10.0]], "no_tracks": true, "no_vias": true});
    // J1.1 ringed by U2's pads 0.3 mm off: a 0.25 mm track and 0.2 mm either side do not fit
    let ring = vec![
        named(Some(1), 0, 5.0, 4.2, 2.0, 0.4, "U2", "1"),
        named(Some(1), 0, 5.0, 5.8, 2.0, 0.4, "U2", "2"),
        named(Some(1), 0, 4.2, 5.0, 0.4, 0.8, "U2", "3"),
        named(Some(1), 0, 5.8, 5.0, 0.4, 0.8, "U2", "4"),
    ];
    let mut boxed = vec![named(Some(0), 0, 5.0, 5.0, 0.6, 0.6, "J1", "1"), named(Some(0), 0, 15.0, 5.0, 0.6, 0.6, "J2", "1")];
    boxed.extend(ring);
    // B crosses the board top to bottom on the one layer A has, and A runs
    // edge to edge, so one of them cannot get round the other
    let crossed = vec![
        named(Some(0), 0, 0.9, 5.0, 0.6, 0.6, "J1", "1"),
        named(Some(0), 0, 19.1, 5.0, 0.6, 0.6, "J2", "1"),
        named(Some(1), 0, 10.0, 0.6, 0.6, 0.6, "J3", "1"),
        named(Some(1), 0, 10.0, 9.4, 0.6, 0.6, "J4", "1"),
    ];
    struct Want {
        cause: &'static str,
        net: &'static str,
        mover: Option<(&'static str, std::ops::RangeInclusive<f64>)>,
    }
    let rows = vec![
        ("a pad ringed by a part", boxed, vec![no_vias.clone()], Want { cause: "placement", net: "A", mover: Some(("U2", 0.35..=0.6)) }),
        ("a net across the way", crossed, vec![no_vias, no_back], Want { cause: "congestion", net: "", mover: None }),
    ];
    for (name, pads, keepouts, want) in rows {
        let b = board(&[("A", false), ("B", false)], 0.25, pads, keepouts, vec![]);
        let out = route(&b);
        let gaps: Vec<&Gap> = out.gaps.iter().filter(|g| want.net.is_empty() || g.net == want.net).collect();
        assert_eq!(gaps.len(), 1, "{name}: one gap explained, got {:?}", out.gaps.iter().map(|g| &g.why).collect::<Vec<_>>());
        let g = gaps[0];
        assert_eq!(g.cause, want.cause, "{name}: {}", g.why);
        assert!(!g.from.is_empty() && !g.to.is_empty(), "{name}: the pads on each side are named: {}", g.why);
        match &want.mover {
            Some((part, by)) => {
                assert!(g.hemmed_by.iter().any(|h| h == part), "{name}: {part} hems it in: {}", g.why);
                let m = g.moves.iter().find(|m| m.part == *part).unwrap_or_else(|| panic!("{name}: a move for {part}: {}", g.why));
                let len = (m.by[0] * m.by[0] + m.by[1] * m.by[1]).sqrt();
                assert!(by.contains(&len), "{name}: {part} moved {len:.2} mm: {}", g.why);
            }
            None => {
                let other = if g.net == "A" { "B" } else { "A" };
                assert!(g.through.iter().any(|t| t == other), "{name}: {other} is named in the way: {}", g.why);
            }
        }
    }
}

#[test]
fn the_plane_under_an_exposed_pad_is_kept_for_its_net() {
    let named = |net: Option<usize>, layer: usize, cx: f64, cy: f64, w: f64, h: f64, r: &str, num: &str| {
        let mut v = pad(net, layer, cx, cy, w, h);
        v["ref"] = json!(r);
        v["num"] = json!(num);
        v
    };
    // U1: a 3 mm exposed ground pad with a pin on each side; S joins the left
    // pin to the right one, and its shortest way runs under the pad on the back
    let pads = vec![
        named(Some(1), 0, 10.0, 5.0, 3.0, 3.0, "U1", "5"),
        named(Some(0), 0, 7.8, 5.0, 0.6, 0.4, "U1", "1"),
        named(Some(0), 0, 12.2, 5.0, 0.6, 0.4, "U1", "3"),
        named(None, 0, 10.0, 2.8, 0.4, 0.6, "U1", "2"),
        named(None, 0, 10.0, 7.2, 0.4, 0.6, "U1", "4"),
        // a capacitor's ground pad: two pads, nothing round it, not exposed
        named(Some(1), 0, 3.0, 5.0, 0.6, 0.6, "C1", "2"),
        named(Some(2), 0, 4.0, 5.0, 0.6, 0.6, "C1", "1"),
    ];
    let zone = json!({"net": 1, "layer": 1, "clearance": 0.2, "min_thickness": 0.2, "pad_connection": "full"});
    // the front is closed to tracks but for a window at each pin, so S goes
    // through to the back
    let closed = |x0: f64, y0: f64, x1: f64, y1: f64| json!({"layers": [0], "poly": [[x0, y0], [x1, y0], [x1, y1], [x0, y1]], "no_tracks": true, "no_vias": false});
    let front = vec![closed(0.0, 0.0, 20.0, 3.9), closed(0.0, 6.1, 20.0, 10.0), closed(0.0, 3.9, 5.0, 6.1), closed(15.0, 3.9, 20.0, 6.1)];
    let b = board(&[("S", false), ("GND", true), ("V", false)], 0.25, pads, front, vec![zone]);
    let exposed: Vec<String> = setup::exposed_pads(&b).iter().map(|(k, _)| format!("{}.{}", b.pads[*k].reference, b.pads[*k].num)).collect();
    assert_eq!(exposed, vec!["U1.5".to_string()], "only the part's middle pad is exposed");
    let under = |out: &Output| {
        let ep = Shape::Poly(b.pads[0].polys["0"].clone());
        out.tracks.iter().filter(|t| t.net == "S" && t.layer == 1).any(|t| {
            let steps = 50;
            (0..=steps).any(|k| {
                let f = k as f64 / steps as f64;
                ep.dist([t.a[0] + f * (t.b[0] - t.a[0]), t.a[1] + f * (t.b[1] - t.a[1])]) < t.w / 2.0
            })
        })
    };
    let rows: Vec<(&str, Vec<String>, Option<bool>)> = vec![("kept (--keep-under-pads 1)", vec!["--keep-under-pads".into(), "1".into()], Some(false)), ("not kept (the default)", vec![], Some(true))];
    for (name, args, goes_under) in rows {
        let out = run::route(&b, setup::options(&args, &b));
        assert!(out.failed.is_empty(), "{name}: unconnected {:?}", out.failed);
        if let Some(want) = goes_under {
            assert_eq!(under(&out), want, "{name}: does S run under the exposed pad on the back");
        }
        assert!(smallest_gap(&b, &out) >= CLEARANCE - 1e-6, "{name}");
    }
}

#[test]
fn placement_keeps_its_constraints_and_routes() {
    use crate::constraints::Constraints;
    use crate::place::Placer;
    // a footprint: two-pad parts on a 2 mm span, courtyards 0.5 mm round the pads
    let part = |r: &str, x: f64, y: f64, nets: [Option<usize>; 2]| -> (Value, Vec<Value>) {
        let mut pads = Vec::new();
        for (k, net) in nets.iter().enumerate() {
            let mut p = pad(*net, 0, x - 1.0 + 2.0 * k as f64, y, 0.8, 0.8);
            p["ref"] = json!(r);
            p["num"] = json!((k + 1).to_string());
            pads.push(p);
        }
        let fp = json!({"ref": r, "at": [x, y], "rot": 0.0, "side": 0, "courtyard": [[[x - 1.9, y - 0.9], [x + 1.9, y - 0.9], [x + 1.9, y + 0.9], [x - 1.9, y + 0.9]]]});
        (fp, pads)
    };
    // J1 on the bottom edge, U1 and C1 to place, R1 fixed in the top-left corner
    let parts = [part("J1", 10.0, 8.5, [Some(0), Some(1)]), part("U1", 4.0, 4.0, [Some(0), Some(1)]), part("C1", 16.0, 3.0, [Some(0), Some(2)]), part("R1", 3.0, 1.5, [Some(2), Some(1)])];
    let fps: Vec<Value> = parts.iter().map(|p| p.0.clone()).collect();
    let pads: Vec<Value> = parts.iter().flat_map(|p| p.1.clone()).collect();
    let mut b = board(&[("A", false), ("B", false), ("C", false)], 0.25, pads, vec![], vec![]);
    b.footprints = serde_json::from_value(json!(fps)).expect("footprints");
    let c = Constraints::parse(
        r#"
        [board]
        width = 16
        height = 10
        [[fixed]]
        parts = ["R1"]
        [[edge]]
        side = "bottom"
        parts = ["J1"]
        [[near]]
        part = "C1"
        to = "U1.1"
        within = 3.0
        "#,
    )
    .expect("constraints");
    let placer = Placer::new(&b, &c).expect("placer");
    let placed = placer.search(&c, 2, 4, 1).expect("placed");
    assert!(placed.complete, "routes complete at {} x {}", placed.w, placed.h);
    assert!(placer.legal(&placed.poses, placed.w, placed.h), "legal");
    assert_eq!((placed.w, placed.h), (16.0, 10.0));
    let near = placer.near_report(&placed.poses);
    assert!(near.iter().all(|n| n.2 <= n.3 + 1e-9), "C1 within reach of U1.1: {near:?}");
    let input = placer.input_poses();
    let k = |r: &str| (0..input.len()).find(|&k| placer.reference(k) == r).unwrap();
    assert_eq!(placed.poses[k("R1")], input[k("R1")], "R1 is fixed");
    assert!((placed.poses[k("J1")].at[1] - 8.5).abs() < 1e-9, "J1 as far from the bottom edge as on the input");
    // and the router agrees with the result
    let out = run::route(&placer.board_at(&placed.poses, placed.w, placed.h), setup::options(&[], &b));
    assert!(out.failed.is_empty() && out.missing == 0, "unconnected {:?}", out.failed);
    assert!(smallest_gap(&placer.board_at(&placed.poses, placed.w, placed.h), &out) >= CLEARANCE - 1e-6);
}

#[test]
fn the_review_finds_what_a_person_would() {
    use crate::constraints::Constraints;
    use crate::review::{is_rail, review, width_for};
    // IPC-2221's chart: 1 A at a 10 deg C rise on 1 oz outer copper is about 0.3 mm
    let w = width_for(1.0, 10.0, 1.0, true);
    assert!((0.28..=0.32).contains(&w), "1 A wants {w:.3} mm");
    assert!(width_for(1.0, 10.0, 1.0, false) > w, "an inner layer wants more");
    for (net, rail) in [("+3V3", true), ("/VCC", true), ("VBUS", true), ("5V0", true), ("XIN", false), ("LIGHT_SENSE", false), ("SDA", false)] {
        assert_eq!(is_rail(net, &[]), rail, "{net}");
    }
    assert!(is_rail("XIN", &["XIN".to_string()]), "a listed rail");
    // U1 (five pins) and its decoupling cap C1 10 mm away; +3V3 to carry 2 A on a 0.25 mm class
    let named = |net: Option<usize>, x: f64, y: f64, r: &str, num: &str| {
        let mut v = pad(net, 0, x, y, 0.6, 0.6);
        v["ref"] = json!(r);
        v["num"] = json!(num);
        v
    };
    let pads = vec![
        named(Some(0), 3.0, 4.0, "U1", "1"),
        named(Some(1), 3.0, 5.0, "U1", "2"),
        named(None, 3.0, 6.0, "U1", "3"),
        named(None, 5.0, 6.0, "U1", "4"),
        named(None, 5.0, 4.0, "U1", "5"),
        named(Some(0), 14.0, 4.0, "C1", "1"),
        named(Some(1), 15.0, 4.0, "C1", "2"),
    ];
    let mut b = board(&[("+3V3", false), ("GND", false)], 0.25, pads, vec![], vec![]);
    let court = |x0: f64, y0: f64, x1: f64, y1: f64| json!([[[x0, y0], [x1, y0], [x1, y1], [x0, y1]]]);
    b.footprints = serde_json::from_value(json!([
        {"ref": "U1", "at": [4.0, 5.0], "rot": 0.0, "side": 0, "courtyard": court(2.4, 3.4, 5.6, 6.6)},
        {"ref": "C1", "at": [14.5, 4.0], "rot": 0.0, "side": 0, "courtyard": court(13.4, 3.4, 15.6, 4.6)},
    ]))
    .expect("footprints");
    let intent = Constraints::parse("[[current]]\nnets = [\"+3V3\"]\namps = 2.0\n").expect("intent");
    let out = route(&b);
    assert!(out.failed.is_empty(), "routes: {:?}", out.failed);
    let checks = review(&b, &out, &intent);
    let status = |name: &str| checks.iter().find(|c| c.check == name).map(|c| c.status.clone()).unwrap_or_default();
    assert_eq!(status("decoupling"), "warn", "C1 is 11 mm from U1.1");
    assert_eq!(status("current"), "fail", "0.25 mm does not carry 2 A");
    assert_eq!(status("vias_in_pads"), "pass");
    assert_eq!(status("sharp_corners"), "pass");
}

#[test]
fn a_moved_part_takes_its_holes_with_it() {
    use crate::constraints::Constraints;
    use crate::place::{Placer, Pose};
    // J1: a through-hole pad (hole at its centre) and a surface pad
    let mut th = pad(Some(0), 0, 5.0, 5.0, 1.6, 1.6);
    th["ref"] = json!("J1");
    th["num"] = json!("1");
    th["drill"] = json!([5.0, 5.0, 0.8]);
    let mut sm = pad(Some(0), 0, 7.0, 5.0, 0.8, 0.8);
    sm["ref"] = json!("J1");
    sm["num"] = json!("2");
    let mut b = board(&[("A", false)], 0.25, vec![th, sm], vec![], vec![]);
    b.footprints = serde_json::from_value(json!([{"ref": "J1", "at": [6.0, 5.0], "rot": 0.0, "side": 0, "courtyard": [[[4.0, 4.0], [8.0, 4.0], [8.0, 6.0], [4.0, 6.0]]]}])).expect("footprints");
    let placer = Placer::new(&b, &Constraints::default()).expect("placer");
    for rot in [0.0, 90.0, 270.0] {
        let moved = placer.board_at(&[Pose { at: [12.0, 4.0], rot }], 20.0, 10.0);
        let p = &moved.pads[0];
        let (at, hole) = (p.at.unwrap(), p.drill.unwrap());
        assert!((at[0] - hole[0]).abs() < 1e-9 && (at[1] - hole[1]).abs() < 1e-9, "turned {rot}: the hole {hole:?} is where the pad {at:?} is");
        assert!((hole[2] - 0.8).abs() < 1e-12, "and keeps its size");
    }
}

/// A board of one-pad parts, each its own footprint at its pad, for the
/// annealer's score: (reference, net, x, y).
fn one_pad_parts(nets: &[(&str, bool)], parts: &[(&str, Option<usize>, f64, f64)]) -> Board {
    let pads: Vec<Value> = parts
        .iter()
        .map(|&(r, net, x, y)| {
            let mut p = pad(net, 0, x, y, 0.5, 0.5);
            p["ref"] = json!(r);
            p["num"] = json!("1");
            p
        })
        .collect();
    let mut b = board(nets, 0.25, pads, vec![], vec![]);
    b.footprints = serde_json::from_value(Value::Array(parts.iter().map(|&(r, _, x, y)| json!({"ref": r, "at": [x, y], "rot": 0.0, "side": 0, "courtyard": []})).collect())).expect("footprints");
    b
}

#[test]
fn a_pad_is_trapped_only_when_every_lane_out_is_closed() {
    use crate::constraints::Constraints;
    use crate::place::{anneal::Scorer, Placer};
    // P (net A, its partner far off) with pads of no net 0.8 mm off its sides;
    // a lane is a track and its clearance 1 mm straight out
    let (l, r, u, d) = ((-0.8, 0.0), (0.8, 0.0), (0.0, -0.8), (0.0, 0.8));
    let rows: [(&str, f64, &[(f64, f64)], Option<usize>, f64, f64); 6] = [
        ("open on every side", 5.0, &[], None, 0.0, 0.0),
        ("left and right closed", 5.0, &[l, r], None, 0.0, 0.5),
        ("every side closed", 5.0, &[l, r, u, d], None, 1.0, 1.0),
        ("a pad of its own net does not close a lane", 5.0, &[l, r, u, d], Some(0), 0.0, 0.75),
        ("the board edge closes a lane", 1.0, &[r, u, d], None, 1.0, 1.0),
        ("far enough from the edge it does not", 2.0, &[r, u, d], None, 0.0, 0.75),
    ];
    for (name, x, blockers, first_net, trapped, closed) in rows {
        let mut parts: Vec<(String, Option<usize>, f64, f64)> = vec![("P".into(), Some(0), x, 5.0), ("Q".into(), Some(0), 15.0, 5.0)];
        for (k, &(dx, dy)) in blockers.iter().enumerate() {
            parts.push((format!("B{k}"), if k == 0 { first_net } else { None }, x + dx, 5.0 + dy));
        }
        let refs: Vec<(&str, Option<usize>, f64, f64)> = parts.iter().map(|(r, n, x, y)| (r.as_str(), *n, *x, *y)).collect();
        let b = one_pad_parts(&[("A", false)], &refs);
        let placer = Placer::new(&b, &Constraints::default()).expect("placer");
        let poses = placer.input_poses();
        let t = Scorer::new(&placer, 20.0, 10.0, &poses).terms(&poses);
        assert_eq!(t.trapped, trapped, "{name}: trapped");
        assert!((t.closed - closed).abs() < 1e-9, "{name}: closed lanes {} (expected {closed})", t.closed);
    }
}

#[test]
fn annealing_keeps_the_placement_legal_and_repeats_with_its_seed() {
    use crate::constraints::Constraints;
    use crate::place::{anneal::Scorer, Placer};
    // eight parts on four two-pin nets, each pin far from its partner
    let parts: Vec<(String, Option<usize>, f64, f64)> = (0..8).map(|k| (format!("R{k}"), Some(k % 4), 2.0 + 2.2 * k as f64, if k % 2 == 0 { 2.0 } else { 8.0 })).collect();
    let refs: Vec<(&str, Option<usize>, f64, f64)> = parts.iter().map(|(r, n, x, y)| (r.as_str(), *n, *x, *y)).collect();
    let b = one_pad_parts(&[("A", false), ("B", false), ("C", false), ("D", false)], &refs);
    let c = Constraints::default();
    let placer = Placer::new(&b, &c).expect("placer");
    let start = placer.start(&c).expect("a start");
    let scorer = Scorer::new(&placer, 20.0, 10.0, &start);
    let before = scorer.cost(&scorer.terms(&start));
    let (a, cost) = placer.anneal(&scorer, &start, 20.0, 10.0, 5000, 7);
    let (again, _) = placer.anneal(&scorer, &start, 20.0, 10.0, 5000, 7);
    assert!(placer.legal(&a, 20.0, 10.0), "the annealed placement is legal");
    assert!(cost <= before, "no worse than the start ({cost} against {before})");
    assert!(scorer.terms(&a).hpwl < scorer.terms(&start).hpwl, "the partners drawn together");
    assert!(a == again, "the same seed, the same placement");
}

#[test]
fn a_tab_and_corner_parts_follow_a_shrinking_board() {
    use crate::constraints::Constraints;
    use crate::place::Placer;
    // a 20 x 10 body with a 6 x 3 tab below its middle; T on the tab, H in the
    // bottom-right corner, R free; an antenna-like keep-out strip at the right edge
    let mut parts = vec![("T", Some(0), 10.0, 11.5), ("H", None, 18.0, 8.0), ("R", Some(0), 5.0, 5.0)];
    let mut b = one_pad_parts(&[("A", false)], &parts);
    b.outline = vec![vec![[0.0, 0.0], [20.0, 0.0], [20.0, 10.0], [13.0, 10.0], [13.0, 13.0], [7.0, 13.0], [7.0, 10.0], [0.0, 10.0]]];
    b.keepouts = serde_json::from_value(json!([{"layers": [0, 1], "poly": [[17.0, 2.0], [20.0, 2.0], [20.0, 6.0], [17.0, 6.0]], "no_tracks": true, "no_vias": true, "no_fills": false}])).expect("keep-out");
    parts.clear();
    let mut c = Constraints::parse("[board]\nwidth = 16\nheight = 11\n\n[[corner]]\nparts = [\"H\"]\n").expect("intent");
    c.board.shrink = false;
    let placer = Placer::new(&b, &c).expect("placer");
    let poses = placer.start(&c).expect("a placement at 16 x 11");
    let moved = placer.board_at(&poses, 16.0, 11.0);
    let at = |r: &str| moved.footprints.iter().find(|f| f.reference == r).unwrap().at;
    // the body is 16 x 8 now (the tab is 3 more): shifted 4 left and 2 up beyond the body's edges
    assert_eq!(moved.outline[0], vec![[0.0, 0.0], [16.0, 0.0], [16.0, 8.0], [13.0, 8.0], [13.0, 11.0], [7.0, 11.0], [7.0, 8.0], [0.0, 8.0]], "the tab moved up with the bottom edge, not stretched");
    assert_eq!(at("T"), [10.0, 9.5], "the tab's part rode with it");
    assert_eq!(at("H"), [14.0, 6.0], "the corner part kept 2 mm from the right and bottom edges");
    let k = &moved.keepouts[0].poly;
    assert_eq!((k[0], k[2]), ([13.0, 2.0], [16.0, 6.0]), "the narrow keep-out at the edge moved whole");
}

#[test]
fn a_keepout_moves_with_the_part_that_covers_it() {
    use crate::constraints::Constraints;
    use crate::place::{Placer, Pose};
    // M (a module, courtyard 4 x 4) with a keep-out over most of its right half;
    // W, a wide keep-out across the board that no one part covers most of
    let mut b = one_pad_parts(&[("A", false)], &[("M", Some(0), 5.0, 5.0), ("R", Some(0), 15.0, 5.0)]);
    b.footprints[0].courtyard = vec![vec![[3.0, 3.0], [7.0, 3.0], [7.0, 7.0], [3.0, 7.0]]];
    b.keepouts = serde_json::from_value(json!([
        {"layers": [0, 1], "poly": [[5.5, 3.0], [7.5, 3.0], [7.5, 7.0], [5.5, 7.0]], "no_tracks": true, "no_vias": true},
        {"layers": [0], "poly": [[1.0, 8.5], [19.0, 8.5], [19.0, 9.5], [1.0, 9.5]], "no_tracks": true, "no_vias": true},
    ]))
    .expect("keep-outs");
    let placer = Placer::new(&b, &Constraints::default()).expect("placer");
    let adopted = placer.adopted();
    assert_eq!(adopted.len(), 1, "only the keep-out mostly over M goes with a part");
    assert_eq!(adopted[0].1, "M");
    let mut poses = placer.input_poses();
    poses[0] = Pose { at: [10.0, 4.0], rot: 0.0 };
    let moved = placer.board_at(&poses, 20.0, 10.0);
    let k = bbox_of(&moved.keepouts[0].poly);
    assert!((k[0] - 10.5).abs() < 1e-9 && (k[1] - 2.0).abs() < 1e-9, "M's keep-out moved with it: {k:?}");
    assert_eq!(moved.keepouts[1].poly, b.keepouts[1].poly, "the wide one stayed");
}

#[test]
fn a_tab_slides_along_its_edge_within_the_body() {
    use crate::constraints::Constraints;
    use crate::place::Placer;
    // a 20 x 10 body with a 6 x 3 tab below x 7..13; T on the tab
    let mut b = one_pad_parts(&[("A", false)], &[("T", Some(0), 10.0, 11.5), ("R", Some(0), 3.0, 3.0)]);
    b.outline = vec![vec![[0.0, 0.0], [20.0, 0.0], [20.0, 10.0], [13.0, 10.0], [13.0, 13.0], [7.0, 13.0], [7.0, 10.0], [0.0, 10.0]]];
    let c = Constraints::default();
    let placer = Placer::new(&b, &c).expect("placer");
    let start = placer.start(&c).expect("a start");
    // rows: how far T (and so the tab) slides, whether that is legal, where the tab's corners go
    let rows: [(f64, bool, f64); 4] = [(0.0, true, 7.0), (4.0, true, 11.0), (7.0, true, 14.0), (7.5, false, 14.5)];
    for (dx, legal, left) in rows {
        let mut poses = start.clone();
        let t = poses.iter().position(|p| (p.at[1] - 11.5).abs() < 1e-9).expect("T");
        poses[t].at[0] += dx;
        assert_eq!(placer.legal(&poses, 20.0, 13.0), legal, "slid {dx}: legal");
        if legal {
            let ring = &placer.board_at(&poses, 20.0, 13.0).outline[0];
            let expect = vec![[0.0, 0.0], [20.0, 0.0], [20.0, 10.0], [left + 6.0, 10.0], [left + 6.0, 13.0], [left, 13.0], [left, 10.0], [0.0, 10.0]];
            assert_eq!(ring, &expect, "slid {dx}: the tab and where it meets the body moved, the body's corners did not");
        }
    }
}

fn bbox_of(pts: &[[f64; 2]]) -> [f64; 4] {
    pts.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, q| [b[0].min(q[0]), b[1].min(q[1]), b[2].max(q[0]), b[3].max(q[1])])
}

#[test]
fn a_facing_part_stands_on_some_edge_with_its_side_out() {
    use crate::constraints::Constraints;
    use crate::place::{anneal::Scorer, Placer, Pose};
    // P: a 2 x 4 courtyard whose own left side must face out; Q, its partner, free
    // rows: where P starts, the intent, which edge it should end on, and how far its courtyard is past that edge
    // (its pad is 0.5 wide in a 2 wide courtyard: an overhang of up to 0.44 keeps it the 0.3 + 0.01 edge clearance in)
    let rows: [(&str, [f64; 2], f64, &str, &str, f64); 5] = [
        ("mid-board: the nearest edge, turned to face it", [10.0, 3.0], 0.0, "", "top", 0.0),
        ("already on the left edge facing out: stays", [1.0, 5.0], 0.0, "", "left", 0.0),
        ("on the right edge, turned to face it", [19.0, 5.0], 0.0, "", "right", 0.0),
        ("an overhang: hangs that far past", [1.0, 5.0], 0.0, "overhang = 0.4\n", "left", 0.4),
        ("an overhang that would put its pad within the edge clearance: held back", [1.0, 5.0], 0.0, "overhang = 0.5\n", "left", 0.44),
    ];
    for (name, at, rot, extra, edge, past) in rows {
        let mut b = one_pad_parts(&[("A", false)], &[("P", Some(0), at[0], at[1]), ("Q", Some(0), 10.0, 8.0)]);
        b.footprints[0].rot = rot;
        b.footprints[0].courtyard = vec![vec![[at[0] - 1.0, at[1] - 2.0], [at[0] + 1.0, at[1] - 2.0], [at[0] + 1.0, at[1] + 2.0], [at[0] - 1.0, at[1] + 2.0]]];
        let c = Constraints::parse(&format!("[[facing]]\nparts = [\"P\"]\nside = \"left\"\n{extra}")).expect("intent");
        let placer = Placer::new(&b, &c).expect("placer");
        let start = placer.start(&c).expect("a start");
        let moved = placer.board_at(&start, 20.0, 10.0);
        let cb = bbox_of(&moved.footprints[0].courtyard.concat());
        let gap = match edge {
            "top" => -cb[1],
            "left" => -cb[0],
            "right" => cb[2] - 20.0,
            _ => unreachable!(),
        };
        assert!((gap - past).abs() < 1e-6, "{name}: courtyard {cb:?} is {gap} past the {edge} edge, not {past}");
        // its own left side, turned with it, points out of that edge
        let out = crate::place::turn([-1.0, 0.0], start[0].rot);
        let want = match edge { "top" => [0.0, -1.0], "left" => [-1.0, 0.0], _ => [1.0, 0.0] };
        assert!((out[0] - want[0]).abs() < 1e-9 && (out[1] - want[1]).abs() < 1e-9, "{name}: turned {} its left faces {out:?}", start[0].rot);
        // annealing keeps it on an edge facing out (legal says so), and may move it between edges
        let scorer = Scorer::new(&placer, 20.0, 10.0, &start);
        let (a, _) = placer.anneal(&scorer, &start, 20.0, 10.0, 3000, 3);
        assert!(placer.legal(&a, 20.0, 10.0), "{name}: annealed placement legal");
        let mut off = a.clone();
        off[0] = Pose { at: [10.0, 5.0], rot: a[0].rot };
        assert!(!placer.legal(&off, 20.0, 10.0), "{name}: in the middle of the board it is not");
    }
}

#[test]
fn spokes_into_an_island_only_the_pad_itself_joins_do_not_count() {
    // A through-hole ground pad on thermal reliefs, boxed in on the top by
    // foreign copper; the ground pour is whole on the bottom. On the top its
    // spokes reach only fill inside the box, which nothing but the pad joins
    // to the rest: an isolated island to KiCad, whose spokes it counts only
    // when nothing else does (drc_test_provider_zone_connections.cpp). With
    // the pad's own barrel joining the island to the bottom pour, the router
    // said 2 of 2 where KiCad said 1 (J1's shield pad, 2026-11-30).
    // rows: how far each wall stands from the pad's centre (left, up, down, right), the top in doubt?,
    // and the tracks the router adds from the pad into the fill (KiCad counts each as a spoke, whatever
    // piece it ends in)
    let rows: [(&str, [f64; 4], bool, usize); 3] = [
        // (one track was all the eight ways gave, 1 of 2 and in doubt, until the finer search for a
        // second: the macro pad's switch pin between the USB pair, 2026-12-02)
        ("room on one side only: one way into the fill there, and two tracks go into it", [1.1, 1.1, 1.1, 2.2], false, 2),
        ("room all round: four island spokes, counted when nothing else is", [2.2, 2.2, 2.2, 2.2], false, 0),
        // the fill model cannot be sure a piece is an island (KiCad's fill passed a neck ours did not and
        // found a via in one of two: it counted that one's spoke alone, a header pin starved, 2026-12-02).
        // So the pin gets a track into each: two tracks count whatever the pieces are.
        ("room above and below: two islands of one spoke each: a track into each makes 2", [1.1, 2.2, 2.2, 1.1], false, 2),
    ];
    for (name, [l, u, d, r], doubt, added) in rows {
        let mut ground = pad(Some(0), 0, 10.0, 5.0, 1.0, 1.0);
        ground["polys"]["1"] = ground["polys"]["0"].clone();
        ground["drill"] = json!([10.0, 5.0, 0.6]);
        ground["zone_connection"] = json!("thermal");
        ground["spoke_angle"] = json!(0.0);
        ground["min_spokes"] = json!(2);
        let wall = |x: f64, y: f64, w: f64, h: f64| pad(None, 0, x, y, w, h);
        let (x0, x1, y0, y1) = (10.0 - l, 10.0 + r, 5.0 - u, 5.0 + d);
        let pads = vec![
            ground,
            wall((x0 + x1) / 2.0, y0, x1 - x0 + 0.4, 0.4),
            wall((x0 + x1) / 2.0, y1, x1 - x0 + 0.4, 0.4),
            wall(x0, 5.0, 0.4, y1 - y0 + 0.4),
            wall(x1, 5.0, 0.4, y1 - y0 + 0.4),
        ];
        let zone = |layer: usize| json!({"net": 0, "layer": layer, "clearance": 0.2, "min_thickness": 0.25, "pad_connection": "thermal", "thermal_gap": 0.5, "spoke_width": 0.5, "outline": []});
        let b = board(&[("GND", true)], 0.25, pads, vec![], vec![zone(0), zone(1)]);
        let out = route(&b);
        assert_eq!(out.doubtful.iter().any(|d| d.contains("(10.000, 5.000) on layer 0")), doubt, "{name}: the top's spokes: {:?}", out.doubtful);
        assert!(!out.doubtful.iter().any(|d| d.contains("on layer 1")), "{name}: the bottom's spokes into the whole pour count: {:?}", out.doubtful);
        let from_pad = out.tracks.iter().filter(|t| t.layer == 0 && ((t.a[0] - 10.0).abs() < 1e-6 && (t.a[1] - 5.0).abs() < 1e-6 || (t.b[0] - 10.0).abs() < 1e-6 && (t.b[1] - 5.0).abs() < 1e-6)).count();
        assert_eq!(from_pad, added, "{name}: tracks added on the top from the pad into its fill");
    }
}

/// A part U with five pads 0.2 x 0.8 in a row at 0.4 mm pitch, each on its
/// own net to a pad of R far off; then the courtyards given.
fn fine_pitch_part() -> Board {
    let nets: Vec<(&str, bool)> = vec![("N0", false), ("N1", false), ("N2", false), ("N3", false), ("N4", false)];
    let mut pads = Vec::new();
    for k in 0..5 {
        let mut p = pad(Some(k), 0, 5.0 + 0.4 * k as f64, 5.0, 0.2, 0.8);
        p["ref"] = json!("U");
        p["num"] = json!((k + 1).to_string());
        pads.push(p);
        let mut q = pad(Some(k), 0, 15.0, 2.0 + 1.5 * k as f64, 0.5, 0.5);
        q["ref"] = json!("R");
        q["num"] = json!((k + 1).to_string());
        pads.push(q);
    }
    let mut b = board(&nets, 0.2, pads, vec![], vec![]);
    b.footprints = serde_json::from_value(json!([
        {"ref": "U", "at": [5.8, 5.0], "rot": 0.0, "side": 0, "courtyard": [[[4.6, 4.3], [7.0, 4.3], [7.0, 5.7], [4.6, 5.7]]]},
        {"ref": "R", "at": [15.0, 5.0], "rot": 0.0, "side": 0, "courtyard": [[[14.5, 1.5], [15.5, 1.5], [15.5, 8.5], [14.5, 8.5]]]}
    ]))
    .expect("footprints");
    b
}

#[test]
fn what_no_placement_can_fix_is_refused_before_any_search() {
    use crate::constraints::Constraints;
    use crate::place::Placer;
    // rows: track width (and the board's minimum), clearance, U's pads no track can leave
    // (0.4 pitch, 0.2 gaps: the middle three leave only between neighbours, 0.3 from each
    // centre line; the end two also sideways), as the RP2040 at 0.2 / 0.2 (2026-12-01)
    let rows: [(&str, f64, f64, Option<&str>); 4] = [
        ("0.2 / 0.2: nothing to spare", 0.2, 0.2, Some("3 of its pads (U.2, U.3, U.4)")),
        ("0.2 / 0.19: 0.01 to spare, under what the router needs", 0.2, 0.19, Some("3 of its pads")),
        ("0.2 / 0.17: 0.03 to spare", 0.2, 0.17, None),
        ("0.15 / 0.15", 0.15, 0.15, None),
    ];
    for (name, w, clr, want) in rows {
        let mut b = fine_pitch_part();
        b.min_track = w;
        let c = b.classes.get_mut("Default").expect("class");
        c.track = w;
        c.clearance = clr;
        let placer = Placer::new(&b, &Constraints::default()).expect("placer");
        let got = placer.blockers(true);
        match want {
            Some(text) => {
                assert_eq!(got.len(), 1, "{name}: {got:?}");
                assert!(got[0].starts_with("U: ") && got[0].contains(text), "{name}: {}", got[0]);
            }
            None => assert!(got.is_empty(), "{name}: {got:?}"),
        }
    }
    // a part whose own pads are closer than the clearance (a VSSOP at 0.5 mm pitch: pads 0.35 wide,
    // 0.15 apart): KiCad fails it wherever it stands. Pads 2 and 3 are one net, and are not tested;
    // 3 and 4 share a pad number (one pad in two pieces). rows: the clearance, and what is said
    for (name, clr, want) in [("0.2: under it", 0.2, Some("(1 pair: 1 and 2)")), ("0.15: met", 0.15, None), ("0.16: within what KiCad lets pass", 0.16, None)] {
        let named = |net: Option<usize>, reference: &str, cx: f64, cy: f64, w: f64, h: f64, num: &str| {
            let mut v = pad(net, 0, cx, cy, w, h);
            v["ref"] = json!(reference);
            v["num"] = json!(num);
            v
        };
        let pads = vec![
            named(Some(0), "U", 5.0, 5.0, 0.35, 1.0, "1"),
            named(Some(1), "U", 5.5, 5.0, 0.35, 1.0, "2"),
            named(Some(1), "U", 6.0, 5.0, 0.35, 1.0, "3"),
            named(Some(1), "U", 6.5, 5.0, 0.35, 1.0, "3"),
            named(Some(0), "R", 14.0, 2.0, 0.5, 0.5, "1"),
            named(Some(1), "R", 14.0, 8.0, 0.5, 0.5, "2"),
        ];
        let mut b = board(&[("A", false), ("B", false)], 0.1, pads, vec![], vec![]);
        b.min_track = 0.1;
        b.footprints = serde_json::from_value(json!([{"ref": "U", "at": [5.75, 5.0], "rot": 0.0, "side": 0, "locked": false, "courtyard": []}, {"ref": "R", "at": [14.0, 5.0], "rot": 0.0, "side": 0, "locked": false, "courtyard": []}])).unwrap();
        b.classes.get_mut("Default").expect("class").clearance = clr;
        let placer = Placer::new(&b, &Constraints::default()).expect("placer");
        let got: Vec<String> = placer.blockers(true).into_iter().filter(|l| l.contains("own pads")).collect();
        match want {
            Some(text) => assert!(got.len() == 1 && got[0].starts_with("U: ") && got[0].contains(text) && got[0].contains("0.150 mm apart") && got[0].contains("0.15 mm or less"), "{name}: {got:?}"),
            None => assert!(got.is_empty(), "{name}: {got:?}"),
        }
    }
    // a QFN's middle pad ringed by its own pins (a 3 mm pad, eight 0.3 mm pins a side at 0.5 mm): no
    // track leaves it along its layer and none has to, since a via may stand in it; on a board of
    // one layer there is no via, and it is refused
    for (name, layers, refused) in [("two layers", 2, false), ("one layer", 1, true)] {
        let named = |net: Option<usize>, reference: &str, cx: f64, cy: f64, w: f64, h: f64, num: usize| {
            let mut v = pad(net, 0, cx, cy, w, h);
            v["ref"] = json!(reference);
            v["num"] = json!(num.to_string());
            v
        };
        let mut pads = vec![named(Some(0), "U1", 10.0, 5.0, 3.0, 3.0, 33), named(Some(0), "R", 17.0, 5.0, 0.5, 0.5, 1)];
        for k in 0..8 {
            let d = -1.75 + 0.5 * k as f64;
            pads.push(named(None, "U1", 7.8, 5.0 + d, 0.6, 0.3, 1 + k));
            pads.push(named(None, "U1", 12.2, 5.0 + d, 0.6, 0.3, 9 + k));
            pads.push(named(None, "U1", 10.0 + d, 2.8, 0.3, 0.6, 17 + k));
            pads.push(named(None, "U1", 10.0 + d, 7.2, 0.3, 0.6, 25 + k));
        }
        let mut b = board(&[("G", false)], 0.2, pads, vec![], vec![]);
        b.layers = layers;
        b.footprints = serde_json::from_value(json!([
            {"ref": "U1", "at": [10.0, 5.0], "rot": 0.0, "side": 0, "courtyard": [[[7.2, 2.2], [12.8, 2.2], [12.8, 7.8], [7.2, 7.8]]]},
            {"ref": "R", "at": [17.0, 5.0], "rot": 0.0, "side": 0, "courtyard": [[[16.5, 4.5], [17.5, 4.5], [17.5, 5.5], [16.5, 5.5]]]}
        ]))
        .expect("footprints");
        let got = Placer::new(&b, &Constraints::default()).expect("placer").blockers(true);
        assert_eq!(got.iter().any(|g| g.contains("U1.33")), refused, "a thermal pad, {name}: {got:?}");
    }
    // a footprint with no pads and no courtyard (a logo): a small thing with a place, not one of
    // no size that no board has room for
    let mut b = fine_pitch_part();
    b.footprints.push(serde_json::from_value(json!({"ref": "LOGO", "at": [10.0, 8.0], "rot": 0.0, "side": 0})).expect("a footprint"));
    let c = Constraints::default();
    let placed = Placer::new(&b, &c).expect("placer").start(&c);
    assert!(placed.is_ok(), "a part with nothing to measure: {placed:?}");
    // parts held together whose courtyards overlap on one side: KiCad fails them, placement cannot part them
    let rows: [(&str, usize, bool, usize); 3] = [
        ("both fixed, one side", 0, true, 1),
        ("both fixed, R on the back", 1, true, 0),
        ("the project does not fail overlaps", 0, false, 0),
    ];
    for (name, side, courtyards, want) in rows {
        let mut b = fine_pitch_part();
        b.min_track = 0.15;
        b.classes.get_mut("Default").expect("class").clearance = 0.15;
        b.footprints[1].at = [7.3, 5.0];
        b.footprints[1].courtyard = vec![vec![[6.9, 4.5], [7.7, 4.5], [7.7, 5.5], [6.9, 5.5]]];
        b.footprints[1].side = side;
        let c = Constraints::parse("[[fixed]]\nparts = [\"U\", \"R\"]\n").expect("intent");
        let placer = Placer::new(&b, &c).expect("placer");
        let got = placer.blockers(courtyards);
        assert_eq!(got.len(), want, "{name}: {got:?}");
        if want > 0 {
            assert!(got[0].starts_with("U and R keep their places together"), "{name}: {}", got[0]);
        }
    }
}

#[test]
fn an_edge_part_takes_its_one_rotation_and_keeps_its_pads_off_the_edge() {
    use crate::constraints::Constraints;
    use crate::place::Placer;
    // E: a 4 x 2 courtyard, its one 0.5 pad 0.1 in from the courtyard's right side; off the board
    // (as from a circuit). On the right edge it stands with that pad 0.31 in (edge clearance 0.3 + 0.01).
    let edge_part = || {
        let mut b = one_pad_parts(&[("A", false)], &[("E", Some(0), 25.65, 5.0), ("Q", Some(0), 5.0, 5.0)]);
        b.footprints[0].at = [24.0, 5.0];
        b.footprints[0].courtyard = vec![vec![[22.0, 4.0], [26.0, 4.0], [26.0, 6.0], [22.0, 6.0]]];
        b
    };
    // rows: the intent, the rotation E stands at, how far its pad's outer side is from the right edge (None: refused)
    let rows: [(&str, &str, f64, Option<f64>); 4] = [
        ("flush: pulled in to keep its pad clear", "", 0.0, Some(0.31)),
        ("one rotation: turned to it", "[[rotations]]\nparts = [\"E\"]\nallow = [180]\n", 180.0, Some(0.31)),
        ("two rotations on an edge part: refused", "[[rotations]]\nparts = [\"E\"]\nallow = [0, 180]\n", 0.0, None),
        ("a rotation for a fixed part: refused", "[[rotations]]\nparts = [\"Q\"]\nallow = [90]\n[[fixed]]\nparts = [\"Q\"]\n", 0.0, None),
    ];
    for (name, extra, rot, pad_in) in rows {
        let b = edge_part();
        let c = Constraints::parse(&format!("[[edge]]\nside = \"right\"\nparts = [\"E\"]\n{extra}")).expect("intent");
        let placer = match (Placer::new(&b, &c), pad_in) {
            (Err(_), None) => continue,
            (Err(e), Some(_)) => panic!("{name}: {e}"),
            (Ok(_), None) => panic!("{name}: not refused"),
            (Ok(p), Some(_)) => p,
        };
        let start = placer.start(&c).expect("a start");
        assert!((start[0].rot - rot).abs() < 1e-9, "{name}: rotation {}", start[0].rot);
        let moved = placer.board_at(&start, 20.0, 10.0);
        let pad_right = moved.pads.iter().find(|p| p.reference == "E").map(|p| p.polys.values().flatten().map(|q| q[0]).fold(f64::MIN, f64::max)).expect("E's pad");
        let pad_left = moved.pads.iter().find(|p| p.reference == "E").map(|p| p.polys.values().flatten().map(|q| q[0]).fold(f64::MAX, f64::min)).expect("E's pad");
        // turned 180, the pad is on the courtyard's other side: far from the edge
        let from_edge = 20.0 - pad_right;
        if rot == 0.0 {
            assert!((from_edge - pad_in.unwrap()).abs() < 1e-6, "{name}: pad {from_edge} from the edge");
            assert_eq!(placer.notes.len(), 1, "{name}: says it stands further in: {:?}", placer.notes);
        } else {
            assert!(from_edge > 3.0 && pad_left > 10.0, "{name}: pad {from_edge} from the edge");
        }
    }
}

#[test]
fn parts_on_opposite_sides_may_overlap_but_not_over_a_hole() {
    use crate::constraints::Constraints;
    use crate::place::Placer;
    // S: a 6 x 6 part on the front with one through-hole pin at (5, 5) (a switch);
    // C: a 2 x 1 part with a 0.5 pad, on the back. Rows: where C stands, its side, legal?
    let rows: [(&str, [f64; 2], usize, bool); 4] = [
        ("on the back, under S, clear of its pin", [7.0, 6.5], 1, true),
        ("on the back, over S's pin", [5.0, 5.0], 1, false),
        ("on the front, under S: courtyards overlap", [7.0, 6.5], 0, false),
        ("on the back, clear of S", [12.0, 5.0], 1, true),
    ];
    for (name, at, side, legal) in rows {
        let mut b = one_pad_parts(&[("A", false)], &[("S", Some(0), 5.0, 5.0), ("C", Some(0), at[0], at[1])]);
        b.pads[0].drill = Some([5.0, 5.0, 1.0]);
        b.pads[0].polys = [("0".to_string(), vec![[4.2, 4.2], [5.8, 4.2], [5.8, 5.8], [4.2, 5.8]]), ("1".to_string(), vec![[4.2, 4.2], [5.8, 4.2], [5.8, 5.8], [4.2, 5.8]])].into_iter().collect();
        b.pads[1].polys = [((if side == 1 { "1" } else { "0" }).to_string(), vec![[at[0] - 0.25, at[1] - 0.25], [at[0] + 0.25, at[1] - 0.25], [at[0] + 0.25, at[1] + 0.25], [at[0] - 0.25, at[1] + 0.25]])].into_iter().collect();
        b.footprints[0].courtyard = vec![vec![[2.0, 2.0], [8.0, 2.0], [8.0, 8.0], [2.0, 8.0]]];
        b.footprints[1].courtyard = vec![vec![[at[0] - 1.0, at[1] - 0.5], [at[0] + 1.0, at[1] - 0.5], [at[0] + 1.0, at[1] + 0.5], [at[0] - 1.0, at[1] + 0.5]]];
        b.footprints[1].side = side;
        let placer = Placer::new(&b, &Constraints::default()).expect("placer");
        assert_eq!(placer.legal(&placer.input_poses(), 20.0, 10.0), legal, "{name}: {:?}", placer.problems(&placer.input_poses(), 20.0, 10.0));
        // [[back]] must match the board: it never turns a part over
        let c = Constraints::parse("[[back]]\nparts = [\"C\"]\n").expect("intent");
        assert_eq!(Placer::new(&b, &c).is_ok(), side == 1, "{name}: [[back]] on a part on side {side}");
    }
    // E: a front part with no hole and a pad on each side (a card-edge connector: pw0593's P1, where
    // a resistor on the back was placed across two of its back pads and shorted them, 2026-12-05).
    // A part on the back keeps off its back pad, as it does a hole; a pad on E's own side is the
    // courtyard's to keep, and a back part may stand under it.
    for (name, far_pad, legal) in [("over E's pad on the back", true, false), ("under E's pad on the front", false, true)] {
        let mut b = one_pad_parts(&[("A", false)], &[("E", Some(0), 5.0, 5.0), ("C", Some(0), 5.0, 5.0)]);
        let square = |x: f64, y: f64, r: f64| vec![[x - r, y - r], [x + r, y - r], [x + r, y + r], [x - r, y + r]];
        b.pads[0].polys = [((if far_pad { "1" } else { "0" }).to_string(), square(5.0, 5.0, 0.8))].into_iter().collect();
        b.pads[1].polys = [("1".to_string(), square(5.0, 5.0, 0.25))].into_iter().collect();
        b.footprints[0].courtyard = vec![square(5.0, 5.0, 3.0)];
        b.footprints[1].courtyard = vec![vec![[4.0, 4.5], [6.0, 4.5], [6.0, 5.5], [4.0, 5.5]]];
        b.footprints[1].side = 1;
        let placer = Placer::new(&b, &Constraints::default()).expect("placer");
        assert_eq!(placer.legal(&placer.input_poses(), 20.0, 10.0), legal, "{name}: {:?}", placer.problems(&placer.input_poses(), 20.0, 10.0));
    }
}

#[test]
fn a_pair_already_routed_is_measured_by_the_copper_on_the_board() {
    // D+ and D- drawn on the board side by side, pad to pad, at the pair's pitch (0.25 track, 0.2 gap):
    // routing adds nothing, and the report still says how the pair runs. Measured over new tracks only,
    // a routed board's pair read 0 % side by side and the review warned, where `place` had said 63 %
    // of the same copper (a trial run, 2026-12-02).
    let pitch = 0.25 + CLEARANCE;
    let pads = vec![pad(Some(0), 0, 4.0, 5.0, 0.3, 0.3), pad(Some(0), 0, 16.0, 5.0, 0.3, 0.3), pad(Some(1), 0, 4.0, 5.0 + pitch, 0.3, 0.3), pad(Some(1), 0, 16.0, 5.0 + pitch, 0.3, 0.3)];
    let mut b = board(&[("D+", false), ("D-", false)], 0.25, pads, vec![], vec![]);
    b.pairs = vec![[0, 1]];
    b.tracks = serde_json::from_value(json!([
        {"net": 0, "layer": 0, "a": [4.0, 5.0], "b": [16.0, 5.0], "w": 0.25},
        {"net": 1, "layer": 0, "a": [4.0, 5.0 + pitch], "b": [16.0, 5.0 + pitch], "w": 0.25}
    ]))
    .expect("tracks");
    let out = route(&b);
    assert_eq!(out.missing, 0, "nothing left to connect");
    assert_eq!(out.tracks.len(), 0, "nothing added");
    assert_eq!(out.pairs.len(), 1, "the pair is reported");
    assert!(out.pairs[0].side_by_side > 0.95, "side by side over the copper already there: {}", out.pairs[0].side_by_side);
}

#[test]
fn a_cap_on_a_net_of_one_ic_pin_and_caps_is_that_pins_decoupling() {
    use crate::constraints::Constraints;
    use crate::place::Placer;
    use crate::review::review;
    // U1's pin 4 on a net of its own ("V3": an internal regulator's output, not a rail by name) with a
    // small cap C3 to ground. The review judges that pin as a power pin, and placement starts the cap at
    // it. A trial run's CH340C had this cap 5.3 mm off and passed (2026-12-02).
    // rows: where C3 stands, what else is on the net, the review's verdict on decoupling, is U1.4 judged
    let rows: [(&str, f64, bool, &str, bool); 3] = [
        ("the cap far from its pin", 14.0, false, "warn", true),
        ("the cap at its pin", 6.4, false, "pass", true),
        ("a resistor on the net too: a signal with a filter cap, not judged", 14.0, true, "skip", false),
    ];
    for (name, cx, resistor, want, judged) in rows {
        let named = |net: Option<usize>, x: f64, y: f64, r: &str, num: &str| {
            let mut v = pad(net, 0, x, y, 0.6, 0.6);
            v["ref"] = json!(r);
            v["num"] = json!(num);
            v
        };
        let mut pads = vec![
            named(None, 3.0, 4.0, "U1", "1"),
            named(Some(1), 3.0, 5.0, "U1", "2"),
            named(None, 3.0, 6.0, "U1", "3"),
            named(Some(0), 5.0, 6.0, "U1", "4"),
            named(None, 5.0, 4.0, "U1", "5"),
            named(Some(0), cx, 6.0, "C3", "1"),
            named(Some(1), cx + 1.0, 6.0, "C3", "2"),
        ];
        let court = |x0: f64, y0: f64, x1: f64, y1: f64| json!([[[x0, y0], [x1, y0], [x1, y1], [x0, y1]]]);
        let mut fps = vec![
            json!({"ref": "U1", "at": [4.0, 5.0], "rot": 0.0, "side": 0, "courtyard": court(2.4, 3.4, 5.6, 6.6)}),
            json!({"ref": "C3", "at": [cx + 0.5, 6.0], "rot": 0.0, "side": 0, "courtyard": court(cx - 0.6, 5.4, cx + 1.6, 6.6)}),
        ];
        if resistor {
            pads.push(named(Some(0), 10.0, 8.5, "R1", "1"));
            pads.push(named(None, 11.0, 8.5, "R1", "2"));
            fps.push(json!({"ref": "R1", "at": [10.5, 8.5], "rot": 0.0, "side": 0, "courtyard": court(9.4, 7.9, 11.6, 9.1)}));
        }
        let mut b = board(&[("V3", false), ("GND", false)], 0.25, pads, vec![], vec![]);
        b.footprints = serde_json::from_value(Value::Array(fps)).expect("footprints");
        let intent = Constraints::default();
        let out = route(&b);
        let checks = review(&b, &out, &intent);
        let dec = checks.iter().find(|c| c.check == "decoupling").expect("a decoupling check");
        assert_eq!(dec.status, want, "{name}: {}", dec.summary);
        assert_eq!(dec.items.iter().any(|i| i["pin"] == "U1.4"), judged, "{name}: U1.4 among the pins judged: {:?}", dec.items);
        let placer = Placer::new(&b, &intent).expect("placer");
        assert_eq!(placer.decap_of("C3").as_deref(), if judged { Some("U1.4") } else { None }, "{name}: the pin placement starts C3 at");
    }
}

#[test]
fn a_net_with_a_current_is_drawn_as_wide_as_the_current_needs() {
    use crate::constraints::Constraints;
    use crate::review::{carry, review, width_for};
    // +5V between two 1.2 mm pads on a 0.25 mm class. Rows: the amps the intent gives it, and whether a
    // wall leaves only a 0.9 mm slot on the way (room for the class width, not for 2 A's 0.78 mm with its
    // clearance both sides). Drawn at the class width and failed by the review afterwards, a trial run's
    // 2 A net came out COMPLETE with a failing review (2026-12-02).
    let rows: [(&str, f64, bool); 3] = [("no current given: the class width", 0.0, false), ("2 A with room: as wide as 2 A needs", 2.0, false), ("2 A through a slot too narrow for it: not drawn thin", 2.0, true)];
    for (name, amps, slot) in rows {
        let mut pads = vec![pad(Some(0), 0, 3.0, 5.0, 1.2, 1.2), pad(Some(0), 0, 17.0, 5.0, 1.2, 1.2)];
        if slot {
            // a wall across both layers at x = 10 but for a slot 0.9 mm high at y = 5
            for layer in [0, 1] {
                pads.push(pad(None, layer, 10.0, 2.275, 0.6, 4.55));
                pads.push(pad(None, layer, 10.0, 7.725, 0.6, 4.55));
            }
        }
        let mut b = board(&[("+5V", false)], 0.25, pads, vec![], vec![]);
        let intent = if amps > 0.0 { Constraints::parse(&format!("[[current]]\nnets = [\"+5V\"]\namps = {amps}\n")).expect("intent") } else { Constraints::default() };
        carry(&mut b, &intent);
        let out = route(&b);
        let need = if amps > 0.0 { width_for(amps, intent.review.temp_rise, intent.review.copper_oz, true) } else { 0.25 };
        let thinnest = out.tracks.iter().map(|t| t.w).fold(f64::MAX, f64::min);
        if slot {
            // the slot takes 0.25 + 2 x 0.2 but not 0.78 + 2 x 0.2: the connection is left, and said, not drawn thin
            assert!(out.missing > 0 || thinnest >= need - 1e-6, "{name}: {} missing, thinnest {thinnest}", out.missing);
            assert!(out.tracks.iter().all(|t| t.w >= need - 1e-6), "{name}: nothing drawn under {need:.2}: thinnest {thinnest}");
        } else {
            assert_eq!(out.missing, 0, "{name}: connected");
            assert!((thinnest - need).abs() < 1e-6 || thinnest >= need, "{name}: thinnest track {thinnest}, the current needs {need:.3}");
            if amps > 0.0 {
                let checks = review(&b, &out, &intent);
                assert_eq!(checks.iter().find(|c| c.check == "current").map(|c| c.status.as_str()), Some("pass"), "{name}: the review's current check");
            } else {
                assert!((thinnest - 0.25).abs() < 1e-6, "{name}: the class width, {thinnest}");
            }
        }
    }
}

#[test]
fn a_part_held_near_a_pin_may_stand_in_its_neighbours_lanes() {
    use crate::constraints::Constraints;
    use crate::place::Placer;
    // U1: five pins 0.65 mm apart down its right side, each to a pad of its own far off, so each has an
    // escape lane 2 mm straight out that other parts keep out of. C3 (an 0603: 3 x 1.5 courtyard), off
    // the board as from a circuit, sits on pin 3's net. Every spot within 2 mm of pin 3 lies across the
    // lanes of pins 2 and 4. Rows: the near rule, can the first placement be made, is C3 within it.
    // (A trial run: C3 held within 2.5 mm of a CH340C pin made a roomy 24 x 20 board "no room", 2026-12-02.)
    // The third row adds a fixed part B1 0.2 mm off U1's pin side: where U1 is wanted there is no room at
    // pin 3 for C3, so U1 itself must stand elsewhere or turned (the first placement looks ahead: the trial
    // run's CH340C went down between two edge connectors with no room left at its pin).
    let near = "[[near]]\npart = \"C3\"\nto = \"U1.3\"\nwithin = 2.0\n";
    let rows: [(&str, &str, Option<f64>, bool); 3] = [
        ("no near rule: starts beyond the lanes", "", None, false),
        ("held within 2 mm of the pin: stands at it, across its neighbours' lanes", near, Some(2.0), false),
        ("no room at the pin where U1 is wanted: U1 moves or turns so there is", near, Some(2.0), true),
    ];
    for (name, intent, within, blocker) in rows {
        let named = |net: Option<usize>, x: f64, y: f64, w: f64, h: f64, r: &str, num: &str| {
            let mut v = pad(net, 0, x, y, w, h);
            v["ref"] = json!(r);
            v["num"] = json!(num);
            v
        };
        let mut pads = Vec::new();
        for k in 0..5 {
            pads.push(named(Some(k), 9.0, 3.7 + 0.65 * k as f64, 0.6, 0.3, "U1", &(k + 1).to_string()));
            pads.push(named(Some(k), 18.5, 1.5 + 1.7 * k as f64, 0.5, 0.5, &format!("T{k}"), "1"));
        }
        pads.push(named(Some(2), 24.5, 5.0, 0.8, 0.9, "C3", "1"));
        pads.push(named(Some(5), 25.5, 5.0, 0.8, 0.9, "C3", "2"));
        let nets: Vec<(&str, bool)> = vec![("N0", false), ("N1", false), ("N2", false), ("N3", false), ("N4", false), ("GND", false)];
        let mut b = board(&nets, 0.2, pads, vec![], vec![]);
        let court = |x0: f64, y0: f64, x1: f64, y1: f64| json!([[[x0, y0], [x1, y0], [x1, y1], [x0, y1]]]);
        let mut fps = vec![
            json!({"ref": "U1", "at": [8.0, 5.0], "rot": 0.0, "side": 0, "courtyard": court(6.5, 3.2, 9.5, 6.8)}),
            json!({"ref": "C3", "at": [25.0, 5.0], "rot": 0.0, "side": 0, "courtyard": court(23.5, 4.25, 26.5, 5.75)}),
        ];
        for k in 0..5 {
            let y = 1.5 + 1.7 * k as f64;
            fps.push(json!({"ref": format!("T{k}"), "at": [18.5, y], "rot": 0.0, "side": 0, "courtyard": court(18.1, y - 0.4, 18.9, y + 0.4)}));
        }
        if blocker {
            b.pads.push(serde_json::from_value(named(None, 10.8, 5.0, 0.5, 0.5, "B1", "1")).expect("pad"));
            fps.push(json!({"ref": "B1", "at": [10.8, 5.0], "rot": 0.0, "side": 0, "courtyard": court(9.7, 2.0, 11.9, 8.0)}));
        }
        b.footprints = serde_json::from_value(Value::Array(fps)).expect("footprints");
        // (U1 is placed, not fixed: only a part the placement puts down gets lanes)
        let c = Constraints::parse(&format!("[[fixed]]\nparts = [\"T0\", \"T1\", \"T2\", \"T3\", \"T4\"{}]\n{intent}", if blocker { ", \"B1\"" } else { "" })).expect("intent");
        let placer = Placer::new(&b, &c).expect("placer");
        let start = placer.start(&c).unwrap_or_else(|e| panic!("{name}: no first placement: {e}"));
        assert!(placer.legal(&start, 20.0, 10.0), "{name}: legal");
        let moved = placer.board_at(&start, 20.0, 10.0);
        // the rule: a pad of the part within that of the pin, centre to centre
        let pin = moved.pads.iter().find(|p| p.reference == "U1" && p.num == "3").and_then(|p| p.at).expect("U1.3");
        let d = moved.pads.iter().filter(|p| p.reference == "C3").filter_map(|p| p.at).map(|q| ((q[0] - pin[0]).powi(2) + (q[1] - pin[1]).powi(2)).sqrt()).fold(f64::MAX, f64::min);
        match within {
            Some(w) => assert!(d <= w + 1e-6, "{name}: C3's nearest pad is {d:.2} mm from U1.3"),
            None => assert!(d > 2.0, "{name}: C3's nearest pad is {d:.2} mm from U1.3, clear of the lanes"),
        }
    }
}

#[test]
fn a_part_with_no_room_goes_first_and_the_others_fit_round_it() {
    use crate::constraints::Constraints;
    use crate::place::Placer;
    // A 12 x 10 board. E1 on the left edge and E2 on the right (each 4 deep, 4 tall, wanted at mid height)
    // leave a 4 mm gap; U1 is 5 x 5 and wanted at the top middle. Edge parts first, U1 has no room anywhere.
    // U1 first, each edge part slides down its edge past it. (A trial run: 18 x 19 "no room for U1" from
    // scratch, a size the shrink had reached complete, 2026-12-02.)
    let mut b = one_pad_parts(&[("A", false)], &[("E1", Some(0), 2.0, 5.0), ("E2", Some(0), 10.0, 5.0), ("U1", Some(0), 6.0, 2.5)]);
    b.outline = vec![vec![[0.0, 0.0], [12.0, 0.0], [12.0, 10.0], [0.0, 10.0]]];
    let court = |cx: f64, cy: f64, w: f64, h: f64| vec![vec![[cx - w / 2.0, cy - h / 2.0], [cx + w / 2.0, cy - h / 2.0], [cx + w / 2.0, cy + h / 2.0], [cx - w / 2.0, cy + h / 2.0]]];
    b.footprints[0].courtyard = court(2.0, 5.0, 4.0, 4.0);
    b.footprints[1].courtyard = court(10.0, 5.0, 4.0, 4.0);
    b.footprints[2].courtyard = court(6.0, 2.5, 5.0, 5.0);
    let c = Constraints::parse("[[edge]]\nside = \"left\"\nparts = [\"E1\"]\n[[edge]]\nside = \"right\"\nparts = [\"E2\"]\n").expect("intent");
    let placer = Placer::new(&b, &c).expect("placer");
    // as they stand they overlap, so the start has to place them
    assert!(!placer.legal(&placer.input_poses(), 12.0, 10.0), "the input overlaps");
    let start = placer.start(&c).unwrap_or_else(|e| panic!("no first placement: {e}"));
    assert!(placer.legal(&start, 12.0, 10.0), "legal");
    // the edge parts are still on their edges
    let moved = placer.board_at(&start, 12.0, 10.0);
    let x = |r: &str| moved.footprints.iter().find(|f| f.reference == r).map(|f| f.at[0]).expect("part");
    assert!((x("E1") - 2.0).abs() < 1e-6 && (x("E2") - 10.0).abs() < 1e-6, "E1 and E2 keep their edges: {} {}", x("E1"), x("E2"));
}

#[test]
fn a_kle_layout_gives_each_key_its_centre_and_turn() {
    use crate::keyboard::{grid, kle, Key};
    // rows: a layout as keyboard-layout-editor.com writes it, and its keys' centres (key units) and turns
    let rows: [(&str, &str, &[([f64; 2], f64)]); 6] = [
        ("two rows of three", r#"[["a","b","c"],["d","e","f"]]"#, &[([0.5, 0.5], 0.0), ([1.5, 0.5], 0.0), ([2.5, 0.5], 0.0), ([0.5, 1.5], 0.0), ([1.5, 1.5], 0.0), ([2.5, 1.5], 0.0)]),
        ("the layout's own properties first, and a 2u key", r#"[{"name":"pad"},["a",{"w":2},"b","c"]]"#, &[([0.5, 0.5], 0.0), ([2.0, 0.5], 0.0), ([3.5, 0.5], 0.0)]),
        ("a gap before a key, and a row moved down a quarter", r#"[["a",{"x":0.5},"b"],[{"y":0.25},"c"]]"#, &[([0.5, 0.5], 0.0), ([2.0, 0.5], 0.0), ([0.5, 1.75], 0.0)]),
        ("a tall key, the next one beside it as usual", r#"[[{"h":2},"a","b"]]"#, &[([0.5, 1.0], 0.0), ([1.5, 0.5], 0.0)]),
        // a cluster turned 90 clockwise about (4, 2): its first key's centre (4.5, 2.5) goes to (3.5, 2.5)
        ("a turned cluster", r#"[["a"],[{"r":90,"rx":4,"ry":2},"b","c"]]"#, &[([0.5, 0.5], 0.0), ([3.5, 2.5], 90.0), ([3.5, 3.5], 90.0)]),
        // a row after a turned row starts at the cluster's x again, one down
        ("a second row in a turned cluster", r#"[[{"r":0,"rx":2,"ry":1},"a","b"],["c"]]"#, &[([2.5, 1.5], 0.0), ([3.5, 1.5], 0.0), ([2.5, 2.5], 0.0)]),
    ];
    for (name, text, want) in rows {
        let got = kle(text).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(got.len(), want.len(), "{name}: keys");
        for (k, (g, w)) in got.iter().zip(want.iter()).enumerate() {
            assert!((g.at[0] - w.0[0]).abs() < 1e-9 && (g.at[1] - w.0[1]).abs() < 1e-9 && (g.turned - w.1).abs() < 1e-9, "{name}: key {k} is {g:?}, not {w:?}");
        }
    }
    assert!(kle("[]").is_err() && kle("{}").is_err() && kle("[[3]]").is_err(), "what is not a layout is refused");
    assert_eq!(grid(2, 2), vec![Key { at: [0.5, 0.5], turned: 0.0 }, Key { at: [1.5, 0.5], turned: 0.0 }, Key { at: [0.5, 1.5], turned: 0.0 }, Key { at: [1.5, 1.5], turned: 0.0 }]);
}

#[test]
fn a_keyboard_layout_puts_each_switch_and_its_parts_and_holds_them() {
    use crate::constraints::Constraints;
    use crate::keyboard::apply;
    use crate::place::Placer;
    // Four switches (a 2 x 2 body whose origin is a pin 0.6 left of and 0.4 below its middle, as a stock
    // MX footprint's is at a pin) and four diodes (1 x 0.6), all off the board as from a circuit.
    let mut parts: Vec<(String, Option<usize>, f64, f64)> = Vec::new();
    for n in 1..=4 {
        parts.push((format!("SW{n}"), Some(0), 30.0 + 3.0 * n as f64, 20.0));
        parts.push((format!("D{n}"), Some(0), 30.0 + 3.0 * n as f64, 25.0));
    }
    let refs: Vec<(&str, Option<usize>, f64, f64)> = parts.iter().map(|(r, n, x, y)| (r.as_str(), *n, *x, *y)).collect();
    let mut b = one_pad_parts(&[("A", false)], &refs);
    for f in b.footprints.iter_mut() {
        let (x, y) = (f.at[0], f.at[1]);
        f.courtyard = if f.reference.starts_with("SW") {
            vec![vec![[x - 0.4, y - 1.4], [x + 1.6, y - 1.4], [x + 1.6, y + 0.6], [x - 0.4, y + 0.6]]]
        } else {
            vec![vec![[x - 0.5, y - 0.3], [x + 0.5, y - 0.3], [x + 0.5, y + 0.3], [x - 0.5, y + 0.3]]]
        };
    }
    let middle = |b: &crate::model::Board, r: &str| {
        let f = b.footprints.iter().find(|f| f.reference == r).expect("part");
        let pts: Vec<[f64; 2]> = f.courtyard.concat();
        let bb = bbox_of(&pts);
        ([(bb[0] + bb[2]) / 2.0, (bb[1] + bb[3]) / 2.0], f.rot)
    };
    let dir = std::env::temp_dir().join("plumb-kb-test");
    std::fs::create_dir_all(&dir).expect("a folder");
    // the second layout: key 2 is 1.5 units right of key 1's row and turned 90 clockwise about its own corner
    std::fs::write(dir.join("turned.json"), r#"[["a"],[{"r":90,"rx":3,"ry":0},"b"]]"#).expect("layout");
    // rows: the intent, then for some parts where their middle must be and how far they are turned
    let grid = "[[keyboard]]\nrows = 2\ncols = 2\npitch = 4.5\norigin = [0.5, 0.5]\nswitches = \"SW{}\"\n[[keyboard.each]]\nparts = \"D{}\"\nat = [0.0, 1.6]\n";
    let turned = "[[keyboard]]\nlayout = \"turned.json\"\npitch = 4.0\norigin = [1.0, 1.0]\nswitches = \"SW{}\"\n[[keyboard.each]]\nparts = \"D{}\"\nat = [0.0, 1.6]\n";
    // parts given their places outright: the courtyard's middle there, turned as asked or left as it is
    let at = "[[at]]\npart = \"SW1\"\nx = 5.0\ny = 4.0\nrotation = 90\n[[at]]\npart = \"D1\"\nx = 12.0\ny = 6.0\n";
    // a grid: by a pattern, rows and columns at a pitch each way, from the first part's middle; and by a
    // list with the columns alone, centred on the 20 x 10 board, every part turned, another part with each
    let by_pattern = "[[grid]]\nparts = \"D{}\"\nrows = 2\ncols = 2\npitch = [6.0, 4.0]\nfirst = [4.0, 3.0]\n";
    let by_list = "[[grid]]\nparts = [\"D3\", \"D1\", \"D2\"]\ncols = 3\npitch = 5\nrotation = 90\n[[grid.each]]\nparts = [\"SW3\", \"SW1\", \"SW2\"]\nat = [0.0, -3.0]\n";
    let rows: [(&str, &str, &[(&str, [f64; 2], f64)]); 5] = [
        ("a grid by a pattern, from its first part", by_pattern, &[("D1", [4.0, 3.0], 0.0), ("D2", [10.0, 3.0], 0.0), ("D3", [4.0, 7.0], 0.0), ("D4", [10.0, 7.0], 0.0)]),
        ("a grid by a list, centred, with a part for each", by_list, &[("D3", [5.0, 5.0], 90.0), ("D1", [10.0, 5.0], 90.0), ("D2", [15.0, 5.0], 90.0), ("SW3", [5.0, 2.0], 0.0), ("SW2", [15.0, 2.0], 0.0)]),
        ("two parts given their places", at, &[("SW1", [5.0, 4.0], 90.0), ("D1", [12.0, 6.0], 0.0)]),
        ("a 2 x 2 grid at 4.5 mm", grid, &[("SW1", [2.75, 2.75], 0.0), ("SW2", [7.25, 2.75], 0.0), ("SW3", [2.75, 7.25], 0.0), ("SW4", [7.25, 7.25], 0.0), ("D1", [2.75, 4.35], 0.0), ("D4", [7.25, 8.85], 0.0)]),
        // key 2: its centre (3.5, 0.5) turned 90 clockwise about (3, 0) is (2.5, 0.5) units: (11, 3) mm; KiCad's
        // angle is the other way (270); its diode, 1.6 below the key in the key's frame, ends 1.6 to its left
        ("a key turned 90 clockwise", turned, &[("SW1", [3.0, 3.0], 0.0), ("SW2", [11.0, 3.0], 270.0), ("D2", [9.4, 3.0], 270.0)]),
    ];
    for (name, intent, want) in rows {
        let c = Constraints::parse(intent).expect("intent");
        let (moved, held) = apply(&b, &c, &dir).unwrap_or_else(|e| panic!("{name}: {e}"));
        for (r, at, rot) in want {
            let (m, got_rot) = middle(&moved, r);
            assert!((m[0] - at[0]).abs() < 1e-6 && (m[1] - at[1]).abs() < 1e-6, "{name}: {r}'s middle is at {m:?}, not {at:?}");
            assert!((got_rot - rot).abs() < 1e-6, "{name}: {r} is turned {got_rot}, not {rot}");
        }
        // each part's pad went with it
        let sw1 = moved.footprints.iter().find(|f| f.reference == "SW1").expect("SW1");
        let pad = moved.pads.iter().find(|p| p.reference == "SW1").and_then(|p| p.at).expect("SW1's pad");
        assert!((pad[0] - sw1.at[0]).abs() < 1e-6 && (pad[1] - sw1.at[1]).abs() < 1e-6, "{name}: SW1's pad is at its origin still");
        // and they are held: fixed in the intent the placement gets, legal as they stand
        let fixed: Vec<&String> = held.fixed.iter().flat_map(|f| f.parts.iter()).collect();
        assert!(want.iter().all(|(r, _, _)| fixed.iter().any(|f| f == r)), "{name}: fixed: {fixed:?}");
        if name.starts_with("a 2 x 2") {
            let placer = Placer::new(&moved, &held).expect("placer");
            assert!(placer.legal(&placer.input_poses(), 20.0, 10.0), "{name}: legal as placed: {:?}", placer.problems(&placer.input_poses(), 20.0, 10.0));
        }
    }
    // A switch drawn with its socket: the courtyard hangs off one side, and the stem's hole (4 mm,
    // unplated; the socket's two are 3 mm) is the key's centre. The hole stands on the key's place,
    // and on the courtyard's middle again where no one hole is the largest.
    for (name, socket_hole, on_hole) in [("a stem hole larger than the others", 3.0, true), ("three holes of a size", 4.0, false)] {
        let mut with_holes = b.clone();
        let (at, origin) = (with_holes.footprints.iter().find(|f| f.reference == "SW1").expect("SW1").at, [0.5, 0.5]);
        for (dx, dy, size) in [(1.5, 0.2, 4.0), (0.2, -1.0, socket_hole), (2.4, -0.6, socket_hole)] {
            let mut hole: crate::model::Pad = serde_json::from_value(pad(None, 0, at[0] + dx, at[1] + dy, size, size)).expect("a pad");
            hole.reference = "SW1".into();
            hole.drill = Some([at[0] + dx, at[1] + dy, size]);
            hole.plated = false;
            with_holes.pads.push(hole);
        }
        let (moved, _) = apply(&with_holes, &Constraints::parse(grid).expect("intent"), &dir).unwrap_or_else(|e| panic!("{name}: {e}"));
        let stem = moved.pads.iter().filter(|p| p.reference == "SW1").filter_map(|p| p.drill).find(|d| (d[2] - 4.0).abs() < 1e-9).expect("the stem's hole");
        let key = [origin[0] + 2.25, origin[1] + 2.25];
        assert_eq!((stem[0] - key[0]).abs() < 1e-6 && (stem[1] - key[1]).abs() < 1e-6, on_hole, "{name}: the stem's hole is at {stem:?}, the key's centre at {key:?}");
        let (m, _) = middle(&moved, "SW1");
        assert_eq!((m[0] - key[0]).abs() < 1e-6 && (m[1] - key[1]).abs() < 1e-6, !on_hole, "{name}: the courtyard's middle is at {m:?}");
    }
    // a place off the board, a part given two, and a part the board lacks are refused; so is a grid
    // that does not say what it is
    for (name, intent, says) in [
        ("more parts than places", "[[grid]]\nparts = [\"D1\", \"D2\", \"D3\"]\nrows = 1\ncols = 2\npitch = 5\n", "3 parts are named for 1 x 2 places"),
        ("a pattern with no number", "[[grid]]\nparts = \"D\"\nrows = 1\ncols = 2\npitch = 5\n", "has no {}"),
        ("a pattern and no rows", "[[grid]]\nparts = \"D{}\"\ncols = 2\npitch = 5\n", "takes rows and cols"),
        ("no pitch to speak of", "[[grid]]\nparts = \"D{}\"\nrows = 1\ncols = 2\npitch = 0\n", "is no pitch"),
        ("a part on two grids", "[[grid]]\nparts = [\"D1\", \"D2\"]\ncols = 2\npitch = 5\n[[grid]]\nparts = [\"D2\", \"D3\"]\ncols = 2\npitch = 5\nfirst = [3.0, 8.0]\n", "D2 is given a place twice"),
        ("a part the board lacks", "[[grid]]\nparts = \"D{}\"\nrows = 1\ncols = 6\npitch = 2\n", "there is no D5"),
        ("off the board", "[[at]]\npart = \"D1\"\nx = 25.0\ny = 6.0\n", "off the board"),
        ("twice", "[[at]]\npart = \"D1\"\nx = 5.0\ny = 6.0\n[[at]]\npart = \"D1\"\nx = 8.0\ny = 6.0\n", "twice"),
        ("not there", "[[at]]\npart = \"D9\"\nx = 5.0\ny = 6.0\n", "no D9"),
    ] {
        let e = apply(&b, &Constraints::parse(intent).expect("intent"), &dir).err().unwrap_or_default();
        assert!(e.contains(says), "{name}: {e}");
    }
    // a layout with more keys than switches is refused, naming the missing one
    let c = Constraints::parse("[[keyboard]]\nrows = 2\ncols = 3\nswitches = \"SW{}\"\n").expect("intent");
    let e = apply(&b, &c, &dir).err().unwrap_or_default();
    assert!(e.contains("SW5"), "a missing switch is named: {e}");
}

#[test]
fn a_current_through_a_via_is_judged_by_the_vias_barrel() {
    use crate::constraints::Constraints;
    use crate::model::OutVia;
    use crate::review::{carry, review};
    // +5V from a pad on the top to a pad on the bottom: the current passes through a via. A 0.3 mm
    // drill's barrel (25 um of plating) carries what a 0.67 mm track of 1 oz copper does: enough for 1 A
    // (0.30 mm), not for 2 A (0.78 mm), and two side by side share it (1.35 mm). The router drills its
    // own via as large as the current needs, the ring as wide as the class's, up to 1 mm; past that the
    // review says so.
    // rows: the amps; the drill the router's via gets; the drill a via someone drew has instead (none:
    // the router's stands) and how many more are drawn beside it; the check's status, and whether the
    // summary names vias
    let rows: [(&str, f64, f64, Option<f64>, usize, &str, bool); 6] = [
        ("1 A: the class's via carries it", 1.0, 0.3, None, 0, "pass", false),
        ("2 A: the router drills its via larger", 2.0, 0.35, None, 0, "pass", false),
        ("4 A: larger still", 4.0, 0.95, None, 0, "pass", false),
        ("5 A: more than the largest via carries, and said", 5.0, 1.0, None, 0, "warn", true),
        ("2 A through one 0.3 mm via someone drew", 2.0, 0.35, Some(0.3), 0, "warn", true),
        ("2 A through two of those side by side", 2.0, 0.35, Some(0.3), 1, "pass", false),
    ];
    for (name, amps, drilled, drawn, more, want, says) in rows {
        let pads = vec![pad(Some(0), 0, 4.0, 5.0, 1.2, 1.2), pad(Some(0), 1, 16.0, 5.0, 1.2, 1.2)];
        let mut b = board(&[("+5V", false)], 0.25, pads, vec![], vec![]);
        b.classes.get_mut("Default").expect("class").via_d = 0.6;
        b.classes.get_mut("Default").expect("class").via_drill = 0.3;
        let intent = Constraints::parse(&format!("[[current]]\nnets = [\"+5V\"]\namps = {amps}\n")).expect("intent");
        carry(&mut b, &intent);
        let mut out = route(&b);
        assert_eq!(out.missing, 0, "{name}: connected");
        assert_eq!(out.vias.len(), 1, "{name}: through one via");
        let v = &out.vias[0];
        assert!((v.drill - drilled).abs() < 1e-9 && (v.d - v.drill - 0.3).abs() < 1e-9, "{name}: drilled {} in {} (wanted {drilled}, the ring as the class's)", v.drill, v.d);
        if let Some(drill) = drawn {
            out.vias[0].drill = drill;
        }
        for k in 0..more {
            let v = &out.vias[0];
            let beside = OutVia { net: v.net.clone(), p: [v.p[0], v.p[1] + 0.8 * (k + 1) as f64], d: v.d, drill: v.drill, layers: v.layers };
            out.vias.push(beside);
        }
        let checks = review(&b, &out, &intent);
        let c = checks.iter().find(|c| c.check == "current").expect("a current check");
        assert_eq!(c.status, want, "{name}: {} {:?}", c.summary, c.items);
        assert_eq!(c.summary.contains("via"), says, "{name}: {}", c.summary);
        assert!(c.items.iter().any(|i| i.get("vias").is_some()), "{name}: the vias are listed: {:?}", c.items);
    }
}

#[test]
fn a_net_with_a_piece_that_cannot_be_joined_still_gives_way_to_the_others() {
    // One layer, a wall across the board with one slot in it, wide enough for one track and its
    // clearance, not for two. A and B both run left to right, so one of them stays apart. A has a
    // third pad boxed in by pads of no net, which no track can leave. A's soft route used to stop at
    // that pad and forget that its other track lay beside B's in the slot, nearer than the clearance:
    // nothing was asked to move, and the two were written that way (a clearance error and a short on
    // a board routed with copper already on it: gen0023 cut and finished, 2026-12-03).
    // rows: where the boxed-in pad stands
    for (name, x, y) in [("boxed in on the left", 4.0, 8.0), ("boxed in on the right", 16.0, 8.0)] {
        let no_vias = json!({"layers": [0, 1], "poly": [[0.0, 0.0], [20.0, 0.0], [20.0, 10.0], [0.0, 10.0]], "no_tracks": false, "no_vias": true});
        let no_back = json!({"layers": [1], "poly": [[0.0, 0.0], [20.0, 0.0], [20.0, 10.0], [0.0, 10.0]], "no_tracks": true, "no_vias": true});
        let mut pads = vec![
            pad(Some(0), 0, 0.9, 5.0, 0.6, 0.6),
            pad(Some(0), 0, 19.1, 5.0, 0.6, 0.6),
            pad(Some(0), 0, x, y, 0.6, 0.6),
            pad(Some(1), 0, 0.9, 2.0, 0.6, 0.6),
            pad(Some(1), 0, 19.1, 2.0, 0.6, 0.6),
            // the wall, and its slot from 4.5 to 5.5
            pad(None, 0, 10.0, 2.25, 1.0, 4.5),
            pad(None, 0, 10.0, 7.75, 1.0, 4.5),
        ];
        // the ring: 0.3 mm off the pad all round
        pads.extend([pad(None, 0, x, y - 0.8, 2.0, 0.4), pad(None, 0, x, y + 0.8, 2.0, 0.4), pad(None, 0, x - 0.8, y, 0.4, 0.8), pad(None, 0, x + 0.8, y, 0.4, 0.8)]);
        let b = board(&[("A", false), ("B", false)], 0.25, pads, vec![no_vias, no_back], vec![]);
        let out = route(&b);
        assert!(out.missing >= 2, "{name}: the boxed-in pad and one of the two through the slot stay unconnected ({} missing)", out.missing);
        assert!(smallest_gap(&b, &out) >= CLEARANCE - 1e-6, "{name}: nothing lies nearer anything than the clearance: smallest gap {:.3}", smallest_gap(&b, &out));
    }
}

#[test]
fn a_region_routed_again_is_kept_only_if_it_is_better() {
    // Regional repair on boards it cannot help: one layer, two nets that cross (one of them
    // cannot get round the other), and the wall with a slot for one track. The copper in a box
    // round the place is taken off and negotiated again, nothing is gained, and the board goes
    // back exactly as it was: the same tracks as with no repair, and nothing nearer than the
    // clearance. (Where it does help is shown on the generated boards: gen0133 and gen0135
    // complete with it, 2026-12-03; no small board made by hand fails without it and not with.)
    let no_vias = || json!({"layers": [0, 1], "poly": [[0.0, 0.0], [20.0, 0.0], [20.0, 10.0], [0.0, 10.0]], "no_tracks": false, "no_vias": true});
    let no_back = || json!({"layers": [1], "poly": [[0.0, 0.0], [20.0, 0.0], [20.0, 10.0], [0.0, 10.0]], "no_tracks": true, "no_vias": true});
    let crossed = vec![pad(Some(0), 0, 0.9, 5.0, 0.6, 0.6), pad(Some(0), 0, 19.1, 5.0, 0.6, 0.6), pad(Some(1), 0, 10.0, 0.6, 0.6, 0.6), pad(Some(1), 0, 10.0, 9.4, 0.6, 0.6)];
    let slot = vec![
        pad(Some(0), 0, 0.9, 5.0, 0.6, 0.6),
        pad(Some(0), 0, 19.1, 5.0, 0.6, 0.6),
        pad(Some(1), 0, 0.9, 2.0, 0.6, 0.6),
        pad(Some(1), 0, 19.1, 2.0, 0.6, 0.6),
        pad(None, 0, 10.0, 2.25, 1.0, 4.5),
        pad(None, 0, 10.0, 7.75, 1.0, 4.5),
    ];
    for (name, pads) in [("two nets that cross on one layer", crossed), ("two nets and a slot for one", slot)] {
        let b = board(&[("A", false), ("B", false)], 0.25, pads, vec![no_vias(), no_back()], vec![]);
        let with = |repair: &str| run::route(&b, setup::options(&["--repair".to_string(), repair.to_string()], &b));
        let (plain, repaired) = (with("0"), with("1"));
        assert_eq!(plain.missing, 1, "{name}: one connection cannot be made");
        assert_eq!(repaired.missing, 1, "{name}: nor with the region routed again");
        let copper = |o: &Output| -> Vec<(String, usize, [i64; 4])> { o.tracks.iter().map(|t| (t.net.clone(), t.layer, [t.a[0], t.a[1], t.b[0], t.b[1]].map(|v| (v * 1000.0).round() as i64))).collect() };
        assert_eq!(copper(&repaired), copper(&plain), "{name}: the board is put back exactly as it was");
        assert!(smallest_gap(&b, &repaired) >= CLEARANCE - 1e-6, "{name}: smallest gap {:.3}", smallest_gap(&b, &repaired));
    }
}

#[test]
fn a_try_taken_up_again_gives_what_the_same_try_routed_again_gives() {
    // Several settings at once on boards none of them completes, so every one goes to the second
    // stage (the regional repair). There a run kept from the first stage goes on from where it
    // stood; where the runs are not kept (a board too big for them all in memory) the same run is
    // routed again from nothing and then repaired. Both have to give the same answer: the same
    // setting chosen, the same line for every setting but its seconds, the same copper. (Routing
    // again cost the second stage about twice its time on the carrier board, 2026-12-03.)
    // rows: the two nets that cross on one layer; the wall with a slot for one track of two
    let no_vias = || json!({"layers": [0, 1], "poly": [[0.0, 0.0], [20.0, 0.0], [20.0, 10.0], [0.0, 10.0]], "no_tracks": false, "no_vias": true});
    let no_back = || json!({"layers": [1], "poly": [[0.0, 0.0], [20.0, 0.0], [20.0, 10.0], [0.0, 10.0]], "no_tracks": true, "no_vias": true});
    let crossed = vec![pad(Some(0), 0, 0.9, 5.0, 0.6, 0.6), pad(Some(0), 0, 19.1, 5.0, 0.6, 0.6), pad(Some(1), 0, 10.0, 0.6, 0.6, 0.6), pad(Some(1), 0, 10.0, 9.4, 0.6, 0.6)];
    let slot = vec![
        pad(Some(0), 0, 0.9, 5.0, 0.6, 0.6),
        pad(Some(0), 0, 19.1, 5.0, 0.6, 0.6),
        pad(Some(1), 0, 0.9, 2.0, 0.6, 0.6),
        pad(Some(1), 0, 19.1, 2.0, 0.6, 0.6),
        pad(None, 0, 10.0, 2.25, 1.0, 4.5),
        pad(None, 0, 10.0, 7.75, 1.0, 4.5),
    ];
    for (name, pads) in [("two nets that cross on one layer", crossed), ("two nets and a slot for one", slot)] {
        let b = board(&[("A", false), ("B", false)], 0.25, pads, vec![no_vias(), no_back()], vec![]);
        let summary = |keep: bool| {
            let (out, best, lines) = crate::tries::route_keeping(&b, &[], 6, 3, Some(keep));
            // a line without its seconds ("..., 0.1 s" and what follows it)
            let lines: Vec<String> = lines.iter().map(|l| format!("{}{}", l.rsplitn(2, " vias, ").last().unwrap(), if l.ends_with("routed again") { " (repaired)" } else { "" })).collect();
            (best, out.missing, lines, out.tracks.iter().map(|t| format!("{} {} {:?} {:?} {}", t.net, t.layer, t.a, t.b, t.w)).collect::<Vec<_>>())
        };
        let (kept, again) = (summary(true), summary(false));
        assert_eq!(kept.1, 1, "{name}: one connection cannot be made, so the second stage runs");
        assert_eq!(kept, again, "{name}: taken up again and routed again differ");
    }
}

#[test]
fn a_pad_outside_the_outline_is_said_to_be_outside_it() {
    // A pad that lies outside the board's outline cannot be reached by any track, and the reason
    // given has to say that. It said "hemmed in by keep-out, board edge: move parts apart, or add
    // a layer" for every connection of a board whose edge drawing KiCad builds into two discs at
    // the corners, with nearly every pad outside them (PCBWorld's kitspace Oak: corner arcs that
    // close on themselves, 2026-12-04): advice that sends a reader to move parts that are not in
    // the way.
    // rows: the outline's rings, and where the second pad is
    let whole = json!([[[0.0, 0.0], [20.0, 0.0], [20.0, 10.0], [0.0, 10.0]]]);
    let two = json!([[[0.0, 0.0], [8.0, 0.0], [8.0, 10.0], [0.0, 10.0]], [[12.0, 0.0], [20.0, 0.0], [20.0, 10.0], [12.0, 10.0]]]);
    for (name, rings, x, outside) in [("between two pieces of the board", two.clone(), 10.0, true), ("beside the board", whole.clone(), 25.0, true), ("on the other piece of the board", two, 16.0, false)] {
        let mut b = board(&[("A", false)], 0.25, vec![pad(Some(0), 0, 3.0, 5.0, 1.0, 1.0), pad(Some(0), 0, x, 5.0, 1.0, 1.0)], vec![], vec![]);
        b.outline = serde_json::from_value(rings).unwrap();
        assert_eq!(crate::why::pads_off_board(&b).len(), outside as usize, "{name}");
        let out = route(&b);
        assert_eq!(out.missing, 1, "{name}: the connection cannot be made");
        let why = out.gaps.iter().map(|g| g.why.clone()).collect::<Vec<_>>().join(" | ");
        assert_eq!(why.contains("outside the board's outline"), outside, "{name}: {why}");
        assert!(!outside || !why.contains("move parts apart"), "{name}: {why}");
    }
}

#[test]
fn tries_in_groups_stop_at_the_first_group_that_completes_the_board() {
    // A board so big that its tries run a few at a time (memory) took an hour and more for all
    // 21 though the first alone completed it in four minutes (PCBWorld's 0620 memsarray, 350 x
    // 190 mm on four layers, 2026-12-04). So on such a board the tries go in groups, in order,
    // and stop after the first group in which one completes the board with every rule met. The
    // size of a group comes from the board alone, so the answer is the same on any machine.
    // rows: a board every setting completes (a wall to go round); one none completes (two nets that cross on one layer)
    let easy = vec![pad(Some(0), 0, 3.0, 3.0, 1.0, 1.0), pad(Some(0), 0, 17.0, 7.0, 1.0, 1.0), pad(Some(1), 0, 3.0, 7.0, 1.0, 1.0), pad(Some(1), 0, 17.0, 3.0, 1.0, 1.0), pad(None, 0, 10.0, 5.0, 1.0, 6.0)];
    let crossed = vec![pad(Some(0), 0, 0.9, 5.0, 0.6, 0.6), pad(Some(0), 0, 19.1, 5.0, 0.6, 0.6), pad(Some(1), 0, 10.0, 0.6, 0.6, 0.6), pad(Some(1), 0, 10.0, 9.4, 0.6, 0.6)];
    let no_vias = || json!({"layers": [0, 1], "poly": [[0.0, 0.0], [20.0, 0.0], [20.0, 10.0], [0.0, 10.0]], "no_tracks": false, "no_vias": true});
    let no_back = || json!({"layers": [1], "poly": [[0.0, 0.0], [20.0, 0.0], [20.0, 10.0], [0.0, 10.0]], "no_tracks": true, "no_vias": true});
    let summary = |b: &Board, n: usize, threads: usize, group: usize| {
        let (out, best, lines) = crate::tries::route_in_groups(b, &[], n, threads, None, group);
        (best, out.missing, lines.len(), out.tracks.iter().map(|t| format!("{} {} {:?} {:?} {}", t.net, t.layer, t.a, t.b, t.w)).collect::<Vec<_>>())
    };
    let b = board(&[("A", false), ("B", false)], 0.25, easy, vec![], vec![]);
    for group in [1, 2, 4] {
        let got = summary(&b, 6, 3, group);
        assert_eq!(got.2, group, "completed in the first group of {group}: no more tries run");
        assert_eq!(got, summary(&b, group, 3, group), "a first group of {group} is the first {group} tries");
        assert_eq!(got, summary(&b, 6, 1, group), "a group of {group} on one thread and on three differ");
    }
    assert_eq!(summary(&b, 6, 3, 6).2, 6, "all in one group: all of them run");
    let b = board(&[("A", false), ("B", false)], 0.25, crossed, vec![no_vias(), no_back()], vec![]);
    let all = summary(&b, 6, 3, 6);
    assert_eq!(all.1, 1, "one connection cannot be made");
    for group in [1, 2, 4] {
        assert_eq!(summary(&b, 6, 3, group), all, "no group completes it: every try runs, in groups of {group} as all at once");
    }
    // a board of ordinary size has all its tries in one group; one four times 0620's has one try in each
    assert_eq!(crate::tries::group_of(&b, 0.05, 21), 21);
    let mut big = b.clone();
    big.layers = 4;
    big.outline = vec![vec![[0.0, 0.0], [350.0, 0.0], [350.0, 190.0], [0.0, 190.0]]];
    assert_eq!(crate::tries::group_of(&big, 0.05, 21), 5);
    assert_eq!(crate::tries::group_of(&big, 0.025, 21), 1);
}

#[test]
fn a_region_routed_again_counts_every_net_it_leaves_unconnected() {
    // One layer, a wall with a slot two tracks wide, three nets that all have to go through it: one
    // of them stays unconnected whatever is done. Routing the region round it again may push out a
    // net whose track only passes through the box (neither end in it, so it was not cut): that net
    // is then missing a connection too, and has to be counted. It was not: on PCBWorld's f-91w a
    // box was kept as "1 missing -> 0" while three nets outside it had lost all their copper, and
    // the result said complete (KiCad's DRC said otherwise), 2026-12-03. (No board this small
    // shows that fault, 108 tried: this holds the count to the copper on boards where a net must
    // stay out; the proof of the fix is that board.)
    // rows: where the three nets cross the board (y of each one's pads)
    for (name, ys) in [("spread evenly", [3.5, 5.0, 6.5]), ("two below the slot", [5.0, 7.0, 8.5]), ("two above it", [1.5, 3.0, 5.0])] {
        let no_vias = json!({"layers": [0, 1], "poly": [[0.0, 0.0], [20.0, 0.0], [20.0, 10.0], [0.0, 10.0]], "no_tracks": false, "no_vias": true});
        let no_back = json!({"layers": [1], "poly": [[0.0, 0.0], [20.0, 0.0], [20.0, 10.0], [0.0, 10.0]], "no_tracks": true, "no_vias": true});
        let mut pads = Vec::new();
        for (k, y) in ys.iter().enumerate() {
            pads.push(pad(Some(k), 0, 0.9, *y, 0.6, 0.6));
            pads.push(pad(Some(k), 0, 19.1, *y, 0.6, 0.6));
        }
        // the wall, and its slot from 4.4 to 5.6: two 0.25 mm tracks at 0.2 mm, not three
        pads.extend([pad(None, 0, 10.0, 2.2, 1.0, 4.4), pad(None, 0, 10.0, 7.8, 1.0, 4.4)]);
        let b = board(&[("A", false), ("B", false), ("C", false)], 0.25, pads, vec![no_vias, no_back], vec![]);
        for repair in ["0", "1"] {
            let out = run::route(&b, setup::options(&["--repair".to_string(), repair.to_string()], &b));
            let mut routed: Vec<&str> = out.tracks.iter().map(|t| t.net.as_str()).collect();
            routed.sort();
            routed.dedup();
            assert_eq!(routed.len(), 2, "{name}, repair {repair}: two of the three go through the slot ({routed:?})");
            assert_eq!(out.missing, 1, "{name}, repair {repair}: and the third is counted as missing");
            assert_eq!(out.failed.len(), 1, "{name}, repair {repair}: and named ({:?})", out.failed);
            assert!(smallest_gap(&b, &out) >= CLEARANCE - 1e-6, "{name}, repair {repair}: smallest gap {:.3}", smallest_gap(&b, &out));
        }
    }
}

#[test]
fn a_slot_is_as_long_and_as_narrow_as_it_is_cut() {
    // An unplated slot 1 mm wide and 7 mm long, upright at x = 10 (an isolation slot under a chip),
    // with the chip's pads 1.4 mm either side of it. Taken for a round hole 7 mm across it swallowed
    // those pads ("cannot reach even with no other net routed": PCBWorld's ISO-port board, eight
    // connections, 2026-12-03). As a slot: the pads beside it are reached, and a net with a pad on
    // each side goes round its end, never through it.
    let slot = |ends: Option<[[f64; 2]; 2]>| {
        let mut v = json!({"net": null, "polys": {}, "drill": [10.0, 5.0, 1.0], "at": [10.0, 5.0]});
        if let Some(e) = ends {
            v["slot"] = json!(e);
        }
        v
    };
    let pads = |hole: Value| {
        vec![
            pad(Some(0), 0, 8.6, 5.0, 0.6, 0.6),
            pad(Some(0), 0, 3.0, 5.0, 0.6, 0.6),
            pad(Some(1), 0, 11.4, 5.0, 0.6, 0.6),
            pad(Some(1), 0, 17.0, 5.0, 0.6, 0.6),
            pad(Some(2), 0, 8.6, 3.5, 0.6, 0.6),
            pad(Some(2), 0, 11.4, 3.5, 0.6, 0.6),
            hole,
        ]
    };
    let nets = [("A", false), ("B", false), ("C", false)];
    let b = board(&nets, 0.25, pads(slot(Some([[10.0, 2.0], [10.0, 8.0]]))), vec![], vec![]);
    let out = route(&b);
    assert_eq!(out.missing, 0, "the pads beside the slot are reached: {:?}", out.gaps.iter().map(|g| g.why.clone()).collect::<Vec<_>>());
    // no track's centre line comes within the slot's half width, the hole clearance and its own half width of the slot's line
    let near = out.tracks.iter().map(|t| {
        let steps = 200;
        (0..=steps).map(|k| { let f = k as f64 / steps as f64; let p = [t.a[0] + f * (t.b[0] - t.a[0]), t.a[1] + f * (t.b[1] - t.a[1])]; Shape::Seg([10.0, 2.0], [10.0, 8.0], 0.5).dist(p) - t.w / 2.0 }).fold(f64::MAX, f64::min)
    }).fold(f64::MAX, f64::min);
    assert!(near >= 0.25 - 1e-6, "every track keeps the hole clearance from the slot: nearest {near:.3}");
    assert!(out.tracks.iter().any(|t| t.net == "C") && smallest_gap(&b, &out) >= CLEARANCE - 1e-6);
    // the same hole given as round, 1 mm across (no slot): C may go straight across where the slot would have been
    let round = board(&nets, 0.25, pads(slot(None)), vec![], vec![]);
    let straight = route(&round);
    assert_eq!(straight.missing, 0);
    assert!(length(&straight, "C") < length(&out, "C") - 1.0, "round the slot's end is the longer way: {:.2} against {:.2}", length(&out, "C"), length(&straight, "C"));
}

#[test]
fn two_pads_of_a_net_are_joined_only_where_their_copper_overlaps() {
    // Two pads of one net, 1.9 mm square, one above the other, and a third pad of the net across the
    // board. KiCad joins two shapes where they overlap; a hair apart they are two pieces and each
    // needs its track. On the grid their cells lay side by side and the pair read as one piece: two
    // test points that just touched got no track between them (PCBWorld's MAGFest badge, 2026-12-03).
    // rows: the gap between the two pads' edges (below zero: they overlap), and how many of the two have to have a track ending in them
    for (name, gap, each_has_a_track) in [("0.02 mm apart", 0.02, true), ("0.001 mm apart", 0.001, true), ("0.3 mm over each other", -0.3, false), ("1 mm apart", 1.0, true)] {
        let second = 3.0 + 1.9 + gap;
        let pads = vec![pad(Some(0), 0, 5.0, 3.0, 1.9, 1.9), pad(Some(0), 0, 5.0, second, 1.9, 1.9), pad(Some(0), 0, 15.0, 3.0, 1.9, 1.9)];
        let b = board(&[("N", false)], 0.25, pads, vec![], vec![]);
        let out = route(&b);
        assert_eq!(out.missing, 0, "{name}: connected");
        // joined as KiCad joins: a track's copper lies over the pad's by more than a hair
        let reached = |cy: f64| {
            let pad_shape = Shape::Poly(vec![[4.05, cy - 0.95], [5.95, cy - 0.95], [5.95, cy + 0.95], [4.05, cy + 0.95]]);
            out.tracks.iter().any(|t| (0..=100).any(|k| { let f = k as f64 / 100.0; pad_shape.dist([t.a[0] + f * (t.b[0] - t.a[0]), t.a[1] + f * (t.b[1] - t.a[1])]) < t.w / 2.0 - 0.02 }))
        };
        assert!(!each_has_a_track || (reached(3.0) && reached(second)), "{name}: a track's copper lies over each of the two pads (first {}, second {})", reached(3.0), reached(second));
        assert!(out.tracks.len() <= 4, "{name}: and it takes a track or two, not a stub for every cell ({} tracks)", out.tracks.len());
    }
}

#[test]
fn a_pad_with_no_plated_hole_joins_on_its_first_layer_only() {
    // A surface pad with copper on both sides and no hole (an edge connector's), and a pad of its net
    // on the back either side of it. KiCad's connectivity has such a pad on the first copper layer of
    // its stack and nowhere else (connectivity_items.cpp: SMD, CONN and NPTH pads), so back-side
    // tracks that end on its back copper are joined to nothing; the router took them for joined
    // (PCBWorld's Kefersender board: an SMA edge connector, two ground tracks, 2026-12-03).
    // rows: the middle pad's hole, plated or not (none: a surface pad), and whether the net needs a via
    let rows: [(&str, Option<f64>, bool, bool); 3] = [("no hole: a surface pad on both sides", None, true, true), ("an unplated hole", Some(0.8), false, true), ("a plated hole", Some(0.8), true, false)];
    for (name, drill, plated, needs_via) in rows {
        let both = |cx: f64, cy: f64, w: f64, h: f64| {
            let (x0, y0, x1, y1) = (cx - w / 2.0, cy - h / 2.0, cx + w / 2.0, cy + h / 2.0);
            let poly = json!([[x0, y0], [x1, y0], [x1, y1], [x0, y1]]);
            json!({"net": 0, "polys": {"0": poly, "1": poly}, "drill": drill.map(|d| json!([cx, cy, d])), "plated": plated, "at": [cx, cy]})
        };
        let pads = vec![both(10.0, 5.0, 4.0, 1.5), pad(Some(0), 1, 3.0, 5.0, 0.8, 0.8), pad(Some(0), 1, 17.0, 5.0, 0.8, 0.8)];
        let b = board(&[("N", false)], 0.25, pads, vec![], vec![]);
        let out = route(&b);
        assert_eq!(out.missing, 0, "{name}: connected");
        assert_eq!(pieces_as_kicad(&b, &out, 0), 1, "{name}: one piece as KiCad joins copper (the pad on its first layer only, unless its hole is plated)");
        assert_eq!(!out.vias.is_empty(), needs_via, "{name}: {} vias (the back pads reach the middle pad's front, where it joins, only through one)", out.vias.len());
    }
}

/// How many pieces a net's pads, tracks and vias make, joined as KiCad joins copper: two things
/// are joined where their copper overlaps on a layer, a pad counting only on the layers
/// `Pad::joins_on` gives it.
fn pieces_as_kicad(board: &Board, out: &Output, net: usize) -> usize {
    let name = board.nets[net].name.as_str();
    // (layers it is on, its shape as copper)
    let mut things: Vec<(Vec<usize>, Shape)> = Vec::new();
    for p in board.pads.iter().filter(|p| p.net == Some(net)) {
        for (k, poly) in &p.polys {
            let l: usize = k.parse().unwrap();
            if p.joins_on(l) {
                things.push((if p.drill.is_some() && p.plated { (0..board.layers).collect() } else { vec![l] }, Shape::Poly(poly.clone())));
            }
        }
    }
    let pads = things.len();
    for t in out.tracks.iter().filter(|t| t.net == name) {
        things.push((vec![t.layer], Shape::Seg(t.a, t.b, t.w / 2.0)));
    }
    for v in out.vias.iter().filter(|v| v.net == name) {
        things.push(((v.layers[0]..=v.layers[1]).collect(), Shape::Circle(v.p, v.d / 2.0)));
    }
    // (copper that was on the board before)
    for t in board.tracks.iter().filter(|t| t.net == Some(net)) {
        things.push((vec![t.layer], Shape::Seg(t.a, t.b, t.w / 2.0)));
    }
    for v in board.vias.iter().filter(|v| v.net == Some(net)) {
        let l = v.layers.unwrap_or([0, board.layers - 1]);
        things.push(((l[0]..=l[1]).collect(), Shape::Circle(v.p, v.d / 2.0)));
    }
    // points along each thing's middle, and how far its copper reaches from them
    let spine = |s: &Shape| -> (Vec<P>, f64) {
        match s {
            Shape::Seg(a, b, hw) => ((0..=200).map(|k| { let f = k as f64 / 200.0; [a[0] + f * (b[0] - a[0]), a[1] + f * (b[1] - a[1])] }).collect(), *hw),
            Shape::Circle(c, r) => (vec![*c], *r),
            Shape::Poly(v) => (v.clone(), 0.0),
        }
    };
    let touch = |a: &Shape, b: &Shape| {
        let ((pa, ra), (pb, rb)) = (spine(a), spine(b));
        pa.iter().any(|q| b.dist(*q) < ra - 1e-6) || pb.iter().any(|q| a.dist(*q) < rb - 1e-6)
    };
    let mut group: Vec<usize> = (0..things.len()).collect();
    for i in 0..things.len() {
        for j in 0..i {
            if things[i].0.iter().any(|l| things[j].0.contains(l)) && touch(&things[i].1, &things[j].1) {
                let (a, b) = (group[i], group[j]);
                group.iter_mut().filter(|g| **g == a).for_each(|g| *g = b);
            }
        }
    }
    // (pieces that hold a pad: a loose end of track is not a missing connection)
    let mut with_pads: Vec<usize> = group[..pads].to_vec();
    with_pads.sort();
    with_pads.dedup();
    with_pads.len()
}

#[test]
fn copper_of_a_net_a_hair_apart_is_not_joined() {
    // A via of the net stands a fiftieth of a millimetre from one of its pads, joined to nothing.
    // On the grid the via's cells and the pad's lie side by side, and the two read as one piece: the
    // way from the pad to the rest of the net was taken as made through the via (PCBWorld's LED matrix
    // board: a ground via 0.02 mm from a ground pad, one connection missing and the router sure of
    // none, 2026-12-03). KiCad joins copper that overlaps, and nothing else.
    // rows: the gap between the pad's edge and the via's copper (below zero: they overlap)
    for (name, gap) in [("0.02 mm apart", 0.02), ("0.045 mm apart", 0.045), ("0.2 mm into each other", -0.2)] {
        let pads = vec![pad(Some(0), 0, 5.0, 5.0, 1.0, 1.0), pad(Some(0), 1, 15.0, 5.0, 1.0, 1.0)];
        let mut b = board(&[("N", false)], 0.25, pads, vec![], vec![]);
        b.vias = serde_json::from_value(json!([{"net": 0, "p": [5.5 + gap + 0.4, 5.0], "d": 0.8, "drill": 0.4}])).expect("a via");
        let out = route(&b);
        assert_eq!(out.missing, 0, "{name}: connected");
        assert_eq!(pieces_as_kicad(&b, &out, 0), 1, "{name}: one piece as KiCad joins copper ({} tracks, {} vias drawn)", out.tracks.len(), out.vias.len());
    }
}

#[test]
fn a_track_that_fits_with_exactly_the_margin_to_spare_goes_through() {
    // A wall of copper across the board with one opening, the back closed: the only way from one
    // pad of S to the other is through the opening. A 0.2 mm track at 0.2 mm clearance with the
    // grid's 0.01 mm margin each side needs 0.62 mm. An opening of exactly that left the cell on
    // its middle line a tie that rounding lost, and the way was shut (PCBWorld's 0638: 0.15 mm
    // tracks between the balls of a 0.8 mm BGA, 0.47 mm apart, 26 connections, 2026-12-04).
    // rows: the opening's width, and whether a track may pass
    for (name, opening, passes) in [("exactly what it needs", 0.62, true), ("a hair more", 0.63, true), ("the clearance but not the margin", 0.61, false), ("less than the clearance", 0.55, false)] {
        let half = (10.0 - opening) / 2.0;
        let pads = vec![
            pad(Some(0), 0, 5.0, 5.0, 0.6, 0.6),
            pad(Some(0), 0, 15.0, 5.0, 0.6, 0.6),
            pad(None, 0, 10.0, half / 2.0, 1.0, half),
            pad(None, 0, 10.0, 10.0 - half / 2.0, 1.0, half),
        ];
        let back = json!({"layers": [1], "poly": [[0.0, 0.0], [20.0, 0.0], [20.0, 10.0], [0.0, 10.0]], "no_tracks": true, "no_vias": true});
        let b = board(&[("S", false)], 0.2, pads, vec![back], vec![]);
        let out = route(&b);
        assert_eq!(out.missing == 0, passes, "{name} ({opening} mm): {} missing", out.missing);
        if passes {
            assert!(smallest_gap(&b, &out) >= CLEARANCE + 0.01 - 1e-6, "{name}: the track keeps the clearance and the margin: {:.4}", smallest_gap(&b, &out));
        }
    }
}

#[test]
fn a_thermal_pad_shut_in_by_its_parts_pins_takes_a_via_and_a_ball_does_not() {
    use crate::review::review;
    // U1's middle pad of G is ringed by its own pins, too close together for a track to leave
    // between them; G's other pad is on the back. The only way out is a via in the pad. That was
    // allowed only where G is poured on another layer, so on a board with no pour the pad was shut
    // in (PCBWorld's 0640: a QFN's ground pad, one connection, 2026-12-04). And a ball in the
    // middle of a grid of balls passed for an exposed pad where its net was poured: a via in a
    // solder ball. A thermal pad is much the largest pad of its part; a ball is one of many alike.
    let named = |net: Option<usize>, layer: usize, cx: f64, cy: f64, w: f64, h: f64, num: usize| {
        let mut v = pad(net, layer, cx, cy, w, h);
        v["ref"] = json!("U1");
        v["num"] = json!(num.to_string());
        v
    };
    // a 3 mm pad with eight pins a side, 0.5 mm apart and 0.3 mm wide, the rows meeting at the corners
    let qfn = || {
        let mut pads = vec![named(Some(0), 0, 10.0, 5.0, 3.0, 3.0, 33)];
        for k in 0..8 {
            let d = -1.75 + 0.5 * k as f64;
            pads.push(named(None, 0, 7.8, 5.0 + d, 0.6, 0.3, 1 + k));
            pads.push(named(None, 0, 12.2, 5.0 + d, 0.6, 0.3, 9 + k));
            pads.push(named(None, 0, 10.0 + d, 2.8, 0.3, 0.6, 17 + k));
            pads.push(named(None, 0, 10.0 + d, 7.2, 0.3, 0.6, 25 + k));
        }
        pads
    };
    // three by three balls 0.5 mm across, 0.8 mm apart: no track passes between two of them
    let bga = || {
        let mut pads = Vec::new();
        for k in 0..9 {
            let (x, y) = (10.0 + 0.8 * (k % 3) as f64 - 0.8, 5.0 + 0.8 * (k / 3) as f64 - 0.8);
            pads.push(named(if k == 4 { Some(0) } else { None }, 0, x, y, 0.5, 0.5, 1 + k));
        }
        pads.swap(0, 4);
        pads
    };
    let zone = json!({"net": 0, "layer": 1, "clearance": 0.2, "min_thickness": 0.2, "pad_connection": "full"});
    // rows: the part, whether G is poured on the back, and whether a via may stand in the middle pad
    // a pad under a part with pins down two sides only (an SOIC with an exposed pad), and the
    // same pins with a pad no larger than they are between them
    let two_rows = |w: f64, h: f64| {
        let mut pads = vec![named(Some(0), 0, 10.0, 5.0, w, h, 9)];
        for k in 0..4 {
            let d = -1.905 + 1.27 * k as f64;
            pads.push(named(None, 0, 7.3, 5.0 + d, 1.5, 0.6, 1 + k));
            pads.push(named(None, 0, 12.7, 5.0 + d, 1.5, 0.6, 5 + k));
        }
        pads
    };
    // (seen as one: it is open above and below, so nothing here needs a via in it)
    for (name, pads, thermal) in [("a pad between two rows of pins", two_rows(2.4, 3.3), true), ("a small pad between two rows of pins", two_rows(1.0, 0.8), false)] {
        let b = board(&[("G", true)], 0.25, pads, vec![], vec![zone.clone()]);
        assert_eq!(setup::thermal_pads(&b), if thermal { vec![0] } else { vec![] }, "{name}: the part's thermal pads");
        assert_eq!(setup::exposed_pads(&b).len(), usize::from(thermal), "{name}: exposed pads");
        let checks = review(&b, &route(&b), &crate::constraints::Constraints::default());
        let c = checks.iter().find(|c| c.check == "exposed_pads").expect("the check");
        assert_eq!(c.status != "skip", thermal, "{name}: {} ({})", c.status, c.summary);
    }
    let rows: Vec<(&str, Vec<Value>, bool, bool)> = vec![
        ("a thermal pad, no pour", qfn(), false, true),
        ("a thermal pad over its pour", qfn(), true, true),
        ("a ball, no pour", bga(), false, false),
        ("a ball over its net's pour", bga(), true, false),
    ];
    for (name, mut pads, poured, via) in rows {
        let middle = Shape::Poly(serde_json::from_value(pads[0]["polys"]["0"].clone()).unwrap());
        if !poured {
            pads.push(pad(Some(0), 1, 17.0, 5.0, 0.6, 0.6));
        }
        let b = board(&[("G", poured)], 0.25, pads, vec![], if poured { vec![zone.clone()] } else { vec![] });
        assert_eq!(setup::thermal_pads(&b), if via { vec![0] } else { vec![] }, "{name}: the part's thermal pads");
        assert_eq!(setup::exposed_pads(&b).len(), usize::from(via && poured), "{name}: exposed pads (a thermal pad over its net's pour)");
        let out = route(&b);
        let inside = out.vias.iter().filter(|v| middle.dist(v.p) <= 0.0).count();
        assert_eq!(inside > 0, via, "{name}: {inside} vias in the middle pad");
        if !poured {
            assert_eq!(out.missing == 0, via, "{name}: {} missing", out.missing);
        }
        let checks = review(&b, &out, &Default::default());
        let in_pads = checks.iter().find(|c| c.check == "vias_in_pads").unwrap();
        assert_eq!(in_pads.status, "pass", "{name}: {}", in_pads.summary);
        assert!(smallest_gap(&b, &out) >= CLEARANCE - 1e-6, "{name}");
    }
}

#[test]
fn a_repair_that_keeps_not_helping_stops() {
    // Three pairs of nets that cross on one layer, apart from each other: three connections no
    // region routed again can make, and eight boxes to try round them (three sizes at each place,
    // less one the largest of another already covers). Every box costs as much as one that helps,
    // so after six in a row that did not the repair stops (PCBWorld's 0652: fourteen boxes for
    // nothing in every one of 21 runs, the board not done in 75 minutes, 2026-12-04). With one
    // pair it tries all three sizes, as before.
    let no_vias = || json!({"layers": [0, 1], "poly": [[0.0, 0.0], [20.0, 0.0], [20.0, 10.0], [0.0, 10.0]], "no_tracks": false, "no_vias": true});
    let no_back = || json!({"layers": [1], "poly": [[0.0, 0.0], [20.0, 0.0], [20.0, 10.0], [0.0, 10.0]], "no_tracks": true, "no_vias": true});
    // a pair crossing at (x, 5): one net left to right, the other top to bottom, and a wall close on each side so neither goes round the other
    let cross = |k: usize, x: f64| vec![pad(Some(2 * k), 0, x - 1.6, 5.0, 0.5, 0.5), pad(Some(2 * k), 0, x + 1.6, 5.0, 0.5, 0.5), pad(Some(2 * k + 1), 0, x, 0.8, 0.5, 0.5), pad(Some(2 * k + 1), 0, x, 9.2, 0.5, 0.5)];
    let walls = |x: f64| vec![pad(None, 0, x - 2.3, 5.0, 0.4, 9.0), pad(None, 0, x + 2.3, 5.0, 0.4, 9.0)];
    // rows: where the pairs cross, the boxes tried, the connections left missing
    for (name, at, boxes) in [("one pair", vec![10.0], 3), ("three pairs", vec![3.5, 10.0, 16.5], crate::repair::GIVE_UP)] {
        let names: Vec<String> = (0..2 * at.len()).map(|i| format!("N{i}")).collect();
        let nets: Vec<(&str, bool)> = names.iter().map(|n| (n.as_str(), false)).collect();
        let mut pads: Vec<Value> = at.iter().enumerate().flat_map(|(k, &x)| cross(k, x)).collect();
        pads.extend(at.iter().flat_map(|&x| walls(x)));
        let b = board(&nets, 0.25, pads, vec![no_vias(), no_back()], vec![]);
        let paused = run::begin(&b, setup::options(&[], &b));
        assert_eq!(paused.failed.len(), at.len(), "{name}: one net of each pair cannot be made");
        let (tried, was, is) = paused.repaired();
        assert_eq!((was, is), (at.len(), at.len()), "{name}: the repair gains nothing here");
        assert_eq!(tried, boxes, "{name}: boxes tried");
    }
}

/// A part `part` of `n` pins in a row at (x0 + k * pitch, 5), each 0.3 x 0.8 mm on the front, pin
/// k on net `first + k`; and that net's other pad at `to[k]`.
fn row_part(part: &str, n: usize, x0: f64, pitch: f64, first: usize, to: &[P]) -> Vec<Value> {
    let mut pads = Vec::new();
    for k in 0..n {
        let mut v = pad(Some(first + k), 0, x0 + k as f64 * pitch, 5.0, 0.3, 0.8);
        v["ref"] = json!(part);
        v["num"] = json!((k + 1).to_string());
        pads.push(v);
        pads.push(pad(Some(first + k), 0, to[k][0], to[k][1], 0.5, 0.5));
    }
    pads
}

#[test]
fn a_part_is_dense_when_no_track_passes_between_its_pins() {
    use crate::breakout::{dense_parts, windows};
    // 0.2 mm tracks at 0.2 mm clearance need 0.6 mm between two pads. Pins 0.3 mm wide:
    // rows: the part's pins and their pitch, and whether it is dense
    let top: Vec<P> = (0..8).map(|k| [3.0 + 2.0 * k as f64, 1.2]).collect();
    let nets: Vec<String> = (0..8).map(|k| format!("N{k}")).collect();
    let nets: Vec<(&str, bool)> = nets.iter().map(|n| (n.as_str(), false)).collect();
    for (name, n, pitch, dense) in [("eight pins 0.5 mm apart", 8, 0.5, true), ("eight pins 1.0 mm apart", 8, 1.0, false), ("six pins 0.5 mm apart", 6, 0.5, false)] {
        let b = board(&nets, 0.2, row_part("U1", n, 8.0, pitch, 0, &top), vec![], vec![]);
        assert_eq!(dense_parts(&b), if dense { vec!["U1".to_string()] } else { vec![] }, "{name}");
        let w = windows(&b, 1.5);
        assert_eq!(w.len(), usize::from(dense), "{name}: windows");
        if dense {
            // the pins' box (7.85 to 11.65 by 4.6 to 5.4) grown by 1.5 mm
            let want = [6.35, 3.1, 13.15, 6.9];
            assert!(w[0].area.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-9), "{name}: the window {:?}", w[0].area);
            // and no further than the board
            assert_eq!(windows(&b, 9.0)[0].area, [0.0, 0.0, 20.0, 10.0], "{name}: a window stops at the board's box");
        }
    }
    // two dense parts whose windows overlap share one; apart, they have one each
    let both = |gap: f64| {
        let mut pads = row_part("U1", 8, 2.0, 0.5, 0, &top);
        pads.extend(row_part("U2", 8, 2.0 + 3.5 + gap, 0.5, 0, &top));
        board(&nets, 0.2, pads, vec![], vec![])
    };
    assert_eq!(windows(&both(1.0), 1.0).iter().map(|w| w.parts.clone()).collect::<Vec<_>>(), vec![vec!["U1".to_string(), "U2".to_string()]]);
    assert_eq!(windows(&both(4.0), 1.0).len(), 2);
}

#[test]
fn the_small_board_for_a_window_has_its_pads_and_a_stand_in_for_each_net_that_leaves() {
    use crate::breakout::{window_board, windows};
    // Eight pins in a row. Six nets go to pads far off, one to a pad 1 mm above its pin (inside
    // the window), and one pin has no other pad at all.
    let mut to: Vec<P> = (0..8).map(|k| [3.0 + 2.0 * k as f64, 1.2]).collect();
    to[3] = [9.5, 3.8];
    let mut pads = row_part("U1", 8, 8.0, 0.5, 0, &to);
    pads.remove(15); // net 7's other pad
    let nets: Vec<String> = (0..8).map(|k| format!("N{k}")).collect();
    let nets: Vec<(&str, bool)> = nets.iter().map(|n| (n.as_str(), false)).collect();
    let b = board(&nets, 0.2, pads, vec![], vec![]);
    let win = &windows(&b, 1.5)[0];
    let (small, taken) = window_board(&b, win);
    assert_eq!(taken, (0..8).collect::<Vec<_>>(), "the part's nets");
    let real: Vec<&Pad> = small.pads.iter().filter(|p| !p.num.starts_with("out")).collect();
    let stand: Vec<&Pad> = small.pads.iter().filter(|p| p.num.starts_with("out")).collect();
    assert_eq!(real.len(), 9, "the eight pins and the one pad inside the window");
    let mut left: Vec<usize> = stand.iter().map(|p| p.net.unwrap()).collect();
    left.sort();
    assert_eq!(left, vec![0, 1, 2, 4, 5, 6], "a stand-in for each net with a pad outside the window, and no other");
    // the small board is the window and its band, here no further than the board itself
    assert_eq!(small.outline[0], vec![[0.0, 0.0], [20.0, 0.0], [20.0, 10.0], [0.0, 10.0]]);
    for p in &stand {
        let at = p.at.unwrap();
        assert!(p.drill.is_some() && p.polys.len() == 2, "a stand-in is plated through");
        assert!(at[0] > 0.5 && at[0] < 19.5 && at[1] > 0.5 && at[1] < 9.5 && !(at[0] > win.area[0] && at[0] < win.area[2] && at[1] > win.area[1] && at[1] < win.area[3]), "a stand-in is on the small board, outside the window: {at:?}");
        // the nets' other pads are above the part: so are their stand-ins
        assert!(at[1] < 3.1, "a stand-in is the way its net goes: {at:?}");
    }
    for (i, p) in stand.iter().enumerate() {
        for q in &stand[i + 1..] {
            let (a, c) = (p.at.unwrap(), q.at.unwrap());
            assert!(((a[0] - c[0]).powi(2) + (a[1] - c[1]).powi(2)).sqrt() >= 0.3 + 2.0 * CLEARANCE, "two stand-ins too near: {a:?} {c:?}");
        }
    }
}

/// Every end of every track in the result touches something of its net: a pad, a via, or another track.
fn loose_ends(board: &Board, out: &Output) -> Vec<String> {
    let mut loose = Vec::new();
    for (k, t) in out.tracks.iter().enumerate() {
        for e in [t.a, t.b] {
            let pad = board.pads.iter().any(|p| p.net.map(|n| board.nets[n].name == t.net).unwrap_or(false) && p.polys.get(&t.layer.to_string()).map(|poly| crate::geom::in_poly(e, poly)).unwrap_or(false));
            let via = out.vias.iter().any(|v| v.net == t.net && v.layers[0] <= t.layer && t.layer <= v.layers[1] && Shape::Circle(v.p, v.d / 2.0).dist(e) <= 1e-6);
            let track = out.tracks.iter().enumerate().any(|(j, o)| j != k && o.net == t.net && o.layer == t.layer && Shape::Seg(o.a, o.b, o.w / 2.0).dist(e) <= 1e-3);
            if !(pad || via || track) {
                loose.push(format!("{} on layer {} at ({:.3}, {:.3})", t.net, t.layer, e[0], e[1]));
            }
        }
    }
    loose
}

#[test]
fn a_dense_parts_pins_are_broken_out_and_the_board_routed_from_there() {
    use crate::breakout::{collect, window_board, windows};
    // Eight pins 0.5 mm apart, their nets' other pads in a row along the top of the board.
    let top: Vec<P> = (0..8).map(|k| [3.0 + 2.0 * k as f64, 1.2]).collect();
    let nets: Vec<String> = (0..8).map(|k| format!("N{k}")).collect();
    let nets: Vec<(&str, bool)> = nets.iter().map(|n| (n.as_str(), false)).collect();
    let b = board(&nets, 0.2, row_part("U1", 8, 8.0, 0.5, 0, &top), vec![], vec![]);
    // the breakout by itself: each net's copper starts on its pin, stays in the window and comes
    // to the window's edge, clear of every other net's pads
    let win = &windows(&b, 1.5)[0];
    let (small, taken) = window_board(&b, win);
    let routed = run::route(&small, setup::options(&[], &small));
    assert_eq!(routed.missing, 0, "the small board is routed");
    let found = collect(&b, win, &taken, &routed);
    for n in 0..8 {
        let mine: Vec<&InTrack> = found.tracks.iter().filter(|t| t.net == Some(n)).collect();
        let pin = Shape::Poly(b.pads[2 * n].polys["0"].clone());
        assert!(mine.iter().any(|t| pin.dist(t.a) == 0.0 || pin.dist(t.b) == 0.0), "net {n}: its breakout starts on its pin");
        let reach = mine.iter().flat_map(|t| [t.a, t.b]).map(|p| (p[0] - win.area[0]).min(win.area[2] - p[0]).min(p[1] - win.area[1]).min(win.area[3] - p[1])).fold(f64::MAX, f64::min);
        assert!((0.0..0.2).contains(&reach), "net {n}: its breakout comes to the window's edge and not past it (nearest {reach:.3})");
        for t in &mine {
            for (k, p) in b.pads.iter().enumerate() {
                if p.net != Some(n) && p.polys.contains_key(&t.layer.to_string()) {
                    let d = (0..=20).map(|i| { let f = i as f64 / 20.0; Shape::Poly(p.polys[&t.layer.to_string()].clone()).dist([t.a[0] + f * (t.b[0] - t.a[0]), t.a[1] + f * (t.b[1] - t.a[1])]) - t.w / 2.0 }).fold(f64::MAX, f64::min);
                    assert!(d >= CLEARANCE - 1e-6, "net {n}: its breakout is {d:.3} from pad {k}");
                }
            }
        }
    }
    // the board with and without: both complete here, every rule kept, nothing left hanging.
    // And the same with one net's other pad reaching just into the window: its breakout is cut
    // 0.05 mm short of that pad, copper on copper with the track's end outside the pad, which
    // KiCad reads as unconnected: the end is drawn back and the board's routing joins it.
    let mut near = top.clone();
    near[3] = [9.5, 2.7];
    let mut pads = row_part("U1", 8, 8.0, 0.5, 0, &near);
    pads[7] = pad(Some(3), 0, 9.5, 2.7, 1.0, 1.0);
    let reaching = board(&nets, 0.2, pads, vec![], vec![]);
    for (which, b) in [("other pads far off", &b), ("one other pad reaching into the window", &reaching)] {
        // (--breakout 2: routed from the breakouts whether the board needs them or not)
        for (name, args) in [("no breakout", vec![]), ("breakout", vec!["--breakout", "2", "--breakout-window", "1.5"])] {
            let mut a: Vec<String> = vec!["--tries".into(), "1".into()];
            a.extend(args.iter().map(|s| s.to_string()));
            let out = crate::solve(b, &a);
            assert_eq!(out.missing, 0, "{which}, {name}: unconnected {:?}", out.failed);
            assert!(smallest_gap(b, &out) >= CLEARANCE - 1e-6, "{which}, {name}: smallest gap {:.3}", smallest_gap(b, &out));
            assert_eq!(loose_ends(b, &out), Vec::<String>::new(), "{which}, {name}: a track end touching nothing");
            for n in 0..8 {
                // a track of the net ends in each of its two pads
                let ends: Vec<P> = out.tracks.iter().filter(|t| t.net == format!("N{n}")).flat_map(|t| [t.a, t.b]).collect();
                for p in b.pads.iter().filter(|p| p.net == Some(n)) {
                    assert!(ends.iter().any(|e| crate::geom::in_poly(*e, &p.polys["0"])), "{which}, {name}: net {n} has no track ending in its pad at {:?}", p.at);
                }
            }
        }
    }
}

#[test]
fn a_breakout_is_cut_back_to_what_the_board_uses() {
    use crate::breakout::{finish, Breakout};
    // Net A: a pad at (5, 5) and one at (15, 2). Its breakout is a track from the pad to (9, 5)
    // and a via there with a short track on the back. The board's own route joins the breakout
    // at (7, 5) and goes up to the other pad: the breakout past (7, 5) leads nowhere and goes,
    // via and all. Net B's breakout is used to its end and stays whole.
    let pads = vec![pad(Some(0), 0, 5.0, 5.0, 0.6, 0.6), pad(Some(0), 0, 15.0, 2.0, 0.6, 0.6), pad(Some(1), 0, 5.0, 8.0, 0.6, 0.6), pad(Some(1), 0, 15.0, 8.0, 0.6, 0.6)];
    let b = board(&[("A", false), ("B", false)], 0.25, pads, vec![], vec![]);
    let track = |net: usize, layer: usize, a: P, c: P| InTrack { net: Some(net), layer, a, b: c, w: 0.25, rules: None };
    let found = Breakout {
        tracks: vec![track(0, 0, [5.0, 5.0], [9.0, 5.0]), track(0, 1, [9.0, 5.0], [9.0, 6.0]), track(1, 0, [5.0, 8.0], [9.0, 8.0])],
        vias: vec![InVia { net: Some(0), p: [9.0, 5.0], d: 0.8, drill: 0.4, layers: Some([0, 1]), rules: None }],
    };
    let mut out = run::route(&b, setup::options(&["--ignore".to_string(), "A,B".to_string()], &b));
    assert!(out.tracks.is_empty());
    let own = |net: &str, a: P, c: P| OutTrack { net: net.to_string(), layer: 0, a, b: c, w: 0.25 };
    out.tracks = vec![own("A", [7.0, 5.0], [7.0, 2.0]), own("A", [7.0, 2.0], [15.0, 2.0]), own("B", [9.0, 8.0], [15.0, 8.0])];
    finish(&b, &mut out, found);
    let a: Vec<&OutTrack> = out.tracks.iter().filter(|t| t.net == "A").collect();
    assert_eq!(a.len(), 3, "A: its two tracks and what is left of the breakout");
    let kept = a.iter().find(|t| t.a == [5.0, 5.0]).expect("the breakout from the pad");
    assert!((kept.b[0] - 7.0).abs() < 1e-9 && (kept.b[1] - 5.0).abs() < 1e-9, "cut back to where the route joins it: {:?}", kept.b);
    assert!(out.vias.is_empty(), "the via nothing uses is gone");
    assert!(out.tracks.iter().any(|t| t.net == "B" && t.a == [5.0, 8.0] && t.b == [9.0, 8.0]), "B's breakout, used to its end, is whole");
    assert_eq!(loose_ends(&b, &out), Vec::<String>::new());
}

#[test]
fn a_via_may_shrink_in_steps_to_the_smallest_that_may_be_made() {
    // the via and its hole, the board's least via, the least ring named; then the sizes it
    // may shrink to, largest first
    let rows: Vec<(&str, (f64, f64), f64, f64, Vec<f64>)> = vec![
        ("no ring named: it may not shrink", (0.6, 0.3), 0.3, 0.0, vec![]),
        ("a ring of 0.05: down to the hole and twice the ring", (0.6, 0.3), 0.25, 0.05, vec![0.5, 0.4]),
        ("the board's least via is the larger", (0.6, 0.3), 0.5, 0.05, vec![0.5]),
        ("the smallest between two steps", (0.6, 0.3), 0.3, 0.075, vec![0.5, 0.45]),
        ("less than a step of room", (0.6, 0.3), 0.3, 0.125, vec![0.55]),
        ("already the smallest", (0.6, 0.3), 0.6, 0.1, vec![]),
        ("a wide ring asks more than the class has", (0.6, 0.3), 0.3, 0.2, vec![]),
    ];
    for (name, (d, drill), min_via, ring, sizes) in rows {
        assert_eq!(setup::smaller_vias(d, drill, min_via, ring), sizes, "{name}");
    }
}

/// A board cut in two by a wall on both layers, with one channel through it; the channel is
/// shut at its right end on the front and at its left end on the back, so net A, from a front
/// pad on the left to a back pad on the right, can change layers only inside the channel.
fn channel_board(width: f64) -> Board {
    let (lo, hi) = (5.0 - width / 2.0, 5.0 + width / 2.0);
    let both = |x0: f64, x1: f64, y0: f64, y1: f64| -> Vec<Value> { (0..2).map(|l| pad(None, l, (x0 + x1) / 2.0, (y0 + y1) / 2.0, x1 - x0, y1 - y0)).collect() };
    let mut pads = vec![pad(Some(0), 0, 3.0, 5.0, 0.6, 0.6), pad(Some(0), 1, 17.0, 5.0, 0.6, 0.6)];
    pads.extend(both(8.0, 12.0, 0.0, lo));
    pads.extend(both(8.0, 12.0, hi, 10.0));
    pads.push(pad(None, 0, 11.75, 5.0, 0.5, width));
    pads.push(pad(None, 1, 8.25, 5.0, 0.5, width));
    board(&[("A", false)], 0.25, pads, vec![], vec![])
}

#[test]
fn a_via_shrinks_to_fit_where_its_classs_does_not_and_only_as_far_as_may_be_made() {
    // The class's via is 0.8 mm on a 0.4 mm hole, the clearance 0.2: it needs a channel of
    // 1.22 mm with the margin. In one of 1.21 mm a via of 0.7 fits and one of 0.8 does not.
    let args = |a: &[&str]| -> Vec<String> { a.iter().map(|s| s.to_string()).collect() };
    let named = |ring: Option<f64>, width: f64| {
        let mut b = channel_board(width);
        let c = b.classes.get_mut("Default").unwrap();
        (c.min_via, c.min_ring) = (Some(0.5), ring);
        b
    };
    // rows: the channel, the ring the board names, the options; then: connections missing,
    // the vias' sizes, how many are listed as shrunk, whether a note says nothing names a ring
    let rows: Vec<(&str, f64, Option<f64>, Vec<&str>, usize, Vec<f64>, usize, bool)> = vec![
        ("not asked for: no way through", 1.21, Some(0.1), vec![], 1, vec![], 0, false),
        ("asked for: the largest size that fits, not the smallest allowed", 1.21, Some(0.1), vec!["--via-shrink", "1"], 0, vec![0.7], 1, false),
        ("room for the class's via: the class's via", 1.6, Some(0.1), vec!["--via-shrink", "1"], 0, vec![0.8], 0, false),
        ("no ring named: no shrinking, and it is said", 1.21, None, vec!["--via-shrink", "1"], 1, vec![], 0, true),
        ("a ring named by hand", 1.21, None, vec!["--via-shrink", "1", "--via-ring", "0.1"], 0, vec![0.7], 1, false),
        ("the smallest that may be made is too big for the channel", 1.21, Some(0.2), vec!["--via-shrink", "1"], 1, vec![], 0, false),
    ];
    for (name, width, ring, options, missing, sizes, listed, said) in rows {
        let b = named(ring, width);
        let out = run::route(&b, setup::options(&args(&options), &b));
        let got: Vec<f64> = out.vias.iter().map(|v| v.d).collect();
        assert_eq!((out.missing, got, out.shrunk_vias.len()), (missing, sizes, listed), "{name}");
        assert!(out.vias.iter().all(|v| v.drill == 0.4), "{name}: the hole stays the class's");
        assert_eq!(out.notes.iter().any(|n| n.contains("nothing names the least ring")), said, "{name}: {:?}", out.notes);
        assert!(smallest_gap(&b, &out) >= CLEARANCE - 1e-6, "{name}: clearance kept ({:.4})", smallest_gap(&b, &out));
    }
}

#[test]
fn a_run_the_breakouts_are_ahead_of_does_not_go_on_to_the_repair() {
    // each run as it stood after the first stage: connections missing, whether the repair has
    // anything to start on, whether it routed the board with the breakouts on it; the runs are
    // given best first, and those that go on to the repair are named in that order
    let rows: Vec<(&str, Vec<(usize, bool, bool)>, Vec<usize>)> = vec![
        ("no breakouts: every run short of a connection", vec![(1, true, false), (2, true, false), (3, true, false)], vec![0, 1, 2]),
        ("a run with nothing for the repair to start on stays", vec![(1, false, false), (2, true, false)], vec![1]),
        ("the breakouts ahead of every run of the board as it is: only theirs", vec![(1, true, true), (1, true, true), (2, true, false), (4, true, false)], vec![0, 1]),
        ("a run of the board as it is level with the best from the breakouts goes on", vec![(1, true, true), (1, true, false), (2, true, true), (2, true, false)], vec![0, 1, 2]),
        ("the breakouts behind: every run goes on", vec![(2, true, false), (3, true, false), (5, true, true)], vec![0, 1, 2]),
    ];
    for (name, stood, goes) in rows {
        let order: Vec<usize> = (0..stood.len()).collect();
        assert_eq!(crate::tries::for_repair(&stood, &order), goes, "{name}");
    }
}

#[test]
fn breakouts_are_made_only_when_no_setting_completes_the_board() {
    use crate::tries::{route_mixed, Breakouts};
    use std::sync::atomic::{AtomicUsize, Ordering};
    // Two nets that cross. With vias shut out the board cannot be completed; with them it can.
    // The "board with its breakouts on it" here is simply the same board with vias let in: what
    // is tested is when it is asked for and which settings route it, not what a breakout is.
    let no_vias = json!({"layers": [0, 1], "poly": [[0.0, 0.0], [20.0, 0.0], [20.0, 10.0], [0.0, 10.0]], "no_tracks": false, "no_vias": true});
    let pads = || vec![pad(Some(0), 0, 0.9, 5.0, 0.6, 0.6), pad(Some(0), 0, 19.1, 5.0, 0.6, 0.6), pad(Some(1), 0, 10.0, 0.6, 0.6, 0.6), pad(Some(1), 0, 10.0, 9.4, 0.6, 0.6)];
    let nets = [("A", false), ("B", false)];
    let open = board(&nets, 0.25, pads(), vec![], vec![]);
    let shut = board(&nets, 0.25, pads(), vec![no_vias], vec![]);
    let from = |lines: &[String]| -> Vec<String> { lines.iter().filter(|l| l.ends_with(", from the breakouts")).map(|l| l.split_whitespace().skip_while(|w| *w != "try").nth(1).unwrap().to_string()).collect() };
    // rows: the board as it is; what making the breakouts gives; then: times they were made, the
    // settings routed from them, lines in all, connections missing, whether the result is from them
    let rows: Vec<(&str, &Board, Option<&Board>, usize, Vec<&str>, usize, usize, bool)> = vec![
        ("a setting completes the board as it is", &open, Some(&open), 0, vec![], 6, 0, false),
        ("none does, and the breakouts complete it", &shut, Some(&open), 1, vec!["2", "5"], 8, 0, true),
        ("none does, and the board has no breakouts", &shut, None, 1, vec![], 6, 1, false),
    ];
    for (name, plain, with, made, routed, count, missing, used) in rows {
        let calls = AtomicUsize::new(0);
        let make = || {
            calls.fetch_add(1, Ordering::SeqCst);
            with.cloned()
        };
        let (out, _, lines, of_breakouts) = route_mixed(plain, Breakouts::IfShort(&make), &[], 6, 3);
        assert_eq!(calls.load(Ordering::SeqCst), made, "{name}: times the breakouts were made");
        assert_eq!(from(&lines), routed, "{name}: the settings routed from the breakouts");
        assert_eq!((lines.len(), out.missing, of_breakouts), (count, missing, used), "{name}: {lines:#?}");
        // and a board some setting completes is routed as with no breakouts at all
        if made == 0 {
            let (same, best, plain_lines) = crate::tries::route(plain, &[], 6, 3);
            let (_, kept, _, _) = route_mixed(plain, Breakouts::IfShort(&make), &[], 6, 3);
            assert_eq!((best, same.tracks.len(), plain_lines.len()), (kept, out.tracks.len(), lines.len()), "{name}: the same as without");
        }
    }
    // for measuring: every setting from the breakouts
    let (out, _, lines, of_breakouts) = route_mixed(&shut, Breakouts::Every(&open), &[], 6, 3);
    assert_eq!((from(&lines).len(), out.missing, of_breakouts), (6, 0, true));
}

#[test]
fn the_intent_files_own_limits() {
    use crate::constraints::Constraints;
    // what is given, by KiCad's names; a floor to apply with or without a maker
    let c = Constraints::parse("[limits]\nmin_clearance = 0.15\nmin_via_annular_width = 0.1\n").expect("limits");
    let mut given = c.limits.as_ref().expect("the table").given();
    given.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(given, vec![("min_clearance".to_string(), 0.15), ("min_via_annular_width".to_string(), 0.1)]);
    assert!(c.has_limits() && c.fab.is_none());
    // rows: the file, and whether there is a floor to apply (None: the file is refused)
    let rows: [(&str, &str, Option<bool>); 6] = [
        ("nothing said", "", Some(false)),
        ("an empty table", "[limits]\n", Some(false)),
        ("a maker alone", "[fab]\nmaker = \"jlcpcb\"\n", Some(true)),
        ("a key that is no limit", "[limits]\nmin_track = 0.2\n", None),
        ("a negative size", "[limits]\nmin_clearance = -0.1\n", None),
        ("metres for millimetres", "[limits]\nmin_hole_to_hole = 250\n", None),
    ];
    for (name, text, want) in rows {
        assert_eq!(Constraints::parse(text).ok().map(|c| c.has_limits()), want, "{name}");
    }
}

#[test]
fn a_setting_past_twice_the_work_of_the_quickest_to_complete_is_left_out() {
    use crate::tries::{score, VARIANTS};
    // Every setting used to run to its end so that the best copper of all could be kept; the
    // quickest to complete a board is often several times quicker than the slowest (the hard
    // pool, 2026-12-04). Now a setting is stopped, and left out, once it has done more than
    // `--stop-early` times (2) the work of the quickest that completes the board. Work is steps
    // of the searches, not seconds, so the same settings are left out on any machine and with
    // any number of threads, whichever runs happen to end first.
    // the board: a wall to go round, and nets enough that the settings differ in their work
    let mut pads = vec![pad(None, 0, 10.0, 5.0, 1.0, 6.0)];
    let mut nets = Vec::new();
    for i in 0..5 {
        let y = 1.0 + 2.0 * i as f64;
        pads.push(pad(Some(i), 0, 2.0, y, 0.6, 0.6));
        pads.push(pad(Some(i), 0, 18.0, 9.0 - 2.0 * i as f64, 0.6, 0.6));
        nets.push((["A", "B", "C", "D", "E"][i], false));
    }
    let b = board(&nets, 0.25, pads, vec![], vec![]);
    // (the first nine settings: the ninth is the quickest on this board, the eighth takes over twice its work)
    let n = 9;
    // each setting alone, to its end: its work and what it is worth
    let alone: Vec<(u64, (usize, usize, usize, usize, f64))> = (0..n)
        .map(|k| {
            let args: Vec<String> = VARIANTS[k].iter().map(|s| s.to_string()).collect();
            let out = crate::run::route(&b, crate::setup::options(&args, &b));
            (out.work, score(&out))
        })
        .collect();
    let complete = |k: usize| matches!(alone[k].1, (0, 0, 0, 0, _));
    let least = (0..n).filter(|&k| complete(k)).map(|k| alone[k].0).min().expect("some setting completes the board");
    // rows: the allowance asked for (none: the default), and how many times the least work a setting may do (0: no limit)
    for (asked, times) in [(None, 2.0), (Some("1"), 1.0), (Some("0"), 0.0)] {
        let args: Vec<String> = asked.map(|a| vec!["--stop-early".to_string(), a.to_string()]).unwrap_or_default();
        let within = |k: usize| times == 0.0 || alone[k].0 <= (least as f64 * times) as u64;
        let want = (0..n).filter(|&k| within(k)).min_by(|&a, &c| alone[a].1.partial_cmp(&alone[c].1).unwrap().then(a.cmp(&c))).unwrap();
        for threads in [1, 4] {
            let (out, best, lines) = crate::tries::route(&b, &args, n, threads);
            let left: Vec<usize> = (0..n).filter(|&k| lines[k].contains("left out")).collect();
            assert_eq!(left, (0..n).filter(|&k| !within(k)).collect::<Vec<_>>(), "--stop-early {asked:?}, {threads} threads: the settings left out");
            assert_eq!(best, want, "--stop-early {asked:?}, {threads} threads: the best of those within the allowance");
            assert_eq!(score(&out), alone[want].1, "--stop-early {asked:?}, {threads} threads: its result is that setting's own");
        }
    }
    let over = (0..n).filter(|&k| alone[k].0 > 2 * least).count();
    assert!(over > 0 && over < n - 1, "the board tells the settings apart: {over} of {n} past twice the least work");
}

#[test]
fn near_a_pin_that_is_two_pads_is_near_either() {
    use crate::constraints::Constraints;
    use crate::place::Placer;
    // U's pin 2 is two pads, 6 mm apart (a SOT-223's middle pin and its tab); C is held within
    // 1.5 mm of U.2. Beside the second of them it is near U.2, as it is beside the first; the
    // distance was taken to whichever pad of that number came first (an agent's sensor board:
    // which one `near` measures to was not said, 2026-12-05).
    // rows: where C stands, and whether that is near enough
    for (name, x, legal) in [("beside the pin", 4.0, true), ("beside the tab", 13.0, true), ("between them, 3 mm from each", 8.5, false), ("off to the side", 16.5, false)] {
        let named = |net: Option<usize>, reference: &str, cx: f64, cy: f64, num: &str| {
            let mut v = pad(net, 0, cx, cy, 0.6, 0.6);
            v["ref"] = json!(reference);
            v["num"] = json!(num);
            v
        };
        let pads = vec![named(Some(0), "U", 5.0, 5.0, "2"), named(Some(0), "U", 12.0, 5.0, "2"), named(Some(0), "C", x, 5.0 + 1.0, "1")];
        let mut b = board(&[("A", false)], 0.2, pads, vec![], vec![]);
        b.footprints = serde_json::from_value(json!([
            {"ref": "U", "at": [8.5, 5.0], "rot": 0.0, "side": 0, "locked": false, "courtyard": [[[4.5, 4.5], [12.5, 4.5], [12.5, 5.5], [4.5, 5.5]]]},
            {"ref": "C", "at": [x, 6.0], "rot": 0.0, "side": 0, "locked": false, "courtyard": [[[x - 0.4, 5.6], [x + 0.4, 5.6], [x + 0.4, 6.4], [x - 0.4, 6.4]]]}
        ]))
        .unwrap();
        let c = Constraints::parse("[[fixed]]\nparts = [\"U\"]\n[[near]]\npart = \"C\"\nto = \"U.2\"\nwithin = 1.5\n").expect("intent");
        let placer = Placer::new(&b, &c).expect("placer");
        assert_eq!(placer.legal(&placer.input_poses(), 20.0, 10.0), legal, "{name}: {:?}", placer.problems(&placer.input_poses(), 20.0, 10.0));
    }
}

#[test]
fn a_placement_that_fails_together_names_everything_that_holds_the_parts() {
    use crate::constraints::Constraints;
    use crate::place::Placer;
    // C is held within 1 mm of U.1 and stands 6 mm off: that is what is broken. U is itself held
    // within 2 mm of J.1, and J is on the bottom edge: either may be what leaves C no room, so all
    // three are named with what holds them. R is held by nothing that touches them and is not.
    let named = |reference: &str, cx: f64, cy: f64| {
        let mut v = pad(Some(0), 0, cx, cy, 0.6, 0.6);
        v["ref"] = json!(reference);
        v["num"] = json!("1");
        v
    };
    let pads = vec![named("J", 10.0, 9.0), named("U", 10.0, 7.5), named("C", 4.0, 7.5), named("R", 16.0, 3.0)];
    let mut b = board(&[("A", false)], 0.2, pads, vec![], vec![]);
    let court = |x: f64, y: f64| json!([[[x - 0.4, y - 0.4], [x + 0.4, y - 0.4], [x + 0.4, y + 0.4], [x - 0.4, y + 0.4]]]);
    b.footprints = serde_json::from_value(json!([
        {"ref": "J", "at": [10.0, 9.0], "rot": 0.0, "side": 0, "locked": false, "courtyard": court(10.0, 9.0)},
        {"ref": "U", "at": [10.0, 7.5], "rot": 0.0, "side": 0, "locked": false, "courtyard": court(10.0, 7.5)},
        {"ref": "C", "at": [4.0, 7.5], "rot": 0.0, "side": 0, "locked": false, "courtyard": court(4.0, 7.5)},
        {"ref": "R", "at": [16.0, 3.0], "rot": 0.0, "side": 0, "locked": false, "courtyard": court(16.0, 3.0)}
    ]))
    .unwrap();
    let c = Constraints::parse("[[edge]]\nside = \"bottom\"\nparts = [\"J\"]\n[[near]]\npart = \"U\"\nto = \"J.1\"\nwithin = 2.0\n[[near]]\npart = \"C\"\nto = \"U.1\"\nwithin = 1.0\n").expect("intent");
    let placer = Placer::new(&b, &c).expect("placer");
    let said = placer.holds_involved(&placer.input_poses());
    for must in ["C: within 1 mm of U.1", "U: within 2 mm of J.1, C is held within 1 mm of its pad 1", "J: on the bottom edge, U is held within 2 mm of its pad 1"] {
        assert!(said.contains(must), "{must}: {said}");
    }
    assert!(!said.contains("R:"), "{said}");
    // nothing broken: nothing said
    let mut near = b.clone();
    near.pads[2].at = Some([9.2, 7.5]);
    near.footprints[2].at = [9.2, 7.5];
    let placer = Placer::new(&near, &c).expect("placer");
    assert_eq!(placer.holds_involved(&placer.input_poses()), "");
}

#[test]
fn parts_kept_apart_stand_that_far_apart() {
    use crate::constraints::Constraints;
    use crate::place::Placer;
    // three small parts in a row, courtyards 0.8 mm square; `[[apart]]` asks 3 mm between
    // courtyards. rows: where B stands (A at x = 4, C at x = 14), the intent, and whether it is legal
    let each_other = "[[apart]]\nparts = [\"A\", \"B\", \"C\"]\nat_least = 3.0\n";
    let from = "[[apart]]\nparts = [\"B\"]\nfrom = [\"A\"]\nat_least = 3.0\n";
    let rows: [(&str, f64, &str, bool); 6] = [
        ("3.2 mm from A's courtyard, the three from each other", 8.0, each_other, true),
        ("1.2 mm from A's", 6.0, each_other, false),
        ("clear of A, 1.2 mm from C", 12.0, each_other, false),
        ("B from A alone: C does not count", 12.0, from, true),
        ("B from A alone, and too near A", 6.0, from, false),
        ("nothing asked", 6.0, "", true),
    ];
    for (name, x, intent, legal) in rows {
        let named = |reference: &str, cx: f64| {
            let mut v = pad(Some(0), 0, cx, 5.0, 0.6, 0.6);
            v["ref"] = json!(reference);
            v["num"] = json!("1");
            v
        };
        let court = |x: f64| json!([[[x - 0.4, 4.6], [x + 0.4, 4.6], [x + 0.4, 5.4], [x - 0.4, 5.4]]]);
        let mut b = board(&[("N", false)], 0.2, vec![named("A", 4.0), named("B", x), named("C", 14.0)], vec![], vec![]);
        b.footprints = serde_json::from_value(json!([
            {"ref": "A", "at": [4.0, 5.0], "rot": 0.0, "side": 0, "locked": false, "courtyard": court(4.0)},
            {"ref": "B", "at": [x, 5.0], "rot": 0.0, "side": 0, "locked": false, "courtyard": court(x)},
            {"ref": "C", "at": [14.0, 5.0], "rot": 0.0, "side": 0, "locked": false, "courtyard": court(14.0)}
        ]))
        .unwrap();
        let placer = Placer::new(&b, &Constraints::parse(intent).expect("intent")).expect("placer");
        let poses = placer.input_poses();
        assert_eq!(placer.legal(&poses, 20.0, 10.0), legal, "{name}: {:?}", placer.problems(&poses, 20.0, 10.0));
        if !legal {
            assert!(placer.problems(&poses, 20.0, 10.0).iter().any(|p| p.contains("mm apart, less than the 3 asked")), "{name}: {:?}", placer.problems(&poses, 20.0, 10.0));
        }
        // and the first placement the search starts from puts them that far apart
        let first = placer.first_placement(20.0, 10.0).unwrap_or_else(|e| panic!("{name}: no first placement: {e}"));
        assert!(placer.legal(&first, 20.0, 10.0), "{name}: the first placement: {:?}", placer.problems(&first, 20.0, 10.0));
        assert!(placer.apart_report(&first).iter().all(|r| r.2 >= r.3 - 1e-9), "{name}: {:?}", placer.apart_report(&first));
    }
    // what cannot be asked
    for (name, intent) in [("a part alone", "[[apart]]\nparts = [\"A\"]\nat_least = 3\n"), ("no distance", "[[apart]]\nparts = [\"A\", \"B\"]\nat_least = 0\n"), ("a part the board lacks", "[[apart]]\nparts = [\"A\", \"Z\"]\nat_least = 3\n")] {
        let b = board(&[("N", false)], 0.2, vec![pad(Some(0), 0, 4.0, 5.0, 0.6, 0.6)], vec![], vec![]);
        let c = Constraints::parse(intent).expect("intent");
        assert!(Placer::new(&b, &c).is_err(), "{name}");
    }
}

#[test]
fn a_held_part_stops_the_board_shrinking_past_it() {
    use crate::constraints::Constraints;
    use crate::place::Placer;
    // A part fixed where it is does not move when the board's right and bottom edges come in. One
    // that stood on the board has to stay on it; one drawn hanging past the right edge may not hang
    // further; one hanging past the left edge (which does not move) is nothing to the width.
    // rows: where the held part's middle is on the 20 x 10 board, then for each width whether it is legal
    let rows: [(&str, f64, &[(f64, bool)]); 3] = [
        ("standing at x = 16", 16.0, &[(20.0, true), (17.5, true), (16.5, false), (12.0, false)]),
        ("hanging 0.6 past the right edge as drawn", 20.2, &[(20.0, true), (19.5, false)]),
        ("hanging past the left edge as drawn", -0.2, &[(20.0, true), (12.0, true)]),
    ];
    for (name, x, widths) in rows {
        let named = |reference: &str, cx: f64, cy: f64| {
            let mut v = pad(Some(0), 0, cx, cy, 0.6, 0.6);
            v["ref"] = json!(reference);
            v["num"] = json!("1");
            v
        };
        let court = |x: f64, y: f64| json!([[[x - 0.8, y - 0.8], [x + 0.8, y - 0.8], [x + 0.8, y + 0.8], [x - 0.8, y + 0.8]]]);
        let mut b = board(&[("N", false)], 0.2, vec![named("H", x, 5.0), named("F", 4.0, 5.0)], vec![], vec![]);
        b.footprints = serde_json::from_value(json!([
            {"ref": "H", "at": [x, 5.0], "rot": 0.0, "side": 0, "locked": false, "courtyard": court(x, 5.0)},
            {"ref": "F", "at": [4.0, 5.0], "rot": 0.0, "side": 0, "locked": false, "courtyard": court(4.0, 5.0)}
        ]))
        .unwrap();
        let placer = Placer::new(&b, &Constraints::parse("[[fixed]]\nparts = [\"H\"]\n").expect("intent")).expect("placer");
        let poses = placer.input_poses();
        for &(w, legal) in widths {
            assert_eq!(placer.legal(&poses, w, 10.0), legal, "{name}, {w} mm wide: {:?}", placer.problems(&poses, w, 10.0));
            assert_eq!(placer.problems(&poses, w, 10.0).iter().any(|p| p.contains("H is held where it is")), !legal, "{name}, {w} mm wide: what is said");
        }
    }
}

#[test]
fn no_free_spot_names_what_holds_the_part() {
    use crate::constraints::Constraints;
    use crate::place::Placer;
    // Five small parts each held within 1 mm of one pad of U, which has room for four round it:
    // the fifth has no spot, and what stops it is the `near` it shares with the others, not the
    // board's size. The message names what holds it and what it is held to.
    let named = |reference: &str, cx: f64, cy: f64| {
        let mut v = pad(Some(0), 0, cx, cy, 0.4, 0.4);
        v["ref"] = json!(reference);
        v["num"] = json!("1");
        v
    };
    let court = |x: f64, y: f64| json!([[[x - 0.4, y - 0.4], [x + 0.4, y - 0.4], [x + 0.4, y + 0.4], [x - 0.4, y + 0.4]]]);
    let mut pads = vec![named("U", 10.0, 5.0)];
    let mut parts = vec![json!({"ref": "U", "at": [10.0, 5.0], "rot": 0.0, "side": 0, "locked": false, "courtyard": court(10.0, 5.0)})];
    let mut intent = "[[fixed]]\nparts = [\"U\"]\n".to_string();
    for i in 1..=5 {
        let (r, x) = (format!("C{i}"), 30.0 + 2.0 * i as f64);
        pads.push(named(&r, x, 20.0));
        parts.push(json!({"ref": r, "at": [x, 20.0], "rot": 0.0, "side": 0, "locked": false, "courtyard": court(x, 20.0)}));
        intent += &format!("[[near]]\npart = \"{r}\"\nto = \"U.1\"\nwithin = 1.0\n");
    }
    let mut b = board(&[("N", false)], 0.2, pads, vec![], vec![]);
    b.footprints = serde_json::from_value(json!(parts)).unwrap();
    let placer = Placer::new(&b, &Constraints::parse(&intent).expect("intent")).expect("placer");
    let why = placer.first_placement(20.0, 10.0).expect_err("five do not fit round one pad");
    for must in ["no free spot for C", "within 1 mm of U.1", "U: fixed where it is", "is held within 1 mm of its pad 1", "Loosening one of these"] {
        assert!(why.contains(must), "{must}: {why}");
    }
    assert!(!why.contains("a larger board, or fewer parts"), "{why}");
}

#[test]
fn a_facing_part_may_be_given_its_edge() {
    use crate::constraints::Constraints;
    use crate::place::Placer;
    // A part off the board (as from a circuit), 2 x 1 mm, its left side to face out. With an edge
    // named it stands on that edge and no other, its courtyard flush with it; with none, on some edge.
    // rows: the edge named, and which side of the 20 x 10 board its courtyard is flush with
    for (edge, flush) in [(Some("bottom"), Some(3)), (Some("top"), Some(1)), (Some("right"), Some(2)), (Some("left"), Some(0)), (None, None)] {
        let mut b = one_pad_parts(&[("A", false)], &[("F", Some(0), 30.0, 20.0), ("R", Some(0), 10.0, 5.0)]);
        b.footprints[0].courtyard = vec![vec![[29.0, 19.5], [31.0, 19.5], [31.0, 20.5], [29.0, 20.5]]];
        b.footprints[1].courtyard = vec![vec![[9.5, 4.5], [10.5, 4.5], [10.5, 5.5], [9.5, 5.5]]];
        let intent = format!("[[facing]]\nparts = [\"F\"]\nside = \"left\"\n{}[[fixed]]\nparts = [\"R\"]\n", edge.map(|e| format!("edge = \"{e}\"\n")).unwrap_or_default());
        let placer = Placer::new(&b, &Constraints::parse(&intent).expect("intent")).expect("placer");
        let poses = placer.first_placement(20.0, 10.0).unwrap_or_else(|e| panic!("{edge:?}: {e}"));
        assert!(placer.legal(&poses, 20.0, 10.0), "{edge:?}: {:?}", placer.problems(&poses, 20.0, 10.0));
        let moved = placer.board_at(&poses, 20.0, 10.0);
        let bb = bbox_of(&moved.footprints[0].courtyard.concat());
        let on = [bb[0].abs() < 1e-6, bb[1].abs() < 1e-6, (bb[2] - 20.0).abs() < 1e-6, (bb[3] - 10.0).abs() < 1e-6];
        match flush {
            Some(side) => assert!(on[side], "edge = {edge:?}: the courtyard is {bb:?}"),
            None => assert!(on.iter().any(|&x| x), "no edge named: on some edge: {bb:?}"),
        }
        // and standing on another edge it is not legal
        if let Some(side) = flush {
            let other = if side == 3 { "top" } else { "bottom" };
            let elsewhere = Placer::new(&b, &Constraints::parse(&format!("[[facing]]\nparts = [\"F\"]\nside = \"left\"\nedge = \"{other}\"\n[[fixed]]\nparts = [\"R\"]\n")).unwrap()).unwrap();
            assert!(!elsewhere.legal(&poses, 20.0, 10.0), "edge = {edge:?}: legal for {other} too");
        }
    }
    // with its body drawn (0.3 mm inside the courtyard on the side that faces out), the body is what
    // stands flush with the edge: the courtyard hangs 0.3 mm past it; an overhang asked for holds
    for (name, extra, hangs) in [("its body flush", "", 0.3), ("an overhang asked for", "overhang = 0.4\n", 0.4), ("flush by the courtyard, asked for", "overhang = 0.0\n", 0.0)] {
        let mut b = one_pad_parts(&[("A", false)], &[("F", Some(0), 30.0, 20.0), ("R", Some(0), 10.0, 5.0)]);
        b.footprints[0].courtyard = vec![vec![[29.0, 19.5], [31.0, 19.5], [31.0, 20.5], [29.0, 20.5]]];
        b.footprints[0].body = Some([29.3, 19.7, 30.7, 20.3]);
        b.footprints[1].courtyard = vec![vec![[9.5, 4.5], [10.5, 4.5], [10.5, 5.5], [9.5, 5.5]]];
        let intent = format!("[[facing]]\nparts = [\"F\"]\nside = \"left\"\nedge = \"bottom\"\n{extra}[[fixed]]\nparts = [\"R\"]\n");
        let placer = Placer::new(&b, &Constraints::parse(&intent).expect("intent")).expect("placer");
        let poses = placer.first_placement(20.0, 10.0).unwrap_or_else(|e| panic!("{name}: {e}"));
        let moved = placer.board_at(&poses, 20.0, 10.0);
        let bb = bbox_of(&moved.footprints[0].courtyard.concat());
        assert!((bb[3] - (10.0 + hangs)).abs() < 1e-6, "{name}: the courtyard's bottom is at {}, the board's edge at 10", bb[3]);
        assert_eq!(placer.notes.iter().any(|n| n.contains("body stands flush")), extra.is_empty(), "{name}: {:?}", placer.notes);
    }
    // an edge and a facing on one part: refused, and the message says which two and what to do
    let b = one_pad_parts(&[("A", false)], &[("F", Some(0), 30.0, 20.0)]);
    let e = Placer::new(&b, &Constraints::parse("[[edge]]\nside = \"bottom\"\nparts = [\"F\"]\n[[facing]]\nparts = [\"F\"]\nside = \"left\"\n").unwrap()).err().unwrap_or_default();
    assert!(e.contains("[[edge]] and [[facing]]") && e.contains("give [[facing]] that `edge`"), "{e}");
}

#[test]
fn a_connector_keeps_room_for_its_pin_labels() {
    use crate::constraints::Constraints;
    use crate::place::Placer;
    // J1: three pins down a line (x = 10; y = 3, 5.5, 8), courtyard 2 mm wide, on nets named VIN,
    // GND and SIG: its labels go beside it, to the left or the right, three letters and a gap. A
    // part standing there is in the way; beyond the labels' length, or above the connector, it is
    // not; nor where the intent says no labels. rows: where R stands, the intent, and whether it is legal
    // (a part held near a pin of the connector is another like any, where its `within` leaves
    // it a spot clear of the labels; where it leaves none, the rule asked for wins over the room)
    let rows: [(&str, [f64; 2], &str, bool); 6] = [
        ("1 mm left of the connector, where the labels go", [7.6, 5.5], "", false),
        ("there, held within 10 mm of a pin: room elsewhere", [7.6, 5.5], "[[near]]\npart = \"R\"\nto = \"J1.1\"\nwithin = 10.0\n", false),
        ("5 mm left of it, past the labels", [3.5, 5.5], "", true),
        ("to its right, the side kept free", [12.4, 5.5], "", true),
        ("where the labels would go, and no labels asked", [7.6, 5.5], "[board]\nlabels = false\n", true),
        ("above the connector", [10.0, 1.0], "", true),
    ];
    for (name, at, intent, legal) in rows {
        let named = |net: usize, reference: &str, num: &str, x: f64, y: f64| {
            let mut v = pad(Some(net), 0, x, y, 0.6, 0.6);
            v["ref"] = json!(reference);
            v["num"] = json!(num);
            v
        };
        let pads = vec![named(0, "J1", "1", 10.0, 3.0), named(1, "J1", "2", 10.0, 5.5), named(2, "J1", "3", 10.0, 8.0), named(0, "R", "1", at[0], at[1])];
        let mut b = board(&[("VIN", false), ("GND", false), ("SIG", false)], 0.2, pads, vec![], vec![]);
        b.footprints = serde_json::from_value(json!([
            {"ref": "J1", "at": [10.0, 3.0], "rot": 0.0, "side": 0, "locked": false, "courtyard": [[[9.0, 2.0], [11.0, 2.0], [11.0, 9.0], [9.0, 9.0]]]},
            {"ref": "R", "at": at, "rot": 0.0, "side": 0, "locked": false, "courtyard": [[[at[0] - 0.4, at[1] - 0.4], [at[0] + 0.4, at[1] - 0.4], [at[0] + 0.4, at[1] + 0.4], [at[0] - 0.4, at[1] + 0.4]]]}
        ]))
        .unwrap();
        let placer = Placer::new(&b, &Constraints::parse(intent).expect("intent")).expect("placer");
        let poses = placer.input_poses();
        assert_eq!(placer.legal(&poses, 20.0, 10.0), legal, "{name}: {:?}", placer.problems(&poses, 20.0, 10.0));
    }
}

#[test]
fn a_regulators_capacitors_are_held_as_near_as_an_ics() {
    use crate::constraints::Constraints;
    use crate::review::review;
    // U2: a three-pin regulator with its tab (four pads): GND, OUT on +3V3 (the tab too), IN on +5V.
    // C1 from +5V to ground, C2 from +3V3 to ground. The review holds each to the regulator's pin
    // as it holds an IC's decoupling cap; a part of four pads was not looked at at all.
    // rows: where C1 (input) and C2 (output) stand along x, and the pins found too far from their cap
    let rows: [(&str, f64, f64, &[&str]); 3] = [
        ("both at the regulator", 11.5, 9.5, &[]),
        ("the input cap 17 mm off", 27.0, 9.5, &["U2.3"]),
        ("both far off: the output pin once, though it is two pads", 27.0, 33.0, &["U2.2", "U2.3"]),
    ];
    for (name, c1, c2, far) in rows {
        let named = |net: Option<usize>, x: f64, y: f64, r: &str, num: &str| {
            let mut v = pad(net, 0, x, y, 0.6, 0.6);
            v["ref"] = json!(r);
            v["num"] = json!(num);
            v
        };
        // nets: 0 +5V, 1 +3V3, 2 GND
        let pads = vec![
            named(Some(2), 9.0, 6.0, "U2", "1"),
            named(Some(1), 10.0, 6.0, "U2", "2"),
            named(Some(0), 11.0, 6.0, "U2", "3"),
            named(Some(1), 10.0, 4.0, "U2", "2"),
            named(Some(0), c1, 7.5, "C1", "1"),
            named(Some(2), c1, 8.5, "C1", "2"),
            named(Some(1), c2, 7.5, "C2", "1"),
            named(Some(2), c2, 8.5, "C2", "2"),
        ];
        let court = |x0: f64, y0: f64, x1: f64, y1: f64| json!([[[x0, y0], [x1, y0], [x1, y1], [x0, y1]]]);
        let mut b = board(&[("+5V", false), ("+3V3", false), ("GND", false)], 0.25, pads, vec![], vec![]);
        b.outline = vec![vec![[0.0, 0.0], [40.0, 0.0], [40.0, 12.0], [0.0, 12.0]]];
        b.footprints = serde_json::from_value(json!([
            {"ref": "U2", "at": [10.0, 5.0], "rot": 0.0, "side": 0, "courtyard": court(8.4, 3.4, 11.6, 6.6)},
            {"ref": "C1", "at": [c1, 8.0], "rot": 0.0, "side": 0, "courtyard": court(c1 - 0.6, 7.0, c1 + 0.6, 9.0)},
            {"ref": "C2", "at": [c2, 8.0], "rot": 0.0, "side": 0, "courtyard": court(c2 - 0.6, 7.0, c2 + 0.6, 9.0)}
        ]))
        .expect("footprints");
        let out = route(&b);
        let checks = review(&b, &out, &Constraints::default());
        let dec = checks.iter().find(|c| c.check == "decoupling").expect("a decoupling check");
        let mut found: Vec<String> = dec.items.iter().filter(|i| i["ok"] == false).filter_map(|i| i["pin"].as_str().map(str::to_string)).collect();
        found.sort();
        assert_eq!(found, far.iter().map(|s| s.to_string()).collect::<Vec<_>>(), "{name}: {} {:?}", dec.summary, dec.items);
        assert_eq!(dec.status, if far.is_empty() { "pass" } else { "warn" }, "{name}: {}", dec.summary);
    }
}

#[test]
fn round_nine_holds() {
    use crate::constraints::Constraints;
    use crate::place::Placer;
    let court = |x: f64, y: f64, w: f64, h: f64| vec![vec![[x - w / 2.0, y - h / 2.0], [x + w / 2.0, y - h / 2.0], [x + w / 2.0, y + h / 2.0], [x - w / 2.0, y + h / 2.0]]];
    // A facing part on the back: KiCad keeps a flipped footprint with its top and bottom changed
    // over, so the side its library drawing calls the bottom is the other one there. Front: turned
    // half round to bring its bottom to the top edge; back: as it is.
    for (side, rot) in [(0, 180.0), (1, 0.0)] {
        let mut b = one_pad_parts(&[("A", false)], &[("F", Some(0), 30.0, 20.0), ("R", Some(0), 10.0, 5.0)]);
        b.footprints[0].courtyard = court(30.0, 20.0, 2.0, 1.0);
        b.footprints[0].side = side;
        b.footprints[1].courtyard = court(10.0, 5.0, 1.0, 1.0);
        let placer = Placer::new(&b, &Constraints::parse("[[facing]]\nparts = [\"F\"]\nside = \"bottom\"\nedge = \"top\"\n[[fixed]]\nparts = [\"R\"]\n").expect("intent")).expect("placer");
        let poses = placer.first_placement(20.0, 10.0).unwrap_or_else(|e| panic!("side {side}: {e}"));
        assert!((poses[0].rot - rot).abs() < 1e-9, "a facing part on side {side}: turned {}, wanted {rot}", poses[0].rot);
    }

    // Corner parts told their corners: two holes at the bottom, and the module they would have
    // squeezed out of the top edge has it to itself.
    let holes = |intent: &str| {
        let mut b = one_pad_parts(&[("A", false)], &[("H1", None, 30.0, 20.0), ("H2", None, 34.0, 20.0), ("M", Some(0), 40.0, 20.0), ("R", Some(0), 10.0, 7.0)]);
        b.footprints[0].courtyard = court(30.0, 20.0, 3.0, 3.0);
        b.footprints[1].courtyard = court(34.0, 20.0, 3.0, 3.0);
        b.footprints[2].courtyard = court(40.0, 20.0, 15.0, 2.0);
        b.footprints[3].courtyard = court(10.0, 7.0, 1.0, 1.0);
        let c = Constraints::parse(&format!("{intent}[[facing]]\nparts = [\"M\"]\nside = \"top\"\nedge = \"top\"\n[[fixed]]\nparts = [\"R\"]\n")).expect("intent");
        Placer::new(&b, &c).map(|p| { let r = p.first_placement(20.0, 10.0); (r.clone().ok().map(|poses| p.board_at(&poses, 20.0, 10.0)), r.err()) })
    };
    // (as listed, they take the two top corners: 14 mm is left between them for a 15 mm module,
    // and the refusal names the holes and the key that moves them, at once)
    let (_, why) = holes("[[corner]]\nparts = [\"H1\", \"H2\"]\n").expect("placer");
    let why = why.expect("no room between the two holes");
    for must in ["no spot for M", "H1 (in its corner)", "H2 (in its corner)", "`corners`"] {
        assert!(why.contains(must), "{must}: {why}");
    }
    let (placed, why) = holes("[[corner]]\nparts = [\"H1\", \"H2\"]\ncorners = [\"bottom-left\", \"bottom-right\"]\n").expect("placer");
    let placed = placed.unwrap_or_else(|| panic!("the holes at the bottom: {why:?}"));
    assert_eq!(bbox_of(&placed.footprints[0].courtyard.concat()), [0.0, 7.0, 3.0, 10.0], "H1 in the bottom-left corner");
    assert_eq!(bbox_of(&placed.footprints[1].courtyard.concat()), [17.0, 7.0, 20.0, 10.0], "H2 in the bottom-right corner");
    for (intent, must) in [
        ("[[corner]]\nparts = [\"H1\", \"H2\"]\ncorners = [\"bottom-left\"]\n", "one corner for each part"),
        ("[[corner]]\nparts = [\"H1\", \"H2\"]\ncorners = [\"bottom-left\", \"middle\"]\n", "a corner is"),
        ("[[corner]]\nparts = [\"H1\", \"H2\"]\ncorners = [\"bottom-left\", \"bottom-left\"]\n", "already has"),
    ] {
        let e = holes(intent).err().unwrap_or_default();
        assert!(e.contains(must), "{must}: {e}");
    }

    // A gap on an edge narrower than the search's step is a spot all the same: fixed parts leave
    // 2.07 mm of the top edge for a part 2 mm wide.
    let mut b = one_pad_parts(&[("A", false)], &[("F", Some(0), 30.0, 20.0), ("L", Some(0), 4.0, 0.5), ("R", Some(0), 15.5, 0.5)]);
    b.footprints[0].courtyard = court(30.0, 20.0, 2.0, 1.0);
    b.footprints[1].courtyard = vec![vec![[0.0, 0.0], [8.92, 0.0], [8.92, 1.0], [0.0, 1.0]]];
    b.footprints[2].courtyard = vec![vec![[10.99, 0.0], [20.0, 0.0], [20.0, 1.0], [10.99, 1.0]]];
    let placer = Placer::new(&b, &Constraints::parse("[[facing]]\nparts = [\"F\"]\nside = \"top\"\nedge = \"top\"\n[[fixed]]\nparts = [\"L\", \"R\"]\n").expect("intent")).expect("placer");
    let poses = placer.first_placement(20.0, 10.0).unwrap_or_else(|e| panic!("a 2.07 mm gap for a 2 mm part: {e}"));
    assert!(placer.legal(&poses, 20.0, 10.0), "{:?}", placer.problems(&poses, 20.0, 10.0));

    // A part held to two others, one on an edge and one free: the edge part goes down first, and
    // the held part is not asked to be near where the free one is only wanted.
    let mut b = one_pad_parts(&[("A", false)], &[("J", Some(0), 30.0, 20.0), ("U", Some(0), 36.0, 20.0), ("R", Some(0), 40.0, 20.0)]);
    b.footprints[0].courtyard = court(30.0, 20.0, 3.0, 2.0);
    b.footprints[1].courtyard = court(36.0, 20.0, 3.0, 3.0);
    b.footprints[2].courtyard = court(40.0, 20.0, 1.0, 1.0);
    let placer = Placer::new(&b, &Constraints::parse("[[edge]]\nside = \"top\"\nparts = [\"J\"]\n[[near]]\npart = \"R\"\nto = \"J.1\"\nwithin = 4.0\n[[near]]\npart = \"R\"\nto = \"U.1\"\nwithin = 4.0\n").expect("intent")).expect("placer");
    let poses = placer.first_placement(20.0, 10.0).unwrap_or_else(|e| panic!("a part held to two others: {e}"));
    assert!(placer.legal(&poses, 20.0, 10.0), "{:?}", placer.problems(&poses, 20.0, 10.0));

    // A part held so near a connector's pin that its only spots are where the pins' names go
    // may stand there (the rule was asked for); held loosely enough to stand clear, it may not.
    // J1's pins are by its courtyard's left side, where its names go; R stands 0.05 mm off that side.
    for (within, legal) in [(1.0, true), (6.0, false)] {
        let named = |net: usize, reference: &str, num: &str, x: f64, y: f64| {
            let mut v = pad(Some(net), 0, x, y, 0.6, 0.6);
            v["ref"] = json!(reference);
            v["num"] = json!(num);
            v
        };
        let pads = vec![named(0, "J1", "1", 9.3, 3.0), named(1, "J1", "2", 9.3, 5.5), named(2, "J1", "3", 9.3, 8.0), named(1, "R", "1", 8.55, 5.5)];
        let mut b = board(&[("VIN", false), ("GND", false), ("SIG", false)], 0.2, pads, vec![], vec![]);
        b.footprints = serde_json::from_value(json!([
            {"ref": "J1", "at": [9.3, 3.0], "rot": 0.0, "side": 0, "locked": false, "courtyard": [[[9.0, 2.0], [11.0, 2.0], [11.0, 9.0], [9.0, 9.0]]]},
            {"ref": "R", "at": [8.55, 5.5], "rot": 0.0, "side": 0, "locked": false, "courtyard": [[[8.15, 5.1], [8.95, 5.1], [8.95, 5.9], [8.15, 5.9]]]}
        ]))
        .unwrap();
        let placer = Placer::new(&b, &Constraints::parse(&format!("[[near]]\npart = \"R\"\nto = \"J1.2\"\nwithin = {within:?}\n")).expect("intent")).expect("placer");
        let poses = placer.input_poses();
        assert_eq!(placer.legal(&poses, 20.0, 10.0), legal, "held within {within} mm: {:?}", placer.problems(&poses, 20.0, 10.0));
    }
}

#[test]
fn round_ten_holds() {
    use crate::constraints::Constraints;
    use crate::place::Placer;
    let court = |x: f64, y: f64, w: f64, h: f64| vec![vec![[x - w / 2.0, y - h / 2.0], [x + w / 2.0, y - h / 2.0], [x + w / 2.0, y + h / 2.0], [x - w / 2.0, y + h / 2.0]]];
    // A part that takes a good share of the board (a coin cell's holder, 31 x 17 mm on 38 x 32)
    // with a buzzer that has a capacitor held to it, and a sensor on the bottom edge kept 15 mm
    // from the buzzer, all off the board as from a circuit: the holder goes down after the
    // others have taken the middle, and has to be started from a side to fit (without that
    // start this is refused: the word's strip beside the sensor is what makes it tight).
    let mut b = one_pad_parts(
        &[("A", false), ("B", false)],
        &[("BT", Some(0), 60.0, 20.0), ("LS", Some(0), 60.0, 50.0), ("U", Some(1), 80.0, 50.0), ("C1", Some(1), 90.0, 50.0), ("C2", Some(0), 95.0, 50.0)],
    );
    for (k, (w, h)) in [(31.0, 17.0), (10.6, 10.6), (3.0, 3.0), (1.6, 0.8), (2.0, 1.2)].into_iter().enumerate() {
        let at = b.footprints[k].at;
        b.footprints[k].courtyard = court(at[0], at[1], w, h);
    }
    let intent = "[[edge]]\nside = \"bottom\"\nparts = [\"U\"]\n[[near]]\npart = \"C1\"\nto = \"U.1\"\nwithin = 2.0\n[[near]]\npart = \"C2\"\nto = \"LS.1\"\nwithin = 8.0\n[[apart]]\nparts = [\"U\"]\nfrom = [\"LS\"]\nat_least = 15.0\n[[label]]\npart = \"U\"\ntext = \"MAGNET HERE\"\n";
    let placer = Placer::new(&b, &Constraints::parse(intent).expect("intent")).expect("placer");
    let poses = placer.first_placement(38.0, 32.0).unwrap_or_else(|e| panic!("a large part among held ones: {e}"));
    assert!(placer.legal(&poses, 38.0, 32.0), "{:?}", placer.problems(&poses, 38.0, 32.0));
}

#[test]
fn round_eleven_holds() {
    // a pad drawn as a polygon round a token anchor (a maker's SOT-89 tab and middle pin in one):
    // its middle is the middle of what is drawn, not the anchor at one end of it
    let dir = std::env::temp_dir().join(format!("plumb-test-custom-pad-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("a folder");
    let path = dir.join("TAB.kicad_mod");
    std::fs::write(&path, r#"(footprint "TAB" (layer "F.Cu")
  (pad "1" smd roundrect (at 1.4375 1.5) (size 1.575 0.672) (layers "F.Cu"))
  (pad "2" smd custom (at -1.275 0) (size 0.01 0.01) (layers "F.Cu")
    (primitives (gr_poly (pts (xy -0.93 -0.95) (xy 3.5 -0.33) (xy 3.5 0.33) (xy -0.93 0.95)) (width 0) (fill yes))))
  (pad "3" smd custom (at 0 2 90) (size 0.2 0.2) (layers "F.Cu")
    (primitives (gr_poly (pts (xy 0 -0.1) (xy 2 -0.1) (xy 2 0.1) (xy 0 0.1)) (width 0) (fill yes)))))"#).expect("written");
    let f = crate::library::footprint_file(&path).expect("read");
    let pad = |n: &str| f.pads.iter().find(|p| p.number == n).expect("the pad");
    assert_eq!(pad("1").middle, pad("1").at);
    assert!((pad("2").middle[0] - 0.01).abs() < 1e-6 && pad("2").middle[1].abs() < 1e-6, "{:?}", pad("2").middle);
    // (turned 90 as KiCad turns a pad, counter-clockwise with y down: what ran to its right runs up)
    assert!(pad("3").middle[0].abs() < 1e-6 && (pad("3").middle[1] - 1.05).abs() < 1e-6, "{:?}", pad("3").middle);
}

/// Round 12 of the agent runs (2026-12-09): a part on the back whose footprint also draws a
/// courtyard on the front (a keypad's header, mounted from behind with its body through the
/// board) keeps front parts out of that courtyard; a back part may still stand under a front one.
#[test]
fn a_back_part_s_front_courtyard_keeps_front_parts_out() {
    use crate::constraints::Constraints;
    use crate::place::Placer;
    let square = |x: f64, y: f64, r: f64| vec![[x - r, y - r], [x + r, y - r], [x + r, y + r], [x - r, y + r]];
    // F: a front part at (5, 5); B: a back part whose own courtyard lies under F or away from it,
    // with or without a front courtyard over F
    for (name, back_at, front_at, legal) in [
        ("under a front part, nothing drawn on the front: may stand there", 5.0, None, true),
        ("away on the back, its front courtyard over the front part: may not", 14.0, Some(5.0), false),
        ("away on the back, its front courtyard clear of the front part", 14.0, Some(10.0), true),
    ] {
        let mut b = one_pad_parts(&[("A", false)], &[("F", Some(0), 5.0, 5.0), ("B", Some(0), back_at, 5.0)]);
        b.pads[0].polys = [("0".to_string(), square(5.0, 5.0, 0.25))].into_iter().collect();
        b.pads[1].polys = [("1".to_string(), square(back_at, 5.0, 0.25))].into_iter().collect();
        b.footprints[0].courtyard = vec![square(5.0, 5.0, 1.0)];
        b.footprints[1].courtyard = vec![square(back_at, 5.0, 1.0)];
        b.footprints[1].courtyard_other = front_at.map(|x| vec![square(x, 5.0, 1.0)]).unwrap_or_default();
        b.footprints[1].side = 1;
        let placer = Placer::new(&b, &Constraints::default()).expect("placer");
        assert_eq!(placer.legal(&placer.input_poses(), 20.0, 10.0), legal, "{name}: {:?}", placer.problems(&placer.input_poses(), 20.0, 10.0));
    }
}

/// Round 13 of the agent runs (2026-12-09): a part held near a pin is also asked flush against
/// the part it is held to, the one spot the rings of spots 0.2 mm apart miss; a `within` below
/// what the two can ever stand at is refused at once, with that distance; and a slot drawn across
/// its own pad is a fault of the footprint, said before any placement.
#[test]
fn round_thirteen_holds() {
    use crate::constraints::Constraints;
    use crate::place::Placer;
    let square = |x: f64, y: f64, r: f64| vec![[x - r, y - r], [x + r, y - r], [x + r, y + r], [x - r, y + r]];
    // U: a pad in the middle of a 4 mm courtyard; C: a pad in the middle of a 1 mm one. Courtyard
    // against courtyard their pads are 2.505 mm apart; the rings' nearest spot is at 2.6
    let mut b = one_pad_parts(&[("A", false)], &[("U", Some(0), 10.0, 10.0), ("C", Some(0), 3.0, 3.0)]);
    b.footprints[0].courtyard = vec![square(10.0, 10.0, 2.0)];
    b.footprints[1].courtyard = vec![square(3.0, 3.0, 0.5)];
    for (name, within, fits) in [("between the rings' nearest spot and the flush one: placed flush", 2.55, true), ("nearer than the two can stand: refused, with the distance", 2.4, false), ("a reach the rings find: placed", 3.0, true)] {
        let c = Constraints::parse(&format!("[[near]]\npart = \"C\"\nto = \"U.1\"\nwithin = {within}\n")).expect("intent");
        let placer = Placer::new(&b, &c).expect("placer");
        match placer.first_placement(20.0, 20.0) {
            Ok(poses) => {
                assert!(fits, "{name}: placed, and should have been refused");
                let near = placer.near_report(&poses);
                assert!(near.len() == 1 && near[0].2 <= within + 1e-9 && placer.legal(&poses, 20.0, 20.0), "{name}: {near:?}");
            }
            Err(why) => assert!(!fits && why.contains("can stand no nearer than 2.5") && why.contains("C is held within 2.4 mm of U.1"), "{name}: {why}"),
        }
    }
    // a slot across its pad (4.0 x 1.8 mm of copper, a 1.0 x 3.3 mm slot standing upright in it)
    // is said; the same slot lying along the pad is not
    for (name, ends, faults) in [("across the pad", [[5.0, 3.85], [5.0, 6.15]], 1), ("along the pad", [[3.85, 5.0], [6.15, 5.0]], 0)] {
        let mut b = one_pad_parts(&[("A", false)], &[("J", Some(0), 5.0, 5.0)]);
        b.pads[0].polys = [("0".to_string(), vec![[3.0, 4.1], [7.0, 4.1], [7.0, 5.9], [3.0, 5.9]])].into_iter().collect();
        b.pads[0].drill = Some([5.0, 5.0, 1.0]);
        b.pads[0].slot = Some(ends);
        let found = crate::place::blockers::holes_out_of_pads(&b);
        assert_eq!(found.len(), faults, "{name}: {found:?}");
        if faults == 1 {
            assert!(found[0].starts_with("J: ") && found[0].contains("pad 1's hole (a slot 1.00 x 3.30 mm) runs 0.75 mm out of the pad's copper"), "{}", found[0]);
        }
    }
    // a hole under the board's least hole is said, with its part and how many; one at the least
    // hole, a board that asks none, and a pad with no hole are not
    // rows: the board's least hole, the hole, and whether it is said
    for (least, hole, said) in [(0.3, Some(0.2), true), (0.3, Some(0.3), false), (0.0, Some(0.2), false), (0.3, None, false)] {
        let mut b = one_pad_parts(&[("A", false)], &[("J", Some(0), 5.0, 5.0)]);
        b.min_hole = least;
        b.pads[0].drill = hole.map(|d| [5.0, 5.0, d]);
        let found = crate::place::blockers::holes_under_minimum(&b);
        assert_eq!(found.len(), usize::from(said), "a {hole:?} mm hole on a board whose least is {least}: {found:?}");
        if said {
            assert!(found[0].contains("J has 1 hole of 0.20 mm (pad 1)") && found[0].contains("0.30 mm (the board maker's limit"), "{}", found[0]);
        }
    }
}
