//! Pure-Rust implementation of the OpenSkydive 6-slice visual-motor contract
//! (`<|action_start|>dx dy wheel<|action_sep|>S0..S5<|action_end|>`) plus a
//! zero-dependency native Windows HTTP desktop agent (`cu motor-server`).
//!
//! Endpoints served by `run_motor_server`:
//! - `GET  /health`       — JSON status (`platform: "windows"`, screen, cursor, paused, held)
//! - `GET  /frame.jpg`    — 1280x720 JPEG with composited live cursor arrow
//! - `POST /act`          — parse & execute a 6-slice motor chunk
//! - `POST /pause`        — pause execution & release all held keys/buttons
//! - `POST /resume`       — resume execution
//! - `POST /release_held` — immediately release all held keys/buttons

use crate::error::{CuError, Result};
use crate::keyboard;
use crate::mouse;
use crate::screen;
use crate::types::{MouseButton, Point};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const MOTOR_W: u32 = 1280;
pub const MOTOR_H: u32 = 720;
pub const NUM_SLICES: usize = 6;
pub const MAX_MOUSE_DELTA: i32 = 10_000;
pub const MAX_WHEEL_DELTA: i32 = 120;

const ACTION_START: &str = "<|action_start|>";
const ACTION_SEP: &str = "<|action_sep|>";
const ACTION_END: &str = "<|action_end|>";
const THOUGHT_START: &str = "<|thought_start|>";
const THOUGHT_END: &str = "<|thought_end|>";

/// One parsed 200 ms OpenSkydive motor action chunk (6 slices).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MotorAction {
    pub dx: i32,
    pub dy: i32,
    pub wheel: i32,
    /// Canonical sorted key/button names held during each of the 6 slices.
    pub keys: [Vec<String>; NUM_SLICES],
    pub thought: String,
}

impl MotorAction {
    pub fn is_noop(&self) -> bool {
        self.dx == 0 && self.dy == 0 && self.wheel == 0 && self.keys.iter().all(|s| s.is_empty())
    }

    pub fn describe(&self) -> String {
        let groups: Vec<String> = self
            .keys
            .iter()
            .map(|ks| {
                if ks.is_empty() {
                    "-".to_string()
                } else {
                    ks.join(" ")
                }
            })
            .collect();
        format!(
            "move=({:+},{:+}) wheel={:+} keys=[{}]",
            self.dx,
            self.dy,
            self.wheel,
            groups.join(" | ")
        )
    }
}

/// Per-slice execution plan in physical screen coordinates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkPlan {
    pub dx: [i32; NUM_SLICES],
    pub dy: [i32; NUM_SLICES],
    pub wheel: [i32; NUM_SLICES],
    pub keys: [Vec<String>; NUM_SLICES],
    pub press_before_move: [bool; NUM_SLICES],
    /// One of: `move_or_key`, `click_align`, `drag_start`, `drag_continue`, `drag_end`.
    pub mode: String,
}

/// Outcome of executing a single 6-slice motor chunk.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MotorActResult {
    pub ok: bool,
    pub mode: String,
    pub executed: bool,
    pub paused: bool,
    pub human_stopped: bool,
    pub done: bool,
    pub noop: bool,
    pub thought: String,
    pub summary: String,
    pub elapsed_ms: u64,
    pub cursor: Point,
    pub held: Vec<String>,
}

fn is_mouse_button(k: &str) -> bool {
    matches!(k, "LMB" | "RMB" | "MMB")
}

fn is_modifier_key(k: &str) -> bool {
    matches!(
        k,
        "ctrl" | "ctrlright" | "alt" | "altright" | "shift" | "shiftright"
    )
}

