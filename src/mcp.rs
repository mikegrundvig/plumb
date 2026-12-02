//! `plumb mcp`: an MCP server on stdio, so an agent building boards
//! can place and route one and read why anything is missing. Two tools,
//! `place_board` and `route_board`, each running the command of that name
//! (a child process, so nothing it prints reaches the protocol stream) and
//! returning its report.

use rmcp::model::{CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation, ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool, ToolAnnotations};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt};
use serde_json::{json, Value};
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;

const TOOL: &str = "route_board";

const DESCRIPTION: &str = "Route a KiCad board (.kicad_pcb) in place with plumb, then judge it with KiCad's own DRC. \
The board's project and custom rule files beside it are followed; a rule the router cannot follow stops the job \
(verdict \"refused\", nothing changed, the rules named in refused_rules). Returns a report: verdict \
(\"complete\", \"not complete\", \"refused\", \"error\"), summary, router.gaps (each missing connection: the pads on \
each side, cause \"placement\" = no way through even with nothing else routed, so parts must move or a layer be \
added, \"congestion\" = other nets hold the way, named in `through`, with the place), drc (KiCad's violations and \
unconnected items with positions in mm), pours_split, and review (what a person checking the board would look at that the DRC does not: \\
vias in pads, decoupling distance, track width for current, plane cuts, exposed-pad vias, pairs, sharp corners, KiCad's warnings). \\
The unrouted board is kept (files.unrouted).";

const PLACE_TOOL: &str = "place_board";

const PLACE_DESCRIPTION: &str = "Place and route a board: from a circuit (a KiCad netlist .net, or a schematic .kicad_sch; the board is \
built first with KiCad's stock footprints, beside it or at `out`) or from a KiCad board (.kicad_pcb with its footprints). Parts move as the \
intent file allows (TOML, default <name>.intent.toml beside the input): [board] width, height, shrink, step, min_width, min_height, layers, \
tabs_fixed; [[fixed]] parts; [[corner]] parts (kept their distance from the two nearest edges: mounting holes); [[edge]] side and parts (slide \
along that edge); [[facing]] parts and side (that side of each part, as drawn in its footprint, faces out on whichever edge suits: a connector's \
mouth, a battery clip's opening); [[group]] parts; [[back]] parts (on the back: a built board gets them there; parts on opposite sides may overlap, not over \
each other's holes); [[near]] part, to (a pad like U2.5), within mm; [[rotations]] parts, allow; [[current]] nets, \
amps; [[pour]] and [[netclass]] for a built board; [fab] maker. The search anneals many placements without routing, routes the best, and \
shrinks the outline if asked, within `time` seconds. Returns a report: verdict, size, sizes tried, where each part went, the routing report \
(gaps say why anything is missing, and which part to move), a review, and notes (what setup changed from the intent). Verdict \"illegal\" with \
blockers, before any search, when no placement can work (pads no track of their class can leave, held parts whose courtyards overlap). \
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
            "time": { "type": "integer", "description": "The search's time budget in seconds (default 300; 0: none). When it runs out the best so far is placed and routed, and search.stopped in the report says so." },
            "fab": { "type": "string", "description": "Board maker whose published limits become a floor on the rules: jlcpcb, pcbway, oshpark, aisler-hasl, aisler-enig, eurocircuits (or [fab] maker in the intent file)." }
        },
        "required": ["board"]
    });
    let Value::Object(schema) = schema else { unreachable!() };
    Tool::new(PLACE_TOOL, PLACE_DESCRIPTION, Arc::new(schema)).with_annotations(ToolAnnotations::new().read_only(false).destructive(true))
}

fn tool() -> Tool {
    let schema = json!({
        "type": "object",
        "properties": {
            "board": { "type": "string", "description": "Path to the .kicad_pcb file; its .kicad_pro and .kicad_dru beside it are read." },
            "options": { "type": "array", "items": { "type": "string" }, "description": "Router options, e.g. [\"--tries\", \"21\"] for the best of 21 settings, [\"--priority\", \"USB_D+,USB_D-\"]." },
            "allow_unread_rules": { "type": "boolean", "description": "Route even if some custom rules cannot be followed (they are then ignored). Default false." },
            "intent": { "type": "string", "description": "Path to the intent file for the review (currents, decoupling distance, rails). Default: <board>.intent.toml beside the board if there is one." },
            "fab": { "type": "string", "description": "Board maker whose published limits become a floor on the rules: jlcpcb, pcbway, oshpark, aisler-hasl, aisler-enig, eurocircuits (or [fab] maker in the intent file)." }
        },
        "required": ["board"]
    });
    let Value::Object(schema) = schema else { unreachable!() };
    Tool::new(TOOL, DESCRIPTION, Arc::new(schema)).with_annotations(ToolAnnotations::new().read_only(false).destructive(true))
}

