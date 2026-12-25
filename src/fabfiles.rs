//! The placement file and the parts list of the fab step, in a maker's columns.
//!
//! The board's parts come from `tools/kicad_fabfiles.py` as rows (where each
//! stands, as KiCad has it, and its part numbers from its footprint's
//! fields); here they are written out for whoever makes the board. A maker
//! with columns of its own published gets those; every other maker, and no
//! maker at all, gets a neutral pair: KiCad's own position columns and a
//! parts list with the manufacturer's part number.
//!
//! Each maker's columns are from its own pages, read on the date beside it:
//! - JLCPCB (2026-11-29): BOM `Comment, Designator, Footprint, LCSC Part #`;
//!   placement `Designator, Mid X, Mid Y, Layer, Rotation` (with Val and
//!   Package beside them). Parts go by LCSC number.
//! - PCBWay (2026-12-09): its sample BOM's header (`Item #, *Designator,
//!   *Qty, Manufacturer, *Mfg Part #, Description / Value,
//!   *Package/Footprint, Type, Your Instructions / Notes`; the starred are
//!   required), and its sample centroid file's names for the columns it has
//!   in common with ours (`Designator, Footprint, Mid X, Mid Y, TB,
//!   Rotation, Comment`), in mm as its help asks. Parts go by the
//!   manufacturer's part number; "for resistors or capacitors, if there is
//!   no part number, then value and package information is needed".
//!   It publishes no rule for what a rotation of 0 is.
//! - Seeed Fusion (2026-12-09): a BOM read by its first three columns,
//!   designator, the manufacturer's part number or a Seeed SKU, quantity,
//!   none of them empty; what follows is ignored. Its header wording differs
//!   between its own pages. The placement file is KiCad's position file.
//! - AISLER and Eurocircuits publish no columns: AISLER takes the project
//!   through its own KiCad plugin and matches parts by a symbol property
//!   named MPN; Eurocircuits asks for a BOM with clear headings (MPN,
//!   designators, value, quantity, package) and reads the placement from the
//!   KiCad board file itself. OSH Park makes bare boards. The neutral pair.

use serde_json::{json, Value};

/// One part of the board as the placement file has it.
#[derive(Debug, Clone, Default)]
pub struct Row {
    pub reference: String,
    pub value: String,
    pub package: String,
    pub x: f64,
    pub y: f64,
    pub rot: f64,
    /// `top` or `bottom`.
    pub side: String,
    pub lcsc: String,
    pub mpn: String,
    pub manufacturer: String,
    /// `smd`, `through_hole` or `other`.
    pub mount: String,
    /// In the parts list (not excluded from the BOM in KiCad).
    pub bom: bool,
}

impl Row {
    pub fn read(v: &Value) -> Option<Row> {
        let text = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        Some(Row {
            reference: v.get("ref")?.as_str()?.to_string(),
            value: text("value"),
            package: text("package"),
            x: v.get("x")?.as_f64()?,
            y: v.get("y")?.as_f64()?,
            rot: v.get("rot")?.as_f64()?,
            side: text("side"),
            lcsc: text("lcsc"),
            mpn: text("mpn"),
            manufacturer: text("manufacturer"),
            mount: text("mount"),
            bom: v.get("bom").and_then(Value::as_bool).unwrap_or(true),
        })
    }
}

/// Whose columns the two files carry.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Columns {
    Jlcpcb,
    Pcbway,
    Seeed,
    Neutral,
}

/// What the fab step does for a maker.
pub struct Maker {
    pub columns: Columns,
    /// What the report calls the columns.
    pub columns_are: &'static str,
    /// The part number this maker's parts list goes by, in words.
    pub part_number_is: &'static str,
    /// What is true of the files for this maker, and of how it reads a placement: said in the
    /// report beside the files.
    pub note: String,
    /// How a board is ordered from this maker, and with which of the files: the report's
    /// `how_to_order`.
    pub order: &'static str,
    /// Whether this maker takes a placement file at all. Where it does not, the report names
    /// none to upload (a file named there was sent to a maker that builds from the KiCad
    /// project, and to one that fits no parts; 2026-12-10).
    pub takes_placement: bool,
}

