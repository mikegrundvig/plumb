//! `plumb mcp`: an MCP server on stdio, so an agent building boards can
//! go from a circuit to a maker's files and read why anything is missing.
//! Each tool that runs a command runs it as a child process (nothing it
//! prints reaches the protocol stream) and returns its report.
//!
//! Made to serve any client, with or without a shell or file tools:
//! - a command is a job (`jobs.rs`): a call waits `wait` seconds and gives
//!   the report if it is done, else the job's id for `job_status`; no client's
//!   limit on one call has to cover a placement;
//! - a circuit and its intent may be given as text, and are written into
//!   the project folder first; reports come back whole in the result;
//! - the pictures a report names (the board, the schematic) come back as
//!   images beside the report.

use rmcp::model::{CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation, ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool, ToolAnnotations};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt};
use serde_json::{json, Value};
use crate::jobs;
use base64::Engine;
use serde_json::Map;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Seconds a call waits for its command before it answers with the job's id.
const WAIT: u64 = 30;

/// What the tools that take a circuit say of giving it as text.
const AS_TEXT: &str = " The circuit may be given as text where there are no file tools: `netlist` (the netlist itself) with `name`, written to <folder>/<name>.net first (`folder`: default plumb-boards/<name> in the home folder), and `intent_text` (the intent file itself), written beside it as <name>.intent.toml.";

/// What the tools that run a command say of waiting.
const AS_JOB: &str = " The call waits `wait` seconds (default 30): done by then, the report is the result; not done, the result is {job, state: \"running\", progress} and `job_status` with that job gives the report when it is done. One job at a time on a board: calling again while one runs gives that job, not a second run.";

/// What the tools that return pictures say of them.
const AS_PICTURES: &str = " The pictures the report names come back as images with it (the board from the top, from the back when parts are there, the schematic when the board was built from a circuit): look at them for what no rule checks: connectors at the edge with their mouths out, nothing hanging off the board, LEDs and buttons where a hand reaches them. `pictures` false leaves them out.";

fn object(schema: Value) -> Arc<Map<String, Value>> {
    let Value::Object(mut schema) = schema else { unreachable!() };
    // what every tool of a kind takes, said once
    let add = |schema: &mut Map<String, Value>, more: Value| {
        if let (Some(Value::Object(props)), Value::Object(more)) = (schema.get_mut("properties"), more) {
            props.extend(more);
        }
    };
    if schema.remove("as_text").is_some() {
        add(&mut schema, json!({
            "netlist": { "type": "string", "description": "The circuit itself, as the text of a KiCad netlist, in place of a path. Needs `name`." },
            "name": { "type": "string", "description": "With `netlist`: the board's name (letters, digits, dashes); the files are named by it." },
            "folder": { "type": "string", "description": "With `netlist`: the project folder the files go in (made if it is not there). Default: plumb-boards/<name> in the home folder." },
            "intent_text": { "type": "string", "description": "The intent file itself (TOML), in place of a path: written beside the circuit or board as <name>.intent.toml." }
        }));
    }
    if schema.remove("as_job").is_some() {
        add(&mut schema, json!({ "wait": { "type": "integer", "description": "Seconds to wait for the result before answering with the job's id (default 30; 0: answer at once). A placement searches for `time` seconds (default 300) and then routes and checks, so a `wait` no longer than `time` comes back still running: wait longer than `time`, or take the job and ask `job_status`." } }));
    }
    if schema.remove("as_pictures").is_some() {
        add(&mut schema, json!({ "pictures": { "type": "boolean", "description": "Return the pictures as images with the report (default true)." } }));
    }
    Arc::new(schema)
}

const TOOL: &str = "route_board";

