//! The assembly match: the parts a board will be populated with, set
//! against its footprints. A board can pass every check and come back with
//! an SOT-23-5 regulator ordered for an SOT-23 footprint, or with a part
//! the assembler has none of.
//!
//! Plumb does not look parts up. Whoever chose them did (an agent, with its
//! own parts search): each part's LCSC number is a field of the part in the
//! netlist, and what the search said of each number (package, stock, basic
//! or extended) comes in a parts file, `board.parts.json` beside the board
//! or `plumb fab --parts file`. Its entries are as a JLCPCB parts search
//! gives them:
//!   [{"lcsc": "C6186", "package": "SOT-223", "stock": 1064894, "library_type": "basic"}, ...]
//! (`lcsc_id` or `id` for the number, and a `{"parts": [...]}` wrapper, are read too.) An entry
//! may be keyed by the manufacturer's part number instead, or as well: {"mpn": "AMS1117-3.3", ...}.
//!
//! A package is said not to fit only where both names are understood and
//! differ (a size code, or a family and its pin count); a name not
//! understood is listed as one a person must look at.
//!
//! Placement rotation: an assembler's zero for a part is not KiCad's (an
//! SOIC lies a quarter turn round). Where the parts file gives the maker's
//! own footprint for a part number (`footprint_file`: a `.kicad_mod`, as a
//! parts tool that installs the maker's footprint writes it), the turn
//! that lays its pads on the board's footprint is found and said: by the
//! shape of the pads where only one turn fits, by pin 1 on pin 1 where the
//! shape fits more than one way (a chip's numbers are its datasheet's).
//! A part of two pads with a polarity is the exception: KiCad numbers a
//! diode's cathode 1 and a maker may number the anode 1, so its numbers say
//! nothing; it is judged by what the pads are called (K and A, + and -),
//! KiCad's from the board and the maker's from its symbol (`symbol_file`),
//! or not judged. Where the maker's footprint has its origin elsewhere than
//! KiCad's (a coin cell holder: KiCad's at pad 1, the maker's between the
//! pins), how far the part's place must move is said too.
//! All of it is a warning, and the placement file is not changed: on five
//! parts set against the published corrections (2026-12-03) the turns
//! agreed on four (SOT-223, SOIC-8, TQFP-32, 0603) and not on SOT-23, so
//! the maker's placement preview still decides.

use serde_json::{json, Value};

/// What a package name says: a chip size code, or a family with its numbers.
#[derive(Debug, PartialEq, Clone)]
enum Package {
    /// 0603, 0805 ... (imperial).
    Chip(String),
    /// SOT 23 with 5 pins; SO 8; QFP 32; SOD 123.
    Family(String, u32, Option<u32>),
}

const CHIPS: [&str; 17] = ["0201", "0402", "0603", "0805", "1206", "1210", "1812", "2010", "2512", "01005", "2835", "3528", "5050", "3030", "3535", "5730", "3014"];
/// Families, longest first; names that are one land pattern share a family.
const FAMILIES: [(&str, &str); 24] = [
    ("HTSSOP", "HTSSOP"), ("HVSSOP", "HVSSOP"), ("VSSOP", "VSSOP"), ("QSOP", "QSOP"), ("TSSOP", "TSSOP"), ("SSOP", "SSOP"), ("MSOP", "MSOP"), ("SOIC", "SO"), ("SOP", "SO"), ("TSOT", "SOT"), ("SOT", "SOT"), ("SOD", "SOD"), ("LQFP", "QFP"), ("TQFP", "QFP"),
    ("QFP", "QFP"), ("VQFN", "QFN"), ("WQFN", "QFN"), ("QFN", "QFN"), ("DFN", "DFN"), ("SON", "DFN"), ("BGA", "BGA"), ("TO", "TO"), ("DIP", "DIP"), ("SC", "SC"),
];

/// One outline under two names: (family, number, pins) as written, and as it is taken. A SOT-25 is
/// a SOT-23-5 (two parts were said not to fit for it, 2026-12-06); the SC-70s are the SOT-323,
/// -353 and -363 KiCad names its footprints by.
const ALSO: [((&str, u32, Option<u32>), (&str, u32, Option<u32>)); 9] = [
    (("SOT", 25, None), ("SOT", 23, Some(5))),
    (("SOT", 25, Some(5)), ("SOT", 23, Some(5))),
    (("SOT", 26, None), ("SOT", 23, Some(6))),
    (("SOT", 26, Some(6)), ("SOT", 23, Some(6))),
    (("SC", 70, None), ("SOT", 323, None)),
    (("SC", 70, Some(3)), ("SOT", 323, None)),
    (("SC", 70, Some(4)), ("SOT", 343, None)),
    (("SC", 70, Some(5)), ("SOT", 353, None)),
    (("SC", 70, Some(6)), ("SOT", 363, None)),
];

/// The package names understood, for whoever reads why one was not: said in the tool's description.
pub const UNDERSTOOD: &str = "chip sizes (0402 to 2512, and LED sizes such as 2835 or SMD3030-2P), SOT-23/-23-5/-23-6 (SOT-25, SOT-26, TSOT-23-x), SOT-223, SOT-89, SOT-323/-353/-363 (SC-70-x), SOD-x, SOIC/SOP, SSOP, TSSOP, HTSSOP, MSOP, VSSOP, QSOP, QFP/LQFP/TQFP, QFN/VQFN/WQFN, DFN/SON, BGA, TO-x, DIP";

/// One token of a name (`SOT-23-5`, `TQFP-32`, `0603`) as a package, if it is one.
fn token(t: &str) -> Option<Package> {
    let t = t.to_ascii_uppercase();
    // (a size code, bare or as a parts list writes an LED's: SMD2835)
    let code: String = t.strip_prefix("SMD").unwrap_or(&t).chars().take_while(char::is_ascii_digit).collect();
    if CHIPS.contains(&code.as_str()) && (code == t || t.starts_with("SMD")) {
        return Some(Package::Chip(code));
    }
    let (family, rest) = FAMILIES.iter().find_map(|(name, family)| t.strip_prefix(name).map(|rest| (*family, rest)))?;
    let mut numbers = rest.trim_start_matches('-').split('-').map(|n| n.chars().take_while(char::is_ascii_digit).collect::<String>());
    let first: u32 = numbers.next()?.parse().ok()?;
    // (a second number is a pin count where the family has outlines of several: SOT-23-5, SC-70-5)
    let second = numbers.next().and_then(|n| n.parse().ok()).filter(|_| family == "SOT" || family == "SC");
    if let Some((_, (f, n, pins))) = ALSO.iter().find(|(from, _)| *from == (family, first, second)) {
        return Some(Package::Family(f.to_string(), *n, *pins));
    }
    if family == "SC" {
        return None; // (an SC outline this does not know by another name)
    }
    Some(Package::Family(family.to_string(), first, second))
}

/// A package as an assembler names it (`SOT-23-5`, `TQFP-32(7x7)`, `0603`, `SMA(DO-214AC)`) or
/// as a KiCad footprint does (`SOT-23-5`, `TQFP-32_7x7mm_P0.8mm`, `R_0603_1608Metric`, `D_SOD-123`).
fn package(name: &str) -> Option<Package> {
    let name = name.rsplit(':').next().unwrap_or(name);
    // a moulded tantalum's case, by its metric size: `CASE-B-3528-21(mm)` where it is sold,
    // `CP_EIA-3528-21_Kemet-B` in KiCad
    let upper = name.to_ascii_uppercase();
    if upper.contains("EIA-") || upper.contains("CASE") {
        if let Some(code) = ["3216", "3528", "6032", "7343", "7361"].iter().find(|c| upper.contains(&format!("-{c}")) || upper.contains(&format!("_{c}"))) {
            return Some(Package::Chip(format!("EIA-{code}")));
        }
    }
    name.split(|c: char| c == '_' || c == '(' || c == ')' || c == ' ' || c == ',').find_map(token)
}

/// Families that name one land pattern at some sizes and two at others (an 8-pin MSOP is a
/// 3 x 3 mm VSSOP; a 2.3 x 2 mm VSSOP is not an MSOP): between them the names do not say.
const MAY_BE_ONE: [(&str, &str); 1] = [("MSOP", "VSSOP")];

/// Whether a part's package is its footprint's: yes, no (and how they differ), or not known.
pub fn fits(part: &str, footprint: &str) -> Option<Result<(), String>> {
    // (the package's name is the footprint's own, whatever outline that is: SC-59 on KiCad's
    // SC-59 was a package to look at, since an SC outline is known here only by another name;
    // 2026-12-11. A name with a letter and a digit in it: not "SMD", not "Plugin".)
    let own = footprint.rsplit(':').next().unwrap_or(footprint);
    let named = part.trim();
    if named.len() >= 4 && named.chars().any(|c| c.is_ascii_alphabetic()) && named.chars().any(|c| c.is_ascii_digit()) && (own.eq_ignore_ascii_case(named) || own.split('_').next().is_some_and(|first| first.eq_ignore_ascii_case(named))) {
        return Some(Ok(()));
    }
    let (a, b) = (package(part)?, package(footprint)?);
    if let (Package::Family(f, _, _), Package::Family(g, _, _)) = (&a, &b) {
        if MAY_BE_ONE.iter().any(|(x, y)| (f == x && g == y) || (f == y && g == x)) {
            return None;
        }
    }
    let same = match (&a, &b) {
        (Package::Chip(x), Package::Chip(y)) => x == y,
        // (a three-pin outline is written with its pin count or without: SOT-23, SOT-23-3)
        (Package::Family(f, n, pins), Package::Family(g, m, other)) => f == g && n == m && pins.unwrap_or(3) == other.unwrap_or(3),
        _ => false,
    };
    Some(if same { Ok(()) } else { Err(format!("the part is {part}, the footprint {}", footprint.rsplit(':').next().unwrap_or(footprint))) })
}

/// Does a package's or a footprint's name say it has an exposed pad underneath (`DFN-4-EP`,
/// `QFN-32-1EP_5x5mm_EP3.1x3.1mm`)? A footprint named without its middle pad says it has none.
fn exposed_pad(name: &str) -> bool {
    let name = name.rsplit(':').next().unwrap_or(name).to_ascii_uppercase();
    !name.contains("NOCENTRALPAD") && name.split(|c: char| c == '_' || c == '-' || c == '(' || c == ')' || c == ' ' || c == ',').any(|t| {
        let t = t.trim_start_matches(|c: char| c.is_ascii_digit());
        t == "EP" || (t.starts_with("EP") && t[2..].starts_with(|c: char| c.is_ascii_digit()))
    })
}

/// A footprint's pads for this: number and place, in the footprint's own frame (mm, y down).
pub type Pads = Vec<(String, [f64; 2])>;

/// How far two footprints' pads may lie apart and still be one land pattern (makers draw the same
/// package with pads a little longer or closer).
const SAME: f64 = 0.45;

fn apart(a: [f64; 2], b: [f64; 2]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

/// The middle of a footprint's pads (of the box round their centres).
fn middle(pads: &Pads) -> [f64; 2] {
    let b = pads.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p.1[0]), b[1].min(p.1[1]), b[2].max(p.1[0]), b[3].max(p.1[1])]);
    [(b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0]
}

/// A maker's footprint turned, each of the two centred on its own pads (their origins differ).
fn laid(maker: &Pads, kicad: &Pads, deg: i32) -> (Pads, Pads) {
    let (m, k) = (middle(maker), middle(kicad));
    (maker.iter().map(|(n, p)| (n.clone(), crate::sheet::rot([p[0] - m[0], p[1] - m[1]], deg))).collect(), kicad.iter().map(|(n, p)| (n.clone(), [p[0] - k[0], p[1] - k[1]])).collect())
}

/// Does every pad number of `of` have a pad lying on some pad of `on`, within `near`? A number
/// is one pad however many pieces it is drawn in: a module's ground pad is one square in KiCad's
/// footprint and nine in a maker's, and its thermal vias are pads of the same number.
fn covers(of: &Pads, on: &Pads, near: f64) -> bool {
    of.iter().all(|(n, _)| of.iter().filter(|p| &p.0 == n).any(|(_, a)| on.iter().any(|(_, b)| apart(*a, *b) <= near)))
}

/// The turns (0, 90, 180, 270 degrees, counter-clockwise on screen as KiCad turns a part) at
/// which a maker's footprint lies on KiCad's by the shape of its pads alone.
fn shape_turns(maker: &Pads, kicad: &Pads) -> Vec<i32> {
    if maker.is_empty() || kicad.is_empty() {
        return Vec::new();
    }
    [0, 90, 180, 270].into_iter().filter(|deg| { let (m, k) = laid(maker, kicad, *deg); covers(&k, &m, SAME) }).collect()
}

/// Of the turns the pads' shape fits at, those at which the footprints' holes with no pad (a
/// switch's centre post, a socket's pegs) lie on each other too, where both have such holes and
/// some turn keeps them together: a key switch's two pins look the same either way round and
/// its post does not (it was called half a turn round by its pin numbers, and turned so its pins
/// would have been on the wrong side of the post; 2026-12-06). The same laying as the pads'.
fn with_pegs(fits: Vec<i32>, maker: &Pads, kicad: &Pads, maker_pegs: &[[f64; 2]], kicad_pegs: &[[f64; 2]]) -> Vec<i32> {
    if maker_pegs.is_empty() || kicad_pegs.is_empty() {
        return fits;
    }
    let (m, k) = (middle(maker), middle(kicad));
    let kept: Vec<i32> = fits
        .iter()
        .copied()
        .filter(|deg| {
            // (the fewer holes of the two, each on a hole of the other: KiCad's key switch has the
            // pegs of a five-pin switch too, the maker's only the post)
            let (ks, ms): (Vec<[f64; 2]>, Vec<[f64; 2]>) = (kicad_pegs.iter().map(|p| [p[0] - k[0], p[1] - k[1]]).collect(), maker_pegs.iter().map(|q| crate::sheet::rot([q[0] - m[0], q[1] - m[1]], *deg)).collect());
            let (few, many) = if ks.len() <= ms.len() { (&ks, &ms) } else { (&ms, &ks) };
            few.iter().all(|p| many.iter().any(|q| apart(*p, *q) <= SAME))
        })
        .collect();
    if kept.is_empty() { fits } else { kept }
}

/// Is pin 1 on pin 1 at this turn (or has one of the two no pin 1 to tell by)?
fn one_on_one(maker: &Pads, kicad: &Pads, deg: i32) -> bool {
    let (m, k) = laid(maker, kicad, deg);
    let first = |pads: &Pads| pads.iter().any(|p| p.0 == "1");
    !(first(&k) && first(&m)) || k.iter().filter(|p| p.0 == "1").any(|(_, a)| m.iter().any(|(n, b)| n == "1" && apart(*a, *b) <= SAME))
}

/// An end of a part with a polarity, by what its pad is called: the cathode or negative end, the
/// anode or positive end.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Pole {
    Minus,
    Plus,
}

pub fn pole(name: &str) -> Option<Pole> {
    match name.trim().to_ascii_uppercase().as_str() {
        "K" | "CATHODE" | "KATHODE" | "-" | "NEG" | "NEGATIVE" => Some(Pole::Minus),
        "A" | "ANODE" | "+" | "POS" | "POSITIVE" => Some(Pole::Plus),
        _ => None,
    }
}

/// How a maker's footprint was found to lie against KiCad's.
#[derive(Debug, PartialEq)]
pub enum Lies {
    /// At this turn; what told it ("the pads' shape", "pin 1", "the pads' names"); and a word
    /// more where there is one to say (its pads numbered the other way; the same unturned).
    At(i32, &'static str, &'static str),
    /// A part with a polarity whose maker's pads are only numbered: a quarter turn or none is
    /// known (0 or 90), which way round is not. What its numbers would say, where they say one.
    Polarity(i32, Option<i32>),
    /// The pads lie on the board's at each of these turns and nothing tells them apart (a
    /// socket of two rows the same both ways round with no pin 1 on pin 1).
    Several(Vec<i32>),
    No(String),
}