/// The makers whose files have columns of their own here.
pub const WITH_COLUMNS: &str = "jlcpcb, pcbway, seeed";

pub fn maker(name: Option<&str>) -> Maker {
    const NEUTRAL: &str = "the neutral pair: KiCad's own position columns (Ref, Val, Package, PosX, PosY, Rot, Side; mm, y up, rotations and places as KiCad has them) and a parts list with Value, References, Footprint, Quantity, Manufacturer and MPN (and LCSC where a part has one)";
    const EITHER: &str = "the manufacturer's part number (a field of the part named MPN, with Manufacturer beside it), or a supplier's number (LCSC)";
    const MPN: &str = "the manufacturer's part number (a field of the part named MPN, with Manufacturer beside it)";
    const AS_KICAD: &str = "Rotations and places are KiCad's own and are NOT judged against this maker's reading of them";
    match name {
        Some("jlcpcb") => Maker {
            columns: Columns::Jlcpcb,
            columns_are: "JLCPCB's",
            part_number_is: "an LCSC number (a field of the part named LCSC)",
            note: "JLCPCB's column names. Parts go by LCSC number. With the maker's own footprint for a part given in `parts` (footprint_file), its rotation and origin are judged against KiCad's and written into a second placement file (placement_for_maker).".to_string(),
            order: "Upload the Gerber zip for the board; for assembly, the parts list and the placement file named by placement_to_upload with it.",
            takes_placement: true,
        },
        Some("pcbway") => Maker {
            columns: Columns::Pcbway,
            columns_are: "PCBWay's",
            part_number_is: MPN,
            note: format!("PCBWay's columns: the parts list as its sample BOM has it (starred columns are the ones it requires), the placement file with the names its sample centroid file gives the same columns, in mm, y up, TB T for the top and B for the bottom. Parts go by the manufacturer's part number; PCBWay takes a resistor or a capacitor by value and package where it has none. {AS_KICAD}: PCBWay publishes no rule for what a rotation of 0 is, says it reviews the files before assembly, and asks for a pin 1 and a polarity mark on the silkscreen (pcbway.com/assembly-file-requirements.html, smt_ordering_guide.html)."),
            order: "Upload the Gerber zip for the board; for assembly, the parts list and the placement file named by placement_to_upload with it.",
            takes_placement: true,
        },
        Some("seeed") => Maker {
            columns: Columns::Seeed,
            columns_are: "Seeed Fusion's",
            part_number_is: MPN,
            note: format!("Seeed Fusion's parts list: it is read by its first three columns, the designators, the manufacturer's part number (or a Seeed SKU) and the quantity, none of them empty, and the columns after those are ignored (the header's own wording differs between Seeed's pages; its template is the authority). The placement file is KiCad's position file, which Seeed's own guide exports. {AS_KICAD}: Seeed publishes no rotation rule and asks for polarity marks on the silkscreen."),
            order: "Upload the Gerber zip for the board; for assembly, the parts list and the placement file named by placement_to_upload with it.",
            takes_placement: true,
        },
        Some(m) if m.starts_with("aisler") => Maker {
            columns: Columns::Neutral,
            columns_are: "neutral (KiCad's own)",
            part_number_is: MPN,
            note: format!("AISLER publishes no columns of its own: it takes the project through its KiCad plugin and matches each part by a property named MPN (Mpn, mpn and AISLER_MPN are read too) at an exact match, which a board built from a netlist carries on each part. These files are {NEUTRAL}. {AS_KICAD}: AISLER tells which way round a part goes from pad 1 and, for a part of two pads, from its reference and pad names, and the person ordering confirms the placements."),
            order: "AISLER does NOT assemble from these files. For assembled boards, open the board in KiCad and send it with AISLER's own Push for KiCad plugin (github.com/AislerHQ/PushForKiCad): AISLER then matches each part by its MPN property and takes the places from the board. The plugin is not in KiCad's own list: by its README, in KiCad's Plugin and Content Manager add AISLER's package server (Manage, the address https://packages.aisler.net), switch to that repository, and install Push for KiCad from the Fabrication plugins tab. The board file is in the format of the KiCad Plumb ran with: open it in that version or a newer one (the README names no KiCad version the plugin needs, and it is not tried here). For bare boards alone, upload the Gerber zip or the .kicad_pcb. The parts list and placement file here are for a person to read, not to upload.",
            takes_placement: false,
        },
        Some("eurocircuits") => Maker {
            columns: Columns::Neutral,
            columns_are: "neutral (KiCad's own)",
            part_number_is: MPN,
            note: format!("Eurocircuits publishes no exact columns: it asks for a parts list with clear headings holding the manufacturer's part number, the designators, the value, the quantity and the package, and reads the placement from the KiCad board file itself where that is what is uploaded. These files are {NEUTRAL}. {AS_KICAD}."),
            order: "Upload the .kicad_pcb itself (Eurocircuits then reads each part's place from it) or the Gerber zip, and the parts list; with Gerbers, the placement file named by placement_to_upload too.",
            takes_placement: true,
        },
        Some("oshpark") => Maker {
            columns: Columns::Neutral,
            columns_are: "neutral (KiCad's own)",
            part_number_is: EITHER,
            note: format!("OSH Park makes bare boards: it takes the Gerber zip, or the board file itself, and fits no parts. The placement file and parts list are {NEUTRAL}, for whoever does fit them. {AS_KICAD}."),
            order: "Upload the Gerber zip, or the .kicad_pcb itself. OSH Park fits no parts: nothing else is uploaded, and the parts list is a shopping list for whoever solders the board.",
            takes_placement: false,
        },
        // (said outright, for the neutral files on a board whose intent names a maker)
        Some("none") | Some("neutral") | Some("") | None => Maker {
            columns: Columns::Neutral,
            columns_are: "neutral (KiCad's own)",
            part_number_is: EITHER,
            note: format!("No maker named: the files are {NEUTRAL}, which most makers take as they are or with their headings renamed (those with columns of their own here: {WITH_COLUMNS}). {AS_KICAD}."),
            order: "Upload the Gerber zip for the board; for assembly, the parts list and the placement file named by placement_to_upload, with their headings set against the maker's own template.",
            takes_placement: true,
        },
        Some(other) => Maker {
            columns: Columns::Neutral,
            columns_are: "neutral (KiCad's own)",
            part_number_is: EITHER,
            note: format!("No columns of its own are known here for `{other}` (those known: {WITH_COLUMNS}): the files are {NEUTRAL}. {AS_KICAD}: set them against the maker's own template and preview."),
            order: "Upload the Gerber zip for the board; for assembly, the parts list and the placement file named by placement_to_upload, with their headings set against the maker's own template.",
            takes_placement: true,
        },
    }
}

