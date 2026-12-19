# Parity & Technical Surpassing Audit: `computeruse` vs `airglide`

> **Audit Date:** 2026-12-19  
> **Reference Repository:** `https://github.com/castor639/airglide` (macOS Swift + Windows .NET 8/WPF port)  
> **Target Repository:** `https://github.com/MartinsMessias/computeruse` (Pure Rust Windows engine, CLI & MCP server)

---

## 1. Executive Summary

`airglide` and `computeruse` solve complementary slices of the same core problem: **reliable, fast, OS-native desktop control on Windows**.

- **`computeruse`** already excels as a **pure-Rust headless automation engine, CLI (`cu`), and MCP 2024-11-05 server** with sub-millisecond Set-of-Marks (`cu_observe`), zero-roundtrip batch execution (`cu_batch` + Compact DSL), Native Browser Use (`src/browser.rs`), parametric vector canvas drawing (`src/canvas.rs`), CoreAudio WASAPI control, and zero runtime dependencies.
- **`airglide`** excels in **hardened execution safety, OS-level input integrity, human-in-the-loop protection, target revalidation, loop/stall recovery, structured latency telemetry, and environment diagnostics** — backed by an unusually disciplined suite of deterministic core tests and live desktop checks.

This audit maps every module across both repositories, identifies what must be preserved in `computeruse`, classifies all architectural/engineering gaps into **P0 / P1 / P2**, and defines an executable, verifiable engineering plan to reach **full parity on desktop automation reliability and surpass `airglide` in speed, ergonomics, MCP depth, and zero-dependency native execution**.

---

## 2. Module-by-Module Comparative Inventory