/// Said of a part whose pads fit at more than one turn.
pub const SEVERAL: &str = "it looks the same at more than one turn and no pin 1 tells them apart";

/// What is known of a footprint's two ends: the pad number of each pole. None: no polarity known.
pub type Poles = Option<[(String, Pole); 2]>;

/// Said of a two-pad part with no polarity that lies as KiCad's with its pads numbered the other
/// way round.
pub const NUMBERED_OTHERWISE: &str = "its two pads are numbered the other way round by the maker, which changes nothing for a part with no polarity";
/// Said of a turn told by the pads' shape where pin 1 does not then lie on pin 1.
pub const NUMBERS_DIFFER: &str = "the maker numbers its pads otherwise than KiCad's footprint does";
/// Said of a turn told by pin 1 where the pads' shape is the same unturned.
pub const SAME_UNTURNED: &str = "its pads lie the same unturned, so the turn only puts the maker's pin 1 on KiCad's: it matters where the part is not the same both ways round";

/// How a maker's footprint lies against KiCad's. `kicad_poles`: KiCad's pads by polarity, where
/// they are named for one; `maker_poles`: the maker's, where its symbol was given; `polar`: the
/// part has a polarity (a diode, an LED, a polarised capacitor, a battery, a buzzer). A part of
/// two pads with a polarity is never judged by its pad numbers: KiCad numbers a diode's cathode
/// 1 where a maker may number the anode 1, and KiCad's battery has pin 1 positive where one
/// maker's holder marks pad 1 negative (2026-12-06). `pegs`: each footprint's holes with no pad.
pub fn lies(maker: &Pads, kicad: &Pads, maker_poles: &Poles, kicad_poles: &Poles, polar: bool, pegs: (&[[f64; 2]], &[[f64; 2]])) -> Lies {
    let fits = shape_turns(maker, kicad);
    if fits.is_empty() {
        // (how near the best turn comes: pads at the same places drawn in other sizes are a
        // millimetre or less off by their middles, another pattern is not, and "cannot tell" with
        // no figure sent an agent to read both files; a coin cell holder's tabs 0.67 mm apart
        // by their middles and overlapping in copper, 2026-12-09)
        let off = |deg: i32| -> f64 {
            let (m, k) = laid(maker, kicad, deg);
            k.iter().map(|(n, _)| k.iter().filter(|p| &p.0 == n).flat_map(|(_, a)| m.iter().map(move |(_, b)| apart(*a, *b))).fold(f64::MAX, f64::min)).fold(0.0, f64::max)
        };
        let nearest = [0, 90, 180, 270].into_iter().map(|deg| (deg, off(deg))).filter(|x| x.1.is_finite() && x.1 < f64::MAX).min_by(|a, b| a.1.total_cmp(&b.1));
        let said = match nearest {
            Some((deg, mm)) => format!(". The nearest is at {deg} degrees, where the pad furthest from a fellow is {mm:.2} mm from it, middle to middle ({SAME} is asked): less than the pads' own size is most often the same pattern drawn with other pad sizes, which the part still lands on (lookup_part gives both footprints' pads, places and sizes); more is another pattern"),
            None => String::new(),
        };
        return Lies::No(format!("no turn lays the maker's pads on the board's footprint: another land pattern, or the same one drawn too differently to tell{said}"));
    }
    let same_unturned = fits.contains(&0);
    let fits = with_pegs(fits, maker, kicad, pegs.0, pegs.1);
    let by_one: Vec<i32> = fits.iter().copied().filter(|deg| one_on_one(maker, kicad, *deg)).collect();
    let numbers: std::collections::BTreeSet<&str> = kicad.iter().map(|p| p.0.as_str()).collect();
    let two = numbers.len() == 2 && kicad.len() == 2;
    if two {
        // two pads: the shape fits two ways round
        if let (Some(k), Some(m)) = (kicad_poles, maker_poles) {
            let at = |pads: &Pads, number: &str| pads.iter().find(|p| p.0 == number).map(|p| p.1);
            let lays: Vec<i32> = fits
                .iter()
                .copied()
                .filter(|deg| {
                    let (mp, kp) = laid(maker, kicad, *deg);
                    k.iter().all(|(kn, pole)| m.iter().find(|x| x.1 == *pole).and_then(|(mn, _)| Some(apart(at(&kp, kn)?, at(&mp, mn)?) <= SAME)).unwrap_or(false))
                })
                .collect();
            return match lays[..] {
                [deg] => Lies::At(deg, "the pads' names", ""),
                _ => Lies::No("the pads' names do not settle which way round it lies".into()),
            };
        }
        if polar {
            // (the numbers are each maker's own habit: what they say is given, and not acted on)
            return Lies::Polarity(fits.iter().map(|d| d % 180).min().unwrap_or(0), match by_one[..] { [deg] => Some(deg), _ => None });
        }
    }
    match (&fits[..], &by_one[..]) {
        // (where one of the two has no pad 1 at all, pin 1 lying on pin 1 was never tested: a
        // barrel jack drawn with holes 1, 2, 3 on a maker's 4, 3, 2 was "by the pads' shape" with
        // nothing said of its numbers; 2026-12-09)
        ([deg], [_]) => {
            let first = |pads: &Pads| pads.iter().any(|p| p.0 == "1");
            let untested = first(maker) != first(kicad);
            Lies::At(*deg, "the pads' shape", if untested && !renumbered(maker, kicad, *deg).is_empty() { NUMBERS_DIFFER } else { "" })
        }
        // one way round fits and the numbers are the other way: no turn, for a part with no polarity
        ([deg], _) if two => Lies::At(*deg, "the pads' shape", NUMBERED_OTHERWISE),
        // one way round fits and pin 1 is not on pin 1: the turn stands (the land pattern lies one
        // way whatever its pads are called), and the numbering is said apart (a trimmer whose
        // maker numbers its track's ends the other way was a quarter turn round, found, and left
        // out of the turns for its numbers; 2026-12-06)
        ([deg], _) => Lies::At(*deg, "the pads' shape", NUMBERS_DIFFER),
        // (said only of two pads: a chip's pads may lie the same turned, and its pins do not)
        (_, [deg]) => Lies::At(*deg, "pin 1", if two && same_unturned && *deg != 0 { SAME_UNTURNED } else { "" }),
        _ => Lies::Several(fits),
    }
}

/// How near a pad of a maker's footprint must lie to the board's, each way, for the two to be
/// called one land pattern where the package's name says nothing: a surface pad, and a hole (a
/// pin must go into it).
const FITS: f64 = 0.3;
const FITS_HOLE: f64 = 0.15;

/// Which pads are numbered otherwise, as the two footprints lie on each other at a turn: "KiCad's
/// 1 is the maker's 3".
fn renumbered(maker: &Pads, kicad: &Pads, deg: i32) -> Vec<String> {
    let (m, k) = laid(maker, kicad, deg);
    let mut differ: Vec<String> = Vec::new();
    for (kn, at) in &k {
        let Some((mn, _)) = m.iter().filter(|p| apart(p.1, *at) <= SAME).min_by(|a, b| apart(a.1, *at).total_cmp(&apart(b.1, *at))) else { continue };
        let said = format!("KiCad's {kn} is the maker's {mn}");
        if mn != kn && !differ.contains(&said) {
            differ.push(said);
        }
    }
    differ
}

/// With a maker's footprint laid on KiCad's at a turn: where the maker's origin falls in KiCad's
/// footprint as drawn (the two are laid pad on pad, and the pads that pair say how far the
/// origins are apart); whether the two are one land pattern (every pad number of each on a pad
/// of the other, within `near`); and the furthest any pad number of either lies from the other's
/// pads, laid so.
#[cfg(test)]
fn origin_and_match(maker: &Pads, kicad: &Pads, deg: i32, near: f64) -> ([f64; 2], bool, f64) {
    let (origin, same, worst, _) = origin_and_match_at(maker, kicad, deg, near, &[], (&[], &[]));
    (origin, same, worst)
}

/// The same, with the pad that lies furthest from its fellow: "KiCad's A5" or "the maker's 7".
///
/// `holes`: which of the maker's pads are holes, where the part has any (empty: none). The
/// origin is then told by the holes alone: a part's pins go into them, and its surface pads lie
/// where they lie (a USB-C socket's signal pads put the origin 1.42 mm off where its legs and
/// pegs said 1.27 to 1.30, and moved by the pads its pegs were still 0.15 mm out; 2026-12-06).
///
/// `others`: what else each footprint has, the maker's and KiCad's, each in its own frame: pads
/// with no number and holes with no pad. They tell nothing of the origin, and a numbered pad of
/// the one footprint that lies on one of them has its fellow there: a slide switch's two lugs,
/// numbered 4 and 5 by its maker and not numbered by KiCad, 0.1 mm from KiCad's, were "2.20 mm
/// from its fellow", the nearest numbered pin (2026-12-11).
fn origin_and_match_at(maker: &Pads, kicad: &Pads, deg: i32, near: f64, holes: &[bool], others: (&[[f64; 2]], &[[f64; 2]])) -> ([f64; 2], bool, f64, String) {
    let (m, k) = laid(maker, kicad, deg);
    let (maker_others, kicad_others) = others;
    let by = |only_holes: bool| -> ([f64; 2], f64) {
        let (mut sum, mut n) = ([0.0, 0.0], 0.0);
        for (i, (_, kp)) in k.iter().enumerate() {
            let Some((j, _)) = m.iter().enumerate().map(|(j, (_, mp))| (j, apart(*kp, *mp))).filter(|x| x.1 <= SAME).min_by(|a, b| a.1.total_cmp(&b.1)) else { continue };
            if only_holes && holes.get(j) != Some(&true) {
                continue;
            }
            let turned = crate::sheet::rot(maker[j].1, deg);
            sum = [sum[0] + kicad[i].1[0] - turned[0], sum[1] + kicad[i].1[1] - turned[1]];
            n += 1.0;
        }
        (sum, n)
    };
    let (sum, n) = match by(true) {
        (_, n) if n == 0.0 => by(false),
        found => found,
    };
    let origin = if n > 0.0 { [sum[0] / n, sum[1] / n] } else { [0.0, 0.0] };
    // the maker's pads where that origin puts them, in KiCad's frame
    let there: Pads = maker.iter().map(|(num, p)| { let t = crate::sheet::rot(*p, deg); (num.clone(), [t[0] + origin[0], t[1] + origin[1]]) }).collect();
    // (a pad number is one pad: its nearest piece counts)
    let furthest = |of: &Pads, on: &Pads| -> (f64, String) {
        of.iter().map(|(num, _)| (of.iter().filter(|p| &p.0 == num).map(|(_, a)| on.iter().map(|(_, b)| apart(*a, *b)).fold(f64::MAX, f64::min)).fold(f64::MAX, f64::min), num.clone())).fold((0.0, String::new()), |best, now| if now.0 > best.0 { now } else { best })
    };
    if n == 0.0 {
        return (origin, false, f64::MAX, String::new());
    }
    let place = |p: &[f64; 2]| { let t = crate::sheet::rot(*p, deg); (String::new(), [t[0] + origin[0], t[1] + origin[1]]) };
    let all_there: Pads = there.iter().cloned().chain(maker_others.iter().map(place)).collect();
    let all_kicad: Pads = kicad.iter().cloned().chain(kicad_others.iter().map(|p| (String::new(), *p))).collect();
    let (of_kicad, of_maker) = (furthest(kicad, &all_there), furthest(&there, &all_kicad));
    let (worst, which) = if of_kicad.0 >= of_maker.0 { (of_kicad.0, format!("KiCad's pad {}", of_kicad.1)) } else { (of_maker.0, format!("the maker's pad {}", of_maker.1)) };
    (origin, worst <= near, worst, which)
}

/// How far a maker's origin may lie from KiCad's before it is said.
const ORIGIN: f64 = 0.2;

/// The parts file's facts, each under the numbers its entry gives: (kind, number, entry), kind
/// `lcsc` (a JLCPCB/LCSC number: `lcsc`, `lcsc_id` or `id`) or `mpn` (the manufacturer's part
/// number). An entry with both is found by either.
fn facts(parts: &Value) -> Vec<(&'static str, String, &Value)> {
    let list = parts.get("parts").unwrap_or(parts);
    let mut out = Vec::new();
    for p in list.as_array().into_iter().flatten() {
        if let Some(n) = ["lcsc", "lcsc_id", "id"].iter().find_map(|k| p.get(k).and_then(Value::as_str)).filter(|n| !n.is_empty()) {
            out.push(("lcsc", n.to_uppercase(), p));
        }
        if let Some(n) = p.get("mpn").and_then(Value::as_str).filter(|n| !n.is_empty()) {
            out.push(("mpn", n.to_uppercase(), p));
        }
    }
    out
}

/// Which of a part's numbers a maker goes by first: JLCPCB by its LCSC number, every other maker
/// by the manufacturer's part number. The other is still read where the first is not given.
pub fn keys_for(maker: Option<&str>) -> [&'static str; 2] {
    if maker == Some("jlcpcb") { ["lcsc", "mpn"] } else { ["mpn", "lcsc"] }
}

/// The rule an `[[accept]]` names to say a part's package was looked at by hand: `at` is one of
/// the part's references or its part number.
pub const ACCEPT: &str = "package";

/// The rule an `[[accept]]` names to say a part taken for one with a polarity has none (a piezo
/// disc, a ceramic resonator, a bidirectional TVS called D1): `at` is one of the part's references
/// or its part number. It is then told by its pads like any other part, and listed as said so.
pub const ACCEPT_NO_POLARITY: &str = "no_polarity";

/// The rule an `[[accept]]` names to say a two-ended part's pads are numbered alike by KiCad and
/// by the maker (pad 1 is the same end on both, seen in the maker's footprint or the datasheet):
/// `at` is one of the part's references or its part number. The part is then turned by its pad
/// numbers and the turn written into the maker's file. Without it a part whose ends no symbol
/// names is not judged, and a row moved to the maker's origin and not turned looked right in the
/// preview with the part the wrong way round (a coin cell holder, pad 1 at opposite ends of the
/// two footprints: the agent had seen that pad 1 is the + of both and had nowhere to say it;
/// 2026-12-09).
pub const ACCEPT_BY_NUMBERS: &str = "polarity_by_numbers";
/// How far the maker's own footprint may lie from a board's footprint that fits the part by its
/// name before it is said, mm: a pin from its hole, a pad from its pad.
const NAME_HOLE: f64 = 0.3;
const NAME_PAD: f64 = 0.5;

const BY_NUMBERS_SAID: &str = "its pad numbers, which the intent says name the same ends on both footprints ([[accept]] rule = \"polarity_by_numbers\")";

/// The board's parts list (`lines`: refs, value, footprint, lcsc, mpn, as the fab step lists them) set
/// against what is known of each part. The report's `assembly`. `accepted`: (reference or part
/// number, reason) for each package match a person has checked by hand (`[[accept]] rule =
/// "package"`): those parts' package findings are listed as accepted, not as findings (TI's DCT
/// package is "MSOP-8" where it is sold and an SSOP footprint in KiCad: the part number's suffix
/// settles it, and nothing could be said to stop the verdict repeating it; 2026-12-05).
/// `base`: the folder a path in the parts file is taken from where it is not a whole path (the
/// board's).
#[cfg(test)]
pub fn check(lines: &Value, parts: Option<&Value>, accepted: &[(String, String)], no_polarity: &[(String, String)], by_numbers: &[(String, String)], base: &std::path::Path) -> Value {
    check_for(lines, parts, accepted, no_polarity, by_numbers, base, keys_for(Some("jlcpcb")))
}

