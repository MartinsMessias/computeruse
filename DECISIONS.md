# Architecture Decision Records (`DECISIONS.md`)

This document records autonomous technical decisions made during the `computeruse` vs `airglide` parity and technical surpassing mission.

---

## ADR-001: Pure-Rust Headless Engine Scope vs. Desktop Voice/GUI Assistant

- **Context:** `airglide` is an interactive end-user desktop assistant (macOS Swift + Windows .NET 8/WPF) that bundles a floating overlay bar, Whisper STT, ElevenLabs TTS, an FFmpeg movie editor, and built-in chart/clock windows. `computeruse` is a pure-Rust headless Windows computer-use library, CLI (`cu`), and MCP 2024-11-05 server designed for external AI agents (Claude, Cursor, Antigravity, custom loops).
- **Decision:** Port and surpass **100% of `airglide`'s OS-level desktop automation, safety, reliability, revalidation, human-takeover, recovery, diagnostics, and telemetry architecture** into pure Rust inside `computeruse`, while deliberately keeping `computeruse` free of heavyweight GUI overlays, audio-transcription runtimes (Whisper), and FFmpeg video editors.
- **Trade-off:** `computeruse` maintains its `< 10ms` startup time, single-binary zero-dependency footprint, and pure-Rust maintainability while gaining enterprise-grade input safety, human-in-the-loop protection, and observability.

---

## ADR-002: Default Safety Policy Mode (`Permissive`) with Opt-In `Guarded` / `Strict` / `DraftOnly`

- **Context:** `airglide` prompts the human interactively (`Allow once` / `Decline`) via a WPF dialog for risky actions. `computeruse` runs headlessly over CLI and MCP stdio where blocking on a GUI popup would hang autonomous MCP clients and break existing automated test suites.
- **Decision:** Introduce a full `SafetyPolicy` engine (`src/policy.rs`) supporting `Permissive` (default, classifies risk and attaches metadata without breaking backwards compatibility), `Guarded` (blocks irreversible/high-risk actions such as outbound sends, permanent deletions, financial transactions, password fields, and terminals unless explicitly overridden via `force: true` or app grant), `Strict` (requires explicit `allow_apps` allowlist and blocks all risky categories), and `DraftOnly` (strictly blocks outbound send actions). Policy can be configured via `CU_SAFETY_MODE`, Rust API, or `cu_safety_policy` MCP tool.
- **Trade-off:** Zero breaking changes for existing MCP/CLI users while giving production agents deterministic, auditable safety guardrails superior to ad-hoc prompt instructions.

---

## ADR-003: Input Provenance Tagging (`CU_OWN_INPUT_TAG`) & Opt-In Low-Level Human Takeover Hooks

- **Context:** Installing global `WH_MOUSE_LL` / `WH_KEYBOARD_LL` hooks unconditionally on every short-lived CLI invocation (`cu click`, `cu screen-size`) adds unnecessary thread startup overhead for one-shot commands.
- **Decision:** Always tag **every** `SendInput` mouse and keyboard event with a dedicated `CU_OWN_INPUT_TAG` (`0x4355_494E_5055_5400usize`, `"CUINPUT\0"`) at zero runtime cost. Start the background low-level input hook thread lazily only when `HumanTakeoverMonitor::start_hooks()` is enabled (e.g., via `cu_human_takeover` MCP tool, `AgentEnvironment::enable_human_takeover()`, or `CU_HUMAN_TAKEOVER=1`). Even without hooks enabled, pointer-drift and foreground-app-switch detection remain available via lightweight `GetCursorPos` / `GetForegroundWindow` checks.
- **Trade-off:** One-shot CLI calls stay sub-10ms fast, while long-running MCP servers and autonomous agent loops gain full physical-input takeover detection with zero false positives from `computeruse`'s own injected input.

---

## ADR-004: Zero-Delta Tagged Mouse Move Foreground Fallback Before `Alt` Key

- **Context:** Windows restricts `SetForegroundWindow` from background processes. Previously, `computeruse` immediately fell back to pressing the `Alt` key, which can accidentally trigger Win32/Ribbon menu bar accelerators (`KeyTips`) in apps like Word, Paint, Excel, and Explorer.
- **Decision:** Adopt `airglide`'s cleaner strategy: after direct `SetForegroundWindow` (with `AttachThreadInput`), first dispatch a zero-delta tagged mouse move (`MOUSEEVENTF_MOVE`, `dx=0, dy=0, dwExtraInfo=CU_OWN_INPUT_TAG`) so Windows recognizes this process as the last input sender without delivering any keystroke or click to any app. Only fall back to `Alt` if `SetForegroundWindow` still fails to make the target window foreground.
- **Trade-off:** Dramatically fewer unintended menu activations while preserving maximum focus reliability across stubborn UWP/Win32 windows.