const DESCRIPTION: &str = "Route a KiCad board (.kicad_pcb) in place with plumb, then judge it with KiCad's own DRC. \
The board's project and custom rule files beside it are followed; a rule the router cannot follow stops the job \
(verdict \"refused\", nothing changed, the rules named in refused_rules). Returns a report: verdict \
(\"complete\", \"not complete\", \"refused\", \"error\"), summary, router.gaps (each missing connection: the pads on \
each side, cause \"placement\" = no way through even with nothing else routed, so parts must move or a layer be \
added, \"congestion\" = other nets hold the way, named in `through`, with the place), drc (KiCad's violations and \
unconnected items with positions in mm), pours_split, and review (what a person checking the board would look at that the DRC does not: \\
vias in pads, decoupling distance, track width for current, plane cuts, exposed-pad vias, pairs, sharp corners, KiCad's warnings). \\
On a board already placed and routed (place_board's result) the copper is kept and the board judged again, in seconds: \
the way to see an [[accept]] the review reads (rule = \"decoupling_distance\" at a pin) without a new placement. \
The unrouted board is kept (files.unrouted).";

const PLACE_TOOL: &str = "place_board";

const PLACE_DESCRIPTION: &str = "Place and route a board: from a circuit (a KiCad netlist .net, or a schematic .kicad_sch; the board is \
built first with KiCad's stock footprints, beside it or at `out`) or from a KiCad board (.kicad_pcb with its footprints). Parts move as the \
intent file allows (TOML, default <name>.intent.toml beside the input): [board] width, height, shrink, step, min_width, min_height, layers, \
tabs_fixed; [[fixed]] parts; [[corner]] parts (kept their distance from the two nearest edges: mounting holes; optional corners, one of top-left, top-right, bottom-left, bottom-right for each part); [[edge]] side and parts (slide \
along that edge); [[facing]] parts, side and optionally edge (that side of each part, as drawn in its footprint, on the back too, faces out: a connector's \
mouth, a battery clip's opening; on the edge named, else whichever suits; its body stands flush with the edge); [[group]] parts; [[grid]] parts (\"D{}\" or a list), rows, cols, pitch (mm, or [across, down]), first (the first part's middle; left out: \
centred on the board), and [[grid.each]] parts, at (parts on a regular layout, put there and held: LEDs in rows); [[keyboard]] layout (a KLE file) or rows and cols, pitch, origin, switches \"SW{}\", and [[keyboard.each]] parts \"D{}\" at [dx, dy] \
(switches and their parts put on the key grid and held, each switch's stem hole on its key's centre); [[back]] parts (on the back: a built board gets them there; parts on opposite sides may overlap, not over \
each other's holes); [[near]] part, to (a pad like U2.5), within mm; [[at]] part, x, y (the part's middle, mm from the board's top-left; \
rotation) puts a part exactly there and holds it; [[apart]] parts, from, at_least mm (courtyard to courtyard; no `from`: from each other); \
[[rotations]] parts, allow; [[current]] nets, \
amps; [[pour]] and [[netclass]] for a built board; [fab] maker; [limits] the board's own minimums in mm by KiCad's names \
(min_track_width, min_clearance, min_via_diameter, min_through_hole_diameter, min_via_annular_width, min_hole_clearance, min_hole_to_hole, \
min_copper_edge_clearance): a floor on the rules as a maker's are, the larger where both speak (a built board has none otherwise). The search anneals many placements without routing, routes the best, and \
shrinks the outline if asked, within `time` seconds. Returns a report: verdict, size, sizes tried, where each part went (`at`: the middle of its courtyard, mm from the board's top-left \
corner, as [[at]] takes it; `parts`: its footprint's origin in KiCad's sheet frame, whose board corner is `board_origin`), the routing report \
(gaps say why anything is missing, and which part to move), a review, notes (what setup changed from the intent), and for a board built \
from a circuit `schematic`: KiCad's electrical rules check of the schematic drawn beside the board (erc.errors, erc.warnings, the first \
findings), what is drawn one over another on it (overlaps) and the pins on no net (open_pins). Verdict \"illegal\" with \
blockers, before any search, when no placement can work (pads no track of their class can leave, held parts whose courtyards overlap). \
The report's verdict, ready and summary come first in the reply and in the saved file. stepped_back: the shrink's smallest size passed the router's own checks and not KiCad's, so the \
size before it is the result ({from, why, is}). route.silk.hidden_parts: parts whose reference found no room; hidden_alike: those of them that share a package and differ in value, which nothing \
else on the board tells apart. A part on the back whose footprint also draws a courtyard on the front (a header mounted from behind) keeps front parts out of it. \
[[rotations]] takes one angle for an [[edge]] part. Writes the board; the unplaced board is kept (files.unplaced).";

#[derive(Clone)]
struct Router;

fn place_tool() -> Tool {
    let schema = json!({
        "type": "object",
        "properties": {
            "board": { "type": "string", "description": "Path to the input: a circuit (.net KiCad netlist or .kicad_sch schematic) to build the board from, or a .kicad_pcb (its .kicad_pro and .kicad_dru beside it are read)." },
            "out": { "type": "string", "description": "For a circuit: where to write the board (default <name>.kicad_pcb beside it)." },
            "tries": { "type": "integer", "description": "Routing tries for the final route (default 1: the result the search judged)." },
            "intent": { "type": "string", "description": "Path to the intent file (TOML). Default: <board>.intent.toml beside the board; none at all places freely at the board's size." },
            "rounds": { "type": "integer", "description": "Rounds of candidates at each size (default 6)." },
            "budget": { "type": "integer", "description": "The search's budget in routed candidates, instead of seconds: the same board, intent and budget give the same result on any machine. search.candidates in the report says how many a run used." },
            "time": { "type": "integer", "description": "The search's time budget in seconds (default 300; 0: none). When it runs out the best so far is placed and routed, and search.stopped in the report says so." },
            "fab": { "type": "string", "description": "Board maker whose published limits become a floor on the rules: jlcpcb, pcbway, oshpark, aisler-hasl, aisler-enig, eurocircuits, seeed (or [fab] maker in the intent file; no maker is assumed: leave it out for none; a maker with no preset here is given by its own published minimums in the intent file's [limits])." }
        },
        "as_text": true, "as_job": true, "as_pictures": true
    });
    Tool::new(PLACE_TOOL, format!("{PLACE_DESCRIPTION}{AS_TEXT}{AS_JOB}{AS_PICTURES}"), object(schema)).with_annotations(ToolAnnotations::new().read_only(false).destructive(true))
}

const CHECK_TOOL: &str = "check_placement";

const CHECK_DESCRIPTION: &str = "Whether the parts of a circuit or board can be placed at all at the intent file's size, in seconds and before any search: run it before place_board, and after each change to the intent. Nothing is routed and no board is changed (a circuit is built into the work folder). Returns verdict \"legal\" or \"illegal\"; blockers (what makes every placement fail: a part with no room, pads no track of their class can leave, a footprint whose own pads stand too near each other or too near its own holes for the board's rules or the maker's, or whose hole runs out of its own pad's copper, a slot drawn across its pad (change the footprint, not the placement), held parts whose courtyards overlap, a part held nearer a pin than the two can ever stand, said with the `within` that can be met); problems_as_placed for a board (what is wrong where the parts stand now); notes (what setup changed from the intent); turned_parts (where pad 1 of each part given a rotation by [[at]] lands, seen from the front: a part on the back is turned over top to bottom and then turned). Takes the same circuit, board and intent as place_board.";

fn check_tool() -> Tool {
    let schema = json!({
        "type": "object",
        "properties": {
            "board": { "type": "string", "description": "Path to the input: a circuit (.net or .kicad_sch) or a .kicad_pcb." },
            "out": { "type": "string", "description": "For a circuit: where place_board will write the board (default <name>.kicad_pcb beside it); the check is named by it." },
            "intent": { "type": "string", "description": "Path to the intent file (TOML). Default: <board>.intent.toml beside the input." },
            "fab": { "type": "string", "description": "Board maker whose published limits become a floor on the rules (as place_board)." }
        },
        "as_text": true, "as_job": true
    });
    Tool::new(CHECK_TOOL, format!("{CHECK_DESCRIPTION}{AS_TEXT}{AS_JOB}"), object(schema)).with_annotations(ToolAnnotations::new().read_only(true))
}

const JOB_TOOL: &str = "job_status";

const JOB_DESCRIPTION: &str = "How a job stands, for a call that answered with {job, state: \"running\"}: waits `wait` seconds (default 30) for it to end. Ended: the result is the report, exactly as the call that started it would have given it (pictures with it). Still running: {job, state: \"running\", elapsed_s, progress: the last lines it said}; call again. A job goes on whatever happens to the call or the connection, and is found by its id from a new session. cancel true stops it (the board is then as the run left it: place and route keep the board as it was in the work folder, named in an earlier report's files).";

fn job_tool() -> Tool {
    let schema = json!({
        "type": "object",
        "properties": {
            "job": { "type": "string", "description": "The job's id, as a call gave it." },
            "cancel": { "type": "boolean", "description": "Stop the job (default false)." }
        },
        "required": ["job"],
        "as_job": true
    });
    Tool::new(JOB_TOOL, JOB_DESCRIPTION, object(schema)).with_annotations(ToolAnnotations::new().read_only(false).destructive(false))
}

const FAB_TOOL: &str = "fab_files";

const FAB_DESCRIPTION: &str = "Write the files a board maker takes for a finished KiCad board (.kicad_pcb): Gerbers of every copper, mask, paste and \
silkscreen layer and the outline, drill files, a zip of those, a placement file and a BOM, in <board>-fab/ beside it (or `out`). Only for a board \
KiCad's DRC passes with nothing unconnected: otherwise nothing is written and the report says what KiCad found (verdict \"not ready\"). \
No maker is assumed. `fab` says whose columns the placement file and BOM carry: jlcpcb, pcbway or seeed get that maker's own; any other maker, \
or none, gets a neutral pair (KiCad's position columns, and a BOM with Value, References, Footprint, Quantity, Manufacturer, MPN, and LCSC \
where a part has one). The report's `columns` says which, `how_to_order` what is uploaded to that maker and how (AISLER is ordered from inside KiCad, not by \
these files; OSH Park fits no parts: for such a maker placement_to_upload is null, with why), and `maker_note` what is known of how that \
maker reads a placement. Which maker is the person's choice, by where they are and what they want made: that Plumb judges rotations for \
JLCPCB alone, or that a parts search reads one maker's catalogue, is no reason to choose a maker for them. A part's numbers are read from its footprint's fields: MPN and Manufacturer (the manufacturer's part number: what every maker but \
JLCPCB orders by) and LCSC (JLCPCB's); give them in the netlist as (fields (field (name \"MPN\") \"AMS1117-3.3\") (field (name \"Manufacturer\") \"AMS\") \
(field (name \"LCSC\") \"C6186\")), whichever are known. without_part_number lists the parts with no number this maker goes by \
(part_number_is says which that is). \
parts: what a parts search said of each part, keyed by `mpn` or by `lcsc` or both (package, stock, library_type): a part of the board is \
found by either number, and the report's assembly then says which parts are \
not the package of their footprint (an SOT-23-5 ordered for an SOT-23), which are short of stock, and which package names it could not \
judge (cannot_tell). Package names understood: ";

const FAB_DESCRIPTION_MORE: &str = "; any other name (\"SMD\", \"Plugin,P=2.54mm\") says nothing, and is settled by footprint_file (a \
footprint drawn for that very part number, as a parts tool installs it: where it lies on the board's footprint pad for pad the part fits, \
fit_by_pads), by mpn (a footprint named for the manufacturer's part number fits), or by a person ([[accept]] rule = \"package\"). \
Everything from here to the end of this paragraph is for fab \"jlcpcb\" alone: rotation, origin and polarity are judged from JLCPCB's own \
footprints and say how JLCPCB reads a placement file; for any other maker assembly.rotation holds only a note saying they are NOT judged, \
no second placement file is written, and the file keeps KiCad's rotations (that maker's review or preview decides). With \
footprint_file the report also says, as warnings to check in the maker's placement preview (the placement file keeps KiCad's rotations \
and places): assembly.rotation.turned, the parts whose maker's footprint lies turned from KiCad's and by how much; assembly.origin_offset, \
the parts whose maker's footprint has its origin elsewhere than KiCad's (a pin header, a coin cell holder) and how far each one's place \
would move; and rotation.polarity_not_judged, the diodes and LEDs whose way round could not be told (KiCad numbers the cathode 1, a maker \
may number the anode 1: do not turn one on its pad numbers; give symbol_file, the maker's symbol library for the part, and it is judged by \
which pad is K and which A; the same for a polarised capacitor, a battery holder, a buzzer, by + and -). Where a turn or a move was \
judged, <board>-cpl-maker.csv is written too: the placement file with those written in for parts on the front (placement_for_maker: \
upload that one, not the plain file, as placement_to_upload at the top of the report says (verdict, ready, summary and placement_to_upload come first in the reply and in the saved file); its not_judged names the parts left as KiCad's because nothing was judged for them; unproven \
against the maker's preview, where a part that looks wrong is turned, that part alone). rotation.numbered_otherwise lists parts whose maker numbers the pads otherwise than KiCad's footprint (the turn stands; set the \
datasheet's pinout against both), rotation.polarity_reversed a part on the maker's own footprint wired the other way round from the \
maker's symbol, rotation.polarity_judged the parts whose way round was judged (each with on_board, where each end is on the board, as polarity_not_judged has it), without_maker_footprint_parts those nothing was looked at \
for (the lists are lines of the parts list; the summary counts parts). rotation.no_polarity_said: parts the intent says have no polarity \
([[accept]] rule = \"no_polarity\", at a reference or part number, with the reason: a piezo disc, a bidirectional TVS), told by their pads like any other part. A part of two ends whose pad 1 is seen to be the same end on the maker's footprint as on KiCad's takes [[accept]] rule = \"polarity_by_numbers\" \
(reason: what was seen, the + the maker's footprint prints by pad 1): it is then turned by its pad numbers and the turn written into the file to upload; without it such a part's row keeps KiCad's turn, \
and the summary says where its numbers ask a turn that is NOT written. One that changes nothing is in rotation.by_numbers_unused with why. These accepts and rule = \"package\" are read by fab_files alone: after adding one, call fab_files again, with no new placement. \
fit_by_name_pads_differ: footprints that fit by name while the maker's own footprint for the part lies off their pads. \
placement_for_maker.left_as_kicad lists the parts on the back with the turn and move judged for each and not written (turn_one_of where the turn is one of several). rotation.not_judged gives fits_at where the \
pads fit at several turns. Every part of two ends with a polarity whose way round is not judged is in polarity_not_judged, \
with or without a maker's footprint, each with on_board: which pad is its end toward the board's top, bottom, left or right, seen from \
the front (what to compare with the maker's preview and the mark on the part). lines[].pads, pegs and frames are the match's own \
working figures (the footprint as its library draws it; frames: its x and y axes as the placement file's, y up), not for reading a way \
round from. Paths in parts are taken from the board's folder unless whole. The board is not changed.";

fn fab_tool() -> Tool {
    let schema = json!({
        "type": "object",
        "properties": {
            "board": { "type": "string", "description": "Path to the .kicad_pcb." },
            "fab": { "type": "string", "description": "The board maker, for its columns and the part number it goes by: jlcpcb, pcbway, seeed; any other name (aisler-enig, eurocircuits, oshpark, a maker not listed) gets the neutral files and a note. Default: the intent file's maker, else none (neutral files); \"none\" for the neutral files whatever the intent names." },
            "out": { "type": "string", "description": "Where the files go (default <board>-fab beside the board)." },
            "parts": { "type": "array", "description": "What is known of the parts, one entry per part number, as a parts search gives them. Each entry needs `mpn` or `lcsc` (both where known): a part of the board is matched by whichever of its own numbers the entry has.", "items": { "type": "object", "properties": {
                "mpn": { "type": "string", "description": "The manufacturer's part number, as the part's MPN field has it. A footprint named for it fits." },
                "lcsc": { "type": "string", "description": "The part's LCSC number (JLCPCB's), as the part's LCSC field has it." },
                "package": { "type": "string", "description": "The package as the seller names it: SOT-23-5, 0603, TQFP-32(7x7)." },
                "stock": { "type": "number", "description": "How many the search's catalogue has: for a maker other than the one whose catalogue it is, only a reason to look the part up elsewhere (assembly.stock_is)." }, "library_type": { "type": "string", "description": "JLCPCB's tier, where the search gives one: basic and preferred (or promotional) carry no loading fee, extended does. Read for fab jlcpcb." },
                "footprint_file": { "type": "string", "description": "Path to a footprint drawn for this very part number (.kicad_mod; JLCPCB's own, as a parts tool installs it): settles a package name that says nothing, and for fab jlcpcb gives the rotation and origin warnings." },
                "symbol_file": { "type": "string", "description": "Path to JLCPCB's symbol library holding this part (.kicad_sym): which pad of a diode or LED it calls the cathode. Read for fab jlcpcb." } } } }
        },
        "required": ["board"],
        "as_job": true
    });
    Tool::new(FAB_TOOL, format!("{FAB_DESCRIPTION}{}{FAB_DESCRIPTION_MORE}{AS_JOB}", crate::assembly::UNDERSTOOD), object(schema)).with_annotations(ToolAnnotations::new().read_only(false).destructive(false))
}

const LOOKUP_TOOL: &str = "lookup_part";
const LOOKUP_DESCRIPTION: &str = "What KiCad's libraries say of a part, to write a netlist from the library and not from memory. kind symbol: for a \
`Library:Name` the symbol's pins (number, name, type, unit, other names), its description and the footprints it fits; for words \
(\"atmega328p tqfp\") the symbols whose name, description or keywords hold them all. kind footprint: for a `Library:Name` the pads (number, \
type, position, size, drill, and for a slot its two sizes, `slot`, along the pad's own x and y as `size` is; `slot_fault` where a slot runs out of its pad's copper, a fault of the footprint that check_placement refuses, with the mend where it is a plain one), its courtyard's box, where pad 1 is, which side it most likely opens on (a socket's mouth: what [[facing]] side \
wants; none for a part that stands upright, `upright`, or whose body only leans, `opening_too_slight`, which gives no direction: the datasheet says) and its keep-out areas, as it is drawn (y down: its top is the side of least y); for words the footprints whose names hold them. EVERY word must be found: search a part by its part number alone (\"TS-1187\", \
not \"SW_SPST TS-1187\"); when nothing holds every word, `near` lists what holds less, so a part named otherwise is told from one KiCad \
lacks. Give each part its symbol in the netlist as (libsource (lib ..) \
(part ..)) and each IC pin its name as (pinfunction ..): building a board from the netlist then checks every pin against the symbol and \
refuses a circuit that disagrees with it.";

fn lookup_tool() -> Tool {
    let schema = json!({
        "type": "object",
        "properties": {
            "kind": { "type": "string", "enum": ["symbol", "footprint"] },
            "query": { "type": "string", "description": "Library:Name for one part's pins or pads, or words to search by." },
            "project": { "type": "string", "description": "The project folder, for its own sym-lib-table and fp-lib-table (default: none, KiCad's own libraries)." }
        },
        "required": ["kind", "query"]
    });
    Tool::new(LOOKUP_TOOL, LOOKUP_DESCRIPTION, object(schema)).with_annotations(ToolAnnotations::new().read_only(true))
}

const GUIDE_TOOL: &str = "guide";
const GUIDE_DESCRIPTION: &str = "How to use Plumb. With no topic: the order of work (look up parts, write the netlist and the intent file, \
review, place and route, fab files) and the list of topics. With a topic (its key, or words of its heading): that part of the reference: \
the netlist a board is built from, the intent file's sections, the circuit review's rules and how a warning is accepted, the board review, \
board makers, the reports. Read the topic before writing a netlist or an intent file for the first time.";

fn guide_tool() -> Tool {
    let schema = json!({
        "type": "object",
        "properties": { "topic": { "type": "string", "description": "A topic's key or words of its heading (e.g. \"circuit review\", \"placing\"). Leave out for the order of work and the topics." } }
    });
    Tool::new(GUIDE_TOOL, GUIDE_DESCRIPTION, object(schema)).with_annotations(ToolAnnotations::new().read_only(true))
}

const REVIEW_TOOL: &str = "review_circuit";
const REVIEW_DESCRIPTION: &str = "Reviews a circuit (a KiCad netlist) against KiCad's symbols before any board is made: run it on every netlist \
before place_board. errors: the netlist contradicts the library (a pin number the symbol has not, a pin named as another pin is, a power \
input on no net); a build stops on these, so fix the netlist (lookup_part gives the symbol's pins). warnings: inputs left to float, \
open-drain outputs with nothing to pull them up, outputs tied together, and the usual parts missing round what is recognised (I2C \
pull-ups, 5.1k on each CC pin of a USB-C port, a crystal's load capacitors, a regulator's capacitors, a decoupling capacitor per IC, an \
LED's series resistor, a reset or enable pin left open); fix the circuit, or, where the warning is meant, add [[accept]] \
rule, at, reason to the intent file and it is listed as accepted. recognised: what was looked for and found in order. not_checked: parts \
whose symbol was not named or not found, and a chip whose symbol types no pin as power (a maker's symbol with every pin unspecified: its decoupling was not looked at); names_not_compared: pins given by number only (the symbol has such a pin; which pin it is was \
not set against anything), and pins the circuit names that the symbol leaves unnamed; pins_on_no_net: a symbol's pins the netlist leaves out, taken as unused; name each part's symbol as (libsource (lib ..) (part ..)) and each IC pin as (pinfunction ..) so \
they are checked. Symbols are found as KiCad would find them: the stock libraries, and a sym-lib-table in the netlist's own folder (a maker's symbols a \
parts tool installed there are checked like any other). It does not know datasheets: whether a value is right is not judged.";

fn review_tool() -> Tool {
    let schema = json!({
        "type": "object",
        "properties": {
            "circuit": { "type": "string", "description": "Path to the netlist (.net, KiCad's s-expression kind)." },
            "intent": { "type": "string", "description": "Path to the intent file, for its [[accept]] entries. Default: <circuit>.intent.toml beside the netlist if there is one." }
        },
        "as_text": true
    });
    Tool::new(REVIEW_TOOL, format!("{REVIEW_DESCRIPTION}{AS_TEXT}"), object(schema)).with_annotations(ToolAnnotations::new().read_only(true))
}

const PROBE_TOOL: &str = "probe_copper";

const PROBE_DESCRIPTION: &str = "Ask whether tracks and vias you propose would be legal on a KiCad board (.kicad_pcb), before anything is written: \
they are drawn on a copy, the pours refilled, and KiCad's DRC compared with the board's as it stands. Returns legal (they add no violation), \
new_violations (type, description, where), and the unconnected count before and after. With apply true a legal set is then drawn on the board \
itself; an illegal one is never written. For the one connection a routing run left (its report's gaps say which pads): draw the link, and \
the same judge as every routed track decides. Coordinates are mm in the board's own frame, as in the reports.";

fn probe_tool() -> Tool {
    let schema = json!({
        "type": "object",
        "properties": {
            "board": { "type": "string", "description": "Path to the .kicad_pcb." },
            "tracks": { "type": "array", "description": "Straight tracks to try.", "items": { "type": "object", "properties": {
                "net": { "type": "string" }, "layer": { "type": "string", "description": "F.Cu, B.Cu, In1.Cu, ..." },
                "from": { "type": "array", "items": { "type": "number" } }, "to": { "type": "array", "items": { "type": "number" } }, "width": { "type": "number" } },
                "required": ["net", "layer", "from", "to", "width"] } },
            "vias": { "type": "array", "description": "Through vias to try.", "items": { "type": "object", "properties": {
                "net": { "type": "string" }, "at": { "type": "array", "items": { "type": "number" } }, "diameter": { "type": "number" }, "drill": { "type": "number" } },
                "required": ["net", "at", "diameter", "drill"] } },
            "apply": { "type": "boolean", "description": "Draw them on the board if they are legal (default false: only say)." }
        },
        "required": ["board"],
        "as_job": true
    });
    Tool::new(PROBE_TOOL, format!("{PROBE_DESCRIPTION}{AS_JOB}"), object(schema)).with_annotations(ToolAnnotations::new().read_only(false).destructive(false))
}

fn tool() -> Tool {
    let schema = json!({
        "type": "object",
        "properties": {
            "board": { "type": "string", "description": "Path to the .kicad_pcb file; its .kicad_pro and .kicad_dru beside it are read." },
            "options": { "type": "array", "items": { "type": "string" }, "description": "Router options, e.g. [\"--tries\", \"21\"] for the best of 21 settings, [\"--priority\", \"USB_D+,USB_D-\"]." },
            "allow_unread_rules": { "type": "boolean", "description": "Route even if some custom rules cannot be followed (they are then ignored). Default false." },
            "intent": { "type": "string", "description": "Path to the intent file for the review (currents, decoupling distance, rails). Default: <board>.intent.toml beside the board if there is one." },
            "fab": { "type": "string", "description": "Board maker whose published limits become a floor on the rules: jlcpcb, pcbway, oshpark, aisler-hasl, aisler-enig, eurocircuits, seeed (or [fab] maker in the intent file; no maker is assumed: leave it out for none; a maker with no preset here is given by its own published minimums in the intent file's [limits])." }
        },
        "required": ["board"],
        "as_job": true, "as_pictures": true
    });
    Tool::new(TOOL, format!("{DESCRIPTION}{AS_JOB}{AS_PICTURES}"), object(schema)).with_annotations(ToolAnnotations::new().read_only(false).destructive(true))
}

/// The tools, in the order of work.
fn tools() -> Vec<Tool> {
    vec![guide_tool(), lookup_tool(), review_tool(), check_tool(), place_tool(), tool(), job_tool(), probe_tool(), fab_tool()]
}

impl ServerHandler for Router {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("plumb", env!("CARGO_PKG_VERSION")))
            .with_instructions(crate::guide::workflow())
    }

    fn list_tools(&self, _request: Option<PaginatedRequestParams>, _context: RequestContext<RoleServer>) -> impl Future<Output = Result<ListToolsResult, ErrorData>> + Send + '_ {
        std::future::ready(Ok(ListToolsResult::with_all_items(tools())))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        tools().into_iter().find(|t| t.name == name)
    }

    async fn call_tool(&self, request: CallToolRequestParams, _context: RequestContext<RoleServer>) -> Result<CallToolResponse, ErrorData> {
        let args = request.arguments.unwrap_or_default();
        let name = request.name.to_string();
        Ok(match call(&name, &args).await {
            Ok(result) => result,
            // (said as the tool's own result: a client shows that to the agent, and hides a protocol error)
            Err(why) => CallToolResult::error(vec![ContentBlock::text(why)]),
        }
        .into())
    }
}