/// Maps any OpenSkydive vocabulary key name (case-insensitive) to its canonical key name.
pub fn canonicalize_key(name: &str) -> Option<&'static str> {
    match name.to_ascii_lowercase().as_str() {
        "lb" | "lmb" => Some("LMB"),
        "rb" | "rmb" => Some("RMB"),
        "mb" | "mmb" => Some("MMB"),
        "zero" | "0" => Some("0"),
        "one" | "1" => Some("1"),
        "two" | "2" => Some("2"),
        "three" | "3" => Some("3"),
        "four" | "4" => Some("4"),
        "five" | "5" => Some("5"),
        "six" | "6" => Some("6"),
        "seven" | "7" => Some("7"),
        "eight" | "8" => Some("8"),
        "nine" | "9" => Some("9"),
        "a" => Some("a"),
        "b" => Some("b"),
        "c" => Some("c"),
        "d" => Some("d"),
        "e" => Some("e"),
        "f" => Some("f"),
        "g" => Some("g"),
        "h" => Some("h"),
        "i" => Some("i"),
        "j" => Some("j"),
        "k" => Some("k"),
        "l" => Some("l"),
        "m" => Some("m"),
        "n" => Some("n"),
        "o" => Some("o"),
        "p" => Some("p"),
        "q" => Some("q"),
        "r" => Some("r"),
        "s" => Some("s"),
        "t" => Some("t"),
        "u" => Some("u"),
        "v" => Some("v"),
        "w" => Some("w"),
        "x" => Some("x"),
        "y" => Some("y"),
        "z" => Some("z"),
        "f1" => Some("f1"),
        "f2" => Some("f2"),
        "f3" => Some("f3"),
        "f4" => Some("f4"),
        "f5" => Some("f5"),
        "f6" => Some("f6"),
        "f7" => Some("f7"),
        "f8" => Some("f8"),
        "f9" => Some("f9"),
        "f10" => Some("f10"),
        "f11" => Some("f11"),
        "f12" => Some("f12"),
        "caps" | "capslock" => Some("capslock"),
        "esc" | "escape" => Some("esc"),
        "alt" | "lalt" => Some("alt"),
        "ctrl" | "lctrl" => Some("ctrl"),
        "shift" | "lshift" => Some("shift"),
        "ralt" | "altright" => Some("altright"),
        "rctrl" | "ctrlright" => Some("ctrlright"),
        "rshift" | "shiftright" => Some("shiftright"),
        "space" => Some("space"),
        "tab" => Some("tab"),
        "backspace" => Some("backspace"),
        "enter" => Some("enter"),
        "printscreen" => Some("printscreen"),
        "insert" => Some("insert"),
        "delete" => Some("delete"),
        "pageup" => Some("pageup"),
        "pagedown" => Some("pagedown"),
        "end" => Some("end"),
        "home" => Some("home"),
        "left" => Some("left"),
        "up" => Some("up"),
        "right" => Some("right"),
        "down" => Some("down"),
        ";" => Some(";"),
        "=" => Some("="),
        "," => Some(","),
        "-" => Some("-"),
        "." => Some("."),
        "/" => Some("/"),
        "`" => Some("`"),
        "[" => Some("["),
        "\\" => Some("\\"),
        "]" => Some("]"),
        "'" => Some("'"),
        _ => None,
    }
}

fn parse_strict_int(tok: &str) -> Option<i32> {
    if tok.is_empty() {
        return None;
    }
    let bytes = tok.as_bytes();
    let start = if bytes[0] == b'+' || bytes[0] == b'-' {
        1
    } else {
        0
    };
    if start >= bytes.len() || !bytes[start..].iter().all(|b| b.is_ascii_digit()) {
        return None;
    }
    tok.parse::<i32>().ok()
}

fn clean_thought(raw: &str) -> String {
    let mut s = raw.to_string();
    // Strip matched <think>...</think> blocks
    while let Some(open) = s.find("<think>") {
        if let Some(rel_close) = s[open + 7..].find("</think>") {
            let close_end = open + 7 + rel_close + 8;
            s.replace_range(open..close_end, "");
        } else {
            break;
        }
    }
    // Drop any trailing unclosed <think>...
    if let Some(open) = s.rfind("<think>") {
        s.truncate(open);
    }
    for tok in ["</think>", "<|im_start|>", THOUGHT_START, THOUGHT_END] {
        s = s.replace(tok, "");
    }
    s.trim().to_string()
}

/// Strictly parses an OpenSkydive motor reply into a `MotorAction`.
/// Rejects malformed headers, out-of-range deltas, wrong slice counts, trailing text, or unknown keys.
pub fn parse_action(raw: &str) -> Result<MotorAction> {
    if raw.matches(ACTION_START).count() != 1 || raw.matches(ACTION_END).count() != 1 {
        return Err(CuError::InvalidArg(
            "expected exactly one action block".into(),
        ));
    }
    let start_idx = raw
        .find(ACTION_START)
        .ok_or_else(|| CuError::InvalidArg("missing action start".into()))?;
    let thought_raw = &raw[..start_idx];
    let remainder = &raw[start_idx + ACTION_START.len()..];
    let end_idx = remainder
        .find(ACTION_END)
        .ok_or_else(|| CuError::InvalidArg("missing action end".into()))?;
    let body = &remainder[..end_idx];
    let trailing = &remainder[end_idx + ACTION_END.len()..];
    if !trailing.trim().is_empty() {
        return Err(CuError::InvalidArg(
            "unexpected text after the action block".into(),
        ));
    }

    let parts: Vec<&str> = body.split(ACTION_SEP).collect();
    if parts.len() != NUM_SLICES + 1 {
        return Err(CuError::InvalidArg(format!(
            "expected {} key slices, got {}",
            NUM_SLICES,
            parts.len().saturating_sub(1)
        )));
    }

    let mouse_toks: Vec<&str> = parts[0].split_whitespace().collect();
    if mouse_toks.len() != 3 {
        return Err(CuError::InvalidArg(format!(
            "bad mouse header: {:?}",
            parts[0]
        )));
    }
    let dx = parse_strict_int(mouse_toks[0])
        .ok_or_else(|| CuError::InvalidArg(format!("bad dx: {:?}", mouse_toks[0])))?;
    let dy = parse_strict_int(mouse_toks[1])
        .ok_or_else(|| CuError::InvalidArg(format!("bad dy: {:?}", mouse_toks[1])))?;
    let wheel = parse_strict_int(mouse_toks[2])
        .ok_or_else(|| CuError::InvalidArg(format!("bad wheel: {:?}", mouse_toks[2])))?;

    if dx.abs() > MAX_MOUSE_DELTA || dy.abs() > MAX_MOUSE_DELTA || wheel.abs() > MAX_WHEEL_DELTA {
        return Err(CuError::InvalidArg("mouse delta out of range".into()));
    }

    let mut keys: [Vec<String>; NUM_SLICES] = Default::default();
    for (idx, group) in parts[1..].iter().enumerate() {
        let mut set = BTreeSet::new();
        for tok in group.split_whitespace() {
            let canon = canonicalize_key(tok)
                .ok_or_else(|| CuError::InvalidArg(format!("unknown key name: {:?}", tok)))?;
            set.insert(canon.to_string());
        }
        keys[idx] = set.into_iter().collect();
    }

    Ok(MotorAction {
        dx,
        dy,
        wheel,
        keys,
        thought: clean_thought(thought_raw),
    })
}

