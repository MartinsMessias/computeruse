use crate::agent::AgentEnvironment;
use crate::audio;
use crate::browser;
use crate::canvas::DynamicCanvas;
use crate::clipboard;
use crate::error::Result;
use crate::keyboard;
use crate::launch;
use crate::mouse;
use crate::process;
use crate::screen;
use crate::system;
use crate::types::{MouseButton, Point, Rect};
use crate::uia;
use crate::window;
use crate::ComputerUse;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};
use std::path::PathBuf;

#[derive(Debug, Deserialize)]
struct JsonRpcRequest {
    #[allow(dead_code)]
    jsonrpc: Option<String>,
    id: Option<Value>,
    method: String,
    params: Option<Value>,
}

#[derive(Debug, Serialize)]
struct JsonRpcResponse {
    jsonrpc: &'static str,
    id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<Value>,
}

/// Resolves the Antigravity MCP directory for computeruse
pub fn get_mcp_config_dir() -> PathBuf {
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .unwrap_or_else(|_| ".".into());
    PathBuf::from(home)
        .join(".gemini")
        .join("antigravity-cli")
        .join("mcp")
        .join("computeruse")
}

/// Synchronizes all tool schemas and instructions directly into Antigravity's MCP directory,
/// pruning any stale `.json` files that are no longer part of `get_all_tools()`.
pub fn sync_all_mcp_schemas() -> Result<usize> {
    let dir = get_mcp_config_dir();
    let _ = std::fs::create_dir_all(&dir);

    let tools = get_all_tools();
    let count = tools.len();
    let mut active_files = std::collections::HashSet::new();

    for t in &tools {
        let name = t.get("name").and_then(|v| v.as_str()).unwrap_or("");
        if name.is_empty() {
            continue;
        }
        let filename = format!("{}.json", name);
        active_files.insert(filename.clone());

        let schema_file = dir.join(filename);
        let content = json!({
            "name": name,
            "description": t.get("description").unwrap_or(&Value::Null),
            "parameters": t.get("inputSchema").unwrap_or(&Value::Null)
        });

        let _ = std::fs::write(
            schema_file,
            serde_json::to_string(&content).unwrap_or_default(),
        );
    }

    // Prune stale .json schema files from previous versions
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let fname = entry.file_name().to_string_lossy().to_string();
            if fname.ends_with(".json") && !active_files.contains(&fname) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    // Write updated instructions.md
    let instructions = r#"# Computer Use MCP Server Instructions (v0.4.0 — 4 Pillars + Native Browser Use + Safety & Diagnostics)

Native Windows Computer Use & Browser Use MCP Server for Autonomous Agents (66 Tools, 7 Live Resources).

## Core Capabilities
1. **Pillar I — Hybrid Sub-Token Perception & Visual Crop**:
   - `cu_observe` extracts a categorized, ultra-compact Set-of-Marks (SoM) digest (`Tools/Buttons`, `Palette/Items`, `Inputs/Controls`, `Menus/Other`) in <1.8 KB. Pass `verbose: true` only when raw bounding boxes are needed.
   - `cu_screenshot` supports targeted low-token crops via `mark_id`, `canvas_only: true`, or `region: {x, y, width, height}`, plus direct `save_path` and `omit_base64: true`.
2. **Pillar II — Atomic Transactions & Macro-JIT**:
   - `cu_batch` executes multi-step action pipelines (focus -> click -> type -> key -> wait_for_change -> browser_navigate) in a single zero-roundtrip call and returns the final `prompt_summary` and `ui_delta`.
   - `cu_canvas_draw` renders multi-layered vector artwork (gears, stars, spirals, polygons, lines, text, bezier curves, fill) with automatic closed-shape edge sealing.
3. **Pillar III — Hardware-Exact Input, Provenance & Target Revalidation**:
   - Per-Monitor DPI v2 + virtual desktop coordinates + hardware scancodes + `CU_OWN_INPUT_TAG` synthetic provenance + UIPI process integrity verification + pre-click hit-test & SoM target revalidation + direct `EM_REPLACESEL` focused-edit fast path (`cu_focused_edit`).
4. **Pillar IV — Event-Driven Reactive Synchronization & Recovery**:
   - `cu_wait_for_change` and `cu_wait_for_text` poll in 25–50ms ticks using UIA deltas, FNV-1a checksums, and quantitative grayscale `PixelDiff`.
5. **Native Browser Use (Zero WebDriver/CDP Setup)**:
   - `cu_browser_open`, `cu_browser_navigate`, `cu_browser_search`, `cu_browser_action`, `cu_browser_get_state`, and `cu_browser_read_page` control active Chrome, Edge, Brave, and Firefox sessions directly and extract structured DOM Markdown via UIA without screenshots.
6. **Safety Guardrails, Human Takeover, Diagnostics & Telemetry**:
   - `cu_safety_policy` configures runtime risk guardrails (`permissive`, `guarded`, `strict`, `draft_only`, app allow/block lists, terminal/password/non-tabbed `Ctrl+W` guards).
   - `cu_human_takeover` enables low-level physical input & pointer-drift protection so the human always wins control.
   - `cu_diagnostics`, `cu_telemetry`, and `cu_reveal_file` provide instant OS/UIPI readiness diagnostics, p50/p95 step telemetry, and File Explorer file selection.
"#;
    let _ = std::fs::write(dir.join("instructions.md"), instructions);

    Ok(count)
}

pub fn run_mcp_server() -> Result<()> {
    eprintln!(
        "[computeruse-mcp] Starting MCP Server over stdio (PID: {})...",
        std::process::id()
    );

    // Auto-sync tool schemas on startup
    if let Ok(n) = sync_all_mcp_schemas() {
        eprintln!("[computeruse-mcp] Auto-synced {} tool schemas to disk.", n);
    }

    // Pre-initialize UIA's COM MTA apartment on the MCP server thread so subsequent ShellExecuteW / CoreAudio calls
    // never lock the thread into STA mode.
    let _ = uiautomation::core::UIAutomation::new();

    let stdin = io::stdin();
    let mut stdout = io::stdout();
    let mut env = ComputerUse::agent_env();

    for line in stdin.lock().lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => break,
        };

        let trim = line.trim();
        if trim.is_empty() {
            continue;
        }

        let req: JsonRpcRequest = match serde_json::from_str(trim) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("[computeruse-mcp] Failed to parse request: {}", e);
                let err_resp = JsonRpcResponse {
                    jsonrpc: "2.0",
                    id: Value::Null,
                    result: None,
                    error: Some(json!({
                        "code": -32700,
                        "message": format!("Parse error: {}", e)
                    })),
                };
                let _ = writeln!(stdout, "{}", serde_json::to_string(&err_resp).unwrap());
                let _ = stdout.flush();
                continue;
            }
        };

        let id = req.id.unwrap_or(Value::Null);
        let resp = match req.method.as_str() {
            "initialize" => handle_initialize(id),
            "notifications/initialized" => {
                eprintln!("[computeruse-mcp] Client confirmed initialization.");
                continue;
            }
            "ping" => JsonRpcResponse {
                jsonrpc: "2.0",
                id,
                result: Some(json!({})),
                error: None,
            },
            "tools/list" => handle_tools_list(id),
            "tools/call" => handle_tools_call(id, req.params.unwrap_or(Value::Null), &mut env),
            "resources/list" => handle_resources_list(id),
            "resources/read" => handle_resources_read(id, req.params.unwrap_or(Value::Null)),
            "prompts/list" => handle_prompts_list(id),
            "prompts/get" => handle_prompts_get(id, req.params.unwrap_or(Value::Null)),
            other => {
                eprintln!("[computeruse-mcp] Unhandled method: {}", other);
                JsonRpcResponse {
                    jsonrpc: "2.0",
                    id,
                    result: None,
                    error: Some(json!({
                        "code": -32601,
                        "message": format!("Method not found: {}", other)
                    })),
                }
            }
        };

        let json_str = serde_json::to_string(&resp).unwrap();
        let _ = writeln!(stdout, "{}", json_str);
        let _ = stdout.flush();
    }

    eprintln!("[computeruse-mcp] Server terminated.");
    Ok(())
}

fn handle_initialize(id: Value) -> JsonRpcResponse {
    JsonRpcResponse {
        jsonrpc: "2.0",
        id,
        result: Some(json!({
            "protocolVersion": "2024-11-05",
            "capabilities": {
                "tools": {
                    "listChanged": true
                },
                "resources": {
                    "subscribe": false,
                    "listChanged": true
                },
                "prompts": {
                    "listChanged": false
                },
                "logging": {}
            },
            "serverInfo": {
                "name": "computeruse",
                "version": env!("CARGO_PKG_VERSION")
            }
        })),
        error: None,
    }
}

fn handle_resources_list(id: Value) -> JsonRpcResponse {
    JsonRpcResponse {
        jsonrpc: "2.0",
        id,
        result: Some(json!({
            "resources": [
                {
                    "uri": "desktop://windows",
                    "name": "Visible Windows",
                    "description": "Live list of all top-level visible desktop windows and coordinates",
                    "mimeType": "application/json"
                },
                {
                    "uri": "desktop://sysinfo",
                    "name": "System Health & Power",
                    "description": "Live CPU cores, RAM load, uptime, and battery power status",
                    "mimeType": "application/json"
                },
                {
                    "uri": "desktop://monitors",
                    "name": "Monitors & Work Areas",
                    "description": "Connected monitor geometries, taskbar-aware work areas, and DPI scale factors",
                    "mimeType": "application/json"
                },
                {
                    "uri": "desktop://clipboard",
                    "name": "Clipboard Content",
                    "description": "Current text content stored in the system clipboard",
                    "mimeType": "text/plain"
                },
                {
                    "uri": "desktop://browser",
                    "name": "Active Browser State",
                    "description": "Live URL, active tab, open tabs list, and browser window telemetry",
                    "mimeType": "application/json"
                },
                {
                    "uri": "desktop://diagnostics",
                    "name": "OS & UIPI Automation Diagnostics",
                    "description": "Live DPI awareness, input desktop, UIA health, elevation/UIPI blocking windows, and safety policy status",
                    "mimeType": "application/json"
                },
                {
                    "uri": "desktop://telemetry",
                    "name": "Session Latency Telemetry",
                    "description": "Monotonic millisecond latency percentiles (p50/p95/max/mean) and recent tool/step execution records",
                    "mimeType": "application/json"
                }
            ]
        })),
        error: None,
    }
}

fn handle_resources_read(id: Value, params: Value) -> JsonRpcResponse {
    let uri = params.get("uri").and_then(|v| v.as_str()).unwrap_or("");
    let (text, mime_type) = match uri {
        "desktop://windows" => {
            let win = window::list_windows(true).unwrap_or_default();
            (
                serde_json::to_string(&win).unwrap_or_default(),
                "application/json",
            )
        }
        "desktop://sysinfo" => {
            let sys = system::get_system_info().unwrap_or(crate::types::SystemInfo {
                os_name: "Windows".into(),
                cpu_cores: 1,
                total_memory_mb: 0,
                available_memory_mb: 0,
                memory_load_percent: 0,
                uptime_seconds: 0,
                battery_percent: None,
                is_charging: None,
            });
            (
                serde_json::to_string(&sys).unwrap_or_default(),
                "application/json",
            )
        }
        "desktop://monitors" => {
            let mons = screen::list_monitors().unwrap_or_default();
            (
                serde_json::to_string(&mons).unwrap_or_default(),
                "application/json",
            )
        }
        "desktop://clipboard" => {
            let clip = clipboard::get_text().unwrap_or_default();
            (clip, "text/plain")
        }
        "desktop://browser" => {
            let st = browser::get_browser_state(None)
                .map(|s| serde_json::to_string(&s).unwrap_or_default())
                .unwrap_or_else(|e| json!({"open": false, "error": e.to_string()}).to_string());
            (st, "application/json")
        }
        "desktop://diagnostics" => {
            let rep = crate::diagnostics::run_diagnostics();
            (
                serde_json::to_string(&rep).unwrap_or_default(),
                "application/json",
            )
        }
        "desktop://telemetry" => {
            let sum = crate::telemetry::global_telemetry().summary(25);
            (
                serde_json::to_string(&sum).unwrap_or_default(),
                "application/json",
            )
        }
        other => {
            return JsonRpcResponse {
                jsonrpc: "2.0",
                id,
                result: None,
                error: Some(json!({
                    "code": -32602,
                    "message": format!("Resource not found: {}", other)
                })),
            };
        }
    };

    JsonRpcResponse {
        jsonrpc: "2.0",
        id,
        result: Some(json!({
            "contents": [{
                "uri": uri,
                "mimeType": mime_type,
                "text": text
            }]
        })),
        error: None,
    }
}

fn handle_prompts_list(id: Value) -> JsonRpcResponse {
    JsonRpcResponse {
        jsonrpc: "2.0",
        id,
        result: Some(json!({
            "prompts": [
                {
                    "name": "desktop_autonomous_operator",
                    "description": "High-efficiency system instructions for operating Windows apps with minimal token overhead and the 4 Pillars."
                }
            ]
        })),
        error: None,
    }
}

fn handle_prompts_get(id: Value, params: Value) -> JsonRpcResponse {
    let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
    if name == "desktop_autonomous_operator" {
        JsonRpcResponse {
            jsonrpc: "2.0",
            id,
            result: Some(json!({
                "description": "Guidelines for autonomous desktop interaction",
                "messages": [
                    {
                        "role": "user",
                        "content": {
                            "type": "text",
                            "text": "Operate the Windows desktop using the 4 Pillars: always prefer cu_observe or cu_read_window_text over full screenshots. Use cu_batch for multi-step sequences. Crop screenshots to marks or canvas to save tokens."
                        }
                    }
                ]
            })),
            error: None,
        }
    } else {
        JsonRpcResponse {
            jsonrpc: "2.0",
            id,
            result: None,
            error: Some(json!({
                "code": -32602,
                "message": format!("Prompt not found: {}", name)
            })),
        }
    }
}

