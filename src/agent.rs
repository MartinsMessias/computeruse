use crate::clipboard;
use crate::edit;
use crate::error::{CuError, Result};
use crate::keyboard;
use crate::mouse;
use crate::policy::{ActionRiskContext, PolicyDecision, SafetyMode, SafetyPolicy};
use crate::recovery::{DuplicateActionGuard, StallDetector};
use crate::screen;
use crate::som::{capture_som, InteractiveElement, SomSnapshot};
use crate::takeover::HumanTakeoverMonitor;
use crate::telemetry::global_telemetry;
use crate::types::{MouseButton, Point, Rect, WindowInfo};
use crate::window;
use serde::{Deserialize, Serialize};
use std::thread;
use std::time::{Duration, Instant};

/// A perception snapshot delivered to an LLM at each turn of the agent loop.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Observation {
    pub window_title: String,
    pub window_hwnd: isize,
    pub window_rect: Rect,
    pub is_maximized: bool,
    pub cursor_pos: Point,
    pub clipboard_preview: Option<String>,
    pub marks: Vec<InteractiveElement>,
    pub compact_prompt: String,
}

/// An atomic action emitted by the LLM agent to interact with the OS.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum AgentAction {
    /// Click directly on a recognized UI element by its Set-of-Marks numeric ID
    ClickMark {
        mark_id: usize,
        #[serde(default)]
        modifiers: Option<Vec<String>>,
    },
    /// Click directly on a recognized UI element by name substring
    ClickName { name: String },
    /// Click relative to the active window in normalized coordinates (0.0 .. 1.0)
    ClickRel {
        x: f64,
        y: f64,
        #[serde(default)]
        button: Option<MouseButton>,
        #[serde(default)]
        modifiers: Option<Vec<String>>,
    },
    /// Click on absolute screen coordinates (x, y)
    ClickCoords {
        x: i32,
        y: i32,
        #[serde(default)]
        button: Option<MouseButton>,
        #[serde(default)]
        modifiers: Option<Vec<String>>,
    },
    /// Double click on a recognized mark
    DoubleClickMark { mark_id: usize },
    /// Triple click on a recognized mark or coordinates to select an entire line/paragraph
    TripleClick {
        #[serde(default)]
        mark_id: Option<usize>,
        #[serde(default)]
        x: Option<i32>,
        #[serde(default)]
        y: Option<i32>,
    },
    /// Right click on a recognized mark
    RightClickMark { mark_id: usize },
    /// Move the mouse cursor to hover over a recognized mark
    HoverMark { mark_id: usize },
    /// Drag from one recognized Set-of-Marks ID (`from_mark`) directly onto another (`to_mark`)
    DragMarkToMark {
        from_mark: usize,
        to_mark: usize,
        #[serde(default)]
        modifiers: Option<Vec<String>>,
    },
    /// Click a mark, optionally clear its current content (Ctrl+A -> Backspace), type/paste text, and optionally press Enter
    FillMark {
        mark_id: usize,
        text: String,
        #[serde(default)]
        clear: Option<bool>,
        #[serde(default)]
        submit: Option<bool>,
    },
    /// Type text into the currently focused element
    TypeText { text: String },
    /// Paste text instantaneously using non-destructive clipboard restoration
    PasteText { text: String },
    /// Press a single key (e.g., "enter", "escape", "tab", "delete", "f5")
    KeyPress { key: String },
    /// Send a hotkey combination (e.g., ["ctrl", "t"] or ["alt", "f4"])
    Hotkey { keys: Vec<String> },
    /// Send a hotkey combo string (e.g., "ctrl+t", "ctrl+v", "alt+tab")
    HotkeyStr { combo: String },
    /// Scroll the mouse wheel (optionally at a target mark_id or (x,y), and with optional modifiers like ["ctrl"] for zoom)
    Scroll {
        amount: i32,
        #[serde(default)]
        horizontal: Option<bool>,
        #[serde(default)]
        mark_id: Option<usize>,
        #[serde(default)]
        x: Option<i32>,
        #[serde(default)]
        y: Option<i32>,
        #[serde(default)]
        modifiers: Option<Vec<String>>,
    },
    /// Drag the mouse across normalized window coordinates
    DragRel {
        from_x: f64,
        from_y: f64,
        to_x: f64,
        to_y: f64,
        #[serde(default)]
        modifiers: Option<Vec<String>>,
    },
    /// Bring a window to focus by title substring
    FocusWindow { title: String },
    /// Set text into the Windows clipboard
    ClipboardSet { text: String },
    /// Wait for a duration in milliseconds
    Wait { ms: u64 },
    /// Reactively wait until foreground window or UI Automation tree changes (up to timeout_ms)
    WaitForChange { timeout_ms: u64 },
    /// Reactively wait until a target text substring appears in the active window (up to timeout_ms)
    WaitForText {
        text: String,
        #[serde(default)]
        timeout_ms: Option<u64>,
    },
    /// Navigate the active browser (or launch default browser) to a URL or search query
    BrowserNavigate {
        url: String,
        #[serde(default)]
        new_tab: Option<bool>,
    },
    /// Perform a web search in the browser using Google, Bing, DuckDuckGo, GitHub, YouTube, or Wikipedia
    BrowserSearch {
        query: String,
        #[serde(default)]
        engine: Option<String>,
        #[serde(default)]
        new_tab: Option<bool>,
    },
    /// Execute a browser tab or history control action (new_tab, close_tab, next_tab, prev_tab, select_tab, back, forward, reload, find)
    BrowserAction {
        browser_action: String,
        #[serde(default)]
        tab_index: Option<u32>,
    },
    /// Mission completed successfully
    Done { summary: String },
    /// Mission failed
    Fail { reason: String },
}

/// Captures the structural UI delta produced by an action.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct UiDelta {
    pub hwnd_changed: bool,
    pub title_changed: bool,
    pub marks_delta: i32,
    pub summary: String,
}