/// Splits `total` into `n` integers that sum exactly to `total`, as evenly as possible.
pub fn split_int(total: i32, n: usize) -> Vec<i32> {
    if n == 0 {
        return Vec::new();
    }
    let sign = if total < 0 { -1 } else { 1 };
    let abs = total.unsigned_abs() as usize;
    let q = (abs / n) as i32;
    let r = abs % n;
    (0..n)
        .map(|i| sign * (q + if i < r { 1 } else { 0 }))
        .collect()
}

fn to_slice_array(v: Vec<i32>) -> [i32; NUM_SLICES] {
    let mut arr = [0i32; NUM_SLICES];
    for (i, &val) in v.iter().take(NUM_SLICES).enumerate() {
        arr[i] = val;
    }
    arr
}

/// Computes the exact per-slice motion & button timing plan for `action` (100% conformant
/// with `OpenSkydive/spec/vectors/contract.json`, using round-half-to-even).
pub fn plan_chunk(
    action: &MotorAction,
    scale_x: f64,
    scale_y: f64,
    held_mouse_at_start: bool,
) -> ChunkPlan {
    let sdx = ((action.dx as f64) * scale_x).round_ties_even() as i32;
    let sdy = ((action.dy as f64) * scale_y).round_ties_even() as i32;
    let wheel = to_slice_array(split_int(action.wheel, NUM_SLICES));
    let mut press_before = [false; NUM_SLICES];

    let button_slices: Vec<usize> = action
        .keys
        .iter()
        .enumerate()
        .filter(|(_, ks)| ks.iter().any(|k| is_mouse_button(k)))
        .map(|(i, _)| i)
        .collect();

    if held_mouse_at_start {
        if let Some(&last) = button_slices.last() {
            if last < NUM_SLICES - 1 {
                let move_n = last + 1;
                let mut dxs = split_int(sdx, move_n);
                dxs.resize(NUM_SLICES, 0);
                let mut dys = split_int(sdy, move_n);
                dys.resize(NUM_SLICES, 0);
                return ChunkPlan {
                    dx: to_slice_array(dxs),
                    dy: to_slice_array(dys),
                    wheel,
                    keys: action.keys.clone(),
                    press_before_move: press_before,
                    mode: "drag_end".into(),
                };
            }
        }
        return ChunkPlan {
            dx: to_slice_array(split_int(sdx, NUM_SLICES)),
            dy: to_slice_array(split_int(sdy, NUM_SLICES)),
            wheel,
            keys: action.keys.clone(),
            press_before_move: press_before,
            mode: "drag_continue".into(),
        };
    }

    if button_slices.is_empty() {
        return ChunkPlan {
            dx: to_slice_array(split_int(sdx, NUM_SLICES)),
            dy: to_slice_array(split_int(sdy, NUM_SLICES)),
            wheel,
            keys: action.keys.clone(),
            press_before_move: press_before,
            mode: "move_or_key".into(),
        };
    }

    let first = button_slices[0];
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for ks in &action.keys {
        for k in ks {
            if is_mouse_button(k) {
                *counts.entry(k.as_str()).or_insert(0) += 1;
            }
        }
    }
    let max_btn_slices = counts.values().copied().max().unwrap_or(0);
    if max_btn_slices >= 3 && (sdx != 0 || sdy != 0) {
        press_before[first] = true;
        return ChunkPlan {
            dx: to_slice_array(split_int(sdx, NUM_SLICES)),
            dy: to_slice_array(split_int(sdy, NUM_SLICES)),
            wheel,
            keys: action.keys.clone(),
            press_before_move: press_before,
            mode: "drag_start".into(),
        };
    }

    let move_n = first + 1;
    let mut dxs = split_int(sdx, move_n);
    dxs.resize(NUM_SLICES, 0);
    let mut dys = split_int(sdy, move_n);
    dys.resize(NUM_SLICES, 0);
    ChunkPlan {
        dx: to_slice_array(dxs),
        dy: to_slice_array(dys),
        wheel,
        keys: action.keys.clone(),
        press_before_move: press_before,
        mode: "click_align".into(),
    }
}