fn text<'a>(args: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str).filter(|s| !s.trim().is_empty())
}

/// What a call works on: the path under `key`, or, where the circuit came as
/// text (`netlist` with `name`), the file it is written to first.
fn input(args: &Map<String, Value>, key: &str, what: &str) -> Result<PathBuf, String> {
    let Some(netlist) = text(args, "netlist") else {
        return text(args, key).map(PathBuf::from).ok_or(format!("{key} ({what}) is required, or the circuit as text in `netlist` with `name`"));
    };
    if text(args, key).is_some() {
        return Err(format!("give {key} (a path) or netlist (the text), not both"));
    }
    let name = text(args, "name").ok_or("name is required with netlist: the board's name, which its files take")?;
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err(format!("name {name:?}: letters, digits, dashes and underscores only (it names the files)"));
    }
    let folder = match text(args, "folder") {
        Some(f) => PathBuf::from(f),
        None => {
            let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).ok_or("no home folder to put the project in: give `folder`")?;
            PathBuf::from(home).join("plumb-boards").join(name)
        }
    };
    std::fs::create_dir_all(&folder).map_err(|e| format!("cannot make {}: {e}", folder.display()))?;
    let path = folder.join(format!("{name}.net"));
    std::fs::write(&path, netlist).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(path)
}