| Capability / Domain | `airglide` (Reference) | `computeruse` (Current Baseline) | Parity Verdict & Gap |
|---|---|---|---|
| **Build & CI Health** | Clean `dotnet test` + `dotnet build` + live desktop `[Check]` suite + reproducible SHA-256 release script | `cargo test` **BROKEN** (`examples/autonomous_agent.rs` missing fields); `cargo clippy -- -D warnings` fails (invisible chars in `browser.rs`, collapsible ifs, needless borrows); `cargo fmt --check` fails | **P0 Gap** — CI pipeline is currently red on `main`. |
| **Synthetic Input Provenance (`dwExtraInfo`)** | Every `SendInput` mouse/key event carries `OwnInputTag`, enabling exact separation of agent vs. human input | `dwExtraInfo: 0` on all mouse & keyboard `SendInput` calls | **P0 Gap** — Impossible to distinguish agent input from physical user input. |
| **UIPI / Process Integrity Checks** | `LiveDesktopDriver.Integrity(pid)` reads `TokenIntegrityLevel` (`0x2000` vs `0x3000`) to detect elevated windows before injecting input | No integrity check; `SendInput` silently drops events into Admin/elevated windows | **P0 Gap** — Silent input drops with no diagnostic error. |
| **Pre-Input Hit-Test & Target Revalidation** | `VerifyHit(point, pid)` + `NativeControl.Revalidate()` verify foreground PID, window geometry, and `WindowFromPoint` occlusion before clicking | `ClickMark` / `FillMark` click cached `el.center` without checking if window moved, resized, lost focus, or was occluded | **P0 Gap** — Stale SoM snapshots can click wrong windows/popups. |
| **Exact Cursor Placement & Stuck-Key Safety** | `Place()` verifies `GetCursorPos == target` with `SetCursorPos` fallback; `PostMouseUp()` always releases button/modifiers even on failure | `move_to()` ignores `SendInput` error and does not verify landing; `drag()` / `long_click()` do not release button on mid-action error | **P0 Gap** — Potential stuck mouse buttons and 1px DPI drift. |
| **Focus Acquisition Fidelity** | `Foreground()` retries `SetForegroundWindow` via zero-delta tagged mouse move (`MOUSEEVENTF_MOVE`) without sending Alt | `focus_window()` falls back to pressing `Alt` key, which can accidentally activate app ribbon/menu keytips | **P0 Gap** — Alt fallback causes menu-focus side effects. |
| **Safety Policy & Sensitive Target Guardrails** | `ReviewPolicy.cs` + `TabbedApps.cs`: classifies outbound sends, permanent deletion, financial actions, terminals, password fields, Run/Settings dialogs, draft-only mode, tabbed vs non-tabbed apps | No policy engine; `Ctrl+W` / destructive shortcuts / terminal input / password fields have no guardrail or risk metadata | **P1 Gap** — Unsafe for autonomous/unattended enterprise agents. |
| **Human Takeover Protection** | `HumanTakeoverMonitor` + `HumanControl.cs` (`WH_MOUSE_LL` + `WH_KEYBOARD_LL` ignoring `OwnInputTag`): yields immediately if human moves pointer, clicks, types, or switches apps | None; agent loops/batches fight the user's cursor and keyboard | **P1 Gap** — Critical UX & safety feature for shared desktops. |
| **Stall / Loop Detection & Duplicate Action Guard** | `StallDetector` stops unchanged loops; `DuplicateActionGuard` tracks `(action, before_hash, after_hash)` to prevent double-apply on retries; `PixelDiff` computes quantitative grayscale diff ratio | Binary FNV-1a checksum only; `run_loop` and `cu_batch` have no stall detector or duplicate-edit guard | **P1 Gap** — Agents can loop blindly or double-submit on retries. |
| **Focused Edit Inspection & Direct `EM_REPLACESEL`** | `FocusedEdit.cs`: inspects focused `Edit`/`RichEdit` or UIA field (text, selection range, `IsPassword`, `IsReadOnly`) and inserts directly via `SendMessageTimeoutW(EM_REPLACESEL)` | `type_text` / `paste_text` only; no focused-field metadata or direct `EM_REPLACESEL` fast path | **P1 Gap** — Slower & blind to password/read-only fields. |
| **Diagnostics & Permissions Probe** | `PermissionsState.cs` + `SetupChecks.cs`: probes input desktop, UIA responsiveness (timeout-bounded), screen capture, process elevation, and elevated blocking windows | No unified health check / doctor command or MCP diagnostic tool | **P1 Gap** — Hard to diagnose UIPI/UIA/locked-desktop issues. |
| **Structured Latency & Step Telemetry** | `Timings.cs` + `ActionLatencyTracker`: monotonic ms timings per step, privacy-redacted by default (`--timings`, `--timings-text`), summary stats | Ad-hoc `eprintln!` logs; no structured timings or session metrics | **P1 Gap** — Limited observability and performance benchmarking. |
| **File Reveal in Explorer** | `FileReveal.cs`: `SHParseDisplayName` + `SHOpenFolderAndSelectItems` (with `explorer.exe /select` fallback) | Not implemented | **P1 Gap** — High-utility ergonomic OS primitive. |
| **Set-of-Marks Perception** | 48 controls flat list + JPEG screenshot per step | `< 1.8 KB` categorized SoM (`Tools/Buttons`, `Palette/Items`, `Inputs/Controls`, `Menus/Other`) + crop-aware PNG badges | **`computeruse` Advantage** — Preserve & enhance with stale/occlusion validation. |
| **Atomic Batching & DSL** | Single action per LLM turn (with local grammar shortcuts) | `cu_batch`, `cu_fill_mark`, `cu_save_file_as`, Compact DSL (`cu exec`), `cu repl` | **`computeruse` Advantage** — Preserve & enhance with policy/takeover/stall hooks. |
| **Native Browser Use** | Generic shortcuts + address bar heuristics | Full `src/browser.rs` (6 MCP tools, 1 resource, UIA DOM Markdown reader, multi-engine search, tab management) | **`computeruse` Advantage** — Preserve & add tabbed-app guard synergy. |
| **Vector Canvas Engine** | Native WPF drawing window for charts/diagrams/clocks | Parametric `DynamicCanvas` for driving any host canvas (Paint, etc.) with polar math, splines, gears, stippling | **`computeruse` Advantage** — Preserve completely. |
| **Protocol & Footprint** | Desktop GUI Assistant (macOS Swift / Windows .NET 8 WPF + Whisper + FFmpeg); not an MCP server | Pure-Rust single binary (`cu.exe`), full MCP 2024-11-05 server (60+ tools, 5+ resources, prompts), ~10ms startup | **`computeruse` Advantage** — Preserve & expand MCP tools/resources. |
| **Voice / Movie Studio / GUI Overlay** | Integrated Whisper STT, ElevenLabs TTS, FFmpeg video editor, WPF floating bar | Out of scope for headless pure-Rust MCP/CLI automation engine (see `DECISIONS.md` ADR-001) | **Deliberate Architectural Boundary** |