/// Returns `true` when a motor thought ends with the standalone uppercase word `DONE` or `FAIL`
/// (followed only by non-word punctuation/whitespace), matching `\b(DONE|FAIL)\b\W*$`.
pub fn thought_signals_done(thought: &str) -> bool {
    let trimmed = thought.trim_end_matches(|c: char| !c.is_alphanumeric() && c != '_');
    for kw in ["DONE", "FAIL"] {
        if let Some(prefix) = trimmed.strip_suffix(kw) {
            let boundary_ok = prefix
                .chars()
                .next_back()
                .map(|c| !c.is_alphanumeric() && c != '_')
                .unwrap_or(true);
            if boundary_ok {
                return true;
            }
        }
    }
    false
}

/// Formats a planner step directive in the exact OpenSkydive motor guidance format.
pub fn format_hint(next_step: &str, target: Option<(f64, f64)>, until: &str) -> String {
    let clean_step: String = next_step
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(220)
        .collect();
    let mut parts = vec![format!("Next step: {}", clean_step)];
    if let Some((tx, ty)) = target {
        let px = (tx * 100.0).round_ties_even() as i32;
        let py = (ty * 100.0).round_ties_even() as i32;
        parts.push(format!(
            "Target location: ({}% from left, {}% from top)",
            px, py
        ));
    }
    let clean_until: String = until
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(120)
        .collect();
    if !clean_until.is_empty() {
        parts.push(format!("Until: {}", clean_until));
    }
    parts.join(" | ")
}

// ---------------------------------------------------------------------------
// Stateful 6-slice Windows MotorExecutor
// ---------------------------------------------------------------------------

/// Stateful Windows executor for OpenSkydive 6-slice motor chunks.
/// Maintains held mouse buttons & keys across consecutive chunks, enforces modifier ordering,
/// checks human pointer takeover (`human_stop_px`), and guarantees `release_all()` on stop/pause.
pub struct MotorExecutor {
    pub slice_ms: u64,
    pub allow_keyboard: bool,
    pub dry_run: bool,
    pub human_stop: bool,
    pub human_stop_px: i32,
    paused: bool,
    held: BTreeSet<String>,
    expected_cursor: Option<Point>,
    steps_executed: u64,
}

impl Default for MotorExecutor {
    fn default() -> Self {
        Self::new()
    }
}