/// The intent file a call names: the path under `intent`, or `intent_text`
/// written beside the input as <name>.intent.toml (where every command looks
/// for it when none is named).
fn intent(args: &Map<String, Value>, input: &Path) -> Result<Option<PathBuf>, String> {
    let named = text(args, "intent").or_else(|| text(args, "constraints")).map(PathBuf::from);
    let Some(body) = text(args, "intent_text") else { return Ok(named) };
    if named.is_some() {
        return Err("give intent (a path) or intent_text (the text), not both".into());
    }
    let path = input.with_extension("intent.toml");
    std::fs::write(&path, body).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(Some(path))
}

/// The work folder of a board: `.plumb/<name>` beside it.
fn work_folder(board: &Path) -> PathBuf {
    let stem = board.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    board.parent().map(|d| d.to_path_buf()).unwrap_or_default().join(".plumb").join(stem)
}

/// One tool call: its result, or why it could not be made.
async fn call(name: &str, args: &Map<String, Value>) -> Result<CallToolResult, String> {
    let wait = args.get("wait").and_then(Value::as_u64).unwrap_or(WAIT);
    let pictures = args.get("pictures").and_then(Value::as_bool).unwrap_or(true);
    let flag = |extra: &mut Vec<String>, key: &str, option: &str| {
        if let Some(v) = args.get(key).filter(|v| v.is_string() || v.is_u64()) {
            extra.extend([option.to_string(), v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string())]);
        }
    };
    match name {
        GUIDE_TOOL => Ok(match crate::guide::answer(text(args, "topic")) {
            Ok(text) => CallToolResult::success(vec![ContentBlock::text(text)]),
            Err(e) => CallToolResult::error(vec![ContentBlock::text(e)]),
        }),
        REVIEW_TOOL => {
            let circuit = input(args, "circuit", "a path to a netlist")?;
            let intent = intent(args, &circuit)?;
            Ok(match crate::audit::review_file(&circuit, intent.as_deref()) {
                Ok(a) => reply(&a.json(), false),
                Err(e) => CallToolResult::error(vec![ContentBlock::text(e)]),
            })
        }
        LOOKUP_TOOL => {
            let word = |key: &str| text(args, key).unwrap_or("").to_string();
            Ok(match crate::lookup::answer(&word("kind"), &word("query"), &PathBuf::from(word("project"))) {
                Ok(v) => reply(&v, false),
                Err(e) => CallToolResult::error(vec![ContentBlock::text(e)]),
            })
        }
        JOB_TOOL => {
            let id = text(args, "job").ok_or("job (the id a call gave) is required")?;
            let job = jobs::load(id).ok_or(format!("no job {id}: an id is what a call that answered \"running\" gave as `job`"))?;
            if args.get("cancel").and_then(Value::as_bool).unwrap_or(false) && jobs::state(&job) == jobs::State::Running {
                jobs::cancel(&job)?;
            }
            let job = jobs::wait(id, wait).await.unwrap_or(job);
            Ok(job_result(&job))
        }
        PROBE_TOOL => {
            let board = PathBuf::from(text(args, "board").ok_or("board (a path to a .kicad_pcb) is required")?);
            // the proposed copper as the items file `plumb probe` takes, in the board's work folder
            let items = work_folder(&board).join("probe-items.json");
            let body = json!({ "tracks": args.get("tracks").cloned().unwrap_or(json!([])), "vias": args.get("vias").cloned().unwrap_or(json!([])) });
            std::fs::create_dir_all(work_folder(&board)).and_then(|_| std::fs::write(&items, body.to_string())).map_err(|e| format!("cannot write {}: {e}", items.display()))?;
            let mut extra = vec![items.display().to_string()];
            if args.get("apply").and_then(Value::as_bool).unwrap_or(false) {
                extra.push("--apply".into());
            }
            Ok(run_command("probe", &board, &board, "probe.json", extra, wait, false).await)
        }
        FAB_TOOL => {
            let board = PathBuf::from(text(args, "board").ok_or("board (a path to a .kicad_pcb) is required")?);
            let mut extra: Vec<String> = Vec::new();
            flag(&mut extra, "fab", "--fab");
            flag(&mut extra, "out", "--out");
            // what is known of the parts, as the file `plumb fab --parts` takes, in the board's work folder
            if let Some(parts) = args.get("parts").filter(|p| p.is_array()) {
                let file = work_folder(&board).join("parts.json");
                std::fs::create_dir_all(work_folder(&board)).and_then(|_| std::fs::write(&file, parts.to_string())).map_err(|e| format!("cannot write {}: {e}", file.display()))?;
                extra.extend(["--parts".to_string(), file.display().to_string()]);
            }
            Ok(run_command("fab", &board, &board, "fab.json", extra, wait, false).await)
        }
        PLACE_TOOL | CHECK_TOOL => {
            let from = input(args, "board", "a path to a .net, .kicad_sch or .kicad_pcb")?;
            let mut extra: Vec<String> = Vec::new();
            if let Some(i) = intent(args, &from)? {
                extra.extend(["--intent".to_string(), i.display().to_string()]);
            }
            flag(&mut extra, "fab", "--fab");
            // the board written, which the report sits beside: `out` when given
            let mut board = from.with_extension("kicad_pcb");
            if let Some(o) = text(args, "out") {
                extra.extend(["--out".to_string(), o.to_string()]);
                board = PathBuf::from(o);
            }
            if name == CHECK_TOOL {
                extra.push("--check".into());
                return Ok(run_command("place", &from, &board, "check.json", extra, wait, false).await);
            }
            for (key, option) in [("rounds", "--rounds"), ("time", "--time"), ("budget", "--budget"), ("tries", "--tries")] {
                flag(&mut extra, key, option);
            }
            Ok(run_command("place", &from, &board, "place.json", extra, wait, pictures).await)
        }
        TOOL => {
            let board = PathBuf::from(text(args, "board").ok_or("board (a path to a .kicad_pcb) is required")?);
            let mut options: Vec<String> = args.get("options").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default();
            if args.get("allow_unread_rules").and_then(Value::as_bool).unwrap_or(false) {
                options.push("--allow-unread-rules".into());
            }
            flag(&mut options, "intent", "--intent");
            flag(&mut options, "fab", "--fab");
            Ok(run_command("route", &board, &board, "route.json", options, wait, pictures).await)
        }
        _ => Err(format!("unknown tool {name}")),
    }
}