---

## 3. Strengths of `computeruse` That Must Be Preserved (Zero Regression Contract)

1. **Zero external runtime dependencies** — pure Rust compiled into a single `cu.exe` binary.
2. **All 60 existing MCP tools, 5 live resources, and operational prompt** keep backwards-compatible names, parameters, and JSON output contracts.
3. **Permissive default execution mode** — existing scripts, CI tests, and MCP workflows continue working without interactive blocking prompts unless `Guarded` / `Strict` / `DraftOnly` safety policy is explicitly enabled.
4. **Sub-millisecond `cu_observe` digest (`< 1.8 KB`)** and `step_fast` batch optimization.
5. **All 26 existing integration tests** in `tests/integration.rs` must continue passing with zero behavioral regressions.

---

## 4. Prioritized Gap Classification & Phased Execution Plan

### Phase P0 — Critical Core, Build Health & OS Input Hardening
| ID | Gap / Upgrade | Files Affected | Objective Acceptance Criteria |
|---|---|---|---|
| **P0-1** | Fix broken `examples/autonomous_agent.rs`, all `clippy -D warnings` errors (including invisible U+200B characters in `src/browser.rs`), and `rustfmt` compliance | `examples/autonomous_agent.rs`, `src/browser.rs`, `src/mcp.rs`, codebase-wide | `cargo check --all-targets`, `cargo test --no-run`, `cargo clippy --all-targets -- -D warnings`, and `cargo fmt --check` all exit `0`. |
| **P0-2** | **Tagged Synthetic Input (`OWN_INPUT_TAG`)**, **Exact Cursor Placement Verification**, **RAII/Error-Safe Mouse & Modifier Release**, and **Zero-Delta Tagged Mouse Foreground Trick** | `src/desktop.rs`, `src/mouse.rs`, `src/keyboard.rs`, `src/window.rs`, `src/error.rs` | Every `SendInput` event carries `CU_OWN_INPUT_TAG`; `move_to` verifies cursor position; `drag`/`long_click` guarantee button release on error; `focus_window` tries zero-delta mouse move before Alt fallback; unit/integration tests verify tag & error variants. |
| **P0-3** | **UIPI / Process Integrity Level Verification** & **Pre-Input Hit-Test Verification (`verify_hit`)** | `src/desktop.rs`, `src/window.rs`, `src/error.rs` | `process_integrity_level(pid)` and `can_drive_process(pid)` read Windows `TokenIntegrityLevel` accurately; `verify_point_hits_window(point, hwnd)` checks `WindowFromPoint` + `GetAncestor(GA_ROOT)` + owned popups; new `CuError::PermissionDenied`, `CuError::StaleTarget`, `CuError::PolicyBlocked`, `CuError::HumanTakeover`, `CuError::Stalled` variants. |
| **P0-4** | **SoM Target Revalidation (`revalidate_mark`)** | `src/som.rs`, `src/agent.rs` | `SomSnapshot` stores target `pid` and supports `revalidate_window` / `revalidate_mark(mark_id, tolerance_px)` detecting closed window, foreground change, window move/resize, and point occlusion; `AgentEnvironment` supports auto-revalidation / re-observation before mark clicks. |