impl MotorExecutor {
    pub fn new() -> Self {
        Self {
            slice_ms: 22,
            allow_keyboard: true,
            dry_run: false,
            human_stop: true,
            human_stop_px: 12,
            paused: false,
            held: BTreeSet::new(),
            expected_cursor: None,
            steps_executed: 0,
        }
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    pub fn held_keys(&self) -> Vec<String> {
        self.held.iter().cloned().collect()
    }

    pub fn mouse_held(&self) -> bool {
        self.held.iter().any(|k| is_mouse_button(k))
    }

    pub fn steps_executed(&self) -> u64 {
        self.steps_executed
    }

    pub fn pause(&mut self) {
        self.paused = true;
        self.release_all();
    }

    pub fn resume(&mut self) {
        self.paused = false;
        self.expected_cursor = screen::cursor_position().ok();
    }

    fn emit(&self, name: &str, down: bool) -> Result<()> {
        if self.dry_run {
            return Ok(());
        }
        match name {
            "LMB" => {
                if down {
                    mouse::mouse_down(MouseButton::Left)
                } else {
                    mouse::mouse_up(MouseButton::Left)
                }
            }
            "RMB" => {
                if down {
                    mouse::mouse_down(MouseButton::Right)
                } else {
                    mouse::mouse_up(MouseButton::Right)
                }
            }
            "MMB" => {
                if down {
                    mouse::mouse_down(MouseButton::Middle)
                } else {
                    mouse::mouse_up(MouseButton::Middle)
                }
            }
            key => {
                if down {
                    keyboard::key_down(key)
                } else {
                    keyboard::key_up(key)
                }
            }
        }
    }

    fn press_order(keys: &BTreeSet<String>) -> Vec<String> {
        let mut v: Vec<String> = keys.iter().cloned().collect();
        v.sort_by(|a, b| {
            let ma = if is_modifier_key(a) { 0 } else { 1 };
            let mb = if is_modifier_key(b) { 0 } else { 1 };
            ma.cmp(&mb).then_with(|| a.cmp(b))
        });
        v
    }

    fn release_order(keys: &BTreeSet<String>) -> Vec<String> {
        let mut v: Vec<String> = keys.iter().cloned().collect();
        v.sort_by(|a, b| {
            let ma = if is_modifier_key(a) { 1 } else { 0 };
            let mb = if is_modifier_key(b) { 1 } else { 0 };
            ma.cmp(&mb).then_with(|| a.cmp(b))
        });
        v
    }

    /// Immediately releases every currently held key and mouse button (modifiers released last).
    pub fn release_all(&mut self) {
        for k in Self::release_order(&self.held) {
            let _ = self.emit(&k, false);
        }
        self.held.clear();
        self.expected_cursor = None;
    }

    fn human_moved(&self) -> bool {
        if !self.human_stop || self.dry_run {
            return false;
        }
        let Some(exp) = self.expected_cursor else {
            return false;
        };
        let Ok(cur) = screen::cursor_position() else {
            return false;
        };
        let dist = (((cur.x - exp.x) as f64).powi(2) + ((cur.y - exp.y) as f64).powi(2)).sqrt();
        dist > self.human_stop_px as f64
    }

    /// Parses and executes a raw OpenSkydive motor chunk on the Windows desktop.
    pub fn execute_raw(&mut self, raw: &str) -> Result<MotorActResult> {
        let started = Instant::now();
        let action = parse_action(raw)?;
        let done = action.is_noop() && thought_signals_done(&action.thought);

        if self.paused {
            let cur = screen::cursor_position().unwrap_or(Point { x: 0, y: 0 });
            return Ok(MotorActResult {
                ok: false,
                mode: "paused".into(),
                executed: false,
                paused: true,
                human_stopped: false,
                done,
                noop: action.is_noop(),
                thought: action.thought.clone(),
                summary: action.describe(),
                elapsed_ms: started.elapsed().as_millis() as u64,
                cursor: cur,
                held: self.held_keys(),
            });
        }

        if self.human_moved() {
            self.pause();
            let cur = screen::cursor_position().unwrap_or(Point { x: 0, y: 0 });
            return Ok(MotorActResult {
                ok: false,
                mode: "human_stop".into(),
                executed: false,
                paused: true,
                human_stopped: true,
                done,
                noop: action.is_noop(),
                thought: action.thought.clone(),
                summary: action.describe(),
                elapsed_ms: started.elapsed().as_millis() as u64,
                cursor: cur,
                held: self.held_keys(),
            });
        }

        let (sw, sh) = screen::screen_size()?;
        let scale_x = (sw as f64) / (MOTOR_W as f64);
        let scale_y = (sh as f64) / (MOTOR_H as f64);
        let plan = plan_chunk(&action, scale_x, scale_y, self.mouse_held());

        for i in 0..NUM_SLICES {
            let slice_t0 = Instant::now();
            let target_keys: BTreeSet<String> = plan.keys[i]
                .iter()
                .filter(|k| self.allow_keyboard || is_mouse_button(k))
                .cloned()
                .collect();

            // Repeated non-modifier letter across chunk boundary -> release & re-press
            let mut repress = BTreeSet::new();
            if i == 0 {
                for k in self.held.intersection(&target_keys) {
                    if is_mouse_button(k) || is_modifier_key(k) {
                        continue;
                    }
                    let mut lead = 0usize;
                    for s in &plan.keys {
                        if !s.iter().any(|x| x == k) {
                            break;
                        }
                        lead += 1;
                    }
                    if lead < 3 {
                        repress.insert(k.clone());
                    }
                }
            }

            let mut to_release: BTreeSet<String> =
                self.held.difference(&target_keys).cloned().collect();
            for k in &repress {
                to_release.insert(k.clone());
            }
            for k in Self::release_order(&to_release) {
                let _ = self.emit(&k, false);
                self.held.remove(&k);
            }

            let mut to_press_set: BTreeSet<String> =
                target_keys.difference(&self.held).cloned().collect();
            for k in &repress {
                to_press_set.insert(k.clone());
            }
            let mut to_press = Self::press_order(&to_press_set);

            if plan.press_before_move[i] {
                for k in to_press.drain(..) {
                    self.emit(&k, true)?;
                    self.held.insert(k);
                }
            }

            let dx = plan.dx[i];
            let dy = plan.dy[i];
            if dx != 0 || dy != 0 {
                let cur = if self.dry_run {
                    self.expected_cursor.unwrap_or_else(|| {
                        screen::cursor_position().unwrap_or(Point { x: 0, y: 0 })
                    })
                } else {
                    screen::cursor_position().unwrap_or(Point { x: 0, y: 0 })
                };
                let nx = (cur.x + dx).clamp(0, (sw as i32).saturating_sub(1));
                let ny = (cur.y + dy).clamp(0, (sh as i32).saturating_sub(1));
                if !self.dry_run {
                    mouse::move_to(Point { x: nx, y: ny })?;
                }
                self.expected_cursor = Some(Point { x: nx, y: ny });
            }

            for k in to_press {
                self.emit(&k, true)?;
                self.held.insert(k);
            }

            if plan.wheel[i] != 0 && !self.dry_run {
                mouse::scroll(plan.wheel[i], false)?;
            }

            if self.slice_ms > 0 {
                let target_dur = Duration::from_millis(self.slice_ms);
                let spent = slice_t0.elapsed();
                if spent < target_dur {
                    std::thread::sleep(target_dur - spent);
                }
            }
        }

        if self.expected_cursor.is_none() && !self.dry_run {
            self.expected_cursor = screen::cursor_position().ok();
        }
        self.steps_executed += 1;

        let cur = screen::cursor_position().unwrap_or(Point { x: 0, y: 0 });
        Ok(MotorActResult {
            ok: true,
            mode: plan.mode,
            executed: true,
            paused: self.paused,
            human_stopped: false,
            done,
            noop: action.is_noop(),
            thought: action.thought.clone(),
            summary: action.describe(),
            elapsed_ms: started.elapsed().as_millis() as u64,
            cursor: cur,
            held: self.held_keys(),
        })
    }
}

impl Drop for MotorExecutor {
    fn drop(&mut self) {
        self.release_all();
    }
}

// ---------------------------------------------------------------------------
// Zero-dependency Native Windows HTTP Motor Server (OpenSkydive compatible)
// ---------------------------------------------------------------------------

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn write_http_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    extra_headers: &[(&str, String)],
    body: &[u8],
) {
    let mut head = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        status,
        content_type,
        body.len()
    );
    for (k, v) in extra_headers {
        head.push_str(&format!("{}: {}\r\n", k, v));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn handle_http_connection(
    mut stream: TcpStream,
    executor: Arc<Mutex<MotorExecutor>>,
    token: Option<String>,
    jpeg_quality: u8,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });

    let mut request_line = String::new();
    if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
        return;
    }
    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 2 {
        write_http_response(
            &mut stream,
            "400 Bad Request",
            "application/json",
            &[],
            b"{\"error\":\"bad request\"}",
        );
        return;
    }
    let method = parts[0];
    let path = parts[1].split('?').next().unwrap_or(parts[1]);

    let mut headers: BTreeMap<String, String> = BTreeMap::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    // Constant-time token check when SKYDIVE_CONTROL_TOKEN / --token is configured
    if let Some(ref expected) = token {
        if !expected.is_empty() && path != "/health" {
            let hdr_tok = headers
                .get("x-skydive-token")
                .map(|s| s.as_str())
                .unwrap_or("");
            let bearer_tok = headers
                .get("authorization")
                .and_then(|s| {
                    s.strip_prefix("Bearer ")
                        .or_else(|| s.strip_prefix("bearer "))
                })
                .unwrap_or("");
            let ok = constant_time_eq(hdr_tok.as_bytes(), expected.as_bytes())
                || constant_time_eq(bearer_tok.as_bytes(), expected.as_bytes());
            if !ok {
                write_http_response(
                    &mut stream,
                    "401 Unauthorized",
                    "application/json",
                    &[],
                    b"{\"error\":\"unauthorized\"}",
                );
                return;
            }
        }
    }

    let content_len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
        .min(1024 * 1024);
    let mut body = vec![0u8; content_len];
    if content_len > 0 && reader.read_exact(&mut body).is_err() {
        write_http_response(
            &mut stream,
            "400 Bad Request",
            "application/json",
            &[],
            b"{\"error\":\"truncated body\"}",
        );
        return;
    }

    match (method, path) {
        ("GET", "/health") => {
            let (sw, sh) = screen::screen_size().unwrap_or((0, 0));
            let cur = screen::cursor_position().unwrap_or(Point { x: 0, y: 0 });
            let (paused, held, steps) = executor
                .lock()
                .map(|e| (e.is_paused(), e.held_keys(), e.steps_executed()))
                .unwrap_or((false, Vec::new(), 0));
            let payload = json!({
                "ok": true,
                "platform": "windows",
                "engine": "computeruse-rust",
                "version": env!("CARGO_PKG_VERSION"),
                "screen": [sw, sh],
                "cursor": [cur.x, cur.y],
                "paused": paused,
                "held": held,
                "steps_executed": steps
            })
            .to_string();
            write_http_response(
                &mut stream,
                "200 OK",
                "application/json",
                &[],
                payload.as_bytes(),
            );
        }

        ("GET", "/frame.jpg") => {
            let t0 = Instant::now();
            match screen::capture_motor_frame_jpeg(MOTOR_W, MOTOR_H, jpeg_quality, true) {
                Ok((jpeg, (sw, sh), cur)) => {
                    let ms = t0.elapsed().as_millis();
                    let extra = vec![
                        ("X-Cursor-X", cur.x.to_string()),
                        ("X-Cursor-Y", cur.y.to_string()),
                        ("X-Screen-W", sw.to_string()),
                        ("X-Screen-H", sh.to_string()),
                        ("X-Capture-Ms", ms.to_string()),
                        ("Cache-Control", "no-store".into()),
                    ];
                    write_http_response(&mut stream, "200 OK", "image/jpeg", &extra, &jpeg);
                }
                Err(e) => {
                    let msg = json!({"ok": false, "error": e.to_string()}).to_string();
                    write_http_response(
                        &mut stream,
                        "500 Internal Server Error",
                        "application/json",
                        &[],
                        msg.as_bytes(),
                    );
                }
            }
        }

        ("POST", "/act") => {
            let body_str = String::from_utf8_lossy(&body);
            let raw_action = if let Ok(v) = serde_json::from_str::<serde_json::Value>(&body_str) {
                v.get("raw")
                    .or_else(|| v.get("action"))
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string()
            } else {
                body_str.trim().to_string()
            };

            let res = executor
                .lock()
                .map_err(|_| CuError::Internal("executor lock poisoned".into()))
                .and_then(|mut ex| ex.execute_raw(&raw_action));

            match res {
                Ok(act_res) => {
                    let payload = serde_json::to_string(&act_res).unwrap_or_default();
                    write_http_response(
                        &mut stream,
                        "200 OK",
                        "application/json",
                        &[],
                        payload.as_bytes(),
                    );
                }
                Err(e) => {
                    let payload = json!({"ok": false, "error": e.to_string()}).to_string();
                    write_http_response(
                        &mut stream,
                        "400 Bad Request",
                        "application/json",
                        &[],
                        payload.as_bytes(),
                    );
                }
            }
        }

        ("POST", "/pause") => {
            if let Ok(mut ex) = executor.lock() {
                ex.pause();
            }
            write_http_response(
                &mut stream,
                "200 OK",
                "application/json",
                &[],
                b"{\"ok\":true,\"paused\":true}",
            );
        }

        ("POST", "/resume") => {
            if let Ok(mut ex) = executor.lock() {
                ex.resume();
            }
            write_http_response(
                &mut stream,
                "200 OK",
                "application/json",
                &[],
                b"{\"ok\":true,\"paused\":false}",
            );
        }

        ("POST", "/release_held") => {
            if let Ok(mut ex) = executor.lock() {
                ex.release_all();
            }
            write_http_response(
                &mut stream,
                "200 OK",
                "application/json",
                &[],
                b"{\"ok\":true,\"held\":[]}",
            );
        }

        _ => {
            write_http_response(
                &mut stream,
                "404 Not Found",
                "application/json",
                &[],
                b"{\"error\":\"not found\"}",
            );
        }
    }
}