impl ServerHandler for Router {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("plumb", env!("CARGO_PKG_VERSION")))
            .with_instructions("Routes KiCad boards and says why any connection is missing. Needs KiCad installed (its Python and kicad-cli).")
    }

    fn list_tools(&self, _request: Option<PaginatedRequestParams>, _context: RequestContext<RoleServer>) -> impl Future<Output = Result<ListToolsResult, ErrorData>> + Send + '_ {
        std::future::ready(Ok(ListToolsResult::with_all_items(vec![tool(), place_tool()])))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        match name {
            TOOL => Some(tool()),
            PLACE_TOOL => Some(place_tool()),
            _ => None,
        }
    }

    async fn call_tool(&self, request: CallToolRequestParams, _context: RequestContext<RoleServer>) -> Result<CallToolResponse, ErrorData> {
        let args = request.arguments.unwrap_or_default();
        if request.name == PLACE_TOOL {
            let Some(board) = args.get("board").and_then(Value::as_str).map(PathBuf::from) else {
                return Err(ErrorData::invalid_params("board (a path to a .net, .kicad_sch or .kicad_pcb) is required", None));
            };
            let mut extra: Vec<String> = Vec::new();
            if let Some(c) = args.get("intent").or_else(|| args.get("constraints")).and_then(Value::as_str) {
                extra.extend(["--intent".to_string(), c.to_string()]);
            }
            if let Some(r) = args.get("rounds").and_then(Value::as_u64) {
                extra.extend(["--rounds".to_string(), r.to_string()]);
            }
            if let Some(m) = args.get("fab").and_then(Value::as_str) {
                extra.extend(["--fab".to_string(), m.to_string()]);
            }
            if let Some(t) = args.get("time").and_then(Value::as_u64) {
                extra.extend(["--time".to_string(), t.to_string()]);
            }
            // the report sits beside the board written: `out` when given
            let mut named = board.clone();
            if let Some(o) = args.get("out").and_then(Value::as_str) {
                extra.extend(["--out".to_string(), o.to_string()]);
                named = PathBuf::from(o);
            }
            if let Some(t) = args.get("tries").and_then(Value::as_u64) {
                extra.extend(["--tries".to_string(), t.to_string()]);
            }
            return Ok(run_command("place", board, &named, "place.json", extra).await.into());
        }
        if request.name != TOOL {
            return Err(ErrorData::invalid_params(format!("unknown tool {}", request.name), None));
        }
        let Some(board) = args.get("board").and_then(Value::as_str).map(PathBuf::from) else {
            return Err(ErrorData::invalid_params("board (a path to a .kicad_pcb) is required", None));
        };
        let options: Vec<String> = args.get("options").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default();
        let allow = args.get("allow_unread_rules").and_then(Value::as_bool).unwrap_or(false);
        let mut options = options;
        if let Some(i) = args.get("intent").and_then(Value::as_str) {
            options.extend(["--intent".to_string(), i.to_string()]);
        }
        if let Some(m) = args.get("fab").and_then(Value::as_str) {
            options.extend(["--fab".to_string(), m.to_string()]);
        }
        Ok(route_board(board, options, allow).await.into())
    }
}

async fn route_board(board: PathBuf, mut options: Vec<String>, allow: bool) -> CallToolResult {
    if allow {
        options.push("--allow-unread-rules".into());
    }
    run_command("route", board.clone(), &board, "route.json", options).await
}

/// Run `plumb <command> board --report <named>.<suffix> options` and
/// return its report; `named` is the board the command writes or reads.
async fn run_command(command: &str, board: PathBuf, named: &std::path::Path, suffix: &str, options: Vec<String>) -> CallToolResult {
    let failed = |why: String| CallToolResult::error(vec![ContentBlock::text(why)]);
    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(e) => return failed(format!("cannot find the plumb binary: {e}")),
    };
    let stem = named.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let report = named.parent().map(|d| d.join(format!("{stem}.{suffix}"))).unwrap_or_else(|| PathBuf::from(format!("{stem}.{suffix}")));
    let mut cmd = tokio::process::Command::new(exe);
    cmd.arg(command).arg(&board).arg("--report").arg(&report).args(&options);
    let out = match cmd.output().await {
        Ok(o) => o,
        Err(e) => return failed(format!("cannot run plumb: {e}")),
    };
    let code = out.status.code().unwrap_or(-1);
    if code == 2 {
        return failed(String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or("bad arguments").to_string());
    }
    let value: Value = match std::fs::read_to_string(&report).map_err(|e| e.to_string()).and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string())) {
        Ok(v) => v,
        Err(e) => {
            let tail: Vec<&str> = std::str::from_utf8(&out.stderr).unwrap_or("").lines().rev().take(20).collect();
            return failed(format!("plumb exited {code} without a report ({e}); its last lines:\n{}", tail.into_iter().rev().collect::<Vec<_>>().join("\n")));
        }
    };
    if code == 4 {
        CallToolResult::structured_error(value)
    } else {
        CallToolResult::structured(value)
    }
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