/// Result returned to the LLM after executing a step.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StepResult {
    pub success: bool,
    pub message: String,
    pub is_terminal: bool,
    pub observation: Observation,
    #[serde(default)]
    pub delta: UiDelta,
}

/// The stateful environment running the dynamic Agent perception-action loop.
pub struct AgentEnvironment {
    last_som: Option<SomSnapshot>,
    settle_delay_ms: u64,
    policy: SafetyPolicy,
    takeover: HumanTakeoverMonitor,
    stall_detector: StallDetector,
    duplicate_guard: DuplicateActionGuard,
    revalidate_before_click: bool,
}

impl Default for AgentEnvironment {
    fn default() -> Self {
        Self::new()
    }
}

impl AgentEnvironment {
    /// Creates a new agent environment.
    pub fn new() -> Self {
        Self {
            last_som: None,
            settle_delay_ms: 120,
            policy: SafetyPolicy::default(),
            takeover: HumanTakeoverMonitor::default(),
            stall_detector: StallDetector::default(),
            duplicate_guard: DuplicateActionGuard::new(64),
            revalidate_before_click: true,
        }
    }

    /// Sets the settling delay after each action (default: 250ms).
    pub fn with_settle_delay(mut self, ms: u64) -> Self {
        self.settle_delay_ms = ms;
        self
    }

    /// Configures whether cached Set-of-Marks targets are revalidated (window bounds + UIPI + hit-test) right before clicking.
    pub fn with_revalidate_before_click(mut self, enabled: bool) -> Self {
        self.revalidate_before_click = enabled;
        self
    }

    /// Sets a custom safety policy.
    pub fn with_safety_policy(mut self, policy: SafetyPolicy) -> Self {
        self.policy = policy;
        self
    }

    pub fn policy(&self) -> &SafetyPolicy {
        &self.policy
    }

    pub fn policy_mut(&mut self) -> &mut SafetyPolicy {
        &mut self.policy
    }

    pub fn set_policy(&mut self, policy: SafetyPolicy) {
        self.policy = policy;
    }

    pub fn revalidate_before_click(&self) -> bool {
        self.revalidate_before_click
    }

    pub fn set_revalidate_before_click(&mut self, enabled: bool) {
        self.revalidate_before_click = enabled;
    }

    pub fn takeover(&self) -> &HumanTakeoverMonitor {
        &self.takeover
    }

    pub fn takeover_mut(&mut self) -> &mut HumanTakeoverMonitor {
        &mut self.takeover
    }

    pub fn stall_detector(&self) -> &StallDetector {
        &self.stall_detector
    }

    pub fn stall_detector_mut(&mut self) -> &mut StallDetector {
        &mut self.stall_detector
    }

    pub fn duplicate_guard(&self) -> &DuplicateActionGuard {
        &self.duplicate_guard
    }

    pub fn duplicate_guard_mut(&mut self) -> &mut DuplicateActionGuard {
        &mut self.duplicate_guard
    }

    /// Builds a live `ActionRiskContext` for evaluating safety guardrails on `action`.
    pub fn build_risk_context(&self, action: &AgentAction) -> ActionRiskContext {
        let fg = window::foreground_window().ok();
        let (pid, title, class_name) = if let Some(ref w) = fg {
            (w.pid, Some(w.title.clone()), Some(w.class_name.clone()))
        } else if let Some(ref som) = self.last_som {
            (som.pid, Some(som.title.clone()), None)
        } else {
            (0, None, None)
        };
        let app_name = window::process_name_for_pid(pid);
        let control_label = match action {
            AgentAction::ClickMark { mark_id, .. }
            | AgentAction::DoubleClickMark { mark_id }
            | AgentAction::RightClickMark { mark_id }
            | AgentAction::FillMark { mark_id, .. } => self
                .last_som
                .as_ref()
                .and_then(|s| s.find_by_mark(*mark_id))
                .map(|e| e.name.clone()),
            AgentAction::ClickName { name } => Some(name.clone()),
            _ => None,
        };
        let check_password = self.policy.mode != SafetyMode::Permissive
            && self.policy.guard_passwords
            && matches!(
                action,
                AgentAction::TypeText { .. }
                    | AgentAction::PasteText { .. }
                    | AgentAction::FillMark { .. }
                    | AgentAction::KeyPress { .. }
                    | AgentAction::Hotkey { .. }
                    | AgentAction::HotkeyStr { .. }
            );
        let is_password_field = if check_password {
            edit::is_focused_password_field()
        } else {
            false
        };
        let has_tab_strip = self.last_som.as_ref().and_then(|s| {
            if s.elements.iter().any(|e| e.control_type == "TabItem") {
                Some(true)
            } else {
                None
            }
        });
        ActionRiskContext {
            app_name,
            window_title: title,
            window_class: class_name,
            control_label,
            is_password_field,
            has_tab_strip,
        }
    }

    /// Returns the most recent Set-of-Marks snapshot if available.
    pub fn last_som(&self) -> Option<&SomSnapshot> {
        self.last_som.as_ref()
    }

    /// Observes the current state of the active desktop and foreground window.
    pub fn observe(&mut self) -> Result<Observation> {
        self.observe_target(None, None)
    }