/// Runs the native Windows OpenSkydive-compatible HTTP desktop motor server.
/// Binds `127.0.0.1` by default for security and honors `SKYDIVE_CONTROL_TOKEN` / `token`.
pub fn run_motor_server(
    host: &str,
    port: u16,
    token: Option<String>,
    slice_ms: u64,
    jpeg_quality: u8,
    dry_run: bool,
) -> Result<()> {
    crate::desktop::enable_per_monitor_dpi_v2();
    let addr = format!("{}:{}", host, port);
    let listener = TcpListener::bind(&addr).map_err(|e| {
        CuError::Io(std::io::Error::new(
            e.kind(),
            format!("bind {}: {}", addr, e),
        ))
    })?;
    let mut exec = MotorExecutor::new();
    exec.slice_ms = slice_ms;
    exec.dry_run = dry_run;
    let shared = Arc::new(Mutex::new(exec));

    let effective_token = token.or_else(|| {
        std::env::var("SKYDIVE_CONTROL_TOKEN")
            .ok()
            .filter(|s| !s.trim().is_empty())
    });

    eprintln!(
        "[computeruse-motor] Native Windows OpenSkydive HTTP motor server listening on http://{} (slice_ms={}, quality={}, dry_run={}, auth={})",
        addr,
        slice_ms,
        jpeg_quality,
        dry_run,
        effective_token.is_some()
    );

    for incoming in listener.incoming().flatten() {
        let ex = shared.clone();
        let tok = effective_token.clone();
        std::thread::spawn(move || {
            handle_http_connection(incoming, ex, tok, jpeg_quality);
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_click_drag_and_rejects_malformed_replies() {
        let a = parse_action(
            "<|thought_start|>Click Save<|thought_end|><|action_start|>34 -12 0<|action_sep|><|action_sep|> LB<|action_sep|> LB<|action_sep|><|action_sep|><|action_sep|><|action_end|>",
        )
        .unwrap();
        assert_eq!(a.dx, 34);
        assert_eq!(a.dy, -12);
        assert_eq!(a.wheel, 0);
        assert_eq!(a.thought, "Click Save");
        assert_eq!(a.keys[1], vec!["LMB".to_string()]);

        let plan = plan_chunk(&a, 1.5, 1.5, false);
        assert_eq!(plan.mode, "click_align");
        assert_eq!(plan.dx, [26, 25, 0, 0, 0, 0]);
        assert_eq!(plan.dy, [-9, -9, 0, 0, 0, 0]);

        let drag = parse_action(
            "<|action_start|>60 30 0<|action_sep|> LB<|action_sep|> LB<|action_sep|> LB<|action_sep|> LB<|action_sep|> LB<|action_sep|> LB<|action_end|>",
        )
        .unwrap();
        let drag_plan = plan_chunk(&drag, 1.0, 1.0, false);
        assert_eq!(drag_plan.mode, "drag_start");
        assert!(drag_plan.press_before_move[0]);

        assert!(parse_action("<|action_start|>10001 0 0<|action_sep|><|action_sep|><|action_sep|><|action_sep|><|action_sep|><|action_sep|><|action_end|>").is_err());
        assert!(parse_action("<|action_start|>0 0 0<|action_sep|>UnknownKey<|action_sep|><|action_sep|><|action_sep|><|action_sep|><|action_sep|><|action_end|>").is_err());
    }

    #[test]
    fn done_detection_and_hint_formatting_match_contract() {
        assert!(thought_signals_done("Terminate the task. DONE"));
        assert!(thought_signals_done("Cannot find button. FAIL."));
        assert!(thought_signals_done("Almost DONE ...   "));
        assert!(!thought_signals_done("done"));
        assert!(!thought_signals_done("UNDONE"));
        assert!(!thought_signals_done("task_DONE"));
        assert!(!thought_signals_done("The task is DONE and I will wait"));

        assert_eq!(
            format_hint("  spaced\n\tout  ", Some((0.125, 0.375)), "  the   list scrolls "),
            "Next step: spaced out | Target location: (12% from left, 38% from top) | Until: the list scrolls"
        );
    }

    #[test]
    fn official_openskydive_contract_vectors_when_provided() {
        let Ok(path) = std::env::var("OPENSKYDIVE_CONTRACT_JSON") else {
            return;
        };
        let raw_json = std::fs::read_to_string(&path).expect("read contract.json");
        let doc: serde_json::Value = serde_json::from_str(&raw_json).expect("parse contract.json");

        // 1. Verify all hint vectors
        let hints = doc["hint"].as_array().unwrap();
        for h in hints {
            let next_step = h["next_step"].as_str().unwrap();
            let target = h["target"]
                .as_array()
                .map(|a| (a[0].as_f64().unwrap(), a[1].as_f64().unwrap()));
            let until = h["until"].as_str().unwrap();
            let expected = h["text"].as_str().unwrap();
            assert_eq!(format_hint(next_step, target, until), expected);
        }

        // 2. Verify all done vectors
        let dones = doc["done"].as_array().unwrap();
        for d in dones {
            let thought = d["thought"].as_str().unwrap();
            let expected = d["done"].as_bool().unwrap();
            assert_eq!(
                thought_signals_done(thought),
                expected,
                "done mismatch for {:?}",
                thought
            );
        }

        // 3. Verify ALL parse + plan_chunk vectors
        let parses = doc["parse"].as_array().unwrap();
        let mut checked_plans = 0usize;
        for p in parses {
            let raw = p["raw"].as_str().unwrap();
            let valid = p["valid"].as_bool().unwrap();
            let parsed = parse_action(raw);
            assert_eq!(
                parsed.is_ok(),
                valid,
                "valid mismatch for raw={:?}: got {:?}",
                raw,
                parsed
            );
            if let Ok(act) = parsed {
                assert_eq!(act.dx, p["dx"].as_i64().unwrap() as i32);
                assert_eq!(act.dy, p["dy"].as_i64().unwrap() as i32);
                assert_eq!(act.wheel, p["wheel"].as_i64().unwrap() as i32);
                assert_eq!(act.thought, p["thought"].as_str().unwrap());
                assert_eq!(act.is_noop(), p["noop"].as_bool().unwrap());
                assert_eq!(act.describe(), p["summary"].as_str().unwrap());

                let exp_keys: Vec<Vec<String>> = p["keys"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|sl| {
                        sl.as_array()
                            .unwrap()
                            .iter()
                            .map(|k| k.as_str().unwrap().to_string())
                            .collect()
                    })
                    .collect();
                assert_eq!(act.keys.as_slice(), exp_keys.as_slice());

                for pl in p["plans"].as_array().unwrap() {
                    let sx = pl["scale_x"].as_f64().unwrap();
                    let sy = pl["scale_y"].as_f64().unwrap();
                    let held = pl["held"].as_bool().unwrap();
                    let plan = plan_chunk(&act, sx, sy, held);
                    assert_eq!(plan.mode, pl["mode"].as_str().unwrap(), "raw={:?}", raw);
                    let exp_dx: Vec<i32> = pl["dx"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|v| v.as_i64().unwrap() as i32)
                        .collect();
                    let exp_dy: Vec<i32> = pl["dy"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|v| v.as_i64().unwrap() as i32)
                        .collect();
                    let exp_wh: Vec<i32> = pl["wheel"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|v| v.as_i64().unwrap() as i32)
                        .collect();
                    let exp_pb: Vec<bool> = pl["press_before_move"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|v| v.as_bool().unwrap())
                        .collect();
                    assert_eq!(plan.dx.as_slice(), exp_dx.as_slice());
                    assert_eq!(plan.dy.as_slice(), exp_dy.as_slice());
                    assert_eq!(plan.wheel.as_slice(), exp_wh.as_slice());
                    assert_eq!(plan.press_before_move.as_slice(), exp_pb.as_slice());
                    checked_plans += 1;
                }
            }
        }
        assert!(checked_plans > 100, "Expected >100 plan vectors checked");
    }
}