/// Run `plumb <command> <input> --report <board>.<suffix> options` as a job on
/// `board` (the board the command writes or reads) and return its report if
/// it ends within `wait` seconds, else how the job stands.
async fn run_command(command: &str, input: &Path, board: &Path, suffix: &str, options: Vec<String>, wait: u64, pictures: bool) -> CallToolResult {
    let failed = |why: String| CallToolResult::error(vec![ContentBlock::text(why)]);
    let called = if suffix == "check.json" { "check" } else { command };
    // a job running on this board already: the same command is this call made again (a client
    // that gave up waiting and tried once more), so it is given that job; another command waits its turn
    if let Some(running) = jobs::running_on(board) {
        if running.command != called {
            return failed(format!(
                "{} has a job running ({}, {} s so far): wait for it with job_status job {:?}, or stop it with cancel, then call again",
                board.display(),
                running.command,
                jobs::elapsed(&running),
                running.id
            ));
        }
        let job = jobs::wait(&running.id, wait).await.unwrap_or(running);
        return job_result(&job);
    }
    let stem = board.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let report = board.parent().map(|d| d.join(format!("{stem}.{suffix}"))).unwrap_or_else(|| PathBuf::from(format!("{stem}.{suffix}")));
    let job = match jobs::start(command, called, input, board, &report, &options, pictures) {
        Ok(j) => j,
        Err(e) => return failed(e),
    };
    let job = jobs::wait(&job.id, wait).await.unwrap_or(job);
    job_result(&job)
}