    /// Observes a specific target window by HWND or title substring, or defaults to the foreground window.
    pub fn observe_target(
        &mut self,
        target_hwnd: Option<isize>,
        target_title: Option<&str>,
    ) -> Result<Observation> {
        let win = if let Some(h) = target_hwnd.filter(|&h| h != 0) {
            window::find_window_by_hwnd(h)?
        } else if let Some(title) = target_title.filter(|t| !t.trim().is_empty()) {
            window::find_window(title)?
        } else {
            window::foreground_window().unwrap_or(WindowInfo {
                hwnd: 0,
                title: "Desktop".into(),
                class_name: "Desktop".into(),
                pid: 0,
                rect: Rect {
                    x: 0,
                    y: 0,
                    width: 1920,
                    height: 1080,
                },
                is_visible: true,
                is_minimized: false,
                is_maximized: false,
            })
        };

        let cursor_pos = screen::cursor_position().unwrap_or(Point { x: 0, y: 0 });
        let clipboard_preview = clipboard::get_text().ok().map(|s| {
            let char_count = s.chars().count();
            if char_count > 100 {
                let prefix: String = s.chars().take(100).collect();
                format!("{}... ({} chars)", prefix, char_count)
            } else {
                s
            }
        });

        // Capture Set-of-Marks snapshot of target window
        let som = capture_som(win.hwnd).unwrap_or(SomSnapshot {
            hwnd: win.hwnd,
            pid: win.pid,
            title: win.title.clone(),
            window_rect: win.rect,
            elements: Vec::new(),
        });

        let display_title = som.title.clone();
        let compact_prompt = som.to_compact_prompt();
        let marks = som.elements.clone();
        self.last_som = Some(som);

        Ok(Observation {
            window_title: display_title,
            window_hwnd: win.hwnd,
            window_rect: win.rect,
            is_maximized: win.is_maximized,
            cursor_pos,
            clipboard_preview,
            marks,
            compact_prompt,
        })
    }

    /// Computes the structural UI delta between a baseline (hwnd, title, marks_count) and a new Observation.
    fn compute_delta(
        prev_hwnd: isize,
        prev_title: &str,
        prev_marks: usize,
        obs: &Observation,
    ) -> UiDelta {
        let hwnd_changed = prev_hwnd != 0 && prev_hwnd != obs.window_hwnd;
        let title_changed = !prev_title.is_empty() && prev_title != obs.window_title;
        let marks_delta = (obs.marks.len() as i32) - (prev_marks as i32);

        let summary = if hwnd_changed {
            format!(
                "Window switched -> \"{}\" (HWND={}, {} marks)",
                obs.window_title,
                obs.window_hwnd,
                obs.marks.len()
            )
        } else if title_changed {
            format!(
                "Title changed -> \"{}\" (marks {:+})",
                obs.window_title, marks_delta
            )
        } else if marks_delta != 0 {
            format!(
                "UI tree updated ({:+} interactive elements, total {})",
                marks_delta,
                obs.marks.len()
            )
        } else {
            "UI structure unchanged".to_string()
        };

        UiDelta {
            hwnd_changed,
            title_changed,
            marks_delta,
            summary,
        }
    }

    /// Reactively polls the OS foreground window, UIA tree, and visual pixel checksum until a change occurs or `timeout_ms` elapses.
    /// Eliminates blind `sleep(2000)` waits by returning immediately as soon as a window/menu/popup or visual update appears.
    pub fn wait_for_change(&mut self, timeout_ms: u64) -> Result<(UiDelta, Observation, u64)> {
        if self.last_som.is_none() {
            let _ = self.observe();
        }
        let (base_hwnd, base_title, base_marks, base_rect) = self
            .last_som
            .as_ref()
            .map(|s| (s.hwnd, s.title.clone(), s.elements.len(), s.window_rect))
            .unwrap_or((
                0,
                String::new(),
                0,
                Rect {
                    x: 0,
                    y: 0,
                    width: 256,
                    height: 256,
                },
            ));

        let probe_rect = Rect {
            x: base_rect.x + (base_rect.width as i32 / 4),
            y: base_rect.y + (base_rect.height as i32 / 4),
            width: (base_rect.width / 2).clamp(64, 512),
            height: (base_rect.height / 2).clamp(64, 512),
        };
        let base_visual_hash = crate::pixel::region_visual_checksum(probe_rect).unwrap_or(0);

        let start = std::time::Instant::now();
        let timeout = Duration::from_millis(timeout_ms.max(25));

        loop {
            thread::sleep(Duration::from_millis(25));
            let obs = self.observe()?;
            let mut delta = Self::compute_delta(base_hwnd, &base_title, base_marks, &obs);
            let cur_visual_hash =
                crate::pixel::region_visual_checksum(probe_rect).unwrap_or(base_visual_hash);
            let visual_changed = base_visual_hash != 0 && cur_visual_hash != base_visual_hash;
            if visual_changed
                && !delta.hwnd_changed
                && !delta.title_changed
                && delta.marks_delta == 0
            {
                delta.summary = "Visual canvas/pixel state updated".to_string();
            }
            let elapsed = start.elapsed().as_millis() as u64;

            if delta.hwnd_changed
                || delta.title_changed
                || delta.marks_delta != 0
                || visual_changed
                || start.elapsed() >= timeout
            {
                return Ok((delta, obs, elapsed));
            }
        }
    }

    /// Reactively polls the active window until `target_text` (case-insensitive) appears in either the SoM snapshot or UIA window text.
    pub fn wait_for_text(
        &mut self,
        target_text: &str,
        timeout_ms: u64,
    ) -> Result<(Observation, u64)> {
        let lower = target_text.to_lowercase();
        let start = std::time::Instant::now();
        let timeout = Duration::from_millis(timeout_ms.max(25));

        loop {
            let obs = self.observe()?;
            if obs.window_title.to_lowercase().contains(&lower)
                || obs.compact_prompt.to_lowercase().contains(&lower)
                || crate::uia::read_window_text(obs.window_hwnd)
                    .map(|lines| lines.iter().any(|l| l.to_lowercase().contains(&lower)))
                    .unwrap_or(false)
            {
                let elapsed = start.elapsed().as_millis() as u64;
                return Ok((obs, elapsed));
            }
            if start.elapsed() >= timeout {
                return Err(CuError::NotFound(format!(
                    "Text '{}' did not appear within {} ms",
                    target_text, timeout_ms
                )));
            }
            thread::sleep(Duration::from_millis(50));
        }
    }

    /// Executes a single atomic action without post-action settle delay or full UIA tree re-observation.
    /// Ideal for intermediate steps inside `cu_batch` pipelines or fire-and-forget MCP tools (`cu_key`, `cu_type`, `cu_hotkey`),
    /// avoiding 300-600ms of redundant COM UIA tree traversal per sub-step.
    pub fn step_fast(&mut self, action: AgentAction) -> Result<String> {
        let prev_settle = self.settle_delay_ms;
        self.settle_delay_ms = 0;
        let res = self.step_internal(action, false);
        self.settle_delay_ms = prev_settle;
        res.map(|r| r.message)
    }