---

## ADR-005: Privacy-First Structured Telemetry (`--timings` vs `--timings-text`)

- **Context:** Debugging agent latency requires step-by-step millisecond breakdowns, but logging raw typed text or clipboard contents by default risks leaking secrets or PII to disk.
- **Decision:** Mirror `airglide`'s privacy-by-default design: telemetry records timestamps, operation names, durations (`ms`), outcomes, and character lengths, while omitting raw text payloads unless `--timings-text` (or `CU_TIMINGS_TEXT=1`) is explicitly set.
- **Trade-off:** Safe to enable in production and bug reports by default.

---

## ADR-006: OpenSkydive 6-Slice Visual-Motor Protocol & Native Windows Motor Server

- **Context:** OpenAI Skydive and the community open-source `OpenSkydive` project achieve real-time, human-like continuous desktop control by pairing a fixed-FPS JPEG screen feed (with the live cursor arrow rendered directly into the frame) with a strict 6-slice motor action protocol (`100ms` per slice = `600ms` per chunk, relative `(dx, dy)` mouse deltas, simultaneous button/key holds, `round_ties_even` banker's rounding). `OpenSkydive` originally required Docker/Linux + X11 + Python + QEMU, leaving native Windows users without a zero-overhead motor runtime.
- **Decision:** Implement the complete OpenSkydive 6-slice contract natively in pure Rust (`src/motor.rs`) with 100% pass against the official `spec/vectors/contract.json` test vectors, plus a zero-dependency native Windows HTTP motor server (`cu motor-server` with `/health`, `/frame.jpg`, `/act`, `/pause`, `/resume`, `/release_held` and constant-time bearer/header token auth), cursor-embedded JPEG capture (`src/screen.rs`), left/right modifier keys + F13–F24 (`src/keyboard.rs`), and the `cu_motor_act` MCP tool.
- **Trade-off:** `computeruse` supports both high-level sub-token UIA/SoM perception AND real-time continuous visual-motor loops natively on Windows without Docker, Python, or X11.

---

## ADR-007: Offline Zero-LLM Deterministic Intent Router (`cu do` / `cu_do`)

- **Context:** A major reason `airglide` feels "instantaneous" on everyday desktop commands (opening apps, math/calculator, switching windows, scrolling, closing tabs, volume control, revealing files, pressing shortcuts) is its zero-LLM local deterministic router that resolves common requests in `< 1ms` instead of incurring a 1–3s LLM roundtrip.
- **Decision:** Add a pure-Rust, zero-LLM deterministic intent parser and executor (`src/intent.rs`) supporting both English and Portuguese everyday commands, exposed via `cu do "<command>" [--dry-run]` and the `cu_do` MCP tool. Unmatched complex commands cleanly return `handled: false` so higher-level LLM/SoM/motor planners can take over seamlessly.
- **Trade-off:** Zero external dependencies and `< 1ms` CPU parse latency for everyday OS actions, while preserving full generality for complex multi-step UI tasks.

---

## ADR-008: Strict Foreground Verification & System Security Dialog Guard

- **Context:** Live Windows desktop testing uncovered a critical real-world failure mode: when a protected Windows Security / Credential UI dialog (`Shell_SystemDialog`, `Credential Dialog Xaml Host`, e.g., `PickerHost.exe`) holds foreground focus, `SetForegroundWindow` targeting another application (like Notepad) can silently fail to transfer focus, causing naive text-insertion helpers to type directly into the Windows Security prompt.
- **Decision:** Add `window::is_system_security_dialog`, `window::focus_window_verified`, `RiskCategory::SystemSecurityDialog` in `src/policy.rs`, extend `window::get_blocking_modal` to detect `Shell_SystemDialog`, and add `edit::insert_focused_text_in_window(text, expected_hwnd)` which refuses to type into security dialogs or mismatched foreground windows and enforces UIPI privilege checks before any keystroke or `EM_REPLACESEL` injection.
- **Trade-off:** Eliminates silent cross-window text leakage into OS credential/security prompts at the cost of a single sub-millisecond `GetForegroundWindow` + class/title verification per text-insertion call.