/// What a call says of a job: running, with what it last said; or, ended, its
/// report (as an error where the command failed to run at all), with the
/// pictures the report names.
fn job_result(job: &jobs::Job) -> CallToolResult {
    let failed = |why: String| CallToolResult::error(vec![ContentBlock::text(why)]);
    let code = match jobs::state(job) {
        jobs::State::Running => {
            return reply(
                &json!({
                    "job": job.id, "state": "running", "command": job.command, "board": job.board.display().to_string(),
                    "elapsed_s": jobs::elapsed(job), "progress": jobs::progress(job, 8),
                    "next": "call job_status with this job (it waits `wait` seconds, default 30); the report is its result once the job has ended"
                }),
                false,
            );
        }
        jobs::State::Ended(code) => code,
    };
    if job.cancelled {
        return failed(format!("job {} was cancelled after {} s", job.id, jobs::elapsed(job)));
    }
    let said = jobs::said(job, 20);
    if code == Some(2) {
        return failed(said.last().cloned().unwrap_or_else(|| "bad arguments".into()));
    }
    let Some(value) = jobs::report(job) else {
        return failed(format!("plumb {} ended{} without a report; its last lines:\n{}", job.command, code.map(|c| format!(" (exit {c})")).unwrap_or_default(), said.join("\n")));
    };
    let shown = if job.pictures { pictures(&value) } else { Vec::new() };
    let mut result = reply(&value, code == Some(4));
    result.content.extend(shown);
    result
}