    /// Executes a single atomic action decided by the LLM and returns the new observation.
    pub fn step(&mut self, action: AgentAction) -> Result<StepResult> {
        self.step_internal(action, true)
    }

    fn step_internal(&mut self, action: AgentAction, observe_after: bool) -> Result<StepResult> {
        let step_start = Instant::now();
        let (prev_hwnd, prev_pid, prev_title, prev_marks) = self
            .last_som
            .as_ref()
            .map(|s| (s.hwnd, s.pid, s.title.clone(), s.elements.len()))
            .unwrap_or((0, 0, String::new(), 0));

        // 1. Human takeover check (zero-cost when disabled)
        let cur_front_pid = window::foreground_window().ok().map(|w| w.pid);
        self.takeover.ensure_agent_control(
            if prev_pid != 0 { Some(prev_pid) } else { None },
            cur_front_pid,
        )?;

        // 2. Safety policy evaluation
        let risk_ctx = self.build_risk_context(&action);
        if let PolicyDecision::Block {
            category,
            reason,
            safer_alternative,
        } = self.policy.evaluate_action(&action, &risk_ctx, false)
        {
            let mut msg = format!("[{}] {}", category.display_name(), reason);
            if let Some(alt) = safer_alternative {
                msg.push_str(&format!(" Safer alternative: {}", alt));
            }
            global_telemetry().record(
                "step",
                "policy_blocked",
                step_start.elapsed().as_millis() as u64,
                false,
                None,
                Some(&msg),
            );
            return Err(CuError::PolicyBlocked(msg));
        }

        let message;
        let mut is_terminal = false;
        let mut skip_settle = false;

        match action {
            AgentAction::ClickMark { mark_id, modifiers } => {
                if self.last_som.is_none() {
                    let _ = self.observe();
                }
                if let Some(ref som) = self.last_som {
                    let el = if self.revalidate_before_click {
                        som.revalidate_mark(mark_id, 12, false)
                            .map_err(|r| CuError::StaleTarget(r.to_string()))?
                    } else {
                        som.find_by_mark(mark_id).ok_or_else(|| {
                            CuError::NotFound(format!(
                                "Mark ID [{}] not found in current perception snapshot",
                                mark_id
                            ))
                        })?
                    };
                    let center = el.center;
                    let name = el.name.clone();
                    let mods = modifiers.unwrap_or_default();
                    self.takeover.record_synthetic_pointer(center);
                    mouse::click_modified(MouseButton::Left, Some(center), &mods)?;
                    self.takeover.end_pointer_action();
                    message = format!(
                        "Clicked Mark [{:02}] \"{}\" at ({}, {})",
                        mark_id, name, center.x, center.y
                    );
                } else {
                    return Err(CuError::Internal(
                        "No perception snapshot available.".into(),
                    ));
                }
            }

            AgentAction::ClickName { name } => {
                if self.last_som.is_none() {
                    let _ = self.observe();
                }
                if let Some(ref som) = self.last_som {
                    if let Some(el) = som.find_by_name(&name) {
                        mouse::click(MouseButton::Left, Some(el.center))?;
                        message = format!(
                            "Clicked Element \"{}\" (Mark [{:02}]) at ({}, {})",
                            el.name, el.mark_id, el.center.x, el.center.y
                        );
                    } else {
                        return Err(CuError::NotFound(format!(
                            "Element with name matching \"{}\" not found",
                            name
                        )));
                    }
                } else {
                    return Err(CuError::Internal(
                        "No perception snapshot available.".into(),
                    ));
                }
            }

            AgentAction::ClickRel {
                x,
                y,
                button,
                modifiers,
            } => {
                if self.last_som.is_none() {
                    let _ = self.observe();
                }
                let btn = button.unwrap_or(MouseButton::Left);
                let mods = modifiers.unwrap_or_default();
                if let Some(ref som) = self.last_som {
                    let r = som.window_rect;
                    let abs_x = r.x + ((r.width as f64) * x.clamp(0.0, 1.0)).round() as i32;
                    let abs_y = r.y + ((r.height as f64) * y.clamp(0.0, 1.0)).round() as i32;
                    mouse::click_modified(btn, Some(Point { x: abs_x, y: abs_y }), &mods)?;
                    message = format!(
                        "Clicked window-relative ({:.2}, {:.2}) -> Screen ({}, {})",
                        x, y, abs_x, abs_y
                    );
                } else {
                    return Err(CuError::Internal(
                        "No active window to calculate relative coordinates".into(),
                    ));
                }
            }

            AgentAction::ClickCoords {
                x,
                y,
                button,
                modifiers,
            } => {
                let btn = button.unwrap_or(MouseButton::Left);
                let mods = modifiers.unwrap_or_default();
                mouse::click_modified(btn, Some(Point { x, y }), &mods)?;
                message = format!("Clicked absolute coords ({}, {})", x, y);
            }

            AgentAction::DoubleClickMark { mark_id } => {
                if self.last_som.is_none() {
                    let _ = self.observe();
                }
                if let Some(ref som) = self.last_som {
                    if let Some(el) = som.find_by_mark(mark_id) {
                        mouse::double_click(MouseButton::Left, Some(el.center))?;
                        message = format!("Double-clicked Mark [{:02}] \"{}\"", mark_id, el.name);
                    } else {
                        return Err(CuError::NotFound(format!(
                            "Mark ID [{}] not found",
                            mark_id
                        )));
                    }
                } else {
                    return Err(CuError::Internal(
                        "No perception snapshot available.".into(),
                    ));
                }
            }

            AgentAction::TripleClick { mark_id, x, y } => {
                if let Some(mid) = mark_id {
                    if self.last_som.is_none() {
                        let _ = self.observe();
                    }
                    if let Some(ref som) = self.last_som {
                        if let Some(el) = som.find_by_mark(mid) {
                            mouse::triple_click(MouseButton::Left, Some(el.center))?;
                            message = format!("Triple-clicked Mark [{:02}] \"{}\"", mid, el.name);
                        } else {
                            return Err(CuError::NotFound(format!("Mark ID [{}] not found", mid)));
                        }
                    } else {
                        return Err(CuError::Internal(
                            "No perception snapshot available.".into(),
                        ));
                    }
                } else {
                    let pt = match (x, y) {
                        (Some(px), Some(py)) => Some(Point { x: px, y: py }),
                        _ => None,
                    };
                    mouse::triple_click(MouseButton::Left, pt)?;
                    message = "Triple-clicked target".to_string();
                }
            }

            AgentAction::RightClickMark { mark_id } => {
                if self.last_som.is_none() {
                    let _ = self.observe();
                }
                if let Some(ref som) = self.last_som {
                    if let Some(el) = som.find_by_mark(mark_id) {
                        mouse::click(MouseButton::Right, Some(el.center))?;
                        message = format!(
                            "Right-clicked Mark [{:02}] \"{}\" at ({}, {})",
                            mark_id, el.name, el.center.x, el.center.y
                        );
                    } else {
                        return Err(CuError::NotFound(format!(
                            "Mark ID [{}] not found",
                            mark_id
                        )));
                    }
                } else {
                    return Err(CuError::Internal(
                        "No perception snapshot available.".into(),
                    ));
                }
            }

            AgentAction::HoverMark { mark_id } => {
                if self.last_som.is_none() {
                    let _ = self.observe();
                }
                if let Some(ref som) = self.last_som {
                    if let Some(el) = som.find_by_mark(mark_id) {
                        mouse::move_smooth(el.center, 90)?;
                        message = format!(
                            "Hovered smoothly over Mark [{:02}] \"{}\" at ({}, {})",
                            mark_id, el.name, el.center.x, el.center.y
                        );
                    } else {
                        return Err(CuError::NotFound(format!(
                            "Mark ID [{}] not found",
                            mark_id
                        )));
                    }
                } else {
                    return Err(CuError::Internal(
                        "No perception snapshot available.".into(),
                    ));
                }
            }

            AgentAction::DragMarkToMark {
                from_mark,
                to_mark,
                modifiers,
            } => {
                if self.last_som.is_none() {
                    let _ = self.observe();
                }
                if let Some(ref som) = self.last_som {
                    let el_from = som.find_by_mark(from_mark).ok_or_else(|| {
                        CuError::NotFound(format!("From Mark ID [{}] not found", from_mark))
                    })?;
                    let el_to = som.find_by_mark(to_mark).ok_or_else(|| {
                        CuError::NotFound(format!("To Mark ID [{}] not found", to_mark))
                    })?;
                    let p1 = el_from.center;
                    let p2 = el_to.center;
                    let n1 = el_from.name.clone();
                    let n2 = el_to.name.clone();
                    let mods = modifiers.unwrap_or_default();
                    mouse::drag_modified(p1, p2, MouseButton::Left, &mods)?;
                    message = format!(
                        "Dragged Mark [{:02}] \"{}\" -> Mark [{:02}] \"{}\"",
                        from_mark, n1, to_mark, n2
                    );
                } else {
                    return Err(CuError::Internal(
                        "No perception snapshot available.".into(),
                    ));
                }
            }

            AgentAction::FillMark {
                mark_id,
                text,
                clear,
                submit,
            } => {
                if self.last_som.is_none() {
                    let _ = self.observe();
                }
                if let Some(ref som) = self.last_som {
                    let el = if self.revalidate_before_click {
                        som.revalidate_mark(mark_id, 12, false)
                            .map_err(|r| CuError::StaleTarget(r.to_string()))?
                    } else {
                        som.find_by_mark(mark_id).ok_or_else(|| {
                            CuError::NotFound(format!("Mark ID [{}] not found", mark_id))
                        })?
                    };
                    let target_hwnd = som.hwnd;
                    let center = el.center;
                    let name = el.name.clone();
                    self.takeover.record_synthetic_pointer(center);
                    mouse::click(MouseButton::Left, Some(center))?;
                    self.takeover.end_pointer_action();
                    thread::sleep(Duration::from_millis(35));
                    if clear.unwrap_or(true) {
                        keyboard::combo_str("ctrl+a")?;
                        thread::sleep(Duration::from_millis(15));
                        keyboard::key_press("backspace")?;
                        thread::sleep(Duration::from_millis(15));
                    }
                    let route = edit::insert_focused_text_in_window(&text, Some(target_hwnd))?;
                    if submit.unwrap_or(false) {
                        thread::sleep(Duration::from_millis(20));
                        keyboard::key_press("enter")?;
                    }
                    message = format!(
                        "Filled Mark [{:02}] \"{}\" with {} chars via {} (clear={}, submit={})",
                        mark_id,
                        name,
                        text.len(),
                        route,
                        clear.unwrap_or(true),
                        submit.unwrap_or(false)
                    );
                } else {
                    return Err(CuError::Internal(
                        "No perception snapshot available.".into(),
                    ));
                }
            }

            AgentAction::TypeText { text } => {
                keyboard::type_text(&text)?;
                message = format!("Typed {} characters into focused target", text.len());
            }

            AgentAction::PasteText { text } => {
                keyboard::paste_text(&text)?;
                message = format!(
                    "Pasted {} characters via non-destructive clipboard",
                    text.len()
                );
            }

            AgentAction::KeyPress { key } => {
                keyboard::key_press(&key)?;
                message = format!("Pressed key '{}'", key);
            }

            AgentAction::Hotkey { keys } => {
                keyboard::hotkey(&keys)?;
                message = format!("Dispatched hotkey combo: {:?}", keys);
            }

            AgentAction::HotkeyStr { combo } => {
                keyboard::combo_str(&combo)?;
                message = format!("Dispatched hotkey: '{}'", combo);
            }

            AgentAction::Scroll {
                amount,
                horizontal,
                mark_id,
                x,
                y,
                modifiers,
            } => {
                let is_horiz = horizontal.unwrap_or(false);
                let mods = modifiers.unwrap_or_default();
                let target_pt = if let Some(mid) = mark_id {
                    if self.last_som.is_none() {
                        let _ = self.observe();
                    }
                    self.last_som
                        .as_ref()
                        .and_then(|s| s.find_by_mark(mid))
                        .map(|e| e.center)
                } else if let (Some(px), Some(py)) = (x, y) {
                    Some(Point { x: px, y: py })
                } else {
                    None
                };
                mouse::scroll_at(amount, is_horiz, target_pt, &mods)?;
                message = format!("Scrolled amount: {} (horizontal: {})", amount, is_horiz);
            }

            AgentAction::DragRel {
                from_x,
                from_y,
                to_x,
                to_y,
                modifiers,
            } => {
                if let Some(ref som) = self.last_som {
                    let r = som.window_rect;
                    let p1 = Point {
                        x: r.x + ((r.width as f64) * from_x.clamp(0.0, 1.0)).round() as i32,
                        y: r.y + ((r.height as f64) * from_y.clamp(0.0, 1.0)).round() as i32,
                    };
                    let p2 = Point {
                        x: r.x + ((r.width as f64) * to_x.clamp(0.0, 1.0)).round() as i32,
                        y: r.y + ((r.height as f64) * to_y.clamp(0.0, 1.0)).round() as i32,
                    };
                    let mods = modifiers.unwrap_or_default();
                    mouse::drag_modified(p1, p2, MouseButton::Left, &mods)?;
                    message = format!(
                        "Dragged from ({:.2}, {:.2}) to ({:.2}, {:.2})",
                        from_x, from_y, to_x, to_y
                    );
                } else {
                    return Err(CuError::Internal(
                        "No active window to calculate drag coordinates".into(),
                    ));
                }
            }

            AgentAction::FocusWindow { title } => {
                let win = window::find_window(&title)?;
                self.takeover.record_own_activation();
                window::focus_window(win.hwnd)?;
                if !observe_after && self.last_som.as_ref().map(|s| s.hwnd) != Some(win.hwnd) {
                    let _ = self.observe_target(Some(win.hwnd), None);
                }
                message = format!("Focused window HWND={} \"{}\"", win.hwnd, win.title);
            }

            AgentAction::ClipboardSet { text } => {
                clipboard::set_text(&text)?;
                message = format!("Copied {} bytes into Windows clipboard", text.len());
            }

            AgentAction::Wait { ms } => {
                thread::sleep(Duration::from_millis(ms));
                message = format!("Waited {} ms", ms);
                skip_settle = true;
            }

            AgentAction::WaitForChange { timeout_ms } => {
                let (delta, new_obs, elapsed) = self.wait_for_change(timeout_ms)?;
                return Ok(StepResult {
                    success: true,
                    message: format!("Reactively settled in {} ms: {}", elapsed, delta.summary),
                    is_terminal: false,
                    observation: new_obs,
                    delta,
                });
            }

            AgentAction::WaitForText { text, timeout_ms } => {
                let t = timeout_ms.unwrap_or(3000);
                let (new_obs, elapsed) = self.wait_for_text(&text, t)?;
                let delta = Self::compute_delta(prev_hwnd, &prev_title, prev_marks, &new_obs);
                return Ok(StepResult {
                    success: true,
                    message: format!("Found text '{}' after {} ms", text, elapsed),
                    is_terminal: false,
                    observation: new_obs,
                    delta,
                });
            }

            AgentAction::BrowserNavigate { url, new_tab } => {
                let st = crate::browser::navigate(&url, new_tab.unwrap_or(false), 1800)?;
                message = format!(
                    "Navigated {} (HWND={}) to '{}'",
                    st.browser_name, st.hwnd, url
                );
                skip_settle = true;
            }

            AgentAction::BrowserSearch {
                query,
                engine,
                new_tab,
            } => {
                let st = crate::browser::search_web(
                    &query,
                    engine.as_deref(),
                    new_tab.unwrap_or(false),
                )?;
                message = format!(
                    "Searched '{}' on {} in {}",
                    query,
                    engine.unwrap_or_else(|| "google".into()),
                    st.browser_name
                );
                skip_settle = true;
            }

            AgentAction::BrowserAction {
                browser_action,
                tab_index,
            } => {
                let st = crate::browser::browser_action(&browser_action, tab_index)?;
                message = format!(
                    "Executed browser action '{}' on {} (title: '{}')",
                    browser_action, st.browser_name, st.window_title
                );
                skip_settle = true;
            }

            AgentAction::Done { summary } => {
                message = format!("MISSION ACCOMPLISHED: {}", summary);
                is_terminal = true;
            }

            AgentAction::Fail { reason } => {
                message = format!("MISSION FAILED: {}", reason);
                is_terminal = true;
            }
        }

        self.takeover.record_synthetic_input();
        global_telemetry().record(
            "step",
            if observe_after { "step" } else { "step_fast" },
            step_start.elapsed().as_millis() as u64,
            true,
            None,
            Some(&message),
        );

        if !observe_after {
            let dummy_obs = Observation {
                window_title: prev_title,
                window_hwnd: prev_hwnd,
                window_rect: self
                    .last_som
                    .as_ref()
                    .map(|s| s.window_rect)
                    .unwrap_or(Rect {
                        x: 0,
                        y: 0,
                        width: 0,
                        height: 0,
                    }),
                is_maximized: false,
                cursor_pos: Point { x: 0, y: 0 },
                clipboard_preview: None,
                marks: Vec::new(),
                compact_prompt: String::new(),
            };
            return Ok(StepResult {
                success: true,
                message,
                is_terminal,
                observation: dummy_obs,
                delta: UiDelta::default(),
            });
        }

        // Settling time for Windows UI animations and event queue
        if self.settle_delay_ms > 0 && !is_terminal && !skip_settle {
            thread::sleep(Duration::from_millis(self.settle_delay_ms));
        }

        // Return new observation with structural UI delta
        let new_obs = self.observe()?;
        let delta = Self::compute_delta(prev_hwnd, &prev_title, prev_marks, &new_obs);
        Ok(StepResult {
            success: true,
            message,
            is_terminal,
            observation: new_obs,
            delta,
        })
    }