pub fn get_all_tools() -> Vec<Value> {
    vec![
        json!({
            "name": "cu_observe",
            "description": "Inspect the active foreground window (or a specific window by hwnd/title) and extract a categorized, ultra-compact Set-of-Marks (SoM) digest with numeric IDs for zero-waste navigation.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "hwnd": { "type": "integer", "description": "Optional window HWND to inspect without changing focus" },
                    "title": { "type": "string", "description": "Optional window title substring to inspect without changing focus" },
                    "verbose": { "type": "boolean", "description": "Optional: set true to include full raw marks array with bounding boxes", "default": false }
                }
            }
        }),
        json!({
            "name": "cu_find_element",
            "description": "Fuzzy and substring search for UI elements in the active window or desktop. Matches control names and automation IDs with case-insensitivity.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Fuzzy string or substring to search for (e.g. 'brush', 'save', 'close')" },
                    "limit": { "type": "integer", "description": "Maximum number of matches to return (default: 10)" }
                },
                "required": ["query"]
            }
        }),
        json!({
            "name": "cu_click_mark",
            "description": "Click on an interactive UI element by its Set-of-Marks mark_id, optionally holding modifiers (e.g. ['ctrl'], ['shift']).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mark_id": { "type": "integer", "description": "The mark_id number from cu_observe" },
                    "modifiers": { "type": "array", "items": { "type": "string" }, "description": "Optional held modifiers e.g. ['ctrl', 'shift']" }
                },
                "required": ["mark_id"]
            }
        }),
        json!({
            "name": "cu_click_name",
            "description": "Click on an interactive UI element matching a name/label substring.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Name or text of the button/control" }
                },
                "required": ["name"]
            }
        }),
        json!({
            "name": "cu_click_rel",
            "description": "Click at normalized (0.0..1.0) coordinates relative to the active window, optionally with held modifiers.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "x": { "type": "number", "description": "Normalized X (0.0=left, 1.0=right)" },
                    "y": { "type": "number", "description": "Normalized Y (0.0=top, 1.0=bottom)" },
                    "button": { "type": "string", "enum": ["left", "right", "middle"], "default": "left" },
                    "modifiers": { "type": "array", "items": { "type": "string" }, "description": "Optional held modifiers e.g. ['ctrl', 'shift']" }
                },
                "required": ["x", "y"]
            }
        }),
        json!({
            "name": "cu_click_coords",
            "description": "Click at absolute physical screen coordinates (x, y), optionally with held modifiers.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "x": { "type": "integer" },
                    "y": { "type": "integer" },
                    "button": { "type": "string", "enum": ["left", "right", "middle"], "default": "left" },
                    "modifiers": { "type": "array", "items": { "type": "string" }, "description": "Optional held modifiers e.g. ['ctrl', 'shift']" }
                },
                "required": ["x", "y"]
            }
        }),
        json!({
            "name": "cu_double_click",
            "description": "Double-click on an interactive element by mark_id or coordinates.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mark_id": { "type": "integer", "description": "Optional mark_id to double-click" },
                    "x": { "type": "integer", "description": "Optional X coordinate" },
                    "y": { "type": "integer", "description": "Optional Y coordinate" }
                }
            }
        }),
        json!({
            "name": "cu_triple_click",
            "description": "Triple-click on an interactive element by mark_id or coordinates to select an entire line or paragraph.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mark_id": { "type": "integer", "description": "Optional mark_id to triple-click" },
                    "x": { "type": "integer", "description": "Optional X coordinate" },
                    "y": { "type": "integer", "description": "Optional Y coordinate" }
                }
            }
        }),
        json!({
            "name": "cu_long_click",
            "description": "Hold down a mouse click for duration_ms before releasing (useful for press-and-hold menus, color pickers, and scrubbers).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "x": { "type": "integer", "description": "Optional X coordinate" },
                    "y": { "type": "integer", "description": "Optional Y coordinate" },
                    "button": { "type": "string", "enum": ["left", "right", "middle"], "default": "left" },
                    "duration_ms": { "type": "integer", "description": "Hold duration in milliseconds (default: 500)", "default": 500 }
                }
            }
        }),
        json!({
            "name": "cu_drag_mark_to_mark",
            "description": "Drag directly from one Set-of-Marks element (from_mark) onto another (to_mark), optionally holding modifiers (e.g. ['ctrl'] or ['alt']).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "from_mark": { "type": "integer", "description": "Source mark_id to drag from" },
                    "to_mark": { "type": "integer", "description": "Destination mark_id to drop onto" },
                    "modifiers": { "type": "array", "items": { "type": "string" }, "description": "Optional held modifiers e.g. ['ctrl', 'shift', 'alt']" }
                },
                "required": ["from_mark", "to_mark"]
            }
        }),
        json!({
            "name": "cu_copy_selection",
            "description": "Copy the currently highlighted text/selection (Ctrl+C) while preserving the user's previous clipboard contents, returning the selected text.",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        }),
        json!({
            "name": "cu_clipboard_set_image",
            "description": "Copy a screen region directly into the Windows Clipboard as a native CF_BITMAP image so it can be pasted (Ctrl+V) into any application.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "x": { "type": "integer" },
                    "y": { "type": "integer" },
                    "width": { "type": "integer" },
                    "height": { "type": "integer" }
                },
                "required": ["x", "y", "width", "height"]
            }
        }),
        json!({
            "name": "cu_right_click_mark",
            "description": "Right-click on an interactive UI element by its Set-of-Marks mark_id to open context menus.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mark_id": { "type": "integer", "description": "The mark_id number from cu_observe" }
                },
                "required": ["mark_id"]
            }
        }),
        json!({
            "name": "cu_hover_mark",
            "description": "Move the mouse cursor to hover over an interactive UI element by its Set-of-Marks mark_id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mark_id": { "type": "integer", "description": "The mark_id number from cu_observe" }
                },
                "required": ["mark_id"]
            }
        }),
        json!({
            "name": "cu_fill_mark",
            "description": "Click an input field by mark_id, optionally clear its existing text (Ctrl+A -> Backspace), type/paste text, and optionally press Enter in a single atomic call.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mark_id": { "type": "integer", "description": "The mark_id of the target input field" },
                    "text": { "type": "string", "description": "Text to enter into the field" },
                    "clear": { "type": "boolean", "description": "Whether to clear existing text first (default: true)", "default": true },
                    "submit": { "type": "boolean", "description": "Whether to press Enter after typing (default: false)", "default": false }
                },
                "required": ["mark_id", "text"]
            }
        }),
        json!({
            "name": "cu_check_modal",
            "description": "Check if the active or target window is blocked by a modal dialog (#32770). Returns blocking modal information if found.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "hwnd": { "type": "integer", "description": "Optional window HWND to check (defaults to foreground window)" }
                }
            }
        }),
        json!({
            "name": "cu_wait_for_text",
            "description": "Reactively poll the active window until a target text substring appears in the UI tree or window text (up to timeout_ms).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text": { "type": "string", "description": "Case-insensitive text substring to wait for" },
                    "timeout_ms": { "type": "integer", "description": "Maximum wait time in milliseconds (default: 3000)", "default": 3000 }
                },
                "required": ["text"]
            }
        }),
        json!({
            "name": "cu_type",
            "description": "Type or paste text into the currently focused window or control.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text": { "type": "string", "description": "Text string to type" },
                    "paste": { "type": "boolean", "description": "Optional: set true to paste instantaneously via clipboard (ideal for long strings)", "default": false }
                },
                "required": ["text"]
            }
        }),
        json!({
            "name": "cu_key",
            "description": "Press a keyboard key (e.g. 'enter', 'tab', 'escape', 'delete', 'backspace', 'down', 'up').",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": { "type": "string", "description": "Key name to press" }
                },
                "required": ["key"]
            }
        }),
        json!({
            "name": "cu_hotkey",
            "description": "Dispatch a hotkey combination (e.g. 'ctrl+c', 'ctrl+v', 'ctrl+t', 'ctrl+w', 'alt+tab', 'win+r').",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "combo": { "type": "string", "description": "Hotkey string e.g. 'ctrl+t'" }
                },
                "required": ["combo"]
            }
        }),
        json!({
            "name": "cu_scroll",
            "description": "Scroll the mouse wheel, optionally at a specific mark_id or (x,y) container and with optional modifiers (e.g. ['ctrl'] to zoom).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "amount": { "type": "integer", "description": "Scroll delta in clicks (e.g. -5 for down, 5 for up)" },
                    "horizontal": { "type": "boolean", "default": false },
                    "mark_id": { "type": "integer", "description": "Optional mark_id of the scrollable container" },
                    "x": { "type": "integer", "description": "Optional X coordinate to hover before scrolling" },
                    "y": { "type": "integer", "description": "Optional Y coordinate to hover before scrolling" },
                    "modifiers": { "type": "array", "items": { "type": "string" }, "description": "Optional held modifiers e.g. ['ctrl'] for zoom" }
                },
                "required": ["amount"]
            }
        }),
        json!({
            "name": "cu_move",
            "description": "Move the mouse cursor to absolute or relative coordinates, optionally using a smooth human ease-in-out glide.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "x": { "type": "integer", "description": "Absolute X screen position" },
                    "y": { "type": "integer", "description": "Absolute Y screen position" },
                    "dx": { "type": "integer", "description": "Relative X delta" },
                    "dy": { "type": "integer", "description": "Relative Y delta" },
                    "smooth_ms": { "type": "integer", "description": "Optional duration in ms for smooth human glide trajectory (e.g. 120)" }
                }
            }
        }),
        json!({
            "name": "cu_drag",
            "description": "Drag the mouse between absolute screen coordinates (from_x, from_y) -> (to_x, to_y), optionally holding modifiers (e.g. ['shift'], ['alt']).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "from_x": { "type": "integer" },
                    "from_y": { "type": "integer" },
                    "to_x": { "type": "integer" },
                    "to_y": { "type": "integer" },
                    "modifiers": { "type": "array", "items": { "type": "string" }, "description": "Optional held modifiers e.g. ['shift', 'alt']" }
                },
                "required": ["from_x", "from_y", "to_x", "to_y"]
            }
        }),
        json!({
            "name": "cu_drag_rel",
            "description": "Drag the mouse across normalized window coordinates (0.0..1.0), optionally holding modifiers.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "from_x": { "type": "number" },
                    "from_y": { "type": "number" },
                    "to_x": { "type": "number" },
                    "to_y": { "type": "number" },
                    "modifiers": { "type": "array", "items": { "type": "string" }, "description": "Optional held modifiers e.g. ['shift', 'alt']" }
                },
                "required": ["from_x", "from_y", "to_x", "to_y"]
            }
        }),
        json!({
            "name": "cu_mouse_down",
            "description": "Hold down a mouse button ('left', 'right', 'middle').",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "button": { "type": "string", "enum": ["left", "right", "middle"], "default": "left" }
                }
            }
        }),
        json!({
            "name": "cu_mouse_up",
            "description": "Release a held mouse button ('left', 'right', 'middle').",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "button": { "type": "string", "enum": ["left", "right", "middle"], "default": "left" }
                }
            }
        }),
        json!({
            "name": "cu_canvas_draw",
            "description": "HIGH-PERFORMANCE VECTOR DRAWING: Execute multi-layered geometric artwork on any window's drawing surface (crescent, arc, polyline, fill, gears, stars, spirals, polygons, circles, lines, text, bezier curves) in a single atomic tool call.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "hwnd": { "type": "integer", "description": "Optional HWND of target window" },
                    "tool": { "type": "string", "description": "Optional tool name to select (e.g. 'Pencil', 'Brushes')" },
                    "color": { "type": "string", "description": "Optional initial color to select (e.g. 'Red', 'Gold', 'Turquoise', 'Purple', 'Orange', 'Green')" },
                    "commands": {
                        "type": "array",
                        "description": "List of geometric actions to execute. Types: 'crescent', 'arc', 'polyline', 'fill', 'gear', 'star', 'polygon', 'circle', 'spiral', 'line', 'rect', 'bezier', 'text', 'dots', 'select_color', 'select_tool'",
                        "items": { "type": "object" }
                    }
                },
                "required": ["commands"]
            }
        }),
        json!({
            "name": "cu_canvas_clear",
            "description": "Clear the active drawing canvas with Ctrl+A -> Delete.",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        }),
        json!({
            "name": "cu_batch",
            "description": "Execute a pipeline of actions atomically in one call without intermediate UIA re-scan overhead (supports click_mark, click_name, type, key, hotkey, scroll, focus_window, wait, wait_for_change) and return the final UI state.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "hwnd": { "type": "integer", "description": "Optional target window HWND to lock perception onto before running the batch" },
                    "actions": {
                        "type": "array",
                        "items": { "type": "object" },
                        "description": "Array of action objects e.g. [{\"action\": \"click_name\", \"name\": \"File\"}, {\"action\": \"wait_for_change\", \"timeout_ms\": 1500}]"
                    }
                },
                "required": ["actions"]
            }
        }),
        json!({
            "name": "cu_wait_for_change",
            "description": "Reactively poll the foreground window, UI Automation tree, or a custom screen region until a structural or visual transition occurs or timeout_ms elapses.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "timeout_ms": { "type": "integer", "description": "Max milliseconds to wait for a UI or visual transition (default: 2000)", "default": 2000 },
                    "poll_ms": { "type": "integer", "description": "Polling interval in ms when watching a visual region (default: 50)", "default": 50 },
                    "region": {
                        "type": "object",
                        "description": "Optional specific screen region {x, y, width, height} to watch for pixel changes",
                        "properties": {
                            "x": { "type": "integer" },
                            "y": { "type": "integer" },
                            "width": { "type": "integer" },
                            "height": { "type": "integer" }
                        }
                    }
                }
            }
        }),
        json!({
            "name": "cu_focus_window",
            "description": "Bring an application window to focus by title substring.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "Title substring of the target window" }
                },
                "required": ["title"]
            }
        }),
        json!({
            "name": "cu_list_windows",
            "description": "List all visible top-level windows on the desktop.",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        }),
        json!({
            "name": "cu_close_window",
            "description": "Close an application window by title or hwnd.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "Title substring of window to close" },
                    "hwnd": { "type": "integer", "description": "Optional HWND of window to close" }
                }
            }
        }),
        json!({
            "name": "cu_maximize_window",
            "description": "Maximize a window by HWND or title substring.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "hwnd": { "type": "integer" },
                    "title": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "cu_minimize_window",
            "description": "Minimize a window by HWND or title substring.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "hwnd": { "type": "integer" },
                    "title": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "cu_snap_window",
            "description": "Snap a window to a human workspace layout ('left', 'right', 'top', 'bottom', 'top_left', 'top_right', 'bottom_left', 'bottom_right', 'center', 'maximize') on its current monitor.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "position": { "type": "string", "description": "Snap position: 'left', 'right', 'top', 'bottom', 'top_left', 'top_right', 'bottom_left', 'bottom_right', 'center', 'maximize'" },
                    "hwnd": { "type": "integer", "description": "Optional HWND (defaults to foreground window if title also omitted)" },
                    "title": { "type": "string", "description": "Optional window title substring" }
                },
                "required": ["position"]
            }
        }),
        json!({
            "name": "cu_save_file_as",
            "description": "Zero-roundtrip atomic macro for the standard Windows 'Save As' Common Item Dialog. Triggers Ctrl+S, detects dialog, pastes target path, and confirms with Enter.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Target absolute or relative file path to save" },
                    "timeout_ms": { "type": "integer", "description": "Optional dialog timeout in milliseconds (default: 3000)" }
                },
                "required": ["path"]
            }
        }),
        json!({
            "name": "cu_screenshot",
            "description": "Capture a screenshot of the active window, specific HWND, a specific SoM mark_id bounding box, canvas_only, or a custom screen region. Optionally saves directly to disk.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "hwnd": { "type": "integer", "description": "Optional HWND. If omitted, captures active window." },
                    "mark_id": { "type": "integer", "description": "Optional Set-of-Marks ID to crop directly around that UI element." },
                    "canvas_only": { "type": "boolean", "description": "Optional: crop exclusively to the detected drawing canvas surface." },
                    "region": {
                        "type": "object",
                        "description": "Optional custom screen region {x, y, width, height} to crop.",
                        "properties": {
                            "x": { "type": "integer" },
                            "y": { "type": "integer" },
                            "width": { "type": "integer" },
                            "height": { "type": "integer" }
                        }
                    },
                    "save_path": { "type": "string", "description": "Optional file path to save the image directly to disk." },
                    "omit_base64": { "type": "boolean", "description": "Optional: omit image base64 from response when save_path is used to save tokens.", "default": false },
                    "annotate_marks": { "type": "boolean", "description": "Optional: overlay numbered Set-of-Marks [ID] badges onto all interactive elements in the screenshot.", "default": false },
                    "format": { "type": "string", "enum": ["png", "jpeg"], "description": "Output image format (default: 'png'; use 'jpeg' for ultra-fast low-token VLM/motor frames).", "default": "png" },
                    "quality": { "type": "integer", "description": "JPEG quality 30..98 when format='jpeg' (default: 78).", "default": 78 },
                    "max_width": { "type": "integer", "description": "Optional max width downscale in pixels when format='jpeg' (e.g., 1280)." },
                    "draw_cursor": { "type": "boolean", "description": "Composite a crisp dark/white cursor arrow at the live pointer position (when format='jpeg').", "default": false }
                }
            }
        }),
        json!({
            "name": "cu_read_window_text",
            "description": "Extract all visible text strings, labels, and live control values from a window (or active foreground window) in milliseconds without OCR.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "hwnd": { "type": "integer", "description": "Optional HWND. If omitted, reads active foreground window." }
                }
            }
        }),
        json!({
            "name": "cu_find_color",
            "description": "Scan a screen region (or active window) in <3ms for the first pixel matching target RGB [r, g, b] within tolerance.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "r": { "type": "integer", "description": "Red channel (0..255)" },
                    "g": { "type": "integer", "description": "Green channel (0..255)" },
                    "b": { "type": "integer", "description": "Blue channel (0..255)" },
                    "tolerance": { "type": "integer", "description": "Per-channel tolerance (default: 10)", "default": 10 },
                    "region": {
                        "type": "object",
                        "description": "Optional region {x, y, width, height}. Defaults to active window.",
                        "properties": {
                            "x": { "type": "integer" },
                            "y": { "type": "integer" },
                            "width": { "type": "integer" },
                            "height": { "type": "integer" }
                        }
                    }
                },
                "required": ["r", "g", "b"]
            }
        }),
        json!({
            "name": "cu_count_color_ratio",
            "description": "Calculate the proportion (0.0 to 1.0) and pixel count of target RGB [r, g, b] in a screen region (useful for visual verification, loading spinners, state badges, canvas fills).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "r": { "type": "integer", "description": "Red channel (0..255)" },
                    "g": { "type": "integer", "description": "Green channel (0..255)" },
                    "b": { "type": "integer", "description": "Blue channel (0..255)" },
                    "tolerance": { "type": "integer", "description": "Per-channel tolerance (default: 10)", "default": 10 },
                    "region": {
                        "type": "object",
                        "description": "Optional region {x, y, width, height}. Defaults to active window.",
                        "properties": {
                            "x": { "type": "integer" },
                            "y": { "type": "integer" },
                            "width": { "type": "integer" },
                            "height": { "type": "integer" }
                        }
                    }
                },
                "required": ["r", "g", "b"]
            }
        }),
        json!({
            "name": "cu_clipboard_get",
            "description": "Read text from the Windows clipboard.",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        }),
        json!({
            "name": "cu_clipboard_set",
            "description": "Write text into the Windows clipboard.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text": { "type": "string", "description": "Text to set" }
                },
                "required": ["text"]
            }
        }),
        json!({
            "name": "cu_launch_app",
            "description": "Launch an application or URL (e.g. 'mspaint', 'notepad', 'chrome https://google.com').",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "Application executable or path" },
                    "params": { "type": "string", "description": "Optional command line parameters" },
                    "working_dir": { "type": "string", "description": "Optional working directory path" }
                },
                "required": ["app"]
            }
        }),
        json!({
            "name": "cu_list_processes",
            "description": "List running Windows processes with PID and executable names.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "filter": { "type": "string", "description": "Optional name substring filter" }
                }
            }
        }),
        json!({
            "name": "cu_kill_process",
            "description": "Terminate a process by its PID.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pid": { "type": "integer", "description": "Process ID (PID) to terminate" }
                },
                "required": ["pid"]
            }
        }),
        json!({
            "name": "cu_inspect_element_at",
            "description": "Inspect UI Automation properties of the element directly under screen coordinates (x, y).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "x": { "type": "integer" },
                    "y": { "type": "integer" }
                },
                "required": ["x", "y"]
            }
        }),
        json!({
            "name": "cu_audio_beep",
            "description": "Emit an audible notification tone using the Windows system speaker.",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        }),
        json!({
            "name": "cu_audio_volume",
            "description": "Inspect or adjust Windows master audio volume.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "set_percent": { "type": "integer", "description": "Optional volume percentage 0..100" }
                }
            }
        }),
        json!({
            "name": "cu_sysinfo",
            "description": "Get system RAM, CPU cores, uptime, battery status, and drives.",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        }),
        json!({
            "name": "cu_resolve_association",
            "description": "Resolve a file extension or URI protocol scheme (e.g. '.pdf', '.png', 'https', 'mailto') to the registered default executable on Windows.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": { "type": "string", "description": "Extension or protocol (e.g. '.pdf', 'https')" }
                },
                "required": ["target"]
            }
        }),
        json!({
            "name": "cu_system_sound",
            "description": "Play a standard Windows audio notification cue ('default', 'error', 'warning', 'question', 'asterisk').",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "sound": { "type": "string", "enum": ["default", "error", "warning", "question", "asterisk"], "default": "default" }
                }
            }
        }),
        json!({
            "name": "cu_special_folder",
            "description": "Get the resolved absolute path of a Windows known folder (e.g. 'desktop', 'downloads', 'documents', 'appdata', 'temp', 'pictures').",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Folder name (e.g. 'desktop', 'downloads', 'documents', 'appdata', 'temp')" }
                },
                "required": ["name"]
            }
        }),
        json!({
            "name": "cu_browser_open",
            "description": "Open a URL or search query in a web browser ('chrome', 'edge', 'brave', 'firefox', or default browser), focus the window, and return live browser state (HWND, active URL, open tabs).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "URL, domain (e.g. 'github.com'), or search query to open" },
                    "browser": { "type": "string", "description": "Optional browser executable ('chrome', 'edge', 'brave', 'firefox'). Uses default browser if omitted." },
                    "new_window": { "type": "boolean", "description": "Optional: open in a new browser window (default: false)", "default": false }
                },
                "required": ["url"]
            }
        }),
        json!({
            "name": "cu_browser_navigate",
            "description": "Navigate the active web browser tab (or a newly opened tab) directly to a URL, domain, or search query via the address bar (Ctrl+L -> paste -> Enter) and wait for page title load.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "Destination URL, domain, or search query" },
                    "new_tab": { "type": "boolean", "description": "Optional: open a new tab (Ctrl+T) before navigating (default: false)", "default": false },
                    "wait_load_ms": { "type": "integer", "description": "Maximum time in ms to wait for page title transition (default: 2000)", "default": 2000 }
                },
                "required": ["url"]
            }
        }),
        json!({
            "name": "cu_browser_search",
            "description": "Perform an instant web search in the browser using Google, Bing, DuckDuckGo, GitHub, YouTube, or Wikipedia.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Search query string" },
                    "engine": { "type": "string", "enum": ["google", "bing", "duckduckgo", "github", "youtube", "wikipedia"], "description": "Search engine (default: 'google')", "default": "google" },
                    "new_tab": { "type": "boolean", "description": "Optional: run search in a new tab (default: false)", "default": false }
                },
                "required": ["query"]
            }
        }),
        json!({
            "name": "cu_browser_action",
            "description": "Execute a browser tab, history, or viewport action ('new_tab', 'close_tab', 'reopen_tab', 'next_tab', 'prev_tab', 'select_tab', 'back', 'forward', 'reload', 'hard_reload', 'find', 'downloads', 'history', 'devtools', 'zoom_in', 'zoom_out', 'zoom_reset').",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": [
                            "new_tab", "close_tab", "reopen_tab", "next_tab", "prev_tab", "select_tab",
                            "back", "forward", "reload", "hard_reload", "address_bar", "find",
                            "downloads", "history", "devtools", "zoom_in", "zoom_out", "zoom_reset"
                        ],
                        "description": "Browser control action to execute"
                    },
                    "tab_index": { "type": "integer", "description": "Optional 1-based tab index (1..9) when selecting a specific tab" }
                },
                "required": ["action"]
            }
        }),
        json!({
            "name": "cu_browser_get_state",
            "description": "Read the live state of the active web browser window: active URL (via UIA address bar), open tab titles, active tab, browser brand, and optionally copy URL via clipboard fallback.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "hwnd": { "type": "integer", "description": "Optional browser window HWND" },
                    "fallback_clipboard": { "type": "boolean", "description": "Optional: if UIA address bar value is hidden, read URL via non-destructive Ctrl+L -> Ctrl+C fallback (default: false)", "default": false }
                }
            }
        }),
        json!({
            "name": "cu_browser_read_page",
            "description": "Extract structured web page content (title, URL, headings, hyperlinks, form inputs with live values, text paragraphs, and a clean Markdown digest) directly from the browser's UIA DOM accessibility tree without taking screenshots.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "hwnd": { "type": "integer", "description": "Optional browser window HWND" },
                    "max_items": { "type": "integer", "description": "Maximum number of DOM nodes to extract (default: 120)", "default": 120 },
                    "find_text": { "type": "string", "description": "Optional: also trigger in-page Ctrl+F search for this text substring" }
                }
            }
        }),
        json!({
            "name": "cu_diagnostics",
            "description": "Run a timeout-bounded Windows automation health check: Per-Monitor DPI v2, input desktop lock state, UIA responsiveness, GDI screen capture, process integrity level, elevated windows blocked by UIPI, and monitor topology.",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        }),
        json!({
            "name": "cu_safety_policy",
            "description": "Inspect or configure the runtime safety guardrail policy: mode ('permissive', 'guarded', 'strict', 'draft_only'), allow_apps, block_apps, guard_terminals, guard_passwords, guard_non_tabbed_shortcuts, and revalidate_before_click.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mode": { "type": "string", "enum": ["permissive", "guarded", "strict", "draft_only"], "description": "Optional new safety mode" },
                    "allow_apps": { "type": "array", "items": { "type": "string" }, "description": "Optional allowlist of app process names/titles (enforced in strict mode)" },
                    "block_apps": { "type": "array", "items": { "type": "string" }, "description": "Optional blocklist of app process names/titles (always blocked)" },
                    "guard_terminals": { "type": "boolean", "description": "Guard keyboard input to terminal windows in guarded/strict mode" },
                    "guard_passwords": { "type": "boolean", "description": "Guard keyboard input to password fields in guarded/strict mode" },
                    "guard_non_tabbed_shortcuts": { "type": "boolean", "description": "Guard Ctrl+W in non-tabbed apps in guarded/strict mode" },
                    "revalidate_before_click": { "type": "boolean", "description": "Verify target window bounds, UIPI access, and hit-test occlusion right before clicking cached SoM marks" },
                    "max_steps_per_batch": { "type": "integer", "description": "Maximum allowed actions per cu_batch call" }
                }
            }
        }),
        json!({
            "name": "cu_human_takeover",
            "description": "Inspect or control human-in-the-loop takeover protection (low-level physical mouse/keyboard hooks ignoring computeruse's own CU_OWN_INPUT_TAG events + pointer drift + foreground switch detection).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["status", "enable", "disable", "pause", "resume"], "description": "Control action (default: 'status')", "default": "status" },
                    "install_hooks": { "type": "boolean", "description": "When enabling, also install background WH_MOUSE_LL / WH_KEYBOARD_LL hooks (default: true)", "default": true },
                    "reason": { "type": "string", "description": "Optional reason when action='pause'" },
                    "pointer_tolerance_px": { "type": "number", "description": "Optional pointer drift tolerance in pixels (default: 18)" }
                }
            }
        }),
        json!({
            "name": "cu_focused_edit",
            "description": "Inspect the currently focused text/edit control (text preview with password redaction, selection range, is_password, is_read_only, route) or insert text directly via Win32 EM_REPLACESEL fast path (refusing system security dialogs and verifying optional expected_hwnd).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "insert_text": { "type": "string", "description": "Optional text to insert into the focused edit control via EM_REPLACESEL fast path (with safe fallback)" },
                    "expected_hwnd": { "type": "integer", "description": "Optional target window HWND; aborts insertion with StaleTarget if foreground focus is on a different window" }
                }
            }
        }),
        json!({
            "name": "cu_reveal_file",
            "description": "Open Windows File Explorer and highlight/select a file or folder (reuses an open Explorer window for that directory via SHOpenFolderAndSelectItems).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Absolute or relative file/directory path to reveal in File Explorer" }
                },
                "required": ["path"]
            }
        }),
        json!({
            "name": "cu_telemetry",
            "description": "Read session latency telemetry (p50/p95/max/mean ms, success/error counts, recent records) or configure privacy-safe JSONL timings logging.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "recent_limit": { "type": "integer", "description": "Number of recent events to include (default: 20)", "default": 20 },
                    "reset": { "type": "boolean", "description": "Reset in-memory counters and ring buffer", "default": false },
                    "log_file": { "type": "string", "description": "Optional JSONL file path to enable persistent append-only timings logging" },
                    "include_text": { "type": "boolean", "description": "Include raw text payloads in logs (default: false for privacy)", "default": false }
                }
            }
        }),
        json!({
            "name": "cu_motor_act",
            "description": "Parse and execute an OpenSkydive-compatible 6-slice visual-motor action chunk (<|action_start|>dx dy wheel<|action_sep|>S0..S5<|action_end|>) natively on Windows with click-alignment, drag-start, and human pointer-move stop.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "raw": { "type": "string", "description": "Raw OpenSkydive motor action chunk string" },
                    "slice_ms": { "type": "integer", "description": "Duration per slice in ms (default: 22)", "default": 22 },
                    "dry_run": { "type": "boolean", "description": "Validate and plan without injecting OS input (default: false)", "default": false },
                    "human_stop": { "type": "boolean", "description": "Abort if human moves pointer away (default: true)", "default": true }
                },
                "required": ["raw"]
            }
        }),
        json!({
            "name": "cu_do",
            "description": "Execute an everyday natural-language desktop command (EN or PT) offline with zero model calls (<1ms local parser): math ('what is 84 times 36', 'open calculator and add 2 and 2'), app launch/switch, tabbed-app guarded shortcuts ('new tab', 'close this tab'), scroll, snap, named UIA clicks, audio volume/mute, reveal file, or diagnostics.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "command": { "type": "string", "description": "Everyday desktop command in English or Portuguese" },
                    "dry_run": { "type": "boolean", "description": "Parse and return the deterministic plan without executing any OS action (default: false)", "default": false }
                },
                "required": ["command"]
            }
        }),
        json!({
            "name": "cu_sync_schemas",
            "description": "Force refresh and update all MCP schema files on disk in Antigravity's directory.",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        }),
    ]
}