/// A report as a call's result: one block of text, the report as JSON with its
/// verdict and summary first (`cli::report_text`). Nothing goes in the result's
/// structured field: a JSON object there has no order a client must keep, and
/// the clients seen showed it with its keys sorted, the verdict last (round 13
/// of the agent runs, 2026-12-09).
fn reply(value: &Value, error: bool) -> CallToolResult {
    let text = vec![ContentBlock::text(crate::cli::report_text(value, false))];
    if error { CallToolResult::error(text) } else { CallToolResult::success(text) }
}

/// The pictures a report names (`picture...` and `schematic_picture` under any
/// `files`), as images: each with a line saying which it is.
fn pictures(report: &Value) -> Vec<ContentBlock> {
    fn find(v: &Value, out: &mut Vec<(String, String)>) {
        match v {
            Value::Object(m) => {
                for (k, x) in m {
                    match x {
                        Value::String(path) if k.contains("picture") => out.push((k.clone(), path.clone())),
                        _ => find(x, out),
                    }
                }
            }
            Value::Array(a) => a.iter().for_each(|x| find(x, out)),
            _ => {}
        }
    }
    let mut named: Vec<(String, String)> = Vec::new();
    find(report, &mut named);
    named.sort();
    named.dedup_by(|a, b| a.1 == b.1);
    let mut out = Vec::new();
    for (key, path) in named {
        // (a picture too big to be worth its place in an agent's context is left as its path)
        let Ok(bytes) = std::fs::read(&path) else { continue };
        if bytes.len() > 3_000_000 || !path.ends_with(".png") {
            continue;
        }
        out.push(ContentBlock::text(format!("{key}: {path}")));
        out.push(ContentBlock::image(base64::engine::general_purpose::STANDARD.encode(&bytes), "image/png"));
    }
    out
}

/// Serve on stdio until the client goes away; returns the exit status.
pub fn serve() -> i32 {
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("plumb mcp: {e}");
            return 4;
        }
    };
    jobs::tidy(30);
    rt.block_on(async {
        match Router.serve(rmcp::transport::stdio()).await {
            Ok(running) => match running.waiting().await {
                Ok(_) => 0,
                Err(e) => {
                    eprintln!("plumb mcp: {e}");
                    4
                }
            },
            Err(e) => {
                eprintln!("plumb mcp: {e}");
                4
            }
        }
    })
}