    /// Autonomous loop: runs iteratively until the brain decides `Done` or `Fail`, or `max_steps` is reached.
    pub fn run_loop<F>(&mut self, goal: &str, max_steps: usize, mut brain: F) -> Result<String>
    where
        F: FnMut(&str, &Observation) -> Result<AgentAction>,
    {
        println!("============================================================");
        println!("         DYNAMIC COMPUTER-USE AUTONOMOUS AGENT LOOP         ");
        println!("============================================================");
        println!("Goal: \"{}\"", goal);
        println!("Max Allowed Steps: {}\n", max_steps);

        let mut obs = self.observe()?;

        for step_idx in 1..=max_steps {
            println!(
                "\n>>> STEP {}/{} | ACTIVE WINDOW: \"{}\" <<<",
                step_idx, max_steps, obs.window_title
            );
            println!("Interactive Marks visible: {}", obs.marks.len());

            // Brain decides next atomic action based on current observation
            let action = brain(goal, &obs)?;
            let action_debug = format!("{:?}", action);
            println!("  Brain Decision: {}", action_debug);

            let res = self.step(action)?;
            println!("  Action Feedback: {}", res.message);

            if res.is_terminal {
                println!("\n[TERMINAL STATE REACHED]");
                return Ok(res.message);
            }

            let visual_hash =
                crate::pixel::region_visual_checksum(res.observation.window_rect).unwrap_or(0);
            let (_changed, stalled) = self.stall_detector.record_state(
                res.observation.window_hwnd,
                &res.observation.window_title,
                res.observation.marks.len(),
                visual_hash,
            );
            if stalled {
                return Err(CuError::Stalled(format!(
                    "Stopped after {} consecutive steps with no observable UI or visual change on \"{}\"",
                    self.stall_detector.consecutive_stalls, res.observation.window_title
                )));
            }

            obs = res.observation;
        }

        Err(CuError::Internal(format!(
            "Exceeded maximum of {} steps without completing goal",
            max_steps
        )))
    }
}