/// A field of a CSV line, quoted where it must be.
fn cell(f: &str) -> String {
    if f.contains(',') || f.contains('"') || f.contains('\n') || f.contains('\r') {
        format!("\"{}\"", f.replace('"', "\"\""))
    } else {
        f.to_string()
    }
}

fn csv(rows: Vec<Vec<String>>) -> String {
    rows.iter().map(|r| r.iter().map(|f| cell(f)).collect::<Vec<_>>().join(",") + "\r\n").collect()
}

/// The placement file: every part that is placed, one to a line.
pub fn placement(rows: &[Row], columns: Columns) -> String {
    let header: Vec<&str> = match columns {
        Columns::Jlcpcb => vec!["Designator", "Val", "Package", "Mid X", "Mid Y", "Rotation", "Layer"],
        Columns::Pcbway => vec!["Designator", "Footprint", "Mid X", "Mid Y", "TB", "Rotation", "Comment"],
        Columns::Seeed | Columns::Neutral => vec!["Ref", "Val", "Package", "PosX", "PosY", "Rot", "Side"],
    };
    let mut out = vec![header.into_iter().map(str::to_string).collect::<Vec<_>>()];
    for p in rows {
        let (x, y, rot) = (format!("{:.4}", p.x), format!("{:.4}", p.y), format!("{:.2}", p.rot));
        out.push(match columns {
            Columns::Pcbway => vec![p.reference.clone(), p.package.clone(), x, y, if p.side == "bottom" { "B" } else { "T" }.to_string(), rot, p.value.clone()],
            _ => vec![p.reference.clone(), p.value.clone(), p.package.clone(), x, y, rot, p.side.clone()],
        });
    }
    csv(out)
}