/// `check`, with which of a part's numbers is tried first (`keys_for` a maker): a line of the
/// parts list is matched to the parts file by its LCSC number or by its manufacturer's part
/// number, whichever the file has, and every entry of the report carries that number under its
/// kind (`lcsc` or `mpn`).
pub fn check_for(lines: &Value, parts: Option<&Value>, accepted: &[(String, String)], no_polarity: &[(String, String)], by_numbers: &[(String, String)], base: &std::path::Path, prefer: [&'static str; 2]) -> Value {
    let mut said_no_polarity = Vec::new();
    // (`polarity_by_numbers` accepts: the parts each was read for, and those it changed nothing for)
    let mut numbers_seen: Vec<String> = Vec::new();
    let mut numbers_unused: Vec<Value> = Vec::new();
    // (fits by name, and the maker's footprint for the part does not lie on the board's)
    let mut name_only: Vec<Value> = Vec::new();
    let whole = |path: &str| -> std::path::PathBuf { if std::path::Path::new(path).is_absolute() { path.into() } else { base.join(path) } };
    let known = parts.map(facts).unwrap_or_default();
    let (mut fit, mut differ, mut unsure, mut none, mut unknown, mut extended) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut notes: Vec<Value> = Vec::new();
    let mut checked: Vec<Value> = Vec::new();
    let (mut turned, mut level, mut unjudged, mut no_footprint) = (Vec::new(), 0, Vec::new(), 0);
    let (mut polarity, mut offsets, mut by_pads, mut as_kicad): (Vec<Value>, Vec<Value>, Vec<Value>, Vec<Value>) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut polarity_judged, mut reversed, mut numbered, mut not_looked_at): (Vec<Value>, Vec<Value>, Vec<Value>, Vec<Value>) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut lines_seen = 0;
    for line in lines.as_array().into_iter().flatten() {
        let text = |k: &str| line.get(k).and_then(Value::as_str).unwrap_or("");
        let refs: Vec<&str> = line.get("refs").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
        // the part's numbers as the board has them, the maker's own kind first
        let has: Vec<(&'static str, String)> = prefer.iter().map(|k| (*k, text(k).to_uppercase())).filter(|n| !n.1.is_empty()).collect();
        if has.is_empty() {
            continue; // (listed by the fab step itself: without_part_number)
        }
        let Some((kind, number, part)) = has.iter().find_map(|(kind, number)| known.iter().find(|k| k.0 == *kind && &k.1 == number).map(|k| (*kind, number.clone(), k.2))) else {
            let (kind, number) = &has[0];
            unknown.push(json!({*kind: number, "refs": refs}));
            continue;
        };
        lines_seen += 1;
        let package = part.get("package").and_then(Value::as_str).unwrap_or("");
        let entry = json!({kind: number, "refs": refs, "package": package, "footprint": text("footprint")});
        let who = format!("{} ({number})", refs.join(", "));

        // the maker's own footprint for the part, where the file gives it: how it lies against the board's
        let file = part.get("footprint_file").or_else(|| part.get("files").and_then(|f| f.get("footprint"))).and_then(Value::as_str);
        // (the maker's footprint is the board's land pattern, pad for pad: settles a package whose name says nothing)
        let mut same_pattern = false;
        // (with the maker's footprint given: what laying it on the board's said, for a package still not settled)
        let mut pads_said: Option<String> = None;
        let mut pads_within = 0.0;
        // (the maker's footprint has holes: a pin a few tenths off its hole does not go in)
        let mut with_holes = false;
        // the board's pads as the library draws them: number, place, and what the pin is called
        let drawn: Vec<(String, [f64; 2], String)> = line.get("pads").and_then(Value::as_array).into_iter().flatten().filter_map(|p| Some((p.get(0)?.as_str()?.to_string(), [p.get(1)?.as_f64()?, p.get(2)?.as_f64()?], p.get(3).and_then(Value::as_str).unwrap_or("").to_string()))).collect();
        let on_board: Pads = drawn.iter().map(|p| (p.0.clone(), p.1)).collect();
        let back: Vec<&str> = refs.iter().copied().filter(|r| line.get("sides").and_then(|s| s.get(*r)).and_then(Value::as_str).or(line.get("side").and_then(Value::as_str)) == Some("bottom")).collect();
        let pegs: Vec<[f64; 2]> = line.get("pegs").and_then(Value::as_array).into_iter().flatten().filter_map(|p| Some([p.get(0)?.as_f64()?, p.get(1)?.as_f64()?])).collect();
        // (and all else the board's footprint has where a maker's pad may have its fellow: its
        // pads with no number, and those holes)
        let others: Vec<[f64; 2]> = line.get("lugs").and_then(Value::as_array).into_iter().flatten().filter_map(|p| Some([p.get(0)?.as_f64()?, p.get(1)?.as_f64()?])).chain(pegs.iter().copied()).collect();
        // (the part's package looked at by hand and accepted: said where a finding of the same
        // difference stays in the report)
        let looked_at = accepted.iter().any(|(at, _)| at.eq_ignore_ascii_case(&number) || refs.iter().any(|r| r == at));
        // which of KiCad's two pads is which end: by their names, else as KiCad's own
        // libraries number a diode (cathode 1) and a polarised capacitor (positive 1)
        // (one end named beyond doubt names the other: a maker's buzzer with pin 1 "+" and pin 2
        // "2". Not by a lone A or K, which a part with no polarity may call a pin.)
        let named = |pads: &[(String, String)]| -> Poles {
            let sure = |name: &str| !matches!(name.trim().to_ascii_uppercase().as_str(), "A" | "K");
            let other = |p: Pole| if p == Pole::Plus { Pole::Minus } else { Pole::Plus };
            match pads {
                [(a, x), (b, y)] => match (pole(x), pole(y)) {
                    (Some(p), Some(q)) if p != q => Some([(a.clone(), p), (b.clone(), q)]),
                    (Some(p), None) if sure(x) => Some([(a.clone(), p), (b.clone(), other(p))]),
                    (None, Some(q)) if sure(y) => Some([(a.clone(), other(q)), (b.clone(), q)]),
                    _ => None,
                },
                _ => None,
            }
        };
        let name = text("footprint").rsplit(':').next().unwrap_or("").to_string();
        let kicad_poles = named(&drawn.iter().map(|p| (p.0.clone(), p.2.clone())).collect::<Vec<_>>()).or_else(|| {
            let two = on_board.len() == 2 && on_board.iter().any(|p| p.0 == "1") && on_board.iter().any(|p| p.0 == "2");
            let (one, other) = if name.starts_with("LED_") || name.starts_with("D_") { (Pole::Minus, Pole::Plus) } else if name.starts_with("CP_") { (Pole::Plus, Pole::Minus) } else { return None };
            two.then(|| [("1".to_string(), one), ("2".to_string(), other)])
        });
        // a part with a polarity: its pads named for one, or a diode, an LED, a polarised
        // capacitor, a battery or its holder, a buzzer, by its footprint or its reference
        let letters = |r: &str| r.chars().take_while(|c| c.is_ascii_alphabetic()).collect::<String>();
        let polar = kicad_poles.is_some()
            || ["LED_", "D_", "CP_", "Battery", "Buzzer"].iter().any(|start| name.starts_with(start))
            || refs.iter().any(|r| matches!(letters(r).as_str(), "D" | "LED" | "BT" | "BZ" | "LS"));
        // (and one a person says has none: a piezo disc called BZ1 goes in either way round, and
        // stood among the parts "with a polarity, NOT judged" with no way to say so; 2026-12-09)
        let none_said = no_polarity.iter().find(|(at, _)| at.eq_ignore_ascii_case(&number) || refs.iter().any(|r| r == at)).filter(|_| polar);
        if let Some((_, reason)) = none_said {
            said_no_polarity.push(json!({kind: number, "refs": refs, "reason": reason}));
        }
        let (polar, kicad_poles) = if none_said.is_some() { (false, None) } else { (polar, kicad_poles) };
        // (of two ends: a part with a polarity and three pins, a transistor called D1 or an LED with
        // its own chip, is told by pin 1 like any other)
        let ends: Vec<&str> = on_board.iter().fold(Vec::new(), |mut seen, p| {
            if !seen.contains(&p.0.as_str()) {
                seen.push(p.0.as_str());
            }
            seen
        });
        let two_ended = polar && ends.len() == 2;
        // Where each end is on the board, for a part whose way round is not judged: what a person
        // compares with the maker's preview, and with the mark on the part (asked for by an agent
        // that read `frames` the wrong way up, 2026-12-06).
        let on_the_board = || -> (Vec<Value>, String) {
            let middle = |n: &str| -> [f64; 2] {
                let of: Vec<[f64; 2]> = on_board.iter().filter(|p| p.0 == n).map(|p| p.1).collect();
                [of.iter().map(|q| q[0]).sum::<f64>() / of.len().max(1) as f64, of.iter().map(|q| q[1]).sum::<f64>() / of.len().max(1) as f64]
            };
            let called = |n: &str| -> String {
                let pin = drawn.iter().find(|p| p.0 == n).map(|p| p.2.as_str()).unwrap_or("");
                let diode = name.starts_with("LED_") || name.starts_with("D_");
                match (pin, kicad_poles.as_ref().and_then(|k| k.iter().find(|e| e.0 == n)).map(|e| e.1)) {
                    (pin, _) if !pin.is_empty() => format!(" ({pin})"),
                    (_, Some(Pole::Plus)) => if diode { " (anode)" } else { " (+)" }.to_string(),
                    (_, Some(Pole::Minus)) => if diode { " (cathode)" } else { " (-)" }.to_string(),
                    _ => String::new(),
                }
            };
            let (mut list, mut said) = (Vec::new(), Vec::new());
            if let [a, b] = ends[..] {
                let v = [middle(a)[0] - middle(b)[0], middle(a)[1] - middle(b)[1]];
                // One number's pads standing round the other's (a coin cell holder: its two side
                // tabs are pad 1, the pad between them pad 2): their middles are one place, and
                // there is no end to name (it was said "pad 1 is its end toward the board's left",
                // 2026-12-08).
                let count = |n: &str| on_board.iter().filter(|p| p.0 == n).count();
                let reach = on_board.iter().flat_map(|p| on_board.iter().map(move |q| apart(p.1, q.1))).fold(0.0, f64::max);
                if v[0].hypot(v[1]) < 0.2 * reach.max(1.0) && count(a) != count(b) {
                    let (outer, inner) = if count(a) > count(b) { (a, b) } else { (b, a) };
                    for r in &refs {
                        list.push(json!({"ref": r, "pads": [{"pad": outer, "toward": "either side"}, {"pad": inner, "toward": "the middle"}]}));
                    }
                    let said = format!(". On the board: pad {outer}{} is the {} pads at the part's sides, pad {inner}{} the one between them ({}): neither is an end", called(outer), count(outer), called(inner), refs.join(", "));
                    return (list, said);
                }
                for r in &refs {
                    let Some(m) = line.get("frames").and_then(|f| f.get(*r)).and_then(Value::as_array).map(|m| m.iter().filter_map(Value::as_f64).collect::<Vec<f64>>()).filter(|m| m.len() == 4) else { continue };
                    // (the placement file's axes: x to the right, y up, the board seen from the front)
                    let (dx, dy) = (m[0] * v[0] + m[1] * v[1], m[2] * v[0] + m[3] * v[1]);
                    let (toward, other) = if dx.abs() >= dy.abs() { if dx > 0.0 { ("right", "left") } else { ("left", "right") } } else if dy > 0.0 { ("top", "bottom") } else { ("bottom", "top") };
                    list.push(json!({"ref": r, "pads": [{"pad": a, "toward": toward}, {"pad": b, "toward": other}]}));
                    said.push(format!("{r}'s pad {a}{} is its end toward the board's {toward}, pad {b}{} toward the {other}", called(a), called(b)));
                }
            }
            let said = if said.is_empty() { String::new() } else { format!(". On the board, seen from the front: {}", said.join("; ")) };
            (list, said)
        };
        if let Some(file) = file {
            match crate::library::footprint_file(&whole(file)) {
                Err(e) => {
                    pads_said = Some(format!("the maker's footprint could not be read: {e}"));
                    if two_ended {
                        let (ends, said) = on_the_board();
                        polarity.push(json!({kind: number, "refs": refs, "on_board": ends, "text": format!("{who}: a part with a polarity. NOT judged: the maker's footprint could not be read{said}")}));
                    }
                    unjudged.push(json!({kind: number, "refs": refs, "why": e}))
                }
                Ok(f) => {
                    let holes = f.pads.iter().any(|p| p.kind == "thru_hole");
                    with_holes = holes;
                    // (each pad by the middle of all it draws, as the board's are given: a pad drawn as a
                    // polygon round a token anchor is not where its anchor is, and a maker's SOT-89
                    // "fitted at no turn" for it, its turn of 180 degrees left unsaid; 2026-12-09)
                    let makers: Pads = f.pads.iter().filter(|p| !p.number.is_empty() && p.kind != "np_thru_hole").map(|p| (p.number.clone(), p.middle)).collect();
                    let maker_holes: Vec<bool> = f.pads.iter().filter(|p| !p.number.is_empty() && p.kind != "np_thru_hole").map(|p| p.kind == "thru_hole").collect();
                    // the board's footprint is the maker's own file: nothing to turn, whatever its pads are called
                    let its_own = makers.len() == on_board.len() && makers.iter().all(|(n, at)| on_board.iter().any(|(m, b)| m == n && apart(*at, *b) <= 0.02));
                    // the maker's pads by name, from its symbol for the part where the file gives one
                    let symbol = part.get("symbol_file").or_else(|| part.get("files").and_then(|f| f.get("symbol"))).and_then(Value::as_str);
                    let maker_poles: Poles = symbol.and_then(|path| crate::library::pin_names(&whole(path), if kind == "lcsc" { &number } else { "" }, &f.name).ok()).and_then(|pins| named(&pins));
                    let maker_pegs: Vec<[f64; 2]> = f.pads.iter().filter(|p| p.kind == "np_thru_hole").map(|p| p.at).collect();
                    let maker_others: Vec<[f64; 2]> = f.pads.iter().filter(|p| p.number.is_empty() || p.kind == "np_thru_hole").map(|p| p.middle).collect();
                    let found = if its_own { Lies::At(0, "the two footprints are one, pad for pad", "") } else { lies(&makers, &on_board, &maker_poles, &kicad_poles, polar, (&maker_pegs, &pegs)) };
                    // (a part whose ends no symbol names, and a person says the two footprints
                    // number alike: it is turned by its numbers; ACCEPT_BY_NUMBERS)
                    let numbers_said = by_numbers.iter().find(|(at, _)| at.eq_ignore_ascii_case(&number) || refs.iter().any(|r| r == at));
                    // (and where it cannot be acted on, why: an accept that changed nothing was in
                    // neither the accepted list nor the unused one, and the report it was written
                    // for came back the same; 2026-12-09)
                    let mut numbers_used = false;
                    let numbers_no: &str = match &found {
                        // (no sending on to another accept: "a `package` accept is what says the
                        // two are one pattern" had one added, and the finding came back the same;
                        // 2026-12-11)
                        Lies::No(_) => "the maker's footprint lies on the board's at no turn (rotation.not_judged says how near the best turn comes), so there is no turn for the pad numbers to give: this accept changes nothing here and may be taken out, and no other accept changes it either (a `package` accept answers the package finding alone). The part's way round stays to be looked at in the maker's preview, against where its ends are on the board (polarity_not_judged has them)",
                        Lies::Several(_) => "the maker's footprint fits the board's at several turns alike, and its pad numbers pick none of them",
                        Lies::Polarity(_, None) => "its pads do not lie number on number at either half turn, so the numbers give no turn",
                        _ => "the part's way round is settled without it, or it is no part of two ends with a polarity",
                    };
                    let found = match (found, numbers_said) {
                        (Lies::Polarity(_, Some(deg)), Some(_)) => {
                            numbers_used = true;
                            Lies::At(deg, BY_NUMBERS_SAID, "")
                        }
                        (other, _) => other,
                    };
                    // The board's footprint is the maker's own: its turn is settled, and which pad
                    // is which end is still a question where the part has a polarity. The netlist's
                    // pins are the symbol's it was drawn with, the pads are the maker's (a buzzer on
                    // the maker's footprint was counted judged, 2026-12-06). With names on both
                    // sides they are set against each other; without, it is listed as not judged.
                    if its_own && two_ended {
                        match (&kicad_poles, &maker_poles) {
                            (Some(k), Some(m)) if k.iter().all(|(n, pole)| m.iter().any(|(mn, mp)| mn == n && mp == pole)) => {}
                            (Some(k), Some(m)) => {
                                let name = |p: &Pole| if *p == Pole::Plus { "the positive end (+, or an anode)" } else { "the negative end (-, or a cathode)" };
                                let said: Vec<String> = k.iter().filter_map(|(n, pole)| Some(format!("pad {n} is {} in the netlist and {} in the maker's symbol", name(pole), name(&m.iter().find(|x| &x.0 == n)?.1)))).collect();
                                reversed.push(json!({kind: number, "refs": refs, "text": format!("{who}: on the maker's own footprint, and the netlist wires it the other way round from the maker's symbol: {}. As wired the part goes in backwards, unless the maker's symbol is the one that is wrong: the datasheet's drawing of the part decides", said.join("; "))}));
                            }
                            // (on the maker's own footprint the accept has no turn to write: what
                            // it says is that the netlist's pin numbers are the maker's pads, end
                            // for end, and the part then counts as judged. It was read past, and the
                            // text beside it had told the agent to write it; 2026-12-09)
                            _ if numbers_said.is_some() => {
                                numbers_used = true;
                                let reason = numbers_said.map(|n| n.1.as_str()).unwrap_or("");
                                polarity_judged.push(json!({kind: number, "refs": refs, "by": format!("{BY_NUMBERS_SAID}: {reason} (on the maker's own footprint: nothing to turn)"), "on_board": on_the_board().0}));
                            }
                            _ => {
                                let names_missing = if symbol.is_none() { "the maker's symbol for the part (symbol_file in the parts file)" } else if kicad_poles.is_none() { "its pins named in the netlist (pinfunction: K and A, or + and -; a symbol that only numbers them 1 and 2 cannot say, and then the mark the maker's footprint prints by a pad, a + most often, set against the net the netlist puts on that pad, is what settles it)" } else { "a symbol of the maker's that names its pins K and A, or + and - (the one given names them otherwise, as a maker's often does: 1 and 2)" };
                                let (ends, said) = on_the_board();
                                polarity.push(json!({kind: number, "refs": refs, "on_board": ends, "text": format!("{who}: a part with a polarity on the maker's own footprint: its turn is the maker's, but whether the netlist's positive pin is the pad the maker makes positive is NOT judged: it needs {names_missing}; else compare the pad's mark in the maker's footprint with the netlist, and where they agree say so with `[[accept]] rule = \"polarity_by_numbers\"` at its reference (the reason what was seen) and call fab_files again: the part then counts as judged{said}")}));
                            }
                        }
                    } else if its_own && polar {
                        // (a part with a polarity and more than two pads, on the maker's own
                        // footprint: told by its pin numbers like any chip, and listed, so that a
                        // buzzer of four pads is not in neither list; 2026-12-09)
                        // (said as what it is: nothing about + and - is looked at here, and "judged
                        // by its pin numbers" sent an agent looking for what had been judged; with
                        // the symbol the netlist drew it with, as the other entries have; 2026-12-09)
                        let drawn_with = refs.first().and_then(|r| line.get("symbols")?.get(*r)?.as_str()).map(|sym| format!(" (drawn with {sym})")).unwrap_or_default();
                        // (no `on_board` here: the part has more than two ends, and "pad 1 toward the
                        // left" says nothing of where its positive pin is; `ends` says why)
                        polarity_judged.push(json!({kind: number, "refs": refs, "ends": "more than two pads: where each is on the board is in the footprint, pad for pad as the maker draws it", "by": format!("nothing to turn: the board's footprint is the maker's own, so the part goes on as drawn, pin for pin (a part of more than two pads{drawn_with}). Which pin is the positive one was NOT looked at: as for any chip, that is the datasheet's pinout against the netlist")}));
                    }
                    // (every accept that names this line, not the first alone: a line is one
                    // part number on one footprint, and a second accept at another of its
                    // references, C10 beside C1, was said to name "no part number or reference
                    // of the parts list"; 2026-12-11)
                    for n in by_numbers.iter().filter(|(at, _)| at.eq_ignore_ascii_case(&number) || refs.iter().any(|r| r == at)) {
                        numbers_seen.push(n.0.clone());
                        if !numbers_used {
                            numbers_unused.push(json!({"at": n.0, "refs": refs, "why": numbers_no}));
                        }
                    }
                    // A maker's origin that is not KiCad's, as an entry for `origin_offset`: how far, and
                    // each part's move in the placement file (its footprint's axes as they lie on the
                    // board), said in the file's own frame and in board words, with which way the
                    // part shows off its pads while it is not moved (two reports had that backwards,
                    // and one read the file's y, which runs up, against the picture's, which runs down).
                    let offset_of = |origin: [f64; 2], worst: f64, which: &str, turn: Option<i32>| -> Option<Value> {
                        if origin[0].hypot(origin[1]) <= ORIGIN {
                            return None;
                        }
                        let moves: Vec<Value> = refs.iter().filter_map(|r| {
                            let m: Vec<f64> = line.get("frames")?.get(*r)?.as_array()?.iter().filter_map(Value::as_f64).collect();
                            (m.len() == 4).then(|| json!({"ref": r, "dx": hundredth(m[0] * origin[0] + m[1] * origin[1]), "dy": hundredth(m[2] * origin[0] + m[3] * origin[1])}))
                        }).collect();
                        // (each axis said: a move of 6.25 right and 2.5 down was "6.73 mm toward the
                        // right", 2026-12-08)
                        let toward = |dx: f64, dy: f64| -> String {
                            let x = (dx.abs() >= 0.005).then(|| format!("{:.2} mm toward the {}", dx.abs(), if dx > 0.0 { "right" } else { "left" }));
                            let y = (dy.abs() >= 0.005).then(|| format!("{:.2} mm toward the {}", dy.abs(), if dy > 0.0 { "top" } else { "bottom" }));
                            [x, y].into_iter().flatten().collect::<Vec<String>>().join(" and ")
                        };
                        let said: Vec<String> = moves.iter().map(|m| {
                            let (r, dx, dy) = (m["ref"].as_str().unwrap_or(""), m["dx"].as_f64().unwrap_or(0.0), m["dy"].as_f64().unwrap_or(0.0));
                            let words = if back.contains(&r) {
                                // (the move, and apart from it how the part shows while it is not
                                // moved: with the move alone a report said the part "will likely show
                                // 1.10 mm off its pads, toward the board's top", the way it moves and
                                // not the way it shows; 2026-12-10)
                                let plain = match turn {
                                    Some(0) => format!("unmoved, a preview that lays a bottom part as KiCad does shows it off its pads the other way: in the view of the bottom, {}", toward(dx, -dy)),
                                    Some(deg) => format!("the maker's footprint is also turned {deg} degrees (assembly.rotation.turned), so unmoved the preview shows it turned as well as off its pads, not simply shifted"),
                                    None => "which way round it goes is not judged, so how the preview shows it unmoved cannot be said".to_string(),
                                };
                                // (both views in the one phrase, the bottom view's first: a move
                                // of 24.13 mm was said "toward the right ... seen from the front and
                                // through it", with left and right changed over in a later clause;
                                // the report kept the first and dropped the second, and the person
                                // would have moved it the wrong way in the bottom preview; 2026-12-11)
                                let both = if dx.abs() < 0.005 {
                                    format!("{} (the same in a view of the bottom and seen from the front through the board: only left and right change over)", toward(dx, dy))
                                } else {
                                    format!("IN A VIEW OF THE BOTTOM (the board turned over left for right, as a maker's bottom preview shows it) {}; which is, seen from the front and through the board, {}", toward(-dx, dy), toward(dx, dy))
                                };
                                format!(": the part is on the back, and the move its place needs is {both}; {plain}. NOT written into the file to upload: how a maker reads a part on the bottom is not proven here")
                            } else {
                                // (what the plain file shows: shifted the other way only where the part
                                // is not turned as well; a socket moved and turned 270 was said to show
                                // "3.81 mm toward the left", and shows crosswise; 2026-12-09)
                                let plain = match turn {
                                    Some(0) => format!("unmoved, the preview shows it off its pads the other way, {}", toward(-dx, -dy)),
                                    Some(deg) => format!("the maker's footprint is also turned {deg} degrees (assembly.rotation.turned), so with the plain file the preview shows it turned as well as off its pads, not simply shifted"),
                                    None => "which way round it goes is not judged, so how the plain file shows it cannot be said".to_string(),
                                };
                                format!(": on the board, seen from the front, {}; {plain}", toward(dx, dy))
                            };
                            format!("{r} by x {dx:+.2}, y {dy:+.2} mm (the placement file's own frame, y up{words})")
                        }).collect();
                        // (the move is a fit: what it leaves is said, where the two footprints differ in themselves)
                        // (one measure with the package finding: a jack's pin 0.29 mm from its
                        // hole was "inside any pad, nothing to look for" here and "within 0.15
                        // is asked" under cannot_tell, in one report; and a difference a person
                        // has looked at and accepted is said to be; 2026-12-11)
                        let small = if holes { FITS_HOLE } else { FITS };
                        let what = if worst <= small {
                            if holes { " (a difference this small is inside what a hole forgives: the part's pins go into their holes, and it is nothing to look for in the preview)" } else { " (a difference this small is inside any pad: the part's legs land on their pads, and it is nothing to look for in the preview)" }
                        } else if looked_at {
                            " (looked at and accepted: assembly.accepted has the reason)"
                        } else if holes {
                            " (a part with holes: a pin that far from the middle of its hole goes in only where the hole has the room, which the hole's size against the pin's, in the part's drawing, says. The package finding for this part is the same difference)"
                        } else {
                            " (look at how the part's legs sit on the pads in the preview)"
                        };
                        let left = if worst.is_finite() && worst > 0.1 { format!(". Moved so, {which} still lies {worst:.2} mm from its fellow: the two footprints differ in themselves, and the move is the best fit of {}{what}", if holes { "their holes" } else { "their pads" }) } else { String::new() };
                        Some(json!({kind: number, "refs": refs, "mm": hundredth(origin[0].hypot(origin[1])), "in_footprint": [hundredth(origin[0]), hundredth(origin[1])], "moves": moves,
                            "text": format!("{who}: the maker's footprint has its origin {:.2} mm from KiCad's, so the maker's preview will likely show the part that far off its pads until its place in the placement file is moved{}{left}", origin[0].hypot(origin[1]), if said.is_empty() { String::new() } else { format!(": {}", said.join("; ")) })}))
                    };
                    match found {
                        Lies::At(deg, by, more) => {
                            let near = if holes { FITS_HOLE } else { FITS };
                            let (origin, same, worst, which) = origin_and_match_at(&makers, &on_board, deg, near, &maker_holes, (&maker_others, &others));
                            same_pattern = same;
                            pads_within = hundredth(worst);
                            if !same {
                                pads_said = Some(format!("the maker's footprint lies on the board's{} but not pad for pad: {which} is {worst:.3} mm from its fellow, and within {near} is asked{}", if deg == 0 { String::new() } else { format!(" at {deg} degrees") }, if holes { " (a part with holes: its pins must meet them)" } else { "" }));
                            }
                            if two_ended && (by == "the pads' names" || (its_own && kicad_poles.is_some() && maker_poles.is_some() && !reversed.iter().any(|r| r[kind] == json!(number)))) {
                                // (on the maker's own footprint the netlist's names are set against the
                                // maker's symbol's; drawn with that same symbol, that is the maker's
                                // library against itself, and was reported as "judged"; 2026-12-08)
                                // (which of the two it is, where the netlist beside the board says whose
                                // symbol the part was drawn with: the "where" was printed for an LED drawn
                                // with KiCad's own symbol, and a real comparison was called circular; 2026-12-09)
                                let drawn_with = refs.first().and_then(|r| line.get("symbols")?.get(*r)?.as_str());
                                let makers_lib = symbol.map(|p| whole(p)).and_then(|p| p.file_stem().map(|s| s.to_string_lossy().to_string()));
                                let by = if !its_own {
                                    // (with the symbol the board's names come from, as the
                                    // list of parts left as KiCad's has it: the two said the
                                    // same thing in two ways on six boards; 2026-12-09)
                                    match drawn_with {
                                        Some(sym) => format!("the pads' names (KiCad's from the board, as the symbol it was drawn with names them, {sym}; the maker's from its symbol)"),
                                        None => "the pads' names (KiCad's from the board, the maker's from its symbol)".to_string(),
                                    }
                                } else {
                                    match (drawn_with, &makers_lib) {
                                        (Some(sym), Some(lib)) if sym.split(':').next() == Some(lib.as_str()) => format!("the netlist's pin names against the maker's symbol's, on the maker's own footprint. The schematic was drawn with that same library's symbol ({sym}), so this sets the maker's library against itself: the part goes in as that library draws it, and nothing outside it (the datasheet's drawing, the mark on the part) was looked at"),
                                        (Some(sym), Some(_)) => format!("the netlist's pin names (from the symbol it was drawn with, {sym}) against the maker's symbol's, on the maker's own footprint: two libraries that agree which pad is which end"),
                                        _ => "the netlist's pin names against the maker's symbol's, on the maker's own footprint. Where the schematic was drawn with the maker's symbol too, that sets the maker's library against itself: the part then goes in as that library draws it, and nothing outside it (the datasheet's drawing, the mark on the part) was looked at".to_string(),
                                    }
                                };
                                // (with where each end is on the board, as the parts not judged have it:
                                // a report made up "+ on its left pad" for pads one above the other;
                                // 2026-12-09)
                                polarity_judged.push(json!({kind: number, "refs": refs, "by": by, "on_board": on_the_board().0}));
                            } else if two_ended && by == BY_NUMBERS_SAID {
                                let reason = numbers_said.map(|n| n.1.as_str()).unwrap_or("");
                                polarity_judged.push(json!({kind: number, "refs": refs, "by": format!("{BY_NUMBERS_SAID}: {reason}"), "on_board": on_the_board().0}));
                            }
                            // (whose symbol named the board's pads, where the netlist beside the board
                            // says: given for a part on the maker's own footprint and not for these;
                            // 2026-12-09)
                            let named_by = refs.first().and_then(|r| line.get("symbols")?.get(*r)?.as_str()).map(|sym| format!("the pads' names (KiCad's from the board, as the symbol it was drawn with names them, {sym}; the maker's from its symbol)"));
                            let by: &str = if by == "the pads' names" { named_by.as_deref().unwrap_or("the pads' names (KiCad's from the board, the maker's from its symbol)") } else { by };
                            // (pads numbered otherwise: the turn stands, and the numbering is said in a list of its own)
                            let more = if more == NUMBERS_DIFFER {
                                let which = renumbered(&makers, &on_board, deg);
                                numbered.push(json!({kind: number, "refs": refs, "turn": deg, "pads": which,
                                    "text": format!("{who}: {NUMBERS_DIFFER}{}. The turn ({deg} degrees, by the pads' shape) stands whatever the pads are called; the numbering is another matter: the netlist's pin numbers are KiCad's and the part is soldered by the maker's, so set the datasheet's pinout against both (a part the same either way, a trimmer's two track ends, only changes its sense)", if which.is_empty() { String::new() } else { format!(": {}", which.iter().take(8).cloned().collect::<Vec<_>>().join(", ")) })}));
                                ""
                            } else {
                                more
                            };
                            if more == NUMBERED_OTHERWISE {
                                numbered.push(json!({kind: number, "refs": refs, "turn": deg, "pads": renumbered(&makers, &on_board, deg), "text": format!("{who}: {NUMBERED_OTHERWISE}")}));
                            }
                            if !more.is_empty() && deg == 0 {
                                notes.push(json!({kind: number, "refs": refs, "text": format!("{who}: the maker's footprint lies as KiCad's; {more}")}));
                            }
                            let more = if more.is_empty() || deg == 0 { String::new() } else { format!(" ({more})") };
                            // (a half turn is the same either way; for any other, which way is the
                            // maker's own rule for bottom parts, not proven here: said as the two
                            // rotations to try, not as "the preview shows it"; 2026-12-11)
                            let behind = if back.is_empty() {
                                String::new()
                            } else if deg.rem_euclid(360) == 180 {
                                format!(" ({} on the back: NOT written into the file; a half turn is the same whichever way a maker counts a bottom part's rotation, so set its rotation in the maker's preview a half turn from what the file has)", back.join(", "))
                            } else {
                                format!(" ({} on the back: NOT written into the file; how far is judged, {deg} degrees, and which way round a maker counts a bottom part's rotation is not proven here, so in the maker's bottom preview set its rotation {deg} degrees from what the file has, and if pin 1 is then not at its own pad (the part sits the wrong way round, or across its pads), {deg} degrees the other way)", back.join(", "))
                            };
                            if deg == 0 {
                                level += 1;
                                as_kicad.push(json!({kind: number, "refs": refs, "by": by}));
                            } else {
                                turned.push(json!({kind: number, "refs": refs, "turn": deg, "by": by, "back": back, "text": format!("{who}: the maker's footprint lies {deg} degrees round from KiCad's, by {by}{more}; the placement file's rotation likely needs {deg} added{behind}")}));
                            }
                            offsets.extend(offset_of(origin, worst, &which, Some(deg)));
                        }
                        Lies::Polarity(quarter, numbers) => {
                            let by_numbers = match numbers {
                                Some(deg) => format!("by its pad numbers it would lie {deg} degrees round, but KiCad and a maker each number a part's two ends by their own habit (KiCad a diode's cathode 1 and a battery's positive 1; a maker may not), so the numbers do not say which way round the part goes"),
                                None => "its pad numbers do not say which way round it goes".to_string(),
                            };
                            let names_missing = if symbol.is_none() { "the maker's symbol for the part (symbol_file in the parts file)" } else if kicad_poles.is_none() { "its pins named in the netlist (pinfunction: K and A, or + and -; a symbol that only numbers them 1 and 2 cannot say, and then the mark the maker's footprint prints by a pad, a + most often, set against the net the netlist puts on that pad, is what settles it)" } else { "a symbol of the maker's that names its pins K and A, or + and - (the one given names them otherwise, as a maker's often does: 1 and 2)" };
                            let (ends, said) = on_the_board();
                            // (what the numbers would mean for the row, and where to say they are
                            // right: a holder moved to the maker's origin and left 180 degrees round
                            // looked right in the preview; 2026-12-09)
                            let say_so = match numbers {
                                Some(deg) => format!(". Where the maker's pad 1 is seen to be the same end as KiCad's (its footprint prints a + by that pad, or the datasheet's drawing says), say so with `[[accept]] rule = \"polarity_by_numbers\"` at its reference, with what was seen as the reason, and call fab_files again (no new placement): {}", if deg == 0 { "the part then counts as judged, lying as KiCad has it".to_string() } else { format!("the {deg} degrees are then written into the file to upload. Until then its row keeps KiCad's turn: if the numbers do name the same ends, the part is {deg} degrees round in the maker's preview, the wrong way, however well it sits on its pads") }),
                                None => String::new(),
                            };
                            polarity.push(json!({kind: number, "refs": refs, "quarter_turn": quarter, "by_numbers": numbers, "on_board": ends,
                                "text": format!("{who}: a part with a polarity, and its way round cannot be told from pad numbers: {by_numbers}{}. NOT judged: it needs {names_missing}, and is then judged by which pad is which end; else look for the polarity mark in the maker's preview, and do not turn it on the numbers alone{say_so}{said}", if quarter == 90 { "; it does need a quarter turn, one way or the other" } else { "" })}));
                            // (which way round it goes is one question, whether its pads are the
                            // board's another: the second is settled at either half turn)
                            let near = if holes { FITS_HOLE } else { FITS };
                            let both: Vec<([f64; 2], bool, f64, String)> = [quarter, quarter + 180].iter().map(|&deg| origin_and_match_at(&makers, &on_board, deg, near, &maker_holes, (&maker_others, &others))).collect();
                            let (same, worst) = both.iter().map(|b| (b.1, b.2)).fold((false, f64::MAX), |best, now| if now.1 < best.1 { now } else { best });
                            // (where the maker's origin is does not wait on the way round, unless the two
                            // ways round put it in two places: a buzzer with KiCad's origin on pad 1 and
                            // the maker's between its pins showed 2.5 mm off its holes from both files,
                            // and no report said so; 2026-12-06)
                            if apart(both[0].0, both[1].0) <= 0.05 {
                                offsets.extend(offset_of(both[0].0, both[0].2.min(both[1].2), if both[0].2 <= both[1].2 { &both[0].3 } else { &both[1].3 }, None));
                            } else if both.iter().any(|b| b.0[0].hypot(b.0[1]) > ORIGIN) {
                                notes.push(json!({kind: number, "refs": refs, "text": format!("{who}: the maker's footprint has its origin elsewhere than KiCad's, and where depends on which way round the part goes, which is not judged: {:.2} mm one way, {:.2} mm the other. Its place in the maker's preview wants looking at", both[0].0[0].hypot(both[0].0[1]), both[1].0[0].hypot(both[1].0[1]))}));
                            }
                            same_pattern = same;
                            pads_within = hundredth(worst);
                            if !same {
                                pads_said = Some(format!("the maker's footprint lies on the board's but not pad for pad: one pad is {worst:.3} mm from its fellow, and within {near} is asked{}", if holes { " (a part with holes)" } else { "" }));
                            }
                        }
                        Lies::Several(turns) => {
                            // Where the maker's origin is does not wait on the turn where every turn
                            // that fits puts it in one place (a socket of two rows, KiCad's origin
                            // on pin 1 and the maker's at the middle: 24 mm off its holes in the
                            // maker's file whichever way round, and unsaid; 2026-12-09).
                            let near = if holes { FITS_HOLE } else { FITS };
                            let each: Vec<([f64; 2], bool, f64, String)> = turns.iter().map(|&deg| origin_and_match_at(&makers, &on_board, deg, near, &maker_holes, (&maker_others, &others))).collect();
                            let best = each.iter().min_by(|a, b| a.2.total_cmp(&b.2)).expect("a turn fits");
                            if each.iter().all(|e| apart(e.0, each[0].0) <= 0.05) {
                                offsets.extend(offset_of(best.0, best.2, &best.3, None));
                            } else if each.iter().any(|e| e.0[0].hypot(e.0[1]) > ORIGIN) {
                                notes.push(json!({kind: number, "refs": refs, "text": format!("{who}: the maker's footprint has its origin elsewhere than KiCad's, and where depends on which way round the part goes, which is not judged ({}). Its place in the maker's preview wants looking at", each.iter().zip(&turns).map(|(e, deg)| format!("{:.2} mm at {deg} degrees", e.0[0].hypot(e.0[1]))).collect::<Vec<_>>().join(", "))}));
                            }
                            same_pattern = best.1;
                            pads_within = hundredth(best.2);
                            pads_said = Some(SEVERAL.to_string());
                            if two_ended {
                                let (ends, said) = on_the_board();
                                polarity.push(json!({kind: number, "refs": refs, "on_board": ends, "text": format!("{who}: a part with a polarity. NOT judged: {SEVERAL}{said}")}));
                            }
                            // (the turns it fits at, said: a socket drawn upright by KiCad and lying
                            // by the maker fits at 90 and at 270 and never as KiCad has it, so a
                            // turn is certain, and "not judged" alone hid that; 2026-12-09)
                            let at = turns.iter().map(|t| t.to_string()).collect::<Vec<_>>().join(" or ");
                            let why = if turns.contains(&0) {
                                format!("{SEVERAL} (the maker's footprint fits KiCad's turned by {at} degrees alike)")
                            } else {
                                format!("{SEVERAL}. It does NOT fit as KiCad has it: the maker's footprint lies {at} degrees round from KiCad's, so the placement file's rotation needs one of those added, and which of them is what is not judged (a part the same either way round, a plain socket, is right at either)")
                            };
                            unjudged.push(json!({kind: number, "refs": refs, "why": why, "fits_at": turns}))
                        }
                        Lies::No(why) => {
                            pads_said = Some(why.clone());
                            if two_ended {
                                let (ends, said) = on_the_board();
                                polarity.push(json!({kind: number, "refs": refs, "on_board": ends, "text": format!("{who}: a part with a polarity. NOT judged: {why}{said}")}));
                            }
                            unjudged.push(json!({kind: number, "refs": refs, "why": why}))
                        }
                    }
                }
            }
        } else {
            no_footprint += 1;
            not_looked_at.push(json!({kind: number, "refs": refs}));
            // (listed all the same: an empty list beside "not judged for any part" read as every
            // polarity judged, 2026-12-06)
            if two_ended {
                let (ends, said) = on_the_board();
                polarity.push(json!({kind: number, "refs": refs, "on_board": ends, "text": format!("{who}: a part with a polarity. NOT judged: the parts file gives no maker's footprint for it (footprint_file, and symbol_file for which pad is which end); look for the polarity mark in the maker's preview{said}")}));
            }
        }

        let by_hand = accepted.iter().find(|(at, _)| at.eq_ignore_ascii_case(&number) || refs.iter().any(|r| r == at));
        // a footprint drawn for one part number, and that number the part's (`mpn` in the parts
        // file): they fit, whatever the package is called where the part is sold
        let its_mpn = part.get("mpn").and_then(Value::as_str).or(Some(text("mpn")).filter(|m| !m.is_empty()));
        let named_for = its_mpn.is_some_and(|m| named_for(m, text("footprint")));
        // (named for the part's series where its package's name does not settle it: a fit, with
        // a word that it is the series and not the very part)
        let series = its_mpn.filter(|_| !named_for && fits(package, text("footprint")).is_none()).and_then(|m| series_named(m, text("footprint")));
        if let Some(s) = &series {
            notes.push(json!({kind: number, "refs": refs, "text": format!("{who}: the footprint is named for the part's series ({s}), and is taken as the part's on that: where the series has more than one outline (a through-hole and a surface-mount kind, two sizes), the datasheet's drawing against the footprint says which this is")}));
        }
        match if named_for || series.is_some() { Some(Ok(())) } else { fits(package, text("footprint")) } {
            // a name that says nothing, and the maker's own footprint for this part number lying
            // on the board's pad for pad: the part's land pattern is the board's
            None if same_pattern => {
                let mut e = entry.clone();
                e["pads_within"] = json!(pads_within);
                by_pads.push(e);
                fit.push(entry)
            }
            Some(Err(_)) | None if by_hand.is_some() => {
                checked.push(json!({kind: number, "refs": refs, "package": package, "footprint": text("footprint"), "reason": by_hand.map(|a| a.1.clone())}));
            }
            Some(Ok(())) => {
                // the same package by its name, but the part names a pad underneath and the
                // footprint has none: right where the part's own land pattern leaves that pad
                // unsoldered (a humidity sensor's), wrong where it is the part's ground or heat path
                if exposed_pad(package) && !exposed_pad(text("footprint")) {
                    notes.push(json!({kind: number, "refs": refs, "text": format!("{who}: the part's package names an exposed pad ({package}) and the footprint has none ({}): right only if the part's datasheet leaves that pad unsoldered", text("footprint"))}));
                }
                // (a name that fits, and the maker's own footprint for the part measured against
                // the board's and found off it: the measurement is said. A stand-in barrel jack
                // passed by its name with two pins 0.45 and 0.65 mm from the part's; 2026-12-09)
                // (past what a pin or a pad forgives, not past the tighter measure a fit by pads
                // alone is held to: a USB socket 0.155 mm off against 0.15 asked was said on a
                // third of the boards tried)
                if let (false, Some(said), true) = (same_pattern, &pads_said, pads_within > if with_holes { NAME_HOLE } else { NAME_PAD }) {
                    name_only.push(json!({kind: number, "refs": refs, "footprint": text("footprint"), "text": format!("{who}: the footprint fits the part by its name, but the maker's own footprint for the part was set against it and {said}. A name is the weaker of the two: look at how the part's pins meet these pads before it is ordered")}));
                }
                fit.push(entry)
            }
            Some(Err(why)) => differ.push(json!({kind: number, "refs": refs, "package": package, "footprint": text("footprint"), "text": format!("{who}: {why}{}", if same_pattern { "; yet the maker's own footprint for the part lies on the board's pad for pad: likely one outline under two names (an [[accept]] with rule = \"package\" records that it was looked at)" } else { "" })})),
            None => {
                // (why the maker's footprint, where one was given, did not settle it)
                let mut e = entry;
                if let Some(said) = pads_said {
                    e["pads"] = json!(said);
                }
                unsure.push(e)
            }
        }
        if let Some(stock) = part.get("stock").and_then(Value::as_f64) {
            if stock < refs.len() as f64 {
                none.push(json!({kind: number, "refs": refs, "stock": stock, "needed": refs.len()}));
            }
        }
        // (once a part number: two lines of one part are one fee)
        // (JLCPCB's fee is for an extended part; its basic parts and the ones it calls preferred,
        // or promotional, extended carry none on its economic assembly. A parts search that names
        // the no-fee tier "preferred" had three boards' fees overstated; 2026-12-10)
        let no_fee = |t: &str| { let t = t.to_ascii_lowercase(); t == "basic" || t.contains("preferred") || t.contains("promotional") };
        if part.get("library_type").and_then(Value::as_str).map(|t| !no_fee(t)).unwrap_or(false) && !extended.contains(&number) {
            extended.push(number.clone());
        }
    }
    // (parts beside lines: a report added the line counts to a list of parts and got
    // "all 19 parts match (11 by name, 3 by pads)" for 14 lines; 2026-12-09)
    for (at, _) in by_numbers {
        if !numbers_seen.iter().any(|seen| seen == at) {
            numbers_unused.push(json!({"at": at, "why": "names no part number or reference of the parts list that has a maker's footprint (footprint_file in the parts file)"}));
        }
    }
    let parts_on = |lines: &[Value]| -> usize { lines.iter().map(|e| e["refs"].as_array().map(Vec::len).unwrap_or(0)).sum() };
    json!({
        "given": parts.is_some(),
        "counts_are": "lines of the parts list (one part number on one footprint), each line one or more parts; the `_parts` counts beside them are parts",
        // (lines of the parts list, not part numbers: one number on two footprints is two lines)
        "fit": fit.len(),
        "fit_parts": parts_on(&fit),
        "fit_by_name_pads_differ": name_only,
        "fit_by_name": fit.len() - by_pads.len(),
        "fit_by_name_parts": parts_on(&fit) - parts_on(&by_pads),
        "fit_by_pads_parts": parts_on(&by_pads),
        // (of those that fit: the ones whose package name said nothing, settled by the maker's own
        // footprint for the part number lying on the board's pad for pad)
        "fit_by_pads": by_pads,
        "do_not_fit": differ,
        "cannot_tell": unsure,
        "accepted": checked,
        "notes": notes,
        "not_enough_stock": none,
        "no_facts": unknown,
        "extended": extended,
        "rotation": {
            // (how many parts it was judged for: with none, the lists below are empty because
            // nothing was looked at, not because every part lies as KiCad's does)
            // (counts are lines of the parts list, a part number on a footprint; each list names its parts)
            "lines": lines_seen,
            "judged": level + turned.len(),
            // (and in parts: a line count of 8 beside "29 parts NOT judged" was read as parts)
            "judged_parts": as_kicad.iter().chain(turned.iter()).map(|x| x.get("refs").and_then(|r| r.as_array()).map_or(1, |r| r.len())).sum::<usize>(),
            "as_kicad": level,
            // (which they are, and by what each was judged: a count alone left a reader to work
            // out by elimination whether its LEDs were among them, 2026-12-06)
            "as_kicad_parts": as_kicad,
            "turned": turned,
            "polarity_not_judged": polarity,
            // (parts the intent says have no polarity: [[accept]] rule = "no_polarity")
            "no_polarity_said": said_no_polarity,
            // ([[accept]] rule = "polarity_by_numbers" that changed nothing, each with why)
            "by_numbers_unused": numbers_unused,
            // (parts with a polarity whose way round WAS judged, by their pads' names on both sides)
            "polarity_judged": polarity_judged,
            // (on the maker's own footprint and wired the other way round from the maker's symbol)
            "polarity_reversed": reversed,
            // (turned or not, the maker numbers their pads otherwise than KiCad's footprint does)
            "numbered_otherwise": numbered,
            "not_judged": unjudged,
            "without_maker_footprint": no_footprint,
            // (which they are: nothing was looked at for these)
            "without_maker_footprint_parts": not_looked_at,
            "note": if no_footprint > 0 && level + turned.len() + unjudged.len() == 0 && polarity.iter().all(|p| p.get("quarter_turn").is_none()) {
                "NOT judged for any part: the parts file gives no maker's footprint (footprint_file) for any of them, so nothing here says the rotations are right; the maker's placement preview decides"
            } else {
                "a warning: KiCad's own placement file keeps KiCad's rotations and places, and what is judged here is written into the second one, the one to upload, where there is anything to write (placement_for_maker). Judged only for parts whose maker's footprint the parts file gives (footprint_file; without_maker_footprint_parts lists the rest); the way round of a part with a polarity (a diode, an LED, a polarised capacitor, a battery, a buzzer) only by its pads' names on both sides, the maker's from its symbol (symbol_file): polarity_judged and polarity_not_judged list them; the maker's placement preview decides"
            },
        },
        // parts whose maker's footprint has its origin elsewhere than KiCad's: the placement file
        // gives KiCad's, and each needs moving by this much for the maker
        "origin_offset": offsets,
    })
}

/// Is a footprint named for this maker's part number? The number up to one of its dashes (or
/// all of it), letters and digits alone, where that is five or more and at least half of it:
/// USB4125 of USB4125-GF-A in USB_C_Receptacle_GCT_USB4125-xx-x, TYPE-C-31-M-12 in
/// USB_C_Receptacle_HRO_TYPE-C-31-M-12, TS-1187A of TS-1187A-B-A-B in SW_Push_1P1T_XKB_TS-1187A
/// (the last two were left as packages to look at with the footprint drawn for the very part,
/// 2026-12-06). Half of it, so that a family's start does not pass for the part: ESP32-C3 of
/// ESP32-C3-WROOM-02-N4 is also in the footprint of the ESP32-C3-MINI-1.
fn named_for(mpn: &str, footprint: &str) -> bool {
    let plain = |s: &str| s.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_uppercase();
    let (footprint, whole) = (plain(footprint), plain(mpn).len());
    let cuts = mpn.char_indices().filter(|(_, c)| *c == '-').map(|(i, _)| i).chain([mpn.len()]);
    cuts.map(|i| plain(&mpn[..i])).any(|start| start.len() >= 5 && start.len() * 2 >= whole && footprint.contains(&start))
}

/// Is a footprint named for the series this part number is of? The end of the footprint's name,
/// from one of its underscores on, is the start of the part number: TL3342 of TL3342F160QG in
/// SW_SPST_TL3342, PTS810 of "PTS810 SJM 250 SMTR LFS" in SW_SPST_PTS810 (each left as a package
/// to look at, 2026-12-11). Letters and digits alone, five or more with a letter and a digit
/// among them; a small x in the footprint's name stands for any one character, as KiCad writes
/// a series (Sx39-1xxxxx for SC39-11CGKWA), with four or more that are not. The whole end of the
/// name, so that a family's start does not pass for the part: ESP32-C3-MINI-1 is not the start
/// of ESP32-C3-WROOM-02-N4. The series it is named for, as the footprint writes it.
fn series_named(mpn: &str, footprint: &str) -> Option<String> {
    let name = footprint.rsplit(':').next().unwrap_or(footprint);
    let number: Vec<char> = mpn.chars().filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_uppercase()).collect();
    let starts: Vec<usize> = [0].into_iter().chain(name.char_indices().filter(|(_, c)| *c == '_').map(|(i, _)| i + 1)).collect();
    starts.into_iter().map(|i| &name[i..]).find(|end| {
        let tail: Vec<char> = end.chars().filter(char::is_ascii_alphanumeric).collect();
        let fixed: Vec<char> = tail.iter().copied().filter(|c| *c != 'x').collect();
        tail.len() >= 5
            && tail.len() <= number.len()
            && fixed.len() >= 4
            && fixed.iter().any(char::is_ascii_alphabetic)
            && fixed.iter().any(char::is_ascii_digit)
            && tail.iter().zip(&number).all(|(t, n)| *t == 'x' || t.to_ascii_uppercase() == *n)
    }).map(str::to_string)
}