impl AgentAction {
    /// Parses an `AgentAction` from flexible JSON representations used by LLMs in `cu_batch`:
    /// 1. Standard tagged: `{"action": "click_name", "name": "File"}`
    /// 2. Type-tagged: `{"type": "click_name", "name": "File"}` or `{"type": "type", "text": "hello"}`
    /// 3. Outer-keyed: `{"ClickName": {"name": "File"}}`
    pub fn from_flexible_json(val: &serde_json::Value) -> Result<Self> {
        if let Ok(act) = serde_json::from_value::<AgentAction>(val.clone()) {
            return Ok(act);
        }

        if let Some(obj) = val.as_object() {
            let parse_mods =
                |o: &serde_json::Map<String, serde_json::Value>| -> Option<Vec<String>> {
                    o.get("modifiers").and_then(|v| v.as_array()).map(|arr| {
                        arr.iter()
                            .filter_map(|k| k.as_str().map(|s| s.to_string()))
                            .collect()
                    })
                };
            // Handle {"type": "..."} or {"action": "..."} with shorthand names
            if let Some(tag) = obj
                .get("action")
                .or_else(|| obj.get("type"))
                .and_then(|v| v.as_str())
            {
                let norm = tag.to_lowercase().replace('-', "_");
                match norm.as_str() {
                    "click_mark" | "clickmark" => {
                        let mark_id = obj
                            .get("mark_id")
                            .or_else(|| obj.get("id"))
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0) as usize;
                        return Ok(AgentAction::ClickMark {
                            mark_id,
                            modifiers: parse_mods(obj),
                        });
                    }
                    "double_click_mark" | "doubleclickmark" => {
                        let mark_id = obj
                            .get("mark_id")
                            .or_else(|| obj.get("id"))
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0) as usize;
                        return Ok(AgentAction::DoubleClickMark { mark_id });
                    }
                    "triple_click" | "tripleclick" | "triple_click_mark" => {
                        let mark_id = obj
                            .get("mark_id")
                            .or_else(|| obj.get("id"))
                            .and_then(|v| v.as_u64())
                            .map(|v| v as usize);
                        let x = obj.get("x").and_then(|v| v.as_i64()).map(|v| v as i32);
                        let y = obj.get("y").and_then(|v| v.as_i64()).map(|v| v as i32);
                        return Ok(AgentAction::TripleClick { mark_id, x, y });
                    }
                    "right_click_mark" | "rightclickmark" => {
                        let mark_id = obj
                            .get("mark_id")
                            .or_else(|| obj.get("id"))
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0) as usize;
                        return Ok(AgentAction::RightClickMark { mark_id });
                    }
                    "hover_mark" | "hovermark" => {
                        let mark_id = obj
                            .get("mark_id")
                            .or_else(|| obj.get("id"))
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0) as usize;
                        return Ok(AgentAction::HoverMark { mark_id });
                    }
                    "drag_mark_to_mark" | "dragmarktomark" | "drag_mark" => {
                        let from_mark = obj
                            .get("from_mark")
                            .or_else(|| obj.get("from"))
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0) as usize;
                        let to_mark = obj
                            .get("to_mark")
                            .or_else(|| obj.get("to"))
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0) as usize;
                        return Ok(AgentAction::DragMarkToMark {
                            from_mark,
                            to_mark,
                            modifiers: parse_mods(obj),
                        });
                    }
                    "fill_mark" | "fillmark" | "fill" => {
                        let mark_id = obj
                            .get("mark_id")
                            .or_else(|| obj.get("id"))
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0) as usize;
                        let text = obj
                            .get("text")
                            .or_else(|| obj.get("value"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let clear = obj.get("clear").and_then(|v| v.as_bool());
                        let submit = obj.get("submit").and_then(|v| v.as_bool());
                        return Ok(AgentAction::FillMark {
                            mark_id,
                            text,
                            clear,
                            submit,
                        });
                    }
                    "paste_text" | "pastetext" | "paste" => {
                        let text = obj
                            .get("text")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        return Ok(AgentAction::PasteText { text });
                    }
                    "wait_for_text" | "waitfortext" => {
                        let text = obj
                            .get("text")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let timeout_ms = obj
                            .get("timeout_ms")
                            .or_else(|| obj.get("ms"))
                            .and_then(|v| v.as_u64());
                        return Ok(AgentAction::WaitForText { text, timeout_ms });
                    }
                    "click_name" | "clickname" => {
                        let name = obj
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        return Ok(AgentAction::ClickName { name });
                    }
                    "click_rel" | "clickrel" => {
                        let x = obj.get("x").and_then(|v| v.as_f64()).unwrap_or(0.5);
                        let y = obj.get("y").and_then(|v| v.as_f64()).unwrap_or(0.5);
                        return Ok(AgentAction::ClickRel {
                            x,
                            y,
                            button: None,
                            modifiers: parse_mods(obj),
                        });
                    }
                    "click_coords" | "clickcoords" | "click" => {
                        let x = obj.get("x").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                        let y = obj.get("y").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                        return Ok(AgentAction::ClickCoords {
                            x,
                            y,
                            button: None,
                            modifiers: parse_mods(obj),
                        });
                    }
                    "type_text" | "typetext" | "type" => {
                        let text = obj
                            .get("text")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        return Ok(AgentAction::TypeText { text });
                    }
                    "key_press" | "keypress" | "key" => {
                        let key = obj
                            .get("key")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        return Ok(AgentAction::KeyPress { key });
                    }
                    "hotkey_str" | "hotkeystr" | "hotkey" => {
                        if let Some(combo) = obj.get("combo").and_then(|v| v.as_str()) {
                            return Ok(AgentAction::HotkeyStr {
                                combo: combo.to_string(),
                            });
                        }
                        if let Some(arr) = obj.get("keys").and_then(|v| v.as_array()) {
                            let keys = arr
                                .iter()
                                .filter_map(|k| k.as_str().map(|s| s.to_string()))
                                .collect();
                            return Ok(AgentAction::Hotkey { keys });
                        }
                    }
                    "scroll" => {
                        let amount =
                            obj.get("amount").and_then(|v| v.as_i64()).unwrap_or(-350) as i32;
                        let horizontal = obj.get("horizontal").and_then(|v| v.as_bool());
                        let mark_id = obj
                            .get("mark_id")
                            .and_then(|v| v.as_u64())
                            .map(|v| v as usize);
                        let x = obj.get("x").and_then(|v| v.as_i64()).map(|v| v as i32);
                        let y = obj.get("y").and_then(|v| v.as_i64()).map(|v| v as i32);
                        return Ok(AgentAction::Scroll {
                            amount,
                            horizontal,
                            mark_id,
                            x,
                            y,
                            modifiers: parse_mods(obj),
                        });
                    }
                    "focus_window" | "focuswindow" | "focus" => {
                        let title = obj
                            .get("title")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        return Ok(AgentAction::FocusWindow { title });
                    }
                    "clipboard_set" | "clipboardset" => {
                        let text = obj
                            .get("text")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        return Ok(AgentAction::ClipboardSet { text });
                    }
                    "wait" | "sleep" => {
                        let ms = obj.get("ms").and_then(|v| v.as_u64()).unwrap_or(250);
                        return Ok(AgentAction::Wait { ms });
                    }
                    "wait_for_change" | "waitforchange" => {
                        let timeout_ms = obj
                            .get("timeout_ms")
                            .or_else(|| obj.get("ms"))
                            .and_then(|v| v.as_u64())
                            .unwrap_or(2000);
                        return Ok(AgentAction::WaitForChange { timeout_ms });
                    }
                    "browser_navigate" | "browsernavigate" | "navigate" | "goto" => {
                        let url = obj
                            .get("url")
                            .or_else(|| obj.get("target"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let new_tab = obj.get("new_tab").and_then(|v| v.as_bool());
                        return Ok(AgentAction::BrowserNavigate { url, new_tab });
                    }
                    "browser_search" | "browsersearch" | "web_search" => {
                        let query = obj
                            .get("query")
                            .or_else(|| obj.get("q"))
                            .or_else(|| obj.get("text"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let engine = obj
                            .get("engine")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string());
                        let new_tab = obj.get("new_tab").and_then(|v| v.as_bool());
                        return Ok(AgentAction::BrowserSearch {
                            query,
                            engine,
                            new_tab,
                        });
                    }
                    "browser_action" | "browseraction" | "tab_action" => {
                        let browser_action = obj
                            .get("browser_action")
                            .or_else(|| obj.get("cmd"))
                            .or_else(|| obj.get("name"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("new_tab")
                            .to_string();
                        let tab_index = obj
                            .get("tab_index")
                            .or_else(|| obj.get("index"))
                            .and_then(|v| v.as_u64())
                            .map(|v| v as u32);
                        return Ok(AgentAction::BrowserAction {
                            browser_action,
                            tab_index,
                        });
                    }
                    _ => {}
                }
            }

            // Handle outer-keyed object: {"ClickName": {"name": "File"}}
            if obj.len() == 1 {
                if let Some((outer_key, inner_val)) = obj.iter().next() {
                    if let Some(inner_obj) = inner_val.as_object() {
                        let mut merged = inner_obj.clone();
                        merged.insert(
                            "action".to_string(),
                            serde_json::Value::String(outer_key.clone()),
                        );
                        if let Ok(act) =
                            Self::from_flexible_json(&serde_json::Value::Object(merged))
                        {
                            return Ok(act);
                        }
                    }
                }
            }
        }

        Err(CuError::InvalidArg(format!(
            "Invalid action format: {}",
            val
        )))
    }
}