/// The parts list's lines: parts of one value, footprint and part numbers together, in the order
/// of each line's first reference as the rows come.
fn lines(rows: &[Row]) -> Vec<Vec<&Row>> {
    let mut out: Vec<Vec<&Row>> = Vec::new();
    for p in rows.iter().filter(|p| p.bom) {
        match out.iter_mut().find(|l| (&l[0].value, &l[0].package, &l[0].lcsc, &l[0].mpn, &l[0].manufacturer) == (&p.value, &p.package, &p.lcsc, &p.mpn, &p.manufacturer)) {
            Some(line) => line.push(p),
            None => out.push(vec![p]),
        }
    }
    out
}

/// The parts list.
pub fn bom(rows: &[Row], columns: Columns) -> String {
    let lines = lines(rows);
    let any_lcsc = rows.iter().any(|p| p.bom && !p.lcsc.is_empty());
    let header: Vec<&str> = match columns {
        Columns::Jlcpcb => vec!["Comment", "Designator", "Footprint", "LCSC Part #"],
        Columns::Pcbway => vec!["Item #", "*Designator", "*Qty", "Manufacturer", "*Mfg Part #", "Description / Value", "*Package/Footprint", "Type", "Your Instructions / Notes"],
        Columns::Seeed => vec!["Designator", "MPN/Seeed SKU", "Quantity", "Value", "Footprint", "Manufacturer"],
        Columns::Neutral if any_lcsc => vec!["Value", "References", "Footprint", "Quantity", "Manufacturer", "MPN", "LCSC"],
        Columns::Neutral => vec!["Value", "References", "Footprint", "Quantity", "Manufacturer", "MPN"],
    };
    let mut out = vec![header.into_iter().map(str::to_string).collect::<Vec<_>>()];
    for (i, line) in lines.iter().enumerate() {
        let first = line[0];
        let refs = line.iter().map(|p| p.reference.as_str()).collect::<Vec<_>>().join(",");
        let count = line.len().to_string();
        out.push(match columns {
            Columns::Jlcpcb => vec![first.value.clone(), refs, first.package.clone(), first.lcsc.clone()],
            Columns::Pcbway => {
                // (its own words for how a part is mounted: "Surface mount, Thru-hole or Hybrid";
                // its sample writes SMD)
                let kind = match first.mount.as_str() {
                    "smd" => "SMD",
                    "through_hole" => "Thru-hole",
                    _ => "",
                };
                vec![(i + 1).to_string(), refs, count, first.manufacturer.clone(), first.mpn.clone(), first.value.clone(), first.package.clone(), kind.to_string(), String::new()]
            }
            Columns::Seeed => vec![refs, first.mpn.clone(), count, first.value.clone(), first.package.clone(), first.manufacturer.clone()],
            Columns::Neutral => {
                let mut row = vec![first.value.clone(), refs, first.package.clone(), count, first.manufacturer.clone(), first.mpn.clone()];
                if any_lcsc {
                    row.push(first.lcsc.clone());
                }
                row
            }
        });
    }
    csv(out)
}

