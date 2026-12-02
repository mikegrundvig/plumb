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
    run::route(board, setup::options(&[], board))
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
    // rows: how far each wall stands from the pad's centre (left, up, down, right), the top in doubt?
    let rows: [(&str, [f64; 4], bool); 2] = [
        ("room on one side only: one island spoke, 1 of 2", [1.1, 1.1, 1.1, 2.2], true),
        ("room all round: four island spokes, counted when nothing else is", [2.2, 2.2, 2.2, 2.2], false),
    ];
    for (name, [l, u, d, r], doubt) in rows {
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
}