### Phase P1 — Safety Policy, Human Takeover, Recovery, Diagnostics, Telemetry & OS Ergonomics
| ID | Gap / Upgrade | Files Affected | Objective Acceptance Criteria |
|---|---|---|---|
| **P1-1** | **Safety Policy & Risk Classification Engine + Tabbed-App Guard** (`src/policy.rs`) | `src/policy.rs`, `src/agent.rs`, `src/lib.rs`, `src/mcp.rs` | Classifies actions (`SafeObservation`, `StandardInput`, `OutboundSend`, `PermanentDeletion`, `FinancialTransaction`, `SettingOrPermissionChange`, `TerminalCommand`, `PasswordField`); detects terminals, password fields, outbound apps, and non-tabbed apps; supports `Permissive`, `Guarded`, `Strict`, `DraftOnly` modes + per-app allow/block lists; exposed via `cu_safety_policy` & `cu_check_action_risk`. |
| **P1-2** | **Human Takeover Protection** (`src/takeover.rs`) | `src/takeover.rs`, `src/agent.rs`, `src/lib.rs`, `src/mcp.rs` | Background `WH_MOUSE_LL` + `WH_KEYBOARD_LL` watcher ignoring `CU_OWN_INPUT_TAG` + pointer-drift & foreground-switch detection; `HumanTakeoverMonitor` with enable/disable/pause/resume/status; checked in `AgentEnvironment` before actions when active; exposed via `cu_human_takeover`. |
| **P1-3** | **Quantitative `PixelDiff`, `StallDetector`, and `DuplicateActionGuard`** (`src/recovery.rs`, `src/pixel.rs`) | `src/pixel.rs`, `src/recovery.rs`, `src/agent.rs`, `src/lib.rs` | `pixel::diff_region` returns `(changed_pixels, total_pixels, ratio, optional_focus_ratio)` on downsampled luma grid; `StallDetector` detects repeated unchanged UI/visual steps; `DuplicateActionGuard` prevents duplicate re-execution on retries; integrated into `AgentEnvironment::run_loop` & `cu_batch` telemetry. |
| **P1-4** | **Focused Edit Inspection & Direct `EM_REPLACESEL` Fast Path** (`src/edit.rs`) | `src/edit.rs`, `src/keyboard.rs`, `src/lib.rs`, `src/mcp.rs`, `src/bin/cu.rs` | Inspects focused Win32 `Edit`/`RichEdit` & UIA control (`text`, `selection_start`, `selection_len`, `is_password`, `is_read_only`, `class_name`, `route`); `insert_focused_text` uses `SendMessageTimeoutW(EM_REPLACESEL)` when safe; exposed via `cu_focused_edit` & `cu focused-edit`. |
| **P1-5** | **Environment Diagnostics / Doctor** (`src/diagnostics.rs`) | `src/diagnostics.rs`, `src/lib.rs`, `src/mcp.rs`, `src/bin/cu.rs` | Probes DPI awareness, input desktop access, timeout-bounded UIA responsiveness, GDI screen capture, current elevation/integrity level, elevated windows blocking UIPI, monitor topology, and active safety/takeover status; exposed via `cu doctor`, `cu_diagnostics`, and MCP resource `desktop://diagnostics`. |
| **P1-6** | **Structured Step Latency & Telemetry Engine** (`src/telemetry.rs`) | `src/telemetry.rs`, `src/agent.rs`, `src/mcp.rs`, `src/bin/cu.rs` | Monotonic millisecond telemetry per action/tool call, optional JSONL writer (`--timings [path]` / `CU_TIMINGS_FILE`), privacy-redacted by default (`--timings-text` opt-in), session summary (`count`, `p50_ms`, `p95_ms`, `max_ms`, `errors`); exposed via `cu_telemetry` & resource `desktop://telemetry`. |
| **P1-7** | **File Reveal in Explorer** | `src/system.rs`, `src/lib.rs`, `src/mcp.rs`, `src/bin/cu.rs` | `reveal_in_explorer(path)` uses `SHParseDisplayName` + `SHOpenFolderAndSelectItems` with `explorer.exe /select` fallback; exposed via `cu reveal <path>` & `cu_reveal_file`. |

### Phase P2 — Test Depth, Documentation Synchronization, Release & CI Hardening
| ID | Gap / Upgrade | Files Affected | Objective Acceptance Criteria |
|---|---|---|---|
| **P2-1** | Comprehensive Unit & Integration Test Suite | `tests/integration.rs`, module unit tests | Deterministic unit tests for Policy, TabbedApps, Recovery (`StallDetector`, `DuplicateActionGuard`), `PixelDiff`, `HumanTakeoverMonitor`, `Timings`, and live Windows integration tests for UIPI integrity, hit-test, diagnostics, focused-edit, and SoM revalidation. |
| **P2-2** | Autonomous Documentation & MCP Schema Sync | `README.md`, `AGENTS.md`, `Cargo.toml`, `docs/ARCHITECTURE.md`, `llms.txt`, `llms-full.txt`, `src/mcp.rs` | Accurate tool count (66 MCP tools, 7 MCP resources), updated CLI/Rust examples, synced Antigravity MCP schemas via `cu.exe mcp --sync`. |
| **P2-3** | CI Workflow Hardening & Final End-to-End Verification | `.github/workflows/ci.yml` | CI builds all targets (including examples), runs tests, clippy `-D warnings`, and `rustfmt --check`; full local verification green. |