fn hundredth(v: f64) -> f64 {
    let r = (v * 100.0).round() / 100.0;
    if r == 0.0 { 0.0 } else { r }
}

/// The assembly match in a few words, for a verdict line; nothing when there is nothing to say.
pub fn summary(a: &Value) -> String {
    let n = |k: &str| a[k].as_array().map(Vec::len).unwrap_or(0);
    let mut said = Vec::new();
    if n("do_not_fit") > 0 {
        said.push(format!("{} part{} NOT the package of the footprint", n("do_not_fit"), if n("do_not_fit") == 1 { " is" } else { "s are" }));
    }
    if n("not_enough_stock") > 0 {
        said.push(format!("{} short of stock", n("not_enough_stock")));
    }
    if n("cannot_tell") > 0 {
        said.push(format!("{} package{} to look at", n("cannot_tell"), if n("cannot_tell") == 1 { "" } else { "s" }));
    }
    if n("fit_by_name_pads_differ") > 0 {
        said.push(format!("{} footprint{} that fit{} by name while the maker's own footprint for the part does not lie on {} (fit_by_name_pads_differ)", n("fit_by_name_pads_differ"), if n("fit_by_name_pads_differ") == 1 { "" } else { "s" }, if n("fit_by_name_pads_differ") == 1 { "s" } else { "" }, if n("fit_by_name_pads_differ") == 1 { "it" } else { "them" }));
    }
    if n("no_facts") > 0 {
        said.push(format!("{} part number{} not in the parts file", n("no_facts"), if n("no_facts") == 1 { "" } else { "s" }));
    }
    // (parts, not lines of the parts list: four transistors of one part number are four to turn
    // in the preview, and "2 parts likely to need another rotation" stood for five; 2026-12-09)
    let parts_in = |list: &Value| -> usize { list.as_array().into_iter().flatten().map(|p| p["refs"].as_array().map(Vec::len).unwrap_or(1).max(1)).sum() };
    let turned = parts_in(&a["rotation"]["turned"]);
    if turned > 0 {
        said.push(format!("{turned} part{} likely to need another rotation for the maker (check its preview)", if turned == 1 { "" } else { "s" }));
    }
    // (parts, not lines: two LEDs of one part number are two to look at)
    let unsure: usize = parts_in(&a["rotation"]["polarity_not_judged"]);
    if unsure > 0 {
        said.push(format!("{unsure} part{} with a polarity whose way round for the maker is not judged (look for the polarity mark in its preview)", if unsure == 1 { "" } else { "s" }));
    }
    let backwards = parts_in(&a["rotation"]["polarity_reversed"]);
    if backwards > 0 {
        said.insert(0, format!("{backwards} part{} wired the other way round from the maker's symbol (rotation.polarity_reversed)", if backwards == 1 { "" } else { "s" }));
    }
    let renumbered = parts_in(&a["rotation"]["numbered_otherwise"]);
    if renumbered > 0 {
        said.push(format!("{renumbered} part{} whose maker numbers the pads otherwise than KiCad's footprint (rotation.numbered_otherwise: set the pinout against both)", if renumbered == 1 { "" } else { "s" }));
    }
    let idle = a["rotation"]["by_numbers_unused"].as_array().map(Vec::len).unwrap_or(0);
    if idle > 0 {
        said.push(format!("{idle} `polarity_by_numbers` accept{} that changed nothing (rotation.by_numbers_unused says why)", if idle == 1 { "" } else { "s" }));
    }
    let moved = parts_in(&a["origin_offset"]);
    if moved > 0 {
        said.push(format!("{moved} part{} whose place the maker will likely read {} (origin_offset)", if moved == 1 { "" } else { "s" }, if moved == 1 { "off its pads" } else { "off their pads" }));
    }
    said.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_found_by_either_of_its_numbers() {
        // the board's lines: one part with both numbers, one with the manufacturer's alone, one with none
        let lines = json!([
            {"refs": ["U2"], "value": "AMS1117-3.3", "footprint": "SOT-223-3_TabPin2", "lcsc": "C6186", "mpn": "AMS1117-3.3"},
            {"refs": ["U3"], "value": "LDO", "footprint": "SOT-23", "lcsc": "", "mpn": "ap2112k-3.3trg1"},
            {"refs": ["C9"], "value": "100n", "footprint": "C_0603_1608Metric", "lcsc": "", "mpn": "CC0603KRX7R9BB104"},
            {"refs": ["J1"], "value": "USB", "footprint": "USB_C", "lcsc": "", "mpn": ""},
        ]);
        // rows: the parts file (by the manufacturer's number alone, or one part by both) and the maker
        let by_mpn = json!([{"mpn": "AMS1117-3.3", "package": "SOT-223"}, {"mpn": "AP2112K-3.3TRG1", "package": "SOT-23-5"}]);
        let by_both = json!([{"lcsc": "C6186", "mpn": "AMS1117-3.3", "package": "SOT-223"}, {"mpn": "AP2112K-3.3TRG1", "package": "SOT-23-5"}]);
        let rows: [(&Value, Option<&str>); 4] = [(&by_mpn, Some("pcbway")), (&by_mpn, Some("jlcpcb")), (&by_both, Some("jlcpcb")), (&by_both, None)];
        for (parts, maker) in rows {
            let a = check_for(&lines, Some(parts), &[], &[], &[], std::path::Path::new("."), keys_for(maker));
            assert_eq!((a["fit"].as_u64(), a["do_not_fit"].as_array().map(Vec::len)), (Some(1), Some(1)), "{maker:?}: {a}");
            assert_eq!(a["do_not_fit"][0]["mpn"], json!("AP2112K-3.3TRG1"), "{maker:?}: a part with the manufacturer's number alone is found by it");
            assert!(a["do_not_fit"][0]["text"].as_str().is_some_and(|t| t.starts_with("U3 (AP2112K-3.3TRG1): the part is SOT-23-5")), "{maker:?}: {}", a["do_not_fit"][0]);
            assert_eq!(a["no_facts"], json!([{"mpn": "CC0603KRX7R9BB104", "refs": ["C9"]}]), "{maker:?}: a number the parts file lacks, and no line for a part with no number at all");
        }
        // a part number in the parts file that names the footprint settles a package name that says nothing
        let named = check_for(&json!([{"refs": ["J1"], "value": "USB", "footprint": "USB_C_Receptacle_GCT_USB4125-xx-x_6P_TopMnt_Horizontal", "lcsc": "", "mpn": "USB4125-GF-A"}]), Some(&json!([{"mpn": "USB4125-GF-A", "package": "SMD"}])), &[], &[], &[], std::path::Path::new("."), keys_for(Some("pcbway")));
        assert_eq!((named["fit"].as_u64(), named["cannot_tell"].as_array().map(Vec::len)), (Some(1), Some(0)), "{named}");
    }

    #[test]
    fn a_footprint_named_for_the_maker_s_part_number() {
        // rows: the maker's part number, the footprint, and whether the footprint is named for it
        let rows: [(&str, &str, bool); 8] = [
            ("USB4125-GF-A", "Connector_USB:USB_C_Receptacle_GCT_USB4125-xx-x_6P_TopMnt_Horizontal", true),
            ("MX126-5.0-03P-GN01-Cu-S-A", "TerminalBlock_MaiXu:TerminalBlock_MaiXu_MX126-5.0-03P_1x03_P5.00mm", true),
            ("TYPE-C-31-M-12", "Connector_USB:USB_C_Receptacle_HRO_TYPE-C-31-M-12", true),
            ("TS-1187A-B-A-B", "Button_Switch_SMD:SW_Push_1P1T_XKB_TS-1187A", true),
            ("ESP32-C3-WROOM-02-N4", "RF_Module:ESP32-C3-WROOM-02", true),
            ("ESP32-C3-WROOM-02-N4", "RF_Module:ESP32-C3-MINI-1", false),
            ("AMS1117-3.3", "Package_TO_SOT_SMD:SOT-223-3_TabPin2", false),
            ("0603WAF1002T5E", "Resistor_SMD:R_0603_1608Metric", false),
        ];
        for (mpn, footprint, want) in rows {
            assert_eq!(named_for(mpn, footprint), want, "{mpn} against {footprint}");
        }
        // rows: the part number, the footprint, and the series the footprint is named for, if any
        let rows: [(&str, &str, Option<&str>); 10] = [
            ("TL3342F160QG", "Button_Switch_SMD:SW_SPST_TL3342", Some("TL3342")),
            ("PTS810 SJM 250 SMTR LFS", "Button_Switch_SMD:SW_SPST_PTS810", Some("PTS810")),
            ("SC39-11CGKWA", "Display_7Segment:Sx39-1xxxxx", Some("Sx39-1xxxxx")),
            // a family's start is not the part: the name's whole end must begin the number
            ("ESP32-C3-WROOM-02-N4", "RF_Module:ESP32-C3-MINI-1", None),
            // a name that goes on after the series says more than this reads
            ("PTS645SM43SMTR92", "Button_Switch_SMD:SW_SPST_PTS645_Angled", None),
            ("AMS1117-3.3", "Package_TO_SOT_SMD:SOT-223-3_TabPin2", None),
            ("0603WAF1002T5E", "Resistor_SMD:R_0603_1608Metric", None),
            // too short, digits alone, and placeholders alone say nothing
            ("LM358DR", "Package_SO:SOIC-8_LM35", None),
            ("16081608", "Resistor_SMD:R_0603_1608Metric", None),
            ("ABCDEFGH", "Some:Thing_xxxxxx", None),
        ];
        for (mpn, footprint, want) in rows {
            assert_eq!(series_named(mpn, footprint).as_deref(), want, "{mpn} against {footprint}");
        }
        // a package that is the footprint's own name fits, whatever outline it is; a word that
        // names no outline does not
        assert_eq!(fits("SC-59", "Package_TO_SOT_SMD:SC-59"), Some(Ok(())));
        assert_eq!(fits("SC-59", "Package_TO_SOT_SMD:SC-59_Handsoldering"), Some(Ok(())));
        assert_eq!(fits("SMD", "Button_Switch_SMD:SMD"), None);
        assert_eq!(fits("SC-59", "Package_TO_SOT_SMD:SOT-346"), None);
    }

    #[test]
    fn a_part_s_package_against_a_footprint() {
        // rows: the package as JLCPCB's parts search names it, the KiCad footprint, and whether they are one
        let rows: [(&str, &str, Option<bool>); 43] = [
            ("0603", "Resistor_SMD:R_0603_1608Metric", Some(true)),
            ("0603", "Capacitor_SMD:C_0805_2012Metric", Some(false)),
            ("0402", "LED_SMD:LED_0603_1608Metric", Some(false)),
            ("SOT-223", "Package_TO_SOT_SMD:SOT-223-3_TabPin2", Some(true)),
            ("SOT-23", "Package_TO_SOT_SMD:SOT-23", Some(true)),
            ("SOT-23-3", "Package_TO_SOT_SMD:SOT-23", Some(true)),
            ("SOT-23-5", "Package_TO_SOT_SMD:SOT-23", Some(false)),
            ("SOT-23-5", "Package_TO_SOT_SMD:SOT-23-5", Some(true)),
            ("SOT-23-6", "Package_TO_SOT_SMD:SOT-23-5", Some(false)),
            ("SOT-89", "Package_TO_SOT_SMD:SOT-223-3_TabPin2", Some(false)),
            ("SOIC-8", "Package_SO:SOIC-8_3.9x4.9mm_P1.27mm", Some(true)),
            ("SOP-8", "Package_SO:SOIC-8_3.9x4.9mm_P1.27mm", Some(true)),
            ("SOP-16", "Package_SO:SOIC-8_3.9x4.9mm_P1.27mm", Some(false)),
            ("TSSOP-20", "Package_SO:TSSOP-20_4.4x6.5mm_P0.65mm", Some(true)),
            ("TSSOP-20", "Package_SO:SSOP-20_5.3x7.2mm_P0.65mm", Some(false)),
            ("TQFP-32(7x7)", "Package_QFP:TQFP-32_7x7mm_P0.8mm", Some(true)),
            ("LQFP-48(7x7)", "Package_QFP:TQFP-48_7x7mm_P0.5mm", Some(true)),
            ("TQFP-32(7x7)", "Package_QFP:TQFP-44_10x10mm_P0.8mm", Some(false)),
            ("QFN-32-EP(5x5)", "Package_DFN_QFN:QFN-32-1EP_5x5mm_P0.5mm_EP3.1x3.1mm", Some(true)),
            ("SOD-123", "Diode_SMD:D_SOD-123", Some(true)),
            ("SOD-323", "Diode_SMD:D_SOD-123", Some(false)),
            ("SMD2835-2P", "LED_SMD:LED_PLCC_2835", Some(true)),
            ("SMD2835-2P", "LED_SMD:LED_PLCC-2_3.4x3.0mm_AK", None),
            ("VSSOP-8", "Package_SO:VSSOP-8_2.3x2mm_P0.5mm", Some(true)),
            ("VSSOP-10", "Package_SO:VSSOP-8_2.3x2mm_P0.5mm", Some(false)),
            ("HTSSOP-16", "Package_SO:HTSSOP-16-1EP_4.4x5mm_P0.65mm_EP3.4x5mm", Some(true)),
            ("TSSOP-16", "Package_SO:HTSSOP-16-1EP_4.4x5mm_P0.65mm_EP3.4x5mm", Some(false)),
            // one outline under two names
            ("SOT-25-5", "Package_TO_SOT_SMD:SOT-23-5", Some(true)),
            ("SOT-25", "Package_TO_SOT_SMD:SOT-23-5", Some(true)),
            ("SOT-26", "Package_TO_SOT_SMD:SOT-23-6", Some(true)),
            ("SOT-25", "Package_TO_SOT_SMD:SOT-23-6", Some(false)),
            ("TSOT-23-5", "Package_TO_SOT_SMD:SOT-23-5", Some(true)),
            ("SC-70-5", "Package_TO_SOT_SMD:SOT-353_SC-70-5", Some(true)),
            ("SOT-353", "Package_TO_SOT_SMD:SOT-353_SC-70-5", Some(true)),
            ("SC-70-6", "Package_TO_SOT_SMD:SOT-353_SC-70-5", Some(false)),
            ("SC-70", "Package_TO_SOT_SMD:SOT-323_SC-70", Some(true)),
            // a moulded tantalum by its case's metric size
            ("CASE-B-3528-21(mm)", "Capacitor_Tantalum_SMD:CP_EIA-3528-21_Kemet-B", Some(true)),
            ("CASE-A-3216-18(mm)", "Capacitor_Tantalum_SMD:CP_EIA-3528-21_Kemet-B", Some(false)),
            ("CASE-B_3528", "Capacitor_Tantalum_SMD:CP_EIA-3528-21_Kemet-B", Some(true)),
            // an MSOP and a VSSOP are one land pattern at some sizes and not at others
            ("MSOP-8", "Package_SO:VSSOP-8_3x3mm_P0.65mm", None),
            // names it does not understand: a person looks
            ("SMA(DO-214AC)", "Diode_SMD:D_SMA", None),
            ("SMD3225-4P", "Crystal:Crystal_SMD_3225-4Pin_3.2x2.5mm", None),
            ("USB-C SMD", "Connector_USB:USB_C_Receptacle_HRO_TYPE-C-31-M-12", None),
        ];
        for (part, footprint, want) in rows {
            assert_eq!(fits(part, footprint).map(|f| f.is_ok()), want, "{part} on {footprint}: {:?}", fits(part, footprint));
        }
        assert_eq!(fits("SOT-23-5", "Package_TO_SOT_SMD:SOT-23"), Some(Err("the part is SOT-23-5, the footprint SOT-23".into())));
    }

    #[test]
    fn the_turn_between_a_maker_s_footprint_and_kicad_s() {
        let pads = |v: &[(&str, f64, f64)]| -> Pads { v.iter().map(|(n, x, y)| (n.to_string(), [*x, *y])).collect() };
        // KiCad's SOIC-8: 1 to 4 down the left, 5 to 8 up the right. The maker's: 1 to 4 along the bottom, 5 to 8 back along the top
        let soic_k = pads(&[("1", -2.48, -1.91), ("2", -2.48, -0.64), ("3", -2.48, 0.64), ("4", -2.48, 1.91), ("5", 2.48, 1.91), ("6", 2.48, 0.64), ("7", 2.48, -0.64), ("8", 2.48, -1.91)]);
        let soic_m = pads(&[("1", -1.91, 2.71), ("2", -0.64, 2.71), ("3", 0.64, 2.71), ("4", 1.91, 2.71), ("5", 1.91, -2.71), ("6", 0.64, -2.71), ("7", -0.64, -2.71), ("8", -1.91, -2.71)]);
        // rows: as measured from KiCad 10's and JLCPCB's footprints (2026-12-03), and made-up ones
        let rows: [(&str, Pads, Pads, Option<i32>); 8] = [
            ("SOIC-8: a quarter turn", soic_m.clone(), soic_k.clone(), Some(270)),
            ("SOIC-8 against itself", soic_k.clone(), soic_k.clone(), Some(0)),
            ("SOT-23: pin 1 top-left in KiCad, bottom-right in the maker's", pads(&[("1", 1.0, 0.95), ("2", 1.0, -0.95), ("3", -1.0, 0.0)]), pads(&[("1", -0.94, -0.95), ("2", -0.94, 0.95), ("3", 0.94, 0.0)]), Some(180)),
            ("SOT-223: the tab is pad 2 in KiCad and pad 4 in the maker's, and the origins differ", pads(&[("1", 2.97, 2.3), ("2", 2.97, 0.0), ("3", 2.97, -2.3), ("4", -2.97, 0.0)]), pads(&[("1", -4.72, -2.3), ("2", -4.72, 0.0), ("2", 1.58, 0.0), ("3", -4.72, 2.3)]), Some(180)),
            ("0603: the same, pads a little closer", pads(&[("2", 0.75, 0.0), ("1", -0.75, 0.0)]), pads(&[("1", -0.82, 0.0), ("2", 0.82, 0.0)]), Some(0)),
            ("0603 drawn upright, pin 1 at the bottom", pads(&[("1", 0.0, 0.75), ("2", 0.0, -0.75)]), pads(&[("1", -0.82, 0.0), ("2", 0.82, 0.0)]), Some(270)),
            ("another package altogether", pads(&[("1", -1.0, 0.0), ("2", 1.0, 0.0), ("3", 0.0, 2.0)]), soic_k.clone(), None),
            ("two pads with no pin 1: it could be either way", pads(&[("A", 0.75, 0.0), ("K", -0.75, 0.0)]), pads(&[("K", -0.82, 0.0), ("A", 0.82, 0.0)]), None),
        ];
        for (name, maker, kicad, want) in rows {
            let got = match lies(&maker, &kicad, &None, &None, false, (&[], &[])) {
                Lies::At(deg, _, _) => Some(deg),
                _ => None,
            };
            assert_eq!(got, want, "{name}");
        }
        // what told the turn: the shape where only one turn fits, pin 1 where the shape fits more ways
        assert_eq!(lies(&soic_m, &soic_k, &None, &None, false, (&[], &[])), Lies::At(270, "pin 1", ""));
        let (sot_m, sot_k) = (pads(&[("1", 1.0, 0.95), ("2", 1.0, -0.95), ("3", -1.0, 0.0)]), pads(&[("1", -0.94, -0.95), ("2", -0.94, 0.95), ("3", 0.94, 0.0)]));
        assert_eq!(lies(&sot_m, &sot_k, &None, &None, false, (&[], &[])), Lies::At(180, "the pads' shape", ""));
        // one turn fits by shape and pin 1 is elsewhere: the maker numbers the part otherwise, which is not a turn
        let renumbered = pads(&[("3", 1.0, 0.95), ("2", 1.0, -0.95), ("1", -1.0, 0.0)]);
        assert_eq!(lies(&renumbered, &sot_k, &None, &None, false, (&[], &[])), Lies::At(180, "the pads' shape", NUMBERS_DIFFER));
    }

    #[test]
    fn a_diode_s_way_round_is_told_by_its_pads_names_not_their_numbers() {
        let pads = |v: &[(&str, f64, f64)]| -> Pads { v.iter().map(|(n, x, y)| (n.to_string(), [*x, *y])).collect() };
        let poles = |minus: &str, plus: &str| -> Poles { Some([(minus.to_string(), Pole::Minus), (plus.to_string(), Pole::Plus)]) };
        // KiCad's LED: pad 1 the cathode, on the left. A maker's: the cathode on the left too, and numbered 2
        // (an agent's torch, 2026-12-06: by its numbers it was called 180 degrees round, and turning it would
        // have put a right LED in backwards)
        let (kicad, maker) = (pads(&[("1", -0.79, 0.0), ("2", 0.79, 0.0)]), pads(&[("2", -0.8, 0.0), ("1", 0.8, 0.0)]));
        // rows: what is known of the maker's pads, whether the part is a diode, and what is said
        let rows: [(&str, Poles, Poles, bool, Lies); 5] = [
            ("the maker's symbol gives its pads' names: it lies as KiCad's", poles("2", "1"), poles("1", "2"), true, Lies::At(0, "the pads' names", "")),
            ("a maker whose cathode is its pad 1, on the right: half a turn", poles("1", "2"), poles("1", "2"), true, Lies::At(180, "the pads' names", "")),
            ("no symbol from the maker: not judged, and what the numbers would say is given", None, poles("1", "2"), true, Lies::Polarity(0, Some(180))),
            ("a diode whose pads are named on neither side: not judged either", None, None, true, Lies::Polarity(0, Some(180))),
            ("no polarity (a resistor): the numbers stand, and the pads lie the same unturned", None, None, false, Lies::At(180, "pin 1", SAME_UNTURNED)),
        ];
        for (name, maker_poles, kicad_poles, polar, want) in rows {
            assert_eq!(lies(&maker, &kicad, &maker_poles, &kicad_poles, polar, (&[], &[])), want, "{name}");
        }
        // drawn upright by the maker: a quarter turn is sure, which way round is not
        assert_eq!(lies(&pads(&[("1", 0.0, 0.8), ("2", 0.0, -0.8)]), &kicad, &None, &None, true, (&[], &[])), Lies::Polarity(90, Some(270)));
        // a key switch: two pins that look the same either way round, and a centre post that does not.
        // The maker draws KiCad's pattern exactly and numbers the pins the other way: no turn (it was
        // called 180, which would have put the pins on the wrong side of the post; 2026-12-06)
        let (sw_k, sw_m) = (pads(&[("1", -3.81, -2.54), ("2", 2.54, -5.08)]), pads(&[("2", -3.81, -2.54), ("1", 2.54, -5.08)]));
        let (post, pegs) = ([[0.0, 0.0]], [[-5.08, 0.0], [0.0, 0.0], [5.08, 0.0]]);
        assert_eq!(lies(&sw_m, &sw_k, &None, &None, false, (&post, &post)), Lies::At(0, "the pads' shape", NUMBERED_OTHERWISE));
        // (KiCad's footprint has a five-pin switch's side pegs as well as the post; the maker's only the post)
        assert_eq!(lies(&sw_m, &sw_k, &None, &None, false, (&post, &pegs)), Lies::At(0, "the pads' shape", NUMBERED_OTHERWISE));
        // one of the two has no pad 1 at all (a barrel jack drawn 1, 2, 3 on a maker's 4, 3, 2): pin 1
        // on pin 1 was never tested, and the numbering is said (2026-12-09)
        let (jack_k, jack_m) = (pads(&[("1", 0.15, 2.35), ("2", -3.15, -2.25), ("3", 3.15, -2.25)]), pads(&[("2", 0.15, 2.35), ("3", -3.15, -2.25), ("4", 3.15, -2.25)]));
        assert_eq!(lies(&jack_m, &jack_k, &None, &None, false, (&[], &[])), Lies::At(0, "the pads' shape", NUMBERS_DIFFER));
        assert_eq!(lies(&jack_k, &jack_k, &None, &None, false, (&[], &[])), Lies::At(0, "the pads' shape", ""));
        // with no post to tell by, its numbers are all there is
        assert_eq!(lies(&sw_m, &sw_k, &None, &None, false, (&[], &[])), Lies::At(180, "pin 1", SAME_UNTURNED));
        assert_eq!((pole("K"), pole("anode"), pole("+"), pole("-"), pole("GND")), (Some(Pole::Minus), Some(Pole::Plus), Some(Pole::Plus), Some(Pole::Minus), None));
    }

    #[test]
    fn a_maker_s_footprint_laid_on_the_board_s() {
        let pads = |v: &[(&str, f64, f64)]| -> Pads { v.iter().map(|(n, x, y)| (n.to_string(), [*x, *y])).collect() };
        // a module: its ground pad one square in KiCad's footprint with a thermal via beside it under
        // the same number, nine squares in the maker's; the edge pads the same (an ESP32 module was not
        // judged for this, 2026-12-06)
        let edge = [("1", -8.0, -4.0), ("2", -8.0, 0.0), ("3", -8.0, 4.0), ("4", 8.0, 4.0), ("5", 8.0, 0.0), ("6", 8.0, -4.0)];
        let mut kicad = pads(&edge);
        kicad.extend(pads(&[("7", 1.0, 0.2), ("7", 2.6, 1.9)]));
        let mut maker = pads(&edge);
        maker.extend((0..9).map(|i| ("7".to_string(), [(i % 3) as f64 * 1.1 - 0.1, (i / 3) as f64 * 1.1 - 0.9])));
        assert_eq!(lies(&maker, &kicad, &None, &None, false, (&[], &[])), Lies::At(0, "the pads' shape", ""));
        let (origin, same, _) = origin_and_match(&maker, &kicad, 0, FITS);
        assert!(origin[0].hypot(origin[1]) < 0.01 && same, "{origin:?} {same}");
        // a socket of two rows, the same both ways round, the maker's rows numbered the other way
        // across: no turn is told, and the maker's origin (its middle; KiCad's is pin 1) is in
        // one place whichever it is
        let rows = |flip: bool, ox: f64, oy: f64| -> Pads { (0..8).map(|i| ((i + 1).to_string(), [(if (i % 2 == 1) != flip { 2.54 } else { 0.0 }) - ox, (i / 2) as f64 * 2.54 - oy])).collect() };
        let (kicad, maker) = (rows(false, 0.0, 0.0), rows(true, 1.27, 3.81));
        let Lies::Several(turns) = lies(&maker, &kicad, &None, &None, false, (&[], &[])) else { panic!("a socket the same both ways round") };
        assert_eq!(turns, vec![0, 180]);
        let origins: Vec<[f64; 2]> = turns.iter().map(|&deg| origin_and_match_at(&maker, &kicad, deg, FITS_HOLE, &[true; 8], (&[], &[])).0).collect();
        assert!(apart(origins[0], origins[1]) < 1e-9 && (origins[0][0] - 1.27).abs() < 1e-9 && (origins[0][1] - 3.81).abs() < 1e-9, "{origins:?}");
        // a holder: KiCad's origin at pad 1, the maker's midway between the pins and half a turn round
        let (kicad, maker) = (pads(&[("1", 0.0, 0.0), ("2", 20.8, 0.0)]), pads(&[("1", 10.4, 0.0), ("2", -10.4, 0.0)]));
        // (a battery's holder has a polarity: its way round is not told by its numbers, here they would say 180)
        assert_eq!(lies(&maker, &kicad, &None, &None, true, (&[], &[])), Lies::Polarity(0, Some(180)));
        let (origin, same, worst) = origin_and_match(&maker, &kicad, 180, FITS_HOLE);
        assert!(worst < 1e-9, "{worst}");
        assert!((origin[0] - 10.4).abs() < 1e-9 && origin[1].abs() < 1e-9 && same, "{origin:?} {same}");
        // a slide switch: its two lugs numbered 4 and 5 by its maker and not numbered by KiCad,
        // 0.1 mm from KiCad's. With KiCad's lugs given, each of the maker's has its fellow there;
        // without, its "fellow" is the nearest pin, 2.2 mm off
        let (kicad, maker) = (pads(&[("1", 0.0, 0.0), ("2", 2.0, 0.0), ("3", 4.0, 0.0)]), pads(&[("1", -2.0, 0.0), ("2", 0.0, 0.0), ("3", 2.0, 0.0), ("4", -4.2, 0.0), ("5", 4.2, 0.0)]));
        let lugs = [[-2.1, 0.0], [6.1, 0.0]];
        let (_, same, worst, _) = origin_and_match_at(&maker, &kicad, 0, FITS_HOLE, &[true; 5], (&[], &lugs));
        assert!(same && (worst - 0.1).abs() < 1e-6, "{same} {worst}");
        let (_, same, worst, which) = origin_and_match_at(&maker, &kicad, 0, FITS_HOLE, &[true; 5], (&[], &[]));
        assert!(!same && (worst - 2.2).abs() < 1e-6 && which.starts_with("the maker's pad"), "{same} {worst} {which}");
        // (and the other way: KiCad numbers the lugs, the maker draws them with no number)
        let (_, same, worst, _) = origin_and_match_at(&kicad, &maker, 0, FITS_HOLE, &[true; 3], (&[[-2.1, 0.0], [6.1, 0.0]], &[]));
        assert!(same && (worst - 0.1).abs() < 1e-6, "{same} {worst}");
        // one land pattern is every pad of each on a pad of the other: a six-pin outline is not the five-pin one
        let five = pads(&[("1", -1.1, -0.95), ("2", -1.1, 0.0), ("3", -1.1, 0.95), ("4", 1.1, 0.95), ("5", 1.1, -0.95)]);
        let six = pads(&[("1", -1.1, -0.95), ("2", -1.1, 0.0), ("3", -1.1, 0.95), ("4", 1.1, 0.95), ("5", 1.1, 0.0), ("6", 1.1, -0.95)]);
        assert!(origin_and_match(&five, &five, 0, FITS).1 && !origin_and_match(&six, &five, 0, FITS).1);
        assert!((origin_and_match(&six, &five, 0, FITS).2 - 0.95).abs() < 1e-9);
    }

    #[test]
    fn a_board_s_parts_against_what_is_known_of_them() {
        let lines = json!([
            {"refs": ["U2"], "value": "AMS1117-3.3", "footprint": "SOT-223-3_TabPin2", "lcsc": "C6186"},
            {"refs": ["U3"], "value": "LDO", "footprint": "SOT-23", "lcsc": "c5446"},
            {"refs": ["R1", "R2", "R3"], "value": "10k", "footprint": "R_0603_1608Metric", "lcsc": "C25804"},
            {"refs": ["D5"], "value": "SS14", "footprint": "D_SMA", "lcsc": "C2480"},
            {"refs": ["C9"], "value": "100n", "footprint": "C_0603_1608Metric", "lcsc": "C14663"},
            {"refs": ["J1"], "value": "USB", "footprint": "USB_C", "lcsc": ""},
        ]);
        // as a parts search gives them: one in a wrapper's shape of names, one short of stock, one not basic, one not there
        let parts = json!({"parts": [
            {"lcsc": "C6186", "package": "SOT-223", "stock": 1064894, "library_type": "basic"},
            {"lcsc_id": "C5446", "package": "SOT-23-5", "stock": 50000, "library_type": "extended"},
            {"id": "C25804", "package": "0603", "stock": 2, "library_type": "preferred"},
            {"lcsc": "C2480", "package": "SMA(DO-214AC)", "stock": 900},
        ]});
        let a = check(&lines, Some(&parts), &[], &[], &[], std::path::Path::new("."));
        assert_eq!(a["fit"], json!(2), "{a}");
        assert_eq!(a["do_not_fit"][0]["text"], json!("U3 (C5446): the part is SOT-23-5, the footprint SOT-23"));
        assert_eq!((a["do_not_fit"].as_array().map(Vec::len), a["cannot_tell"][0]["lcsc"].as_str(), a["cannot_tell"].as_array().map(Vec::len)), (Some(1), Some("C2480"), Some(1)));
        assert_eq!(a["not_enough_stock"], json!([{"lcsc": "C25804", "refs": ["R1", "R2", "R3"], "stock": 2.0, "needed": 3}]));
        assert_eq!(a["no_facts"], json!([{"lcsc": "C14663", "refs": ["C9"]}]));
        assert_eq!(a["extended"], json!(["C5446"]));
        assert_eq!(a["notes"], json!([]));
        // a part named with an exposed pad on a footprint drawn without one fits, with a word said
        // a package looked at by hand, by a reference or by the part number: accepted with its reason, no longer a finding
        let by_hand = check(&lines, Some(&parts), &[("U3".to_string(), "the -5 suffix is the SOT-23-5 this footprint was drawn for".to_string()), ("c2480".to_string(), "SMA is DO-214AC".to_string())], &[], &[], std::path::Path::new("."));
        assert_eq!((by_hand["do_not_fit"].as_array().map(Vec::len), by_hand["cannot_tell"].as_array().map(Vec::len), by_hand["accepted"].as_array().map(Vec::len)), (Some(0), Some(0), Some(2)), "{by_hand}");
        assert_eq!(by_hand["accepted"][0]["reason"], json!("the -5 suffix is the SOT-23-5 this footprint was drawn for"));
        // a footprint named for the part's own number fits, whatever its package is called
        let mpn = check(&json!([{"refs": ["J1"], "value": "USB", "footprint": "USB_C_Receptacle_GCT_USB4125-xx-x_6P_TopMnt_Horizontal", "lcsc": "C9"}, {"refs": ["J2"], "value": "USB", "footprint": "USB_C_Receptacle_HRO_TYPE-C-31-M-12", "lcsc": "C8"}]), Some(&json!([{"lcsc": "C9", "package": "SMD", "mpn": "USB4125-GF-A"}, {"lcsc": "C8", "package": "SMD", "mpn": "USB4125-GF-A"}])), &[], &[], &[], std::path::Path::new("."));
        assert_eq!((mpn["fit"].as_u64(), mpn["cannot_tell"][0]["lcsc"].as_str(), mpn["cannot_tell"].as_array().map(Vec::len)), (Some(1), Some("C8"), Some(1)), "{mpn}");
        let ep = check(&json!([{"refs": ["U4"], "value": "SHT40", "footprint": "Sensirion_DFN-4_1.5x1.5mm_P0.8mm_SHT4x_NoCentralPad", "lcsc": "C1"}, {"refs": ["U5"], "value": "MCU", "footprint": "QFN-32-1EP_5x5mm_P0.5mm_EP3.1x3.1mm", "lcsc": "C2"}]), Some(&json!([{"lcsc": "C1", "package": "DFN-4-EP(1.5x1.5)"}, {"lcsc": "C2", "package": "QFN-32-EP(5x5)"}])), &[], &[], &[], std::path::Path::new("."));
        assert_eq!((ep["fit"].as_u64(), ep["notes"].as_array().map(Vec::len), ep["notes"][0]["refs"][0].as_str()), (Some(2), Some(1), Some("U4")), "{ep}");
        assert_eq!(summary(&a), "1 part is NOT the package of the footprint, 1 short of stock, 1 package to look at, 1 part number not in the parts file");
        // no maker's footprint was given for any part: no rotation is judged, that is not a finding, and it is said
        assert_eq!((a["rotation"]["as_kicad"].as_u64(), a["rotation"]["turned"].as_array().map(Vec::len), a["rotation"]["not_judged"].as_array().map(Vec::len)), (Some(0), Some(0), Some(0)));
        assert_eq!((a["rotation"]["judged"].as_u64(), a["rotation"]["without_maker_footprint"].as_u64()), (Some(0), Some(4)));
        assert!(a["rotation"]["note"].as_str().unwrap_or("").starts_with("NOT judged for any part"), "{}", a["rotation"]["note"]);
        // with no parts file every numbered part is one with no facts, and nothing is claimed
        // a part a person says has no polarity (a piezo disc called BZ1): listed as said so, and no
        // longer among the parts with a polarity that is not judged
        let piezo = json!([{"refs": ["BZ1"], "value": "piezo", "footprint": "Buzzer_Beeper:Buzzer_12x9.5RM7.6", "lcsc": "C76871"}]);
        let unsaid = check(&piezo, Some(&json!({"parts": [{"lcsc": "C76871", "package": "Plugin"}]})), &[], &[], &[], std::path::Path::new("."));
        let said = check(&piezo, Some(&json!({"parts": [{"lcsc": "C76871", "package": "Plugin"}]})), &[], &[("BZ1".to_string(), "a piezo disc".to_string())], &[], std::path::Path::new("."));
        assert_eq!((unsaid["rotation"]["no_polarity_said"].as_array().map(Vec::len), said["rotation"]["no_polarity_said"][0]["reason"].as_str(), said["rotation"]["polarity_not_judged"].as_array().map(Vec::len)), (Some(0), Some("a piezo disc"), Some(0)), "{unsaid} {said}");
        // a coin cell's holder with pad 1 at opposite ends of the two footprints, KiCad's origin on
        // pad 1 and the maker's in the middle: not judged, its move said and its turn by numbers
        // given; with the intent's word that pad 1 is the same end on both, turned by its numbers
        let dir = std::env::temp_dir().join(format!("plumb-test-holder-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a folder");
        std::fs::write(dir.join("HOLDER.kicad_mod"), r#"(footprint "HOLDER" (layer "F.Cu")
  (pad "1" thru_hole circle (at 10.4 0) (size 2 2) (drill 1) (layers "*.Cu"))
  (pad "2" thru_hole circle (at -10.4 0) (size 2 2) (drill 1) (layers "*.Cu")))"#).expect("written");
        let holder = json!([{"refs": ["BT1"], "value": "CR2032", "footprint": "Battery:BatteryHolder_X", "lcsc": "C77", "pads": [["1", 0.0, 0.0, "+"], ["2", 20.8, 0.0, "-"]], "frames": {"BT1": [1.0, 0.0, 0.0, 1.0]}}]);
        let facts = json!({"parts": [{"lcsc": "C77", "package": "Plugin", "footprint_file": "HOLDER.kicad_mod"}]});
        let unsaid = check(&holder, Some(&facts), &[], &[], &[], &dir);
        let said = check(&holder, Some(&facts), &[], &[], &[("BT1".to_string(), "the maker's footprint prints + by pad 1".to_string())], &dir);
        assert_eq!((unsaid["rotation"]["polarity_not_judged"][0]["by_numbers"].as_i64(), unsaid["rotation"]["turned"].as_array().map(Vec::len), unsaid["origin_offset"][0]["mm"].as_f64()), (Some(180), Some(0), Some(10.4)), "{unsaid}");
        assert!(unsaid["rotation"]["polarity_not_judged"][0]["text"].as_str().unwrap_or("").contains("polarity_by_numbers"), "{unsaid}");
        assert_eq!((said["rotation"]["polarity_not_judged"].as_array().map(Vec::len), said["rotation"]["turned"][0]["turn"].as_i64(), said["origin_offset"][0]["mm"].as_f64()), (Some(0), Some(180), Some(10.4)), "{said}");
        assert!(said["rotation"]["polarity_judged"][0]["by"].as_str().unwrap_or("").ends_with("the maker's footprint prints + by pad 1"), "{said}");
        assert_eq!(said["rotation"]["polarity_judged"][0]["on_board"][0]["pads"][0], json!({"pad": "1", "toward": "left"}), "{said}");
        assert_eq!(said["rotation"]["by_numbers_unused"].as_array().map(Vec::len), Some(0), "{said}");
        // the same accept for the holder on the maker's own footprint (nothing to turn: it counts
        // as judged), for one no turn lays on the board's, and for a part that is not there:
        // the last two are listed as having changed nothing, each with why
        let word = [("BT1".to_string(), "seen".to_string()), ("BT9".to_string(), "seen".to_string())];
        let own = json!([{"refs": ["BT1"], "value": "CR2032", "footprint": "Maker:HOLDER", "lcsc": "C77", "pads": [["1", 10.4, 0.0, "+"], ["2", -10.4, 0.0, "-"]], "frames": {"BT1": [1.0, 0.0, 0.0, 1.0]}}]);
        let (own_unsaid, own_said) = (check(&own, Some(&facts), &[], &[], &[], &dir), check(&own, Some(&facts), &[], &[], &word, &dir));
        assert_eq!((own_unsaid["rotation"]["polarity_not_judged"].as_array().map(Vec::len), own_said["rotation"]["polarity_not_judged"].as_array().map(Vec::len), own_said["rotation"]["polarity_judged"].as_array().map(Vec::len)), (Some(1), Some(0), Some(1)), "{own_said}");
        assert_eq!((own_said["rotation"]["by_numbers_unused"].as_array().map(Vec::len), own_said["rotation"]["by_numbers_unused"][0]["at"].as_str()), (Some(1), Some("BT9")), "{own_said}");
        let other = json!([{"refs": ["BT1"], "value": "CR2032", "footprint": "Battery:Other", "lcsc": "C77", "pads": [["1", 0.0, 0.0, "+"], ["2", 14.0, 0.0, "-"]], "frames": {"BT1": [1.0, 0.0, 0.0, 1.0]}}]);
        let no_turn = check(&other, Some(&facts), &[], &[], &word[..1], &dir);
        assert_eq!((no_turn["rotation"]["polarity_not_judged"].as_array().map(Vec::len), no_turn["rotation"]["by_numbers_unused"][0]["at"].as_str()), (Some(1), Some("BT1")), "{no_turn}");
        assert!(summary(&no_turn).contains("1 `polarity_by_numbers` accept that changed nothing"), "{}", summary(&no_turn));
        // (and it is not sent on to an accept that changes nothing either)
        let why = no_turn["rotation"]["by_numbers_unused"][0]["why"].as_str().unwrap_or("");
        assert!(why.contains("no other accept changes it") && !why.contains("is what says the two are one pattern"), "{why}");
        // two of one part, an accept at each: the line is one part number on one footprint, both
        // accepts are read, and neither is listed as having changed nothing
        let two = json!([{"refs": ["BT1", "BT2"], "value": "CR2032", "footprint": "Battery:BatteryHolder_X", "lcsc": "C77", "pads": [["1", 0.0, 0.0, "+"], ["2", 20.8, 0.0, "-"]], "frames": {"BT1": [1.0, 0.0, 0.0, 1.0], "BT2": [1.0, 0.0, 0.0, 1.0]}}]);
        let both = check(&two, Some(&facts), &[], &[], &[("BT1".to_string(), "seen".to_string()), ("BT2".to_string(), "seen".to_string())], &dir);
        assert_eq!((both["rotation"]["by_numbers_unused"].as_array().map(Vec::len), both["rotation"]["polarity_not_judged"].as_array().map(Vec::len), both["rotation"]["turned"][0]["turn"].as_i64()), (Some(0), Some(0), Some(180)), "{both}");
        let bare = check(&lines, None, &[], &[], &[], std::path::Path::new("."));
        assert_eq!((bare["given"].as_bool(), bare["fit"].as_u64(), bare["no_facts"].as_array().map(Vec::len)), (Some(false), Some(0), Some(5)));
    }
}