/// The parts of the parts list that have no number this maker's list goes by.
pub fn without_part_number(rows: &[Row], columns: Columns) -> Vec<String> {
    let mut out: Vec<String> = rows
        .iter()
        .filter(|p| p.bom)
        .filter(|p| match columns {
            Columns::Jlcpcb => p.lcsc.is_empty(),
            Columns::Pcbway | Columns::Seeed => p.mpn.is_empty(),
            Columns::Neutral => p.mpn.is_empty() && p.lcsc.is_empty(),
        })
        .map(|p| p.reference.clone())
        .collect();
    out.sort();
    out
}

/// The assembly match's findings on rotation, origin and polarity taken out of a report for a
/// maker they do not hold for: they are judged from JLCPCB's own footprints, and say how JLCPCB
/// reads a placement. What is left says so.
pub fn rotation_not_judged(assembly: &mut Value, maker: Option<&str>) {
    let whose = maker.filter(|m| !matches!(*m, "none" | "neutral" | "")).map(|m| format!("`{m}`")).unwrap_or_else(|| "no maker".to_string());
    assembly["rotation"] = json!({
        "judged_for_this_maker": false,
        "note": format!("NOT judged for {whose}: rotation, origin and polarity findings come from laying JLCPCB's own footprint for a part on the board's, and say how JLCPCB reads a placement file. No other maker's footprints or rotation rule are known here, so the placement file keeps KiCad's rotations and places as they are and the maker's own review or preview decides. (`fab` \"jlcpcb\" judges them.)"),
    });
    if let Some(a) = assembly.as_object_mut() {
        a.remove("origin_offset");
        // (JLCPCB's fee tiers are nothing to another maker)
        a.remove("extended");
        a.insert("stock_is".to_string(), json!("the figures the parts file gave, from whichever catalogue the search read: a JLCPCB or LCSC figure says nothing of what another maker can buy, so not_enough_stock here is a reason to look the part up at a distributor, not a finding about this maker"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows() -> Vec<Row> {
        let part = |reference: &str, value: &str, package: &str, side: &str, lcsc: &str, mpn: &str, manufacturer: &str, mount: &str| Row {
            reference: reference.to_string(),
            value: value.to_string(),
            package: package.to_string(),
            x: 10.0,
            y: -20.5,
            rot: 90.0,
            side: side.to_string(),
            lcsc: lcsc.to_string(),
            mpn: mpn.to_string(),
            manufacturer: manufacturer.to_string(),
            mount: mount.to_string(),
            bom: true,
        };
        vec![
            part("C1", "100n", "C_0603_1608Metric", "top", "C14663", "CC0603KRX7R9BB104", "Yageo", "smd"),
            part("C2", "100n", "C_0603_1608Metric", "bottom", "C14663", "CC0603KRX7R9BB104", "Yageo", "smd"),
            part("J1", "Conn, 1x02", "PinHeader_1x02_P2.54mm_Vertical", "top", "", "", "", "through_hole"),
            part("U1", "AMS1117-3.3", "SOT-223-3_TabPin2", "top", "", "AMS1117-3.3", "AMS", "smd"),
        ]
    }

    #[test]
    fn each_maker_s_columns() {
        // rows: the maker, the placement file's header and its line for C2 (on the bottom), the
        // parts list's header and its line for the two capacitors, and the parts with no number
        // this maker goes by
        let table: [(Option<&str>, &str, &str, &str, &str, &[&str]); 5] = [
            (Some("jlcpcb"), "Designator,Val,Package,Mid X,Mid Y,Rotation,Layer", "C2,100n,C_0603_1608Metric,10.0000,-20.5000,90.00,bottom", "Comment,Designator,Footprint,LCSC Part #", "100n,\"C1,C2\",C_0603_1608Metric,C14663", &["J1", "U1"]),
            (Some("pcbway"), "Designator,Footprint,Mid X,Mid Y,TB,Rotation,Comment", "C2,C_0603_1608Metric,10.0000,-20.5000,B,90.00,100n", "Item #,*Designator,*Qty,Manufacturer,*Mfg Part #,Description / Value,*Package/Footprint,Type,Your Instructions / Notes", "1,\"C1,C2\",2,Yageo,CC0603KRX7R9BB104,100n,C_0603_1608Metric,SMD,", &["J1"]),
            (Some("seeed"), "Ref,Val,Package,PosX,PosY,Rot,Side", "C2,100n,C_0603_1608Metric,10.0000,-20.5000,90.00,bottom", "Designator,MPN/Seeed SKU,Quantity,Value,Footprint,Manufacturer", "\"C1,C2\",CC0603KRX7R9BB104,2,100n,C_0603_1608Metric,Yageo", &["J1"]),
            (Some("eurocircuits"), "Ref,Val,Package,PosX,PosY,Rot,Side", "C2,100n,C_0603_1608Metric,10.0000,-20.5000,90.00,bottom", "Value,References,Footprint,Quantity,Manufacturer,MPN,LCSC", "100n,\"C1,C2\",C_0603_1608Metric,2,Yageo,CC0603KRX7R9BB104,C14663", &["J1"]),
            (None, "Ref,Val,Package,PosX,PosY,Rot,Side", "C2,100n,C_0603_1608Metric,10.0000,-20.5000,90.00,bottom", "Value,References,Footprint,Quantity,Manufacturer,MPN,LCSC", "100n,\"C1,C2\",C_0603_1608Metric,2,Yageo,CC0603KRX7R9BB104,C14663", &["J1"]),
        ];
        for (name, cpl_head, cpl_c2, bom_head, bom_caps, without) in table {
            let m = maker(name);
            let cpl = placement(&rows(), m.columns);
            let cpl: Vec<&str> = cpl.lines().collect();
            assert_eq!((cpl[0], cpl[2], cpl.len()), (cpl_head, cpl_c2, 5), "{name:?}: the placement file");
            let list = bom(&rows(), m.columns);
            let list: Vec<&str> = list.lines().collect();
            assert_eq!((list[0], list[1], list.len()), (bom_head, bom_caps, 4), "{name:?}: the parts list");
            assert_eq!(without_part_number(&rows(), m.columns), without, "{name:?}: the parts with no number");
        }
        // a value with a comma in it is one field, and a through-hole part is said as PCBWay says it
        let pcbway = bom(&rows(), Columns::Pcbway);
        assert!(pcbway.lines().any(|l| l == "2,J1,1,,,\"Conn, 1x02\",PinHeader_1x02_P2.54mm_Vertical,Thru-hole,"), "{pcbway}");
        // with no LCSC number on any part the neutral list has no column for one
        let bare: Vec<Row> = rows().into_iter().map(|p| Row { lcsc: String::new(), ..p }).collect();
        assert_eq!(bom(&bare, Columns::Neutral).lines().next(), Some("Value,References,Footprint,Quantity,Manufacturer,MPN"));
        // a part kept out of the parts list in KiCad is placed and not listed
        let mut kept = rows();
        kept[2].bom = false;
        assert!(placement(&kept, Columns::Neutral).contains("J1,") && !bom(&kept, Columns::Neutral).contains("J1") && without_part_number(&kept, Columns::Neutral).is_empty());
        // a maker that takes no placement file is known as one, and every maker says how it is ordered from
        assert!(!maker(Some("aisler-hasl")).takes_placement && !maker(Some("oshpark")).takes_placement && maker(Some("eurocircuits")).takes_placement && maker(None).takes_placement);
        assert!(maker(Some("aisler-enig")).order.contains("Push for KiCad") && maker(Some("aisler-hasl")).order.contains("packages.aisler.net") && [Some("jlcpcb"), Some("pcbway"), Some("seeed"), Some("acme"), None].iter().all(|m| maker(*m).order.contains("Gerber zip")));
        // a maker with no columns known is told so, by name
        assert!(maker(Some("none")).note.starts_with("No maker named") && maker(Some("none")).columns == Columns::Neutral);
        assert!(maker(Some("acme")).note.contains("`acme`") && maker(Some("acme")).columns == Columns::Neutral && maker(Some("aisler-enig")).note.contains("AISLER"));
    }
}