fn handle_tools_list(id: Value) -> JsonRpcResponse {
    JsonRpcResponse {
        jsonrpc: "2.0",
        id,
        result: Some(json!({ "tools": get_all_tools() })),
        error: None,
    }
}

fn handle_tools_call(id: Value, params: Value, env: &mut AgentEnvironment) -> JsonRpcResponse {
    let call_start = std::time::Instant::now();
    let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let args = params.get("arguments").cloned().unwrap_or(json!({}));

    let result: std::result::Result<Value, String> = (|| -> std::result::Result<Value, String> {
        match name {
            "cu_observe" => {
                let verbose = args
                    .get("verbose")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let target_hwnd = args
                    .get("hwnd")
                    .and_then(|v| v.as_i64())
                    .map(|h| h as isize);
                let target_title = args.get("title").and_then(|v| v.as_str());
                match env.observe_target(target_hwnd, target_title) {
                    Ok(obs) => {
                        // Fast O(N) canvas detection from already-captured marks (avoids redundant 2nd full-tree UIA walk)
                        let canvas_info = if obs.window_rect.width >= 200
                            && obs.window_rect.height >= 200
                        {
                            let canvas_el = obs.marks.iter().find(|m| {
                                (m.automation_id.eq_ignore_ascii_case("image")
                                    || m.name.to_lowercase().contains("canvas"))
                                    && m.rect.width > 200
                                    && m.rect.height > 200
                            });
                            let c = if let Some(el) = canvas_el {
                                DynamicCanvas::new(el.rect)
                            } else {
                                let r = obs.window_rect;
                                let ribbon_offset = (r.height as f64 * 0.18).min(180.0) as u32;
                                DynamicCanvas::new(Rect {
                                    x: r.x + 20,
                                    y: r.y + ribbon_offset as i32,
                                    width: r.width.saturating_sub(40).max(100),
                                    height: r.height.saturating_sub(ribbon_offset + 30).max(100),
                                })
                            };
                            Some(json!({
                                "origin": [c.origin_x, c.origin_y],
                                "width": c.width,
                                "height": c.height,
                                "aspect_ratio": c.aspect_ratio
                            }))
                        } else {
                            None
                        };
                        let mut resp = json!({
                            "window": {
                                "title": obs.window_title,
                                "hwnd": obs.window_hwnd,
                                "bounds": obs.window_rect,
                                "is_maximized": obs.is_maximized
                            },
                            "canvas": canvas_info,
                            "cursor": obs.cursor_pos,
                            "clipboard_preview": obs.clipboard_preview,
                            "interactive_targets_count": obs.marks.len(),
                            "prompt_summary": obs.compact_prompt
                        });
                        if verbose {
                            resp["marks"] = json!(obs.marks);
                        }
                        Ok(resp)
                    }
                    Err(e) => Err(e.to_string()),
                }
            }

            "cu_find_element" => {
                let query = args
                    .get("query")
                    .and_then(|v| v.as_str())
                    .ok_or("Missing 'query' argument")?;
                let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(10) as usize;
                let elements = uia::find_by_name(query).map_err(|e| e.to_string())?;
                let truncated: Vec<_> = elements.into_iter().take(limit).collect();
                Ok(json!({ "count": truncated.len(), "elements": truncated }))
            }

            "cu_click_mark" => {
                let mark_id = args.get("mark_id").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                let modifiers = args.get("modifiers").and_then(|v| v.as_array()).map(|arr| {
                    arr.iter()
                        .filter_map(|k| k.as_str().map(|s| s.to_string()))
                        .collect()
                });
                match env.step(crate::AgentAction::ClickMark { mark_id, modifiers }) {
                    Ok(res) => Ok(json!({
                        "success": res.success,
                        "message": res.message,
                        "active_window": res.observation.window_title,
                        "ui_delta": res.delta.summary
                    })),
                    Err(e) => Err(e.to_string()),
                }
            }

            "cu_click_name" => {
                let el_name = args
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                match env.step(crate::AgentAction::ClickName { name: el_name }) {
                    Ok(res) => Ok(json!({
                        "success": res.success,
                        "message": res.message,
                        "active_window": res.observation.window_title,
                        "ui_delta": res.delta.summary
                    })),
                    Err(e) => Err(e.to_string()),
                }
            }

            "cu_click_rel" => {
                let x = args.get("x").and_then(|v| v.as_f64()).unwrap_or(0.5);
                let y = args.get("y").and_then(|v| v.as_f64()).unwrap_or(0.5);
                let btn_str = args
                    .get("button")
                    .and_then(|v| v.as_str())
                    .unwrap_or("left");
                let button = match btn_str {
                    "right" => Some(MouseButton::Right),
                    "middle" => Some(MouseButton::Middle),
                    _ => Some(MouseButton::Left),
                };
                let modifiers = args.get("modifiers").and_then(|v| v.as_array()).map(|arr| {
                    arr.iter()
                        .filter_map(|k| k.as_str().map(|s| s.to_string()))
                        .collect()
                });
                match env.step(crate::AgentAction::ClickRel {
                    x,
                    y,
                    button,
                    modifiers,
                }) {
                    Ok(res) => Ok(json!({ "success": res.success, "message": res.message })),
                    Err(e) => Err(e.to_string()),
                }
            }

            "cu_click_coords" => {
                let x = args.get("x").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                let y = args.get("y").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                let btn_str = args
                    .get("button")
                    .and_then(|v| v.as_str())
                    .unwrap_or("left");
                let button = match btn_str {
                    "right" => MouseButton::Right,
                    "middle" => MouseButton::Middle,
                    _ => MouseButton::Left,
                };
                let modifiers: Vec<String> = args
                    .get("modifiers")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|k| k.as_str().map(|s| s.to_string()))
                            .collect()
                    })
                    .unwrap_or_default();
                match mouse::click_modified(button, Some(Point { x, y }), &modifiers) {
                    Ok(_) => Ok(json!({ "success": true, "x": x, "y": y })),
                    Err(e) => Err(e.to_string()),
                }
            }

            "cu_double_click" => {
                if let Some(mark_id) = args.get("mark_id").and_then(|v| v.as_u64()) {
                    match env.step(crate::AgentAction::DoubleClickMark {
                        mark_id: mark_id as usize,
                    }) {
                        Ok(res) => Ok(json!({ "success": res.success, "message": res.message })),
                        Err(e) => Err(e.to_string()),
                    }
                } else {
                    let x = args.get("x").and_then(|v| v.as_i64()).map(|v| v as i32);
                    let y = args.get("y").and_then(|v| v.as_i64()).map(|v| v as i32);
                    let pt = if let (Some(x), Some(y)) = (x, y) {
                        Some(Point { x, y })
                    } else {
                        None
                    };
                    match mouse::double_click(MouseButton::Left, pt) {
                        Ok(_) => Ok(json!({ "success": true })),
                        Err(e) => Err(e.to_string()),
                    }
                }
            }

            "cu_triple_click" => {
                let mark_id = args
                    .get("mark_id")
                    .and_then(|v| v.as_u64())
                    .map(|v| v as usize);
                let x = args.get("x").and_then(|v| v.as_i64()).map(|v| v as i32);
                let y = args.get("y").and_then(|v| v.as_i64()).map(|v| v as i32);
                match env.step(crate::AgentAction::TripleClick { mark_id, x, y }) {
                    Ok(res) => Ok(json!({ "success": res.success, "message": res.message })),
                    Err(e) => Err(e.to_string()),
                }
            }

            "cu_long_click" => {
                let x = args.get("x").and_then(|v| v.as_i64()).map(|v| v as i32);
                let y = args.get("y").and_then(|v| v.as_i64()).map(|v| v as i32);
                let pt = if let (Some(x), Some(y)) = (x, y) {
                    Some(Point { x, y })
                } else {
                    None
                };
                let btn_str = args
                    .get("button")
                    .and_then(|v| v.as_str())
                    .unwrap_or("left");
                let button = match btn_str {
                    "right" => MouseButton::Right,
                    "middle" => MouseButton::Middle,
                    _ => MouseButton::Left,
                };
                let duration_ms = args
                    .get("duration_ms")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(500);
                match mouse::long_click(button, pt, duration_ms) {
                    Ok(_) => Ok(json!({ "success": true, "duration_ms": duration_ms })),
                    Err(e) => Err(e.to_string()),
                }
            }

            "cu_drag_mark_to_mark" => {
                let from_mark =
                    args.get("from_mark").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                let to_mark = args.get("to_mark").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                let modifiers = args.get("modifiers").and_then(|v| v.as_array()).map(|arr| {
                    arr.iter()
                        .filter_map(|k| k.as_str().map(|s| s.to_string()))
                        .collect()
                });
                match env.step(crate::AgentAction::DragMarkToMark {
                    from_mark,
                    to_mark,
                    modifiers,
                }) {
                    Ok(res) => Ok(json!({
                        "success": res.success,
                        "message": res.message,
                        "active_window": res.observation.window_title,
                        "ui_delta": res.delta.summary
                    })),
                    Err(e) => Err(e.to_string()),
                }
            }

            "cu_copy_selection" => {
                let selected = keyboard::copy_selection().map_err(|e| e.to_string())?;
                Ok(json!({ "success": true, "selected_text": selected, "length": selected.len() }))
            }

            "cu_clipboard_set_image" => {
                let x = args.get("x").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                let y = args.get("y").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                let width = args
                    .get("width")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(200)
                    .max(1) as u32;
                let height = args
                    .get("height")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(200)
                    .max(1) as u32;
                clipboard::set_image_from_region(Rect {
                    x,
                    y,
                    width,
                    height,
                })
                .map_err(|e| e.to_string())?;
                Ok(
                    json!({ "success": true, "copied_region": { "x": x, "y": y, "width": width, "height": height } }),
                )
            }

            "cu_right_click_mark" => {
                let mark_id = args.get("mark_id").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                match env.step(crate::AgentAction::RightClickMark { mark_id }) {
                    Ok(res) => Ok(json!({
                        "success": res.success,
                        "message": res.message,
                        "active_window": res.observation.window_title,
                        "ui_delta": res.delta.summary
                    })),
                    Err(e) => Err(e.to_string()),
                }
            }

            "cu_hover_mark" => {
                let mark_id = args.get("mark_id").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                match env.step(crate::AgentAction::HoverMark { mark_id }) {
                    Ok(res) => Ok(json!({
                        "success": res.success,
                        "message": res.message,
                        "active_window": res.observation.window_title,
                        "ui_delta": res.delta.summary
                    })),
                    Err(e) => Err(e.to_string()),
                }
            }

            "cu_fill_mark" => {
                let mark_id = args.get("mark_id").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                let text = args
                    .get("text")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let clear = args.get("clear").and_then(|v| v.as_bool());
                let submit = args.get("submit").and_then(|v| v.as_bool());
                match env.step(crate::AgentAction::FillMark {
                    mark_id,
                    text,
                    clear,
                    submit,
                }) {
                    Ok(res) => Ok(json!({
                        "success": res.success,
                        "message": res.message,
                        "active_window": res.observation.window_title,
                        "ui_delta": res.delta.summary,
                        "prompt_summary": res.observation.compact_prompt
                    })),
                    Err(e) => Err(e.to_string()),
                }
            }

            "cu_wait_for_text" => {
                let text = args
                    .get("text")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let timeout_ms = args
                    .get("timeout_ms")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(3000);
                let (obs, elapsed) = env
                    .wait_for_text(&text, timeout_ms)
                    .map_err(|e| e.to_string())?;
                Ok(json!({
                    "found": true,
                    "text": text,
                    "elapsed_ms": elapsed,
                    "active_window": obs.window_title,
                    "prompt_summary": obs.compact_prompt
                }))
            }

            "cu_type" => {
                let text = args
                    .get("text")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let use_paste = args.get("paste").and_then(|v| v.as_bool()).unwrap_or(false);
                if use_paste {
                    keyboard::paste_text(&text).map_err(|e| e.to_string())?;
                    Ok(
                        json!({ "success": true, "message": format!("Pasted {} chars via clipboard", text.len()) }),
                    )
                } else {
                    match env.step_fast(crate::AgentAction::TypeText { text }) {
                        Ok(msg) => Ok(json!({ "success": true, "message": msg })),
                        Err(e) => Err(e.to_string()),
                    }
                }
            }

            "cu_key" => {
                let key = args
                    .get("key")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                match env.step_fast(crate::AgentAction::KeyPress { key }) {
                    Ok(msg) => Ok(json!({ "success": true, "message": msg })),
                    Err(e) => Err(e.to_string()),
                }
            }

            "cu_hotkey" => {
                let combo = args
                    .get("combo")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                match env.step_fast(crate::AgentAction::HotkeyStr { combo }) {
                    Ok(msg) => Ok(json!({ "success": true, "message": msg })),
                    Err(e) => Err(e.to_string()),
                }
            }

            "cu_scroll" => {
                let amount = args.get("amount").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                let horizontal = args.get("horizontal").and_then(|v| v.as_bool());
                let mark_id = args
                    .get("mark_id")
                    .and_then(|v| v.as_u64())
                    .map(|v| v as usize);
                let x = args.get("x").and_then(|v| v.as_i64()).map(|v| v as i32);
                let y = args.get("y").and_then(|v| v.as_i64()).map(|v| v as i32);
                let modifiers = args.get("modifiers").and_then(|v| v.as_array()).map(|arr| {
                    arr.iter()
                        .filter_map(|k| k.as_str().map(|s| s.to_string()))
                        .collect()
                });
                match env.step_fast(crate::AgentAction::Scroll {
                    amount,
                    horizontal,
                    mark_id,
                    x,
                    y,
                    modifiers,
                }) {
                    Ok(msg) => Ok(json!({ "success": true, "message": msg })),
                    Err(e) => Err(e.to_string()),
                }
            }

            "cu_move" => {
                if let (Some(dx), Some(dy)) = (
                    args.get("dx").and_then(|v| v.as_i64()),
                    args.get("dy").and_then(|v| v.as_i64()),
                ) {
                    match mouse::move_relative(dx as i32, dy as i32) {
                        Ok(pt) => Ok(json!({ "success": true, "x": pt.x, "y": pt.y })),
                        Err(e) => Err(e.to_string()),
                    }
                } else {
                    let x = args.get("x").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                    let y = args.get("y").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                    if let Some(smooth_ms) = args.get("smooth_ms").and_then(|v| v.as_u64()) {
                        match mouse::move_smooth(Point { x, y }, smooth_ms) {
                            Ok(_) => Ok(
                                json!({ "success": true, "x": x, "y": y, "smooth_ms": smooth_ms }),
                            ),
                            Err(e) => Err(e.to_string()),
                        }
                    } else {
                        match mouse::move_to(Point { x, y }) {
                            Ok(_) => Ok(json!({ "success": true, "x": x, "y": y })),
                            Err(e) => Err(e.to_string()),
                        }
                    }
                }
            }

            "cu_drag" => {
                let from_x = args.get("from_x").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                let from_y = args.get("from_y").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                let to_x = args.get("to_x").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                let to_y = args.get("to_y").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                let modifiers: Vec<String> = args
                    .get("modifiers")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|k| k.as_str().map(|s| s.to_string()))
                            .collect()
                    })
                    .unwrap_or_default();
                match mouse::drag_modified(
                    Point {
                        x: from_x,
                        y: from_y,
                    },
                    Point { x: to_x, y: to_y },
                    MouseButton::Left,
                    &modifiers,
                ) {
                    Ok(_) => {
                        Ok(json!({ "success": true, "from": [from_x, from_y], "to": [to_x, to_y] }))
                    }
                    Err(e) => Err(e.to_string()),
                }
            }

            "cu_drag_rel" => {
                let from_x = args.get("from_x").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let from_y = args.get("from_y").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let to_x = args.get("to_x").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let to_y = args.get("to_y").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let modifiers = args.get("modifiers").and_then(|v| v.as_array()).map(|arr| {
                    arr.iter()
                        .filter_map(|k| k.as_str().map(|s| s.to_string()))
                        .collect()
                });
                match env.step(crate::AgentAction::DragRel {
                    from_x,
                    from_y,
                    to_x,
                    to_y,
                    modifiers,
                }) {
                    Ok(res) => Ok(json!({ "success": res.success, "message": res.message })),
                    Err(e) => Err(e.to_string()),
                }
            }

            "cu_mouse_down" => {
                let btn_str = args
                    .get("button")
                    .and_then(|v| v.as_str())
                    .unwrap_or("left");
                let button = match btn_str {
                    "right" => MouseButton::Right,
                    "middle" => MouseButton::Middle,
                    _ => MouseButton::Left,
                };
                match mouse::mouse_down(button) {
                    Ok(_) => Ok(json!({ "success": true, "button": btn_str })),
                    Err(e) => Err(e.to_string()),
                }
            }

            "cu_mouse_up" => {
                let btn_str = args
                    .get("button")
                    .and_then(|v| v.as_str())
                    .unwrap_or("left");
                let button = match btn_str {
                    "right" => MouseButton::Right,
                    "middle" => MouseButton::Middle,
                    _ => MouseButton::Left,
                };
                match mouse::mouse_up(button) {
                    Ok(_) => Ok(json!({ "success": true, "button": btn_str })),
                    Err(e) => Err(e.to_string()),
                }
            }

            "cu_canvas_draw" => {
                let hwnd = args
                    .get("hwnd")
                    .and_then(|v| v.as_i64())
                    .map(|h| h as isize)
                    .unwrap_or_else(|| {
                        if let Some(som) = env.last_som() {
                            som.hwnd
                        } else if let Ok(win) = window::foreground_window() {
                            win.hwnd
                        } else {
                            0
                        }
                    });

                if hwnd == 0 {
                    Err("No active window to draw on".to_string())
                } else {
                    // Ensure window is in focus
                    let _ = window::focus_window(hwnd);
                    std::thread::sleep(std::time::Duration::from_millis(120));

                    // Auto-observe target window if last_som is missing or belongs to another window
                    if env.last_som().map(|s| s.hwnd) != Some(hwnd) {
                        let _ = env.observe_target(Some(hwnd), None);
                    }

                    // Select tool if requested, or auto-select Pencil in Paint if no tool specified
                    if let Some(tool_name) = args.get("tool").and_then(|v| v.as_str()) {
                        if let Some(som) = env.last_som() {
                            if let Some(el) = som.find_by_name(tool_name) {
                                let _ = mouse::click(MouseButton::Left, Some(el.center));
                                std::thread::sleep(std::time::Duration::from_millis(80));
                            }
                        }
                    } else if let Some(som) = env.last_som() {
                        if let Some(el) = som.elements.iter().find(|e| {
                            e.automation_id == "PencilTool"
                                || (e.name == "Pencil" && e.control_type == "Button")
                        }) {
                            let _ = mouse::click(MouseButton::Left, Some(el.center));
                            std::thread::sleep(std::time::Duration::from_millis(80));
                        }
                    }

                    // Select color if requested
                    if let Some(color_name) = args
                        .get("color")
                        .or_else(|| args.get("color_name"))
                        .and_then(|v| v.as_str())
                    {
                        if let Some(som) = env.last_som() {
                            if let Some(el) = som.find_by_name(color_name) {
                                let _ = mouse::click(MouseButton::Left, Some(el.center));
                                std::thread::sleep(std::time::Duration::from_millis(80));
                            }
                        }
                    }

                    // Detect Canvas surface
                    match DynamicCanvas::find_in_window(hwnd) {
                        Err(e) => Err(format!(
                            "Could not detect canvas in window HWND {}: {}",
                            hwnd, e
                        )),
                        Ok(canvas) => {
                            let mut drawn_count = 0;
                            if let Some(cmds) = args
                                .get("commands")
                                .or_else(|| args.get("shapes"))
                                .and_then(|v| v.as_array())
                            {
                                for cmd in cmds {
                                    let cmd_type = cmd
                                        .get("type")
                                        .or_else(|| cmd.get("action"))
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("");

                                    // On-the-fly color change (accepts "color" or "color_name")
                                    if let Some(col) = cmd
                                        .get("color")
                                        .or_else(|| cmd.get("color_name"))
                                        .and_then(|v| v.as_str())
                                    {
                                        if let Some(som) = env.last_som() {
                                            if let Some(el) = som.find_by_name(col) {
                                                let _ = mouse::click(
                                                    MouseButton::Left,
                                                    Some(el.center),
                                                );
                                                std::thread::sleep(
                                                    std::time::Duration::from_millis(90),
                                                );
                                            }
                                        }
                                    }

                                    match cmd_type {
                                        "fill" => {
                                            let fx = cmd
                                                .get("x")
                                                .or_else(|| cmd.get("cx"))
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.5);
                                            let fy = cmd
                                                .get("y")
                                                .or_else(|| cmd.get("cy"))
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.5);
                                            if let Some(som) = env.last_som() {
                                                if let Some(fill_el) = som.find_by_name("Fill") {
                                                    let _ = mouse::click(
                                                        MouseButton::Left,
                                                        Some(fill_el.center),
                                                    );
                                                    std::thread::sleep(
                                                        std::time::Duration::from_millis(80),
                                                    );
                                                }
                                                let pt = canvas.pt(fx, fy);
                                                // First click transfers focus from WinUI 3 Ribbon to Canvas; second click (+8px outside SM_CXDOUBLECLK) pours the Fill bucket
                                                let _ = mouse::click(MouseButton::Left, Some(pt));
                                                std::thread::sleep(
                                                    std::time::Duration::from_millis(55),
                                                );
                                                let _ = mouse::click(
                                                    MouseButton::Left,
                                                    Some(Point {
                                                        x: pt.x + 8,
                                                        y: pt.y,
                                                    }),
                                                );
                                                std::thread::sleep(
                                                    std::time::Duration::from_millis(80),
                                                );
                                                if let Some(pencil_el) = som.find_by_name("Pencil")
                                                {
                                                    let _ = mouse::click(
                                                        MouseButton::Left,
                                                        Some(pencil_el.center),
                                                    );
                                                    std::thread::sleep(
                                                        std::time::Duration::from_millis(80),
                                                    );
                                                }
                                            }
                                            drawn_count += 1;
                                        }
                                        "crescent" | "moon" => {
                                            let cx = cmd
                                                .get("cx")
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.5);
                                            let cy = cmd
                                                .get("cy")
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.5);
                                            let radius = cmd
                                                .get("radius")
                                                .or_else(|| cmd.get("r"))
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.32);
                                            let thickness = cmd
                                                .get("thickness")
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.45);
                                            let rot = cmd
                                                .get("rot")
                                                .or_else(|| cmd.get("rotation"))
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(-0.35);
                                            let _ = canvas
                                                .stroke_crescent(cx, cy, radius, thickness, rot);
                                            drawn_count += 1;
                                        }
                                        "arc" => {
                                            let cx = cmd
                                                .get("cx")
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.5);
                                            let cy = cmd
                                                .get("cy")
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.5);
                                            let radius = cmd
                                                .get("radius")
                                                .or_else(|| cmd.get("r"))
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.25);
                                            let start_rad = cmd
                                                .get("start_rad")
                                                .or_else(|| cmd.get("start"))
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.0);
                                            let end_rad = cmd
                                                .get("end_rad")
                                                .or_else(|| cmd.get("end"))
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(std::f64::consts::PI);
                                            let steps = cmd
                                                .get("steps")
                                                .and_then(|v| v.as_u64())
                                                .unwrap_or(36)
                                                as usize;
                                            let _ = canvas.stroke_arc(
                                                cx, cy, radius, start_rad, end_rad, steps,
                                            );
                                            drawn_count += 1;
                                        }
                                        "polyline" => {
                                            if let Some(pts_arr) =
                                                cmd.get("points").and_then(|v| v.as_array())
                                            {
                                                let pts: Vec<(f64, f64)> = pts_arr
                                                    .iter()
                                                    .filter_map(|p| {
                                                        if let Some(a) = p.as_array() {
                                                            Some((
                                                                a.first()?.as_f64()?,
                                                                a.get(1)?.as_f64()?,
                                                            ))
                                                        } else if let Some(o) = p.as_object() {
                                                            Some((
                                                                o.get("x")?.as_f64()?,
                                                                o.get("y")?.as_f64()?,
                                                            ))
                                                        } else {
                                                            None
                                                        }
                                                    })
                                                    .collect();
                                                let _ = canvas.stroke_polyline(&pts);
                                                drawn_count += 1;
                                            }
                                        }
                                        "gear" => {
                                            let cx = cmd
                                                .get("cx")
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.5);
                                            let cy = cmd
                                                .get("cy")
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.5);
                                            let outer_r = cmd
                                                .get("outer_r")
                                                .or_else(|| cmd.get("r_outer"))
                                                .or_else(|| cmd.get("radius"))
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.3);
                                            let inner_r = cmd
                                                .get("inner_r")
                                                .or_else(|| cmd.get("r_inner"))
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(outer_r * 0.88);
                                            let teeth = cmd
                                                .get("teeth")
                                                .and_then(|v| v.as_u64())
                                                .unwrap_or(16)
                                                as usize;
                                            let rot = cmd
                                                .get("rot")
                                                .or_else(|| cmd.get("rot_deg"))
                                                .or_else(|| cmd.get("rotation"))
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.0);
                                            let _ = canvas
                                                .stroke_gear(cx, cy, outer_r, inner_r, teeth, rot);
                                            drawn_count += 1;
                                        }
                                        "star" => {
                                            let cx = cmd
                                                .get("cx")
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.5);
                                            let cy = cmd
                                                .get("cy")
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.5);
                                            let outer_r = cmd
                                                .get("outer_r")
                                                .or_else(|| cmd.get("r_outer"))
                                                .or_else(|| cmd.get("radius"))
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.2);
                                            let inner_r = cmd
                                                .get("inner_r")
                                                .or_else(|| cmd.get("r_inner"))
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(outer_r * 0.4);
                                            let points = cmd
                                                .get("points")
                                                .and_then(|v| v.as_u64())
                                                .unwrap_or(5)
                                                as usize;
                                            let rot = cmd
                                                .get("rot")
                                                .or_else(|| cmd.get("rot_deg"))
                                                .or_else(|| cmd.get("rotation"))
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.0);
                                            let _ = canvas
                                                .stroke_star(cx, cy, outer_r, inner_r, points, rot);
                                            drawn_count += 1;
                                        }
                                        "polygon" => {
                                            let cx = cmd
                                                .get("cx")
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.5);
                                            let cy = cmd
                                                .get("cy")
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.5);
                                            let radius = cmd
                                                .get("radius")
                                                .or_else(|| cmd.get("r"))
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.25);
                                            let sides = cmd
                                                .get("sides")
                                                .and_then(|v| v.as_u64())
                                                .unwrap_or(6)
                                                as usize;
                                            let rot = cmd
                                                .get("rot")
                                                .or_else(|| cmd.get("rot_deg"))
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.0);
                                            let _ =
                                                canvas.stroke_polygon(cx, cy, radius, sides, rot);
                                            drawn_count += 1;
                                        }
                                        "circle" => {
                                            let cx = cmd
                                                .get("cx")
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.5);
                                            let cy = cmd
                                                .get("cy")
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.5);
                                            let radius = cmd
                                                .get("radius")
                                                .or_else(|| cmd.get("r"))
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.2);
                                            let sides = cmd
                                                .get("sides")
                                                .or_else(|| cmd.get("segments"))
                                                .and_then(|v| v.as_u64())
                                                .unwrap_or(20)
                                                as usize;
                                            let _ =
                                                canvas.stroke_polygon(cx, cy, radius, sides, 0.0);
                                            drawn_count += 1;
                                        }
                                        "spiral" => {
                                            let cx = cmd
                                                .get("cx")
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.5);
                                            let cy = cmd
                                                .get("cy")
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.5);
                                            let start_r = cmd
                                                .get("start_r")
                                                .or_else(|| cmd.get("r_start"))
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.02);
                                            let end_r = cmd
                                                .get("end_r")
                                                .or_else(|| cmd.get("r_end"))
                                                .or_else(|| cmd.get("radius"))
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.3);
                                            let turns = cmd
                                                .get("turns")
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(3.0);
                                            let steps = cmd
                                                .get("steps")
                                                .or_else(|| cmd.get("points"))
                                                .and_then(|v| v.as_u64())
                                                .unwrap_or(90)
                                                as usize;
                                            let _ = canvas.stroke_spiral(
                                                cx, cy, start_r, end_r, turns, steps,
                                            );
                                            drawn_count += 1;
                                        }
                                        "line" => {
                                            let x1 = cmd
                                                .get("x1")
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.0);
                                            let y1 = cmd
                                                .get("y1")
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.0);
                                            let x2 = cmd
                                                .get("x2")
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(1.0);
                                            let y2 = cmd
                                                .get("y2")
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(1.0);
                                            let _ = canvas.stroke_line(x1, y1, x2, y2);
                                            drawn_count += 1;
                                        }
                                        "rect" => {
                                            let x1 = cmd
                                                .get("x1")
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.1);
                                            let y1 = cmd
                                                .get("y1")
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.1);
                                            let x2 = cmd
                                                .get("x2")
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.9);
                                            let y2 = cmd
                                                .get("y2")
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.9);
                                            let _ = canvas.stroke_polyline(&[
                                                (x1, y1),
                                                (x2, y1),
                                                (x2, y2),
                                                (x1, y2),
                                                (x1, y1),
                                            ]);
                                            drawn_count += 1;
                                        }
                                        "bezier" => {
                                            let p0 = (
                                                cmd["p0"][0].as_f64().unwrap_or(0.0),
                                                cmd["p0"][1].as_f64().unwrap_or(0.0),
                                            );
                                            let p1 = (
                                                cmd["p1"][0].as_f64().unwrap_or(0.3),
                                                cmd["p1"][1].as_f64().unwrap_or(0.2),
                                            );
                                            let p2 = (
                                                cmd["p2"][0].as_f64().unwrap_or(0.7),
                                                cmd["p2"][1].as_f64().unwrap_or(0.8),
                                            );
                                            let p3 = (
                                                cmd["p3"][0].as_f64().unwrap_or(1.0),
                                                cmd["p3"][1].as_f64().unwrap_or(1.0),
                                            );
                                            let steps = cmd
                                                .get("steps")
                                                .and_then(|v| v.as_u64())
                                                .unwrap_or(30)
                                                as usize;
                                            let _ = canvas.stroke_bezier(p0, p1, p2, p3, steps);
                                            drawn_count += 1;
                                        }
                                        "text" => {
                                            let text = cmd
                                                .get("text")
                                                .and_then(|v| v.as_str())
                                                .unwrap_or("");
                                            let x = cmd
                                                .get("x")
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.1);
                                            let y = cmd
                                                .get("y")
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.8);
                                            let scale = cmd
                                                .get("scale")
                                                .or_else(|| cmd.get("size"))
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.04);
                                            let _ = canvas.stroke_text(x, y, text, scale);
                                            drawn_count += 1;
                                        }
                                        "dots" | "points" => {
                                            let radius_px = cmd
                                                .get("dot_radius")
                                                .or_else(|| cmd.get("radius_px"))
                                                .and_then(|v| v.as_i64())
                                                .unwrap_or(6)
                                                as i32;
                                            if let Some(pts_arr) = cmd
                                                .get("points")
                                                .or_else(|| cmd.get("dots"))
                                                .and_then(|v| v.as_array())
                                            {
                                                let pts: Vec<(f64, f64)> = pts_arr
                                                    .iter()
                                                    .filter_map(|p| {
                                                        if let Some(a) = p.as_array() {
                                                            Some((
                                                                a.first()?.as_f64()?,
                                                                a.get(1)?.as_f64()?,
                                                            ))
                                                        } else if let Some(o) = p.as_object() {
                                                            Some((
                                                                o.get("x")?.as_f64()?,
                                                                o.get("y")?.as_f64()?,
                                                            ))
                                                        } else {
                                                            None
                                                        }
                                                    })
                                                    .collect();
                                                let _ = canvas.stroke_dots(&pts, radius_px);
                                                drawn_count += 1;
                                            }
                                        }
                                        "dot_grid" => {
                                            let x1 = cmd
                                                .get("x1")
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.2);
                                            let y1 = cmd
                                                .get("y1")
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.2);
                                            let x2 = cmd
                                                .get("x2")
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(x1);
                                            let y2 = cmd
                                                .get("y2")
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(y1);
                                            let cols = cmd
                                                .get("cols")
                                                .and_then(|v| v.as_u64())
                                                .unwrap_or(1)
                                                .max(1)
                                                as usize;
                                            let rows = cmd
                                                .get("rows")
                                                .and_then(|v| v.as_u64())
                                                .unwrap_or(1)
                                                .max(1)
                                                as usize;
                                            let radius_px = cmd
                                                .get("dot_radius")
                                                .or_else(|| cmd.get("radius_px"))
                                                .and_then(|v| v.as_i64())
                                                .unwrap_or(6)
                                                as i32;
                                            let mut pts = Vec::with_capacity(cols * rows);
                                            for r in 0..rows {
                                                let ty = if rows <= 1 {
                                                    0.0
                                                } else {
                                                    r as f64 / (rows - 1) as f64
                                                };
                                                let y = y1 + (y2 - y1) * ty;
                                                for c in 0..cols {
                                                    let tx = if cols <= 1 {
                                                        0.0
                                                    } else {
                                                        c as f64 / (cols - 1) as f64
                                                    };
                                                    let x = x1 + (x2 - x1) * tx;
                                                    pts.push((x, y));
                                                }
                                            }
                                            let _ = canvas.stroke_dots(&pts, radius_px);
                                            drawn_count += 1;
                                        }
                                        _ => {}
                                    }
                                }
                            }

                            Ok(json!({
                                "success": true,
                                "commands_executed": drawn_count,
                                "canvas": {
                                    "origin": [canvas.origin_x, canvas.origin_y],
                                    "width": canvas.width,
                                    "height": canvas.height,
                                    "aspect_ratio": canvas.aspect_ratio
                                }
                            }))
                        }
                    }
                }
            }

            "cu_canvas_clear" => {
                let hwnd = args
                    .get("hwnd")
                    .and_then(|v| v.as_i64())
                    .map(|h| h as isize)
                    .or_else(|| env.last_som().map(|s| s.hwnd))
                    .unwrap_or(0);
                if hwnd != 0 {
                    let _ = window::focus_window(hwnd);
                    std::thread::sleep(std::time::Duration::from_millis(80));
                    if let Ok(canvas) = DynamicCanvas::find_in_window(hwnd) {
                        let center = canvas.pt(0.5, 0.5);
                        let _ = mouse::click(MouseButton::Left, Some(center));
                        std::thread::sleep(std::time::Duration::from_millis(60));
                    }
                }
                let _ = keyboard::combo_str("ctrl+a");
                std::thread::sleep(std::time::Duration::from_millis(120));
                let _ = keyboard::key_press("delete");
                std::thread::sleep(std::time::Duration::from_millis(120));
                // Automatically restore Pencil tool if present in last_som so Paint doesn't stay in Selection mode
                if let Some(som) = env.last_som() {
                    if let Some(el) = som.elements.iter().find(|e| {
                        e.automation_id == "PencilTool"
                            || (e.name == "Pencil" && e.control_type == "Button")
                    }) {
                        let _ = mouse::click(MouseButton::Left, Some(el.center));
                        std::thread::sleep(std::time::Duration::from_millis(80));
                    }
                }
                Ok(
                    json!({ "success": true, "message": "Canvas cleared with Ctrl+A -> Delete and drawing tool restored" }),
                )
            }

            "cu_batch" => {
                if let Some(target_hwnd) = args
                    .get("hwnd")
                    .and_then(|v| v.as_i64())
                    .map(|h| h as isize)
                {
                    if target_hwnd != 0 {
                        let _ = window::focus_window(target_hwnd);
                        if env.last_som().map(|s| s.hwnd) != Some(target_hwnd) {
                            let _ = env.observe_target(Some(target_hwnd), None);
                        }
                    }
                }
                let actions = args
                    .get("actions")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                if let Some(max_steps) = env.policy().max_steps_per_batch {
                    if actions.len() > max_steps {
                        return Err(format!(
                            "Batch size {} exceeds safety policy max_steps_per_batch ({})",
                            actions.len(),
                            max_steps
                        ));
                    }
                }
                let total = actions.len();
                let mut results = Vec::with_capacity(total);
                let mut final_prompt = String::new();
                let mut final_window = String::new();
                for (idx, act_val) in actions.into_iter().enumerate() {
                    let act = crate::AgentAction::from_flexible_json(&act_val)
                        .map_err(|e| e.to_string())?;
                    let is_last = idx + 1 == total;
                    let is_wait = matches!(
                        act,
                        crate::AgentAction::Wait { .. }
                            | crate::AgentAction::WaitForChange { .. }
                            | crate::AgentAction::WaitForText { .. }
                    );
                    if is_last
                        || matches!(
                            act,
                            crate::AgentAction::WaitForChange { .. }
                                | crate::AgentAction::WaitForText { .. }
                        )
                    {
                        let res = env.step(act).map_err(|e| e.to_string())?;
                        final_prompt = res.observation.compact_prompt.clone();
                        final_window = res.observation.window_title.clone();
                        results.push(json!({
                            "success": res.success,
                            "message": res.message,
                            "ui_delta": res.delta.summary
                        }));
                    } else {
                        let msg = env.step_fast(act).map_err(|e| e.to_string())?;
                        if !is_wait {
                            std::thread::sleep(std::time::Duration::from_millis(35));
                        }
                        results.push(json!({
                            "success": true,
                            "message": msg,
                            "ui_delta": "fast-path (skipped intermediate UIA scan)"
                        }));
                    }
                }
                Ok(json!({
                    "success": true,
                    "count": results.len(),
                    "active_window": final_window,
                    "results": results,
                    "prompt_summary": final_prompt
                }))
            }

            "cu_wait_for_change" => {
                let timeout_ms = args
                    .get("timeout_ms")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(2000);
                if let Some(reg_obj) = args.get("region").and_then(|v| v.as_object()) {
                    let poll_ms = args.get("poll_ms").and_then(|v| v.as_u64()).unwrap_or(50);
                    let reg = Rect {
                        x: reg_obj.get("x").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
                        y: reg_obj.get("y").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
                        width: reg_obj
                            .get("width")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(200)
                            .max(1) as u32,
                        height: reg_obj
                            .get("height")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(200)
                            .max(1) as u32,
                    };
                    let start = std::time::Instant::now();
                    let changed = screen::wait_for_screen_change(Some(reg), timeout_ms, poll_ms)
                        .map_err(|e| e.to_string())?;
                    let elapsed = start.elapsed().as_millis() as u64;
                    Ok(json!({
                        "changed": changed,
                        "elapsed_ms": elapsed,
                        "region": reg
                    }))
                } else {
                    let (delta, obs, elapsed) =
                        env.wait_for_change(timeout_ms).map_err(|e| e.to_string())?;
                    Ok(json!({
                        "changed": delta.hwnd_changed || delta.title_changed || delta.marks_delta != 0,
                        "elapsed_ms": elapsed,
                        "ui_delta": delta.summary,
                        "active_window": obs.window_title,
                        "interactive_targets_count": obs.marks.len(),
                        "prompt_summary": obs.compact_prompt
                    }))
                }
            }

            "cu_focus_window" => {
                let title = args
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                match env.step(crate::AgentAction::FocusWindow { title }) {
                    Ok(res) => Ok(
                        json!({ "success": res.success, "message": res.message, "active_window": res.observation.window_title }),
                    ),
                    Err(e) => Err(e.to_string()),
                }
            }

            "cu_list_windows" => {
                let include_all = args.get("all").and_then(|v| v.as_bool()).unwrap_or(false);
                match window::list_windows(!include_all) {
                    Ok(wins) => {
                        let filtered: Vec<_> = if include_all {
                            wins
                        } else {
                            wins.into_iter()
                                .filter(|w| {
                                    !w.title.trim().is_empty()
                                        && w.rect.width > 10
                                        && w.rect.height > 10
                                })
                                .collect()
                        };
                        Ok(json!({ "count": filtered.len(), "windows": filtered }))
                    }
                    Err(e) => Err(e.to_string()),
                }
            }

            "cu_close_window" => {
                let hwnd = args
                    .get("hwnd")
                    .and_then(|v| v.as_i64())
                    .map(|h| h as isize);
                let target_hwnd = if let Some(h) = hwnd {
                    h
                } else if let Some(title) = args.get("title").and_then(|v| v.as_str()) {
                    window::find_window(title)
                        .map(|w| w.hwnd)
                        .map_err(|e| e.to_string())?
                } else {
                    return Err("Missing 'title' or 'hwnd'".into());
                };
                window::close_window(target_hwnd).map_err(|e| e.to_string())?;
                Ok(json!({ "success": true, "closed_hwnd": target_hwnd }))
            }

            "cu_maximize_window" => {
                let hwnd = args
                    .get("hwnd")
                    .and_then(|v| v.as_i64())
                    .map(|h| h as isize);
                let target_hwnd = if let Some(h) = hwnd {
                    h
                } else if let Some(title) = args.get("title").and_then(|v| v.as_str()) {
                    window::find_window(title)
                        .map(|w| w.hwnd)
                        .map_err(|e| e.to_string())?
                } else {
                    window::foreground_window()
                        .map(|w| w.hwnd)
                        .map_err(|e| e.to_string())?
                };
                window::maximize_window(target_hwnd).map_err(|e| e.to_string())?;
                Ok(json!({ "success": true, "maximized_hwnd": target_hwnd }))
            }

            "cu_minimize_window" => {
                let hwnd = args
                    .get("hwnd")
                    .and_then(|v| v.as_i64())
                    .map(|h| h as isize);
                let target_hwnd = if let Some(h) = hwnd {
                    h
                } else if let Some(title) = args.get("title").and_then(|v| v.as_str()) {
                    window::find_window(title)
                        .map(|w| w.hwnd)
                        .map_err(|e| e.to_string())?
                } else {
                    window::foreground_window()
                        .map(|w| w.hwnd)
                        .map_err(|e| e.to_string())?
                };
                window::minimize_window(target_hwnd).map_err(|e| e.to_string())?;
                Ok(json!({ "success": true, "minimized_hwnd": target_hwnd }))
            }

            "cu_snap_window" => {
                let position = args
                    .get("position")
                    .and_then(|v| v.as_str())
                    .unwrap_or("center");
                let hwnd = args
                    .get("hwnd")
                    .and_then(|v| v.as_i64())
                    .map(|h| h as isize);
                let target_hwnd = if let Some(h) = hwnd {
                    h
                } else if let Some(title) = args.get("title").and_then(|v| v.as_str()) {
                    window::find_window(title)
                        .map(|w| w.hwnd)
                        .map_err(|e| e.to_string())?
                } else {
                    window::foreground_window()
                        .map(|w| w.hwnd)
                        .map_err(|e| e.to_string())?
                };
                let new_rect =
                    window::snap_window(target_hwnd, position).map_err(|e| e.to_string())?;
                Ok(
                    json!({ "success": true, "hwnd": target_hwnd, "position": position, "rect": new_rect }),
                )
            }

            "cu_save_file_as" => {
                let path = args
                    .get("path")
                    .and_then(|v| v.as_str())
                    .ok_or("Missing 'path' argument")?;
                let timeout = args
                    .get("timeout_ms")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(3000);
                window::save_file_dialog(path, timeout).map_err(|e| e.to_string())?;
                Ok(json!({ "success": true, "saved_path": path }))
            }

            "cu_screenshot" => {
                let hwnd = args
                    .get("hwnd")
                    .and_then(|v| v.as_i64())
                    .map(|h| h as isize);
                let format = args
                    .get("format")
                    .and_then(|v| v.as_str())
                    .unwrap_or("png")
                    .to_ascii_lowercase();
                let draw_cursor = args
                    .get("draw_cursor")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let quality = args.get("quality").and_then(|v| v.as_u64()).unwrap_or(78) as u8;
                let max_width = args
                    .get("max_width")
                    .and_then(|v| v.as_u64())
                    .map(|v| v as u32);

                if format == "jpeg" || format == "jpg" {
                    let target_rect =
                        if let Some(reg_obj) = args.get("region").and_then(|v| v.as_object()) {
                            Rect {
                                x: reg_obj.get("x").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
                                y: reg_obj.get("y").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
                                width: reg_obj
                                    .get("width")
                                    .and_then(|v| v.as_u64())
                                    .unwrap_or(200)
                                    .max(1) as u32,
                                height: reg_obj
                                    .get("height")
                                    .and_then(|v| v.as_u64())
                                    .unwrap_or(200)
                                    .max(1) as u32,
                            }
                        } else if let Some(h) = hwnd {
                            window::find_window_by_hwnd(h)
                                .map_err(|e| e.to_string())?
                                .rect
                        } else {
                            let (sw, sh) = screen::screen_size().map_err(|e| e.to_string())?;
                            Rect {
                                x: 0,
                                y: 0,
                                width: sw,
                                height: sh,
                            }
                        };
                    let (jpeg_bytes, out_w, out_h) =
                        screen::capture_region_jpeg(target_rect, max_width, quality, draw_cursor)
                            .map_err(|e| e.to_string())?;
                    let save_path = args.get("save_path").and_then(|v| v.as_str());
                    let omit_b64 = args
                        .get("omit_base64")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    if let Some(p) = save_path {
                        std::fs::write(p, &jpeg_bytes).map_err(|e| e.to_string())?;
                    }
                    let mut resp = json!({
                        "width": out_w,
                        "height": out_h,
                        "region": target_rect,
                        "format": "jpeg",
                        "bytes": jpeg_bytes.len(),
                        "draw_cursor": draw_cursor
                    });
                    if let Some(p) = save_path {
                        resp["saved_to"] = json!(p);
                    }
                    if !omit_b64 {
                        use base64::Engine;
                        resp["jpeg_base64"] =
                            json!(base64::engine::general_purpose::STANDARD.encode(&jpeg_bytes));
                    }
                    return Ok(resp);
                }

                let shot = if let Some(reg_obj) = args.get("region").and_then(|v| v.as_object()) {
                    let x = reg_obj.get("x").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                    let y = reg_obj.get("y").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                    let width = reg_obj
                        .get("width")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(200)
                        .max(1) as u32;
                    let height = reg_obj
                        .get("height")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(200)
                        .max(1) as u32;
                    screen::screenshot_region(
                        Rect {
                            x,
                            y,
                            width,
                            height,
                        },
                        None,
                    )
                } else if let Some(mark_id) = args
                    .get("mark_id")
                    .and_then(|v| v.as_u64())
                    .map(|m| m as usize)
                {
                    if env.last_som().is_none() {
                        let _ = env.observe();
                    }
                    if let Some(el) = env.last_som().and_then(|s| s.find_by_mark(mark_id)) {
                        let pad = 8;
                        let r = Rect {
                            x: (el.rect.x - pad).max(0),
                            y: (el.rect.y - pad).max(0),
                            width: (el.rect.width + (pad as u32) * 2).max(16),
                            height: (el.rect.height + (pad as u32) * 2).max(16),
                        };
                        screen::screenshot_region(r, None)
                    } else {
                        return Err(format!(
                            "Mark ID [{}] not found for screenshot crop",
                            mark_id
                        ));
                    }
                } else if args
                    .get("canvas_only")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                {
                    let target_hwnd = hwnd
                        .or_else(|| window::foreground_window().ok().map(|w| w.hwnd))
                        .unwrap_or(0);
                    let c =
                        DynamicCanvas::find_in_window(target_hwnd).map_err(|e| e.to_string())?;
                    screen::screenshot_region(
                        Rect {
                            x: c.origin_x,
                            y: c.origin_y,
                            width: c.width.max(16),
                            height: c.height.max(16),
                        },
                        None,
                    )
                } else if let Some(h) = hwnd {
                    screen::screenshot_window(h)
                } else {
                    screen::screenshot_active_window()
                };

                match shot {
                    Ok(mut s) => {
                        let annotate = args
                            .get("annotate_marks")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        if annotate {
                            if env.last_som().is_none() {
                                let _ = env.observe_target(hwnd, None);
                            }
                            if let Some(som) = env.last_som() {
                                use base64::Engine;
                                if let Ok(raw_bytes) =
                                    base64::engine::general_purpose::STANDARD.decode(&s.png_base64)
                                {
                                    let crop_rect = s.region.unwrap_or(som.window_rect);
                                    if let Ok(annotated_bytes) =
                                        som.annotate_png_bytes(&raw_bytes, crop_rect)
                                    {
                                        s.png_base64 = base64::engine::general_purpose::STANDARD
                                            .encode(&annotated_bytes);
                                    }
                                }
                            }
                        }
                        let save_path = args.get("save_path").and_then(|v| v.as_str());
                        let omit_b64 = args
                            .get("omit_base64")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        if let Some(p) = save_path {
                            use base64::Engine;
                            let bytes = base64::engine::general_purpose::STANDARD
                                .decode(&s.png_base64)
                                .map_err(|e| e.to_string())?;
                            std::fs::write(p, &bytes).map_err(|e| e.to_string())?;
                        }
                        let mut resp = json!({
                            "width": s.width,
                            "height": s.height,
                            "region": s.region,
                            "annotated_marks": annotate
                        });
                        if let Some(p) = save_path {
                            resp["saved_to"] = json!(p);
                        }
                        if !omit_b64 {
                            resp["png_base64"] = json!(s.png_base64);
                        }
                        Ok(resp)
                    }
                    Err(e) => Err(e.to_string()),
                }
            }

            "cu_read_window_text" => {
                let hwnd = args.get("hwnd").and_then(|v| v.as_i64()).unwrap_or(0) as isize;
                let lines = uia::read_window_text(hwnd).map_err(|e| e.to_string())?;
                Ok(json!({ "count": lines.len(), "lines": lines }))
            }

            "cu_find_color" => {
                let r = args.get("r").and_then(|v| v.as_u64()).unwrap_or(0).min(255) as u8;
                let g = args.get("g").and_then(|v| v.as_u64()).unwrap_or(0).min(255) as u8;
                let b = args.get("b").and_then(|v| v.as_u64()).unwrap_or(0).min(255) as u8;
                let tol = args
                    .get("tolerance")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(10)
                    .min(255) as u8;
                let region = if let Some(reg_obj) = args.get("region").and_then(|v| v.as_object()) {
                    Rect {
                        x: reg_obj.get("x").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
                        y: reg_obj.get("y").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
                        width: reg_obj
                            .get("width")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(400)
                            .max(1) as u32,
                        height: reg_obj
                            .get("height")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(400)
                            .max(1) as u32,
                    }
                } else {
                    window::foreground_window().map(|w| w.rect).unwrap_or(Rect {
                        x: 0,
                        y: 0,
                        width: 800,
                        height: 600,
                    })
                };
                let found = crate::pixel::find_color_in_region(region, (r, g, b), tol)
                    .map_err(|e| e.to_string())?;
                Ok(json!({ "found": found.is_some(), "point": found, "region": region }))
            }

            "cu_count_color_ratio" => {
                let r = args.get("r").and_then(|v| v.as_u64()).unwrap_or(0).min(255) as u8;
                let g = args.get("g").and_then(|v| v.as_u64()).unwrap_or(0).min(255) as u8;
                let b = args.get("b").and_then(|v| v.as_u64()).unwrap_or(0).min(255) as u8;
                let tol = args
                    .get("tolerance")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(10)
                    .min(255) as u8;
                let region = if let Some(reg_obj) = args.get("region").and_then(|v| v.as_object()) {
                    Rect {
                        x: reg_obj.get("x").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
                        y: reg_obj.get("y").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
                        width: reg_obj
                            .get("width")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(400)
                            .max(1) as u32,
                        height: reg_obj
                            .get("height")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(400)
                            .max(1) as u32,
                    }
                } else {
                    window::foreground_window().map(|w| w.rect).unwrap_or(Rect {
                        x: 0,
                        y: 0,
                        width: 800,
                        height: 600,
                    })
                };
                let ratio = crate::pixel::count_color_ratio(region, (r, g, b), tol)
                    .map_err(|e| e.to_string())?;
                let total_pixels = region.width * region.height;
                let matching_pixels = (ratio * (total_pixels as f64)).round() as u64;
                Ok(
                    json!({ "ratio": ratio, "matching_pixels": matching_pixels, "total_pixels": total_pixels, "region": region }),
                )
            }

            "cu_clipboard_get" => match clipboard::get_text() {
                Ok(t) => Ok(json!({ "clipboard": t })),
                Err(e) => Err(e.to_string()),
            },

            "cu_clipboard_set" => {
                let text = args.get("text").and_then(|v| v.as_str()).unwrap_or("");
                match clipboard::set_text(text) {
                    Ok(_) => Ok(json!({ "success": true, "bytes": text.len() })),
                    Err(e) => Err(e.to_string()),
                }
            }

            "cu_launch_app" => {
                let app = args.get("app").and_then(|v| v.as_str()).unwrap_or("");
                let params = args.get("params").and_then(|v| v.as_str());
                let working_dir = args.get("working_dir").and_then(|v| v.as_str());
                launch::launch_with_dir(app, params, working_dir).map_err(|e| e.to_string())?;
                Ok(json!({ "success": true, "launched": app }))
            }

            "cu_list_processes" => {
                let filter = args
                    .get("filter")
                    .and_then(|v| v.as_str())
                    .map(|f| f.to_lowercase());
                let procs = process::list_processes().map_err(|e| e.to_string())?;
                let filtered: Vec<_> = if let Some(ref f) = filter {
                    procs
                        .into_iter()
                        .filter(|p| p.exe_name.to_lowercase().contains(f))
                        .collect()
                } else {
                    procs
                };
                Ok(json!({ "processes": filtered }))
            }

            "cu_kill_process" => {
                let pid = args.get("pid").and_then(|v| v.as_u64()).map(|p| p as u32);
                if let Some(p) = pid {
                    process::kill_process(p).map_err(|e| e.to_string())?;
                    Ok(json!({ "success": true, "terminated_pid": p }))
                } else {
                    Err("Missing required 'pid' parameter".into())
                }
            }

            "cu_inspect_element_at" => {
                let x = args.get("x").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                let y = args.get("y").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                let el = uia::element_at_point(x, y).map_err(|e| e.to_string())?;
                Ok(json!({ "element": el }))
            }

            "cu_audio_beep" => {
                let freq = args
                    .get("frequency")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(750) as u32;
                let duration = args
                    .get("duration_ms")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(200) as u32;
                audio::beep(freq, duration).map_err(|e| e.to_string())?;
                Ok(
                    json!({ "success": true, "beep": "dispatched", "frequency": freq, "duration_ms": duration }),
                )
            }

            "cu_audio_volume" => {
                if let Some(set_val) = args.get("set_percent").and_then(|v| v.as_u64()) {
                    let _ = audio::set_volume(set_val as u32);
                }
                let vol = audio::get_volume().map_err(|e| e.to_string())?;
                let mute = audio::get_mute().unwrap_or(false);
                Ok(json!({ "volume_percent": vol, "is_muted": mute }))
            }

            "cu_sysinfo" => match system::get_system_info() {
                Ok(info) => Ok(json!({ "sysinfo": info })),
                Err(e) => Err(e.to_string()),
            },

            "cu_resolve_association" => {
                let target = args.get("target").and_then(|v| v.as_str()).unwrap_or("");
                let exe = system::resolve_file_association(target).map_err(|e| e.to_string())?;
                Ok(json!({ "success": true, "target": target, "executable": exe }))
            }

            "cu_system_sound" => {
                let sound = args
                    .get("sound")
                    .and_then(|v| v.as_str())
                    .unwrap_or("default");
                system::play_system_sound(sound).map_err(|e| e.to_string())?;
                Ok(json!({ "success": true, "played": sound }))
            }

            "cu_special_folder" => {
                let name = args
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("desktop");
                let path = system::get_special_folder(name).map_err(|e| e.to_string())?;
                Ok(json!({ "success": true, "name": name, "path": path }))
            }

            "cu_check_modal" => {
                let hwnd = args.get("hwnd").and_then(|v| v.as_i64()).unwrap_or(0) as isize;
                let modal = window::get_blocking_modal(hwnd).map_err(|e| e.to_string())?;
                Ok(json!({
                    "has_blocking_modal": modal.is_some(),
                    "modal": modal
                }))
            }

            "cu_browser_open" => {
                let url = args.get("url").and_then(|v| v.as_str()).unwrap_or("");
                if url.trim().is_empty() {
                    return Err("Missing required 'url' argument".into());
                }
                let browser_exe = args.get("browser").and_then(|v| v.as_str());
                let new_window = args
                    .get("new_window")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let st =
                    browser::open_url(url, browser_exe, new_window).map_err(|e| e.to_string())?;
                Ok(json!({
                    "success": true,
                    "normalized_url": browser::normalize_url_or_query(url),
                    "browser_state": st
                }))
            }

            "cu_browser_navigate" => {
                let url = args.get("url").and_then(|v| v.as_str()).unwrap_or("");
                if url.trim().is_empty() {
                    return Err("Missing required 'url' argument".into());
                }
                let new_tab = args
                    .get("new_tab")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let wait_load_ms = args
                    .get("wait_load_ms")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(2000);
                let st =
                    browser::navigate(url, new_tab, wait_load_ms).map_err(|e| e.to_string())?;
                Ok(json!({
                    "success": true,
                    "normalized_url": browser::normalize_url_or_query(url),
                    "browser_state": st
                }))
            }

            "cu_browser_search" => {
                let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
                if query.trim().is_empty() {
                    return Err("Missing required 'query' argument".into());
                }
                let engine = args.get("engine").and_then(|v| v.as_str());
                let new_tab = args
                    .get("new_tab")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let st = browser::search_web(query, engine, new_tab).map_err(|e| e.to_string())?;
                Ok(json!({
                    "success": true,
                    "search_url": browser::build_search_url(query, engine),
                    "browser_state": st
                }))
            }

            "cu_browser_action" => {
                let act = args
                    .get("action")
                    .and_then(|v| v.as_str())
                    .unwrap_or("new_tab");
                let tab_index = args
                    .get("tab_index")
                    .and_then(|v| v.as_u64())
                    .map(|v| v as u32);
                let st = browser::browser_action(act, tab_index).map_err(|e| e.to_string())?;
                Ok(json!({
                    "success": true,
                    "action": act,
                    "browser_state": st
                }))
            }

            "cu_browser_get_state" => {
                let hwnd = args
                    .get("hwnd")
                    .and_then(|v| v.as_i64())
                    .map(|v| v as isize);
                let fallback_clip = args
                    .get("fallback_clipboard")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let mut st = browser::get_browser_state(hwnd).map_err(|e| e.to_string())?;
                if st.active_url.is_none() && fallback_clip {
                    if let Ok(Some(u)) = browser::get_active_url(Some(st.hwnd), true) {
                        st.active_url = Some(u);
                    }
                }
                Ok(json!({
                    "success": true,
                    "browser_state": st
                }))
            }

            "cu_browser_read_page" => {
                let hwnd = args
                    .get("hwnd")
                    .and_then(|v| v.as_i64())
                    .map(|v| v as isize);
                let max_items = args
                    .get("max_items")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(120) as usize;
                if let Some(find_txt) = args
                    .get("find_text")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                {
                    let _ = browser::find_in_page(find_txt);
                }
                let page =
                    browser::read_page_content(hwnd, max_items).map_err(|e| e.to_string())?;
                Ok(json!({
                    "success": true,
                    "page": page
                }))
            }

            "cu_diagnostics" => {
                let report = crate::diagnostics::run_diagnostics();
                Ok(json!(report))
            }

            "cu_safety_policy" => {
                if let Some(mode_str) = args.get("mode").and_then(|v| v.as_str()) {
                    let parsed = crate::policy::SafetyMode::parse(mode_str)
                        .ok_or_else(|| format!("Invalid safety mode '{}'", mode_str))?;
                    env.policy_mut().mode = parsed;
                }
                if let Some(arr) = args.get("allow_apps").and_then(|v| v.as_array()) {
                    env.policy_mut().allow_apps = arr
                        .iter()
                        .filter_map(|v| v.as_str().map(|s| s.to_string()))
                        .collect();
                }
                if let Some(arr) = args.get("block_apps").and_then(|v| v.as_array()) {
                    env.policy_mut().block_apps = arr
                        .iter()
                        .filter_map(|v| v.as_str().map(|s| s.to_string()))
                        .collect();
                }
                if let Some(b) = args.get("guard_terminals").and_then(|v| v.as_bool()) {
                    env.policy_mut().guard_terminals = b;
                }
                if let Some(b) = args.get("guard_passwords").and_then(|v| v.as_bool()) {
                    env.policy_mut().guard_passwords = b;
                }
                if let Some(b) = args
                    .get("guard_non_tabbed_shortcuts")
                    .and_then(|v| v.as_bool())
                {
                    env.policy_mut().guard_non_tabbed_shortcuts = b;
                }
                if let Some(b) = args
                    .get("revalidate_before_click")
                    .and_then(|v| v.as_bool())
                {
                    env.set_revalidate_before_click(b);
                }
                if let Some(n) = args.get("max_steps_per_batch").and_then(|v| v.as_u64()) {
                    env.policy_mut().max_steps_per_batch = Some(n as usize);
                }
                Ok(json!({
                    "policy": env.policy(),
                    "revalidate_before_click": env.revalidate_before_click()
                }))
            }

            "cu_human_takeover" => {
                let act = args
                    .get("action")
                    .and_then(|v| v.as_str())
                    .unwrap_or("status");
                if let Some(tol) = args.get("pointer_tolerance_px").and_then(|v| v.as_f64()) {
                    env.takeover_mut().pointer_tolerance_px = tol.max(1.0);
                }
                match act {
                    "enable" => {
                        let hooks = args
                            .get("install_hooks")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(true);
                        env.takeover_mut().enable(hooks);
                    }
                    "disable" => {
                        env.takeover_mut().disable();
                    }
                    "pause" => {
                        let reason = args
                            .get("reason")
                            .and_then(|v| v.as_str())
                            .unwrap_or("Paused via cu_human_takeover");
                        env.takeover_mut().pause(reason);
                    }
                    "resume" => {
                        env.takeover_mut().resume();
                    }
                    _ => {}
                }
                Ok(json!(env.takeover().status()))
            }

            "cu_focused_edit" => {
                if let Some(text) = args.get("insert_text").and_then(|v| v.as_str()) {
                    let expected_hwnd = args
                        .get("expected_hwnd")
                        .and_then(|v| v.as_i64())
                        .map(|h| h as isize);
                    let route = crate::edit::insert_focused_text_in_window(text, expected_hwnd)
                        .map_err(|e| e.to_string())?;
                    Ok(json!({
                        "success": true,
                        "inserted_chars": text.chars().count(),
                        "route": route
                    }))
                } else {
                    let info = crate::edit::inspect_focused_edit().map_err(|e| e.to_string())?;
                    Ok(json!(info))
                }
            }

            "cu_reveal_file" => {
                let path = args
                    .get("path")
                    .and_then(|v| v.as_str())
                    .ok_or("Missing 'path' argument")?;
                let resolved = system::reveal_in_explorer(path).map_err(|e| e.to_string())?;
                Ok(json!({
                    "success": true,
                    "revealed_path": resolved
                }))
            }

            "cu_telemetry" => {
                let rec = crate::telemetry::global_telemetry();
                if args.get("reset").and_then(|v| v.as_bool()).unwrap_or(false) {
                    rec.reset();
                }
                if let Some(log_file) = args.get("log_file").and_then(|v| v.as_str()) {
                    let include_text = args
                        .get("include_text")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    rec.configure_file(std::path::Path::new(log_file), include_text)
                        .map_err(|e| e.to_string())?;
                }
                let limit = args
                    .get("recent_limit")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(20) as usize;
                Ok(json!(rec.summary(limit)))
            }

            "cu_motor_act" => {
                let raw = args
                    .get("raw")
                    .and_then(|v| v.as_str())
                    .ok_or("Missing 'raw' argument")?;
                let mut ex = crate::motor::MotorExecutor::new();
                ex.slice_ms = args.get("slice_ms").and_then(|v| v.as_u64()).unwrap_or(22);
                ex.dry_run = args
                    .get("dry_run")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                ex.human_stop = args
                    .get("human_stop")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let res = ex.execute_raw(raw).map_err(|e| e.to_string())?;
                Ok(json!(res))
            }

            "cu_do" => {
                let command = args
                    .get("command")
                    .and_then(|v| v.as_str())
                    .ok_or("Missing 'command' argument")?;
                let dry_run = args
                    .get("dry_run")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let res = crate::intent::run_intent(command, dry_run).map_err(|e| e.to_string())?;
                Ok(json!(res))
            }

            "cu_sync_schemas" => {
                let count = sync_all_mcp_schemas().map_err(|e| e.to_string())?;
                Ok(json!({ "success": true, "schemas_synced": count }))
            }

            unknown => Err(format!("Unknown tool: {}", unknown)),
        }
    })();

    let elapsed_ms = call_start.elapsed().as_millis() as u64;
    let raw_text_arg = args
        .get("text")
        .or_else(|| args.get("insert_text"))
        .and_then(|v| v.as_str());
    crate::telemetry::global_telemetry().record(
        "mcp_tool",
        name,
        elapsed_ms,
        result.is_ok(),
        raw_text_arg,
        result.as_ref().err().map(|s| s.as_str()),
    );

    match result {
        Ok(data) => {
            let mut content = Vec::new();
            if let Some(png_b64) = data.get("png_base64").and_then(|v| v.as_str()) {
                content.push(json!({
                    "type": "image",
                    "data": png_b64,
                    "mimeType": "image/png"
                }));
                let mut meta = data.clone();
                if let Some(obj) = meta.as_object_mut() {
                    obj.remove("png_base64");
                }
                content.push(json!({
                    "type": "text",
                    "text": serde_json::to_string(&meta).unwrap()
                }));
            } else if let Some(jpg_b64) = data.get("jpeg_base64").and_then(|v| v.as_str()) {
                content.push(json!({
                    "type": "image",
                    "data": jpg_b64,
                    "mimeType": "image/jpeg"
                }));
                let mut meta = data.clone();
                if let Some(obj) = meta.as_object_mut() {
                    obj.remove("jpeg_base64");
                }
                content.push(json!({
                    "type": "text",
                    "text": serde_json::to_string(&meta).unwrap()
                }));
            } else {
                content.push(json!({
                    "type": "text",
                    "text": serde_json::to_string(&data).unwrap()
                }));
            }
            JsonRpcResponse {
                jsonrpc: "2.0",
                id,
                result: Some(json!({
                    "content": content,
                    "isError": false
                })),
                error: None,
            }
        }
        Err(err_msg) => JsonRpcResponse {
            jsonrpc: "2.0",
            id,
            result: Some(json!({
                "content": [{
                    "type": "text",
                    "text": format!("Error: {}", err_msg)
                }],
                "isError": true
            })),
            error: None,
        },
    }
}
