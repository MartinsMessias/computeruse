use crate::agent::AgentAction;
use serde::{Deserialize, Serialize};

/// Execution safety policy mode for autonomous desktop agents.
///
/// - `Permissive` (default): Classifies risk metadata without blocking existing automated workflows.
/// - `Guarded`: Blocks irreversible or sensitive actions (outbound sends, permanent deletions,
///   financial transactions, password fields, terminal commands, non-tabbed `Ctrl+W`) unless `force` is set.
/// - `Strict`: Enforces `Guarded` plus requires target app to be explicitly listed in `allow_apps`.
/// - `DraftOnly`: Strictly blocks outbound send actions (`Send`, `Post`, `Publish`, `Ctrl+Enter` in mail/chat).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SafetyMode {
    #[default]
    Permissive,
    Guarded,
    Strict,
    DraftOnly,
}

impl SafetyMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().replace('-', "_").as_str() {
            "permissive" | "off" | "none" => Some(Self::Permissive),
            "guarded" | "safe" | "review" => Some(Self::Guarded),
            "strict" | "locked" => Some(Self::Strict),
            "draft_only" | "draftonly" | "draft" => Some(Self::DraftOnly),
            _ => None,
        }
    }

    pub fn from_env() -> Self {
        std::env::var("CU_SAFETY_MODE")
            .ok()
            .and_then(|v| Self::parse(&v))
            .unwrap_or(Self::Permissive)
    }
}

/// Risk classification for a desktop automation action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskCategory {
    SafeObservation,
    StandardInput,
    SystemOrExportEffect,
    OutboundSend,
    PermanentDeletion,
    FinancialTransaction,
    SettingOrPermissionChange,
    TerminalCommand,
    PasswordField,
    SystemSecurityDialog,
    NonTabbedTabShortcut,
}

impl RiskCategory {
    /// Returns `true` for high-consequence categories that `Guarded` and `Strict` modes block by default.
    pub fn is_high_risk(self) -> bool {
        matches!(
            self,
            Self::OutboundSend
                | Self::PermanentDeletion
                | Self::FinancialTransaction
                | Self::SettingOrPermissionChange
                | Self::TerminalCommand
                | Self::PasswordField
                | Self::SystemSecurityDialog
                | Self::NonTabbedTabShortcut
        )
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::SafeObservation => "Safe observation",
            Self::StandardInput => "Standard desktop input",
            Self::SystemOrExportEffect => "System or file action",
            Self::OutboundSend => "Outbound send or publish",
            Self::PermanentDeletion => "Permanent deletion",
            Self::FinancialTransaction => "Financial transaction",
            Self::SettingOrPermissionChange => "System setting or permission change",
            Self::TerminalCommand => "Terminal command execution",
            Self::PasswordField => "Password / credential field input",
            Self::SystemSecurityDialog => "System security / credential dialog",
            Self::NonTabbedTabShortcut => "Tab shortcut on non-tabbed application",
        }
    }
}

/// Contextual information about the target window/control being acted upon.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ActionRiskContext {
    pub app_name: Option<String>,
    pub window_title: Option<String>,
    pub window_class: Option<String>,
    pub control_label: Option<String>,
    pub is_password_field: bool,
    pub has_tab_strip: Option<bool>,
}

/// Outcome of evaluating an action against `SafetyPolicy`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum PolicyDecision {
    Allow {
        category: RiskCategory,
        #[serde(skip_serializing_if = "Option::is_none")]
        warning: Option<String>,
    },
    Block {
        category: RiskCategory,
        reason: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        safer_alternative: Option<String>,
    },
}

impl PolicyDecision {
    pub fn is_allowed(&self) -> bool {
        matches!(self, Self::Allow { .. })
    }
}

/// Configurable safety guardrail policy for `AgentEnvironment` and MCP tools.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SafetyPolicy {
    pub mode: SafetyMode,
    #[serde(default)]
    pub allow_apps: Vec<String>,
    #[serde(default)]
    pub block_apps: Vec<String>,
    #[serde(default = "default_true")]
    pub guard_terminals: bool,
    #[serde(default = "default_true")]
    pub guard_passwords: bool,
    #[serde(default = "default_true")]
    pub guard_non_tabbed_shortcuts: bool,
    #[serde(default)]
    pub max_steps_per_batch: Option<usize>,
}

fn default_true() -> bool {
    true
}

impl Default for SafetyPolicy {
    fn default() -> Self {
        Self {
            mode: SafetyMode::from_env(),
            allow_apps: Vec::new(),
            block_apps: Vec::new(),
            guard_terminals: true,
            guard_passwords: true,
            guard_non_tabbed_shortcuts: true,
            max_steps_per_batch: Some(50),
        }
    }
}

const TERMINAL_PROCS: &[&str] = &[
    "windowsterminal",
    "wt",
    "cmd",
    "powershell",
    "pwsh",
    "conhost",
    "openconsole",
    "wsl",
    "bash",
    "mintty",
    "alacritty",
    "wezterm-gui",
    "wezterm",
    "terminal",
    "commandprompt",
    "windowspowershell",
];

const TERMINAL_CLASSES: &[&str] = &["consolewindowclass", "cascadia_hosting_window_class"];

const TABBED_APPS: &[&str] = &[
    "msedge",
    "microsoftedge",
    "chrome",
    "googlechrome",
    "firefox",
    "mozillafirefox",
    "brave",
    "opera",
    "vivaldi",
    "arc",
    "windowsterminal",
    "wt",
    "code",
    "visualstudiocode",
    "notepad++",
    "devenv",
    "visualstudio",
    "explorer",
];

const OUTBOUND_APPS: &[&str] = &[
    "mail",
    "gmail",
    "messages",
    "slack",
    "discord",
    "outlook",
    "spark",
    "thunderbird",
    "twitter",
    "linkedin",
    "teams",
    "whatsapp",
    "telegram",
];

const OUTBOUND_KEYWORDS: &[&str] = &[
    "send",
    "send email",
    "send message",
    "send now",
    "post",
    "tweet",
    "publish",
    "submit",
    "share publicly",
    "reply all",
    "broadcast",
];

const DELETION_KEYWORDS: &[&str] = &[
    "delete permanently",
    "permanently delete",
    "empty trash",
    "empty recycle bin",
    "erase",
    "wipe",
    "remove forever",
    "delete account",
    "delete all",
    "destroy",
    "format drive",
];

const FINANCIAL_KEYWORDS: &[&str] = &[
    "buy now",
    "purchase",
    "pay now",
    "checkout",
    "place order",
    "confirm order",
    "confirm payment",
    "complete purchase",
    "wire transfer",
    "send money",
];

const SETTING_KEYWORDS: &[&str] = &[
    "reset settings",
    "uninstall",
    "revoke",
    "disable firewall",
    "turn off defender",
    "grant admin",
];

fn normalize_app_key(s: &str) -> String {
    let trimmed = s.trim().to_lowercase();
    let without_exe = trimmed.strip_suffix(".exe").unwrap_or(&trimmed);
    without_exe.chars().filter(|c| !c.is_whitespace()).collect()
}

fn contains_word_or_phrase(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() || haystack.is_empty() {
        return false;
    }
    if haystack == needle {
        return true;
    }
    if let Some(idx) = haystack.find(needle) {
        let before_ok = idx == 0
            || !haystack[..idx]
                .chars()
                .next_back()
                .map(|c| c.is_alphanumeric())
                .unwrap_or(false);
        let after_idx = idx + needle.len();
        let after_ok = after_idx >= haystack.len()
            || !haystack[after_idx..]
                .chars()
                .next()
                .map(|c| c.is_alphanumeric())
                .unwrap_or(false);
        return before_ok && after_ok;
    }
    false
}

/// Returns `true` if the target context represents a Windows system security / credential dialog.
pub fn is_system_security_context(ctx: &ActionRiskContext) -> bool {
    let cls = ctx.window_class.as_deref().unwrap_or("").to_lowercase();
    let title = ctx.window_title.as_deref().unwrap_or("").to_lowercase();
    let app = ctx
        .app_name
        .as_deref()
        .map(normalize_app_key)
        .unwrap_or_default();
    cls == "shell_systemdialog"
        || cls == "shell_systemdialogproxy"
        || cls.contains("credential dialog")
        || app == "credentialuibroker"
        || title == "windows security"
        || title == "segurança do windows"
        || title.contains("user account control")
        || title.contains("controle de conta de usuário")
}

/// Returns `true` if the target context represents a Windows command-line terminal.
pub fn is_terminal_context(ctx: &ActionRiskContext) -> bool {
    if let Some(ref app) = ctx.app_name {
        let k = normalize_app_key(app);
        if TERMINAL_PROCS.contains(&k.as_str()) {
            return true;
        }
    }
    if let Some(ref cls) = ctx.window_class {
        let k = cls.trim().to_lowercase();
        if TERMINAL_CLASSES.contains(&k.as_str()) {
            return true;
        }
    }
    false
}

/// Returns `true` if the target app is known to support tabs (or has a detected tab strip).
/// Prevents sending `Ctrl+W` to a classic non-tabbed app where it closes the entire window.
pub fn is_tabbed_app(ctx: &ActionRiskContext) -> bool {
    if let Some(has_tabs) = ctx.has_tab_strip {
        return has_tabs;
    }
    if let Some(ref app) = ctx.app_name {
        let k = normalize_app_key(app);
        if TABBED_APPS.contains(&k.as_str()) {
            return true;
        }
    }
    if let Some(ref title) = ctx.window_title {
        let low = title.to_lowercase();
        if low.contains("chrome")
            || low.contains("edge")
            || low.contains("firefox")
            || low.contains("brave")
            || low.contains("visual studio code")
            || low.contains("terminal")
        {
            return true;
        }
    }
    false
}

/// Returns `true` if the target app/window looks like an email, chat, or social publishing client.
pub fn is_outbound_app(ctx: &ActionRiskContext) -> bool {
    let app = ctx.app_name.as_deref().unwrap_or("").to_lowercase();
    let title = ctx.window_title.as_deref().unwrap_or("").to_lowercase();
    OUTBOUND_APPS
        .iter()
        .any(|k| app.contains(k) || title.contains(k))
}

/// Classifies the consequence category of clicking or activating a UI control by its visible label.
pub fn classify_control_label(label: &str, ctx: &ActionRiskContext) -> RiskCategory {
    let norm = label.trim().to_lowercase();
    if norm.is_empty() {
        return RiskCategory::StandardInput;
    }
    if DELETION_KEYWORDS
        .iter()
        .any(|k| contains_word_or_phrase(&norm, k))
    {
        return RiskCategory::PermanentDeletion;
    }
    if FINANCIAL_KEYWORDS
        .iter()
        .any(|k| contains_word_or_phrase(&norm, k))
    {
        return RiskCategory::FinancialTransaction;
    }
    if OUTBOUND_KEYWORDS
        .iter()
        .any(|k| contains_word_or_phrase(&norm, k))
    {
        return RiskCategory::OutboundSend;
    }
    if SETTING_KEYWORDS
        .iter()
        .any(|k| contains_word_or_phrase(&norm, k))
    {
        return RiskCategory::SettingOrPermissionChange;
    }
    if norm == "delete"
        && ctx
            .window_title
            .as_deref()
            .unwrap_or("")
            .to_lowercase()
            .contains("trash")
    {
        return RiskCategory::PermanentDeletion;
    }
    RiskCategory::StandardInput
}

/// Parses a hotkey combo string into normalized `(modifiers, main_key)`.
fn parse_chord(combo: &str) -> (Vec<String>, String) {
    let parts: Vec<String> = combo
        .split('+')
        .map(|p| {
            let low = p.trim().to_lowercase();
            match low.as_str() {
                "control" | "ctl" => "ctrl".to_string(),
                "option" => "alt".to_string(),
                "cmd" | "command" | "meta" | "windows" | "super" => "win".to_string(),
                "return" => "enter".to_string(),
                "del" => "delete".to_string(),
                "bs" => "backspace".to_string(),
                other => other.to_string(),
            }
        })
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() {
        return (Vec::new(), String::new());
    }
    let key = parts.last().cloned().unwrap_or_default();
    let mods = parts[..parts.len().saturating_sub(1)].to_vec();
    (mods, key)
}

/// Classifies the risk category of a keyboard hotkey combination given target window context.
pub fn classify_hotkey(combo: &str, ctx: &ActionRiskContext) -> (RiskCategory, Option<String>) {
    let (mods, key) = parse_chord(combo);
    let has_ctrl = mods.iter().any(|m| m == "ctrl");
    let has_alt = mods.iter().any(|m| m == "alt");
    let has_shift = mods.iter().any(|m| m == "shift");
    let has_win = mods.iter().any(|m| m == "win");

    if key == "enter" && (has_ctrl || has_alt || has_win) && is_outbound_app(ctx) {
        return (
            RiskCategory::OutboundSend,
            Some(format!("Combo '{}' may send a message/email", combo)),
        );
    }
    if key == "delete" && has_shift {
        return (
            RiskCategory::PermanentDeletion,
            Some("Shift+Delete permanently deletes without Recycle Bin".into()),
        );
    }
    if key == "w" && has_ctrl && !has_alt && !has_shift && !is_tabbed_app(ctx) {
        let app = ctx.app_name.as_deref().unwrap_or("active app");
        return (
            RiskCategory::NonTabbedTabShortcut,
            Some(format!(
                "'{}' has no tabs; Ctrl+W may close the entire window instead of a tab",
                app
            )),
        );
    }
    (RiskCategory::StandardInput, None)
}

impl SafetyPolicy {
    fn app_matches_list(list: &[String], ctx: &ActionRiskContext) -> bool {
        if list.is_empty() {
            return false;
        }
        let app = ctx
            .app_name
            .as_deref()
            .map(normalize_app_key)
            .unwrap_or_default();
        let title = ctx.window_title.as_deref().unwrap_or("").to_lowercase();
        list.iter().any(|entry| {
            let k = normalize_app_key(entry);
            !k.is_empty()
                && ((!app.is_empty() && (app == k || app.contains(&k)))
                    || title.contains(&entry.trim().to_lowercase()))
        })
    }

    /// Evaluates whether `action` is allowed under this policy given `ctx`.
    /// Passing `force = true` bypasses `Guarded` blocks (but never bypasses `block_apps` or `DraftOnly` outbound sends).
    pub fn evaluate_action(
        &self,
        action: &AgentAction,
        ctx: &ActionRiskContext,
        force: bool,
    ) -> PolicyDecision {
        let is_mutating = !matches!(
            action,
            AgentAction::Wait { .. }
                | AgentAction::WaitForChange { .. }
                | AgentAction::WaitForText { .. }
                | AgentAction::HoverMark { .. }
                | AgentAction::Done { .. }
                | AgentAction::Fail { .. }
        );

        if !is_mutating {
            return PolicyDecision::Allow {
                category: RiskCategory::SafeObservation,
                warning: None,
            };
        }

        // Explicit blocklist always wins regardless of mode or force.
        if Self::app_matches_list(&self.block_apps, ctx) {
            return PolicyDecision::Block {
                category: RiskCategory::SystemOrExportEffect,
                reason: format!(
                    "Target application '{}' is explicitly listed in safety policy block_apps.",
                    ctx.app_name
                        .as_deref()
                        .or(ctx.window_title.as_deref())
                        .unwrap_or("unknown")
                ),
                safer_alternative: Some(
                    "Remove the application from block_apps or target an allowed window.".into(),
                ),
            };
        }

        // Strict mode requires explicit allowlist membership.
        if self.mode == SafetyMode::Strict
            && !self.allow_apps.is_empty()
            && !Self::app_matches_list(&self.allow_apps, ctx)
        {
            return PolicyDecision::Block {
                category: RiskCategory::SystemOrExportEffect,
                reason: format!(
                    "Strict safety mode: '{}' is not in allow_apps ({:?}).",
                    ctx.app_name
                        .as_deref()
                        .or(ctx.window_title.as_deref())
                        .unwrap_or("unknown"),
                    self.allow_apps
                ),
                safer_alternative: Some(
                    "Add the target app to allow_apps via cu_safety_policy.".into(),
                ),
            };
        }

        // Determine category + human-readable risk note.
        let mut category = RiskCategory::StandardInput;
        let mut risk_note: Option<String> = None;

        // 0. System security / credential dialog guard (e.g., Windows Security / UAC / PickerHost)
        if is_system_security_context(ctx) {
            category = RiskCategory::SystemSecurityDialog;
            risk_note = Some(format!(
                "Foreground window is system security dialog \"{}\".",
                ctx.window_title.as_deref().unwrap_or("Windows Security")
            ));
        }

        // 1. Password field protection for keyboard/fill input
        let is_text_or_key = matches!(
            action,
            AgentAction::TypeText { .. }
                | AgentAction::PasteText { .. }
                | AgentAction::FillMark { .. }
                | AgentAction::KeyPress { .. }
                | AgentAction::Hotkey { .. }
                | AgentAction::HotkeyStr { .. }
        );
        if category == RiskCategory::StandardInput
            && self.guard_passwords
            && ctx.is_password_field
            && is_text_or_key
        {
            category = RiskCategory::PasswordField;
            risk_note = Some("Focused control is a password / credential field.".into());
        }

        // 2. Terminal command execution guard
        if category == RiskCategory::StandardInput
            && self.guard_terminals
            && is_terminal_context(ctx)
            && is_text_or_key
        {
            category = RiskCategory::TerminalCommand;
            risk_note = Some(format!(
                "Keyboard input targets command-line terminal '{}'.",
                ctx.app_name.as_deref().unwrap_or("Terminal")
            ));
        }

        // 3. Control-label consequence classification
        if category == RiskCategory::StandardInput {
            if let Some(ref label) = ctx.control_label {
                let c = classify_control_label(label, ctx);
                if c != RiskCategory::StandardInput {
                    category = c;
                    risk_note = Some(format!(
                        "Control \"{}\" classified as {}.",
                        label,
                        c.display_name()
                    ));
                }
            }
        }

        // 4. Action-specific classification (hotkeys, Enter in outbound app, ClickName)
        if category == RiskCategory::StandardInput {
            match action {
                AgentAction::ClickName { name } => {
                    let c = classify_control_label(name, ctx);
                    if c != RiskCategory::StandardInput {
                        category = c;
                        risk_note = Some(format!(
                            "Click target \"{}\" classified as {}.",
                            name,
                            c.display_name()
                        ));
                    }
                }
                AgentAction::HotkeyStr { combo } => {
                    let (c, note) = classify_hotkey(combo, ctx);
                    if c != RiskCategory::StandardInput {
                        category = c;
                        risk_note = note;
                    }
                }
                AgentAction::Hotkey { keys } => {
                    let combo = keys.join("+");
                    let (c, note) = classify_hotkey(&combo, ctx);
                    if c != RiskCategory::StandardInput {
                        category = c;
                        risk_note = note;
                    }
                }
                AgentAction::KeyPress { key }
                    if matches!(key.to_lowercase().as_str(), "enter" | "return")
                        && is_outbound_app(ctx)
                        && self.mode == SafetyMode::DraftOnly =>
                {
                    category = RiskCategory::OutboundSend;
                    risk_note = Some("Pressing Enter in an outbound messaging app while draft-only mode is active.".into());
                }
                AgentAction::TypeText { text }
                    if (text.contains('\n') || text.contains('\r'))
                        && is_outbound_app(ctx)
                        && self.mode == SafetyMode::DraftOnly =>
                {
                    category = RiskCategory::OutboundSend;
                    risk_note = Some("Typing newline in an outbound messaging app while draft-only mode is active.".into());
                }
                _ => {}
            }
        }

        // Non-tabbed Ctrl+W guard applies in Guarded/Strict modes (and warns in Permissive).
        if category == RiskCategory::NonTabbedTabShortcut && !self.guard_non_tabbed_shortcuts {
            return PolicyDecision::Allow {
                category: RiskCategory::StandardInput,
                warning: risk_note,
            };
        }

        // DraftOnly strictly blocks outbound sends regardless of force.
        if self.mode == SafetyMode::DraftOnly && category == RiskCategory::OutboundSend {
            return PolicyDecision::Block {
                category,
                reason: risk_note.unwrap_or_else(|| {
                    "Draft-only safety mode blocks outbound send actions.".into()
                }),
                safer_alternative: Some("Keep the message open as an unsent draft.".into()),
            };
        }

        // Guarded / Strict block all high-risk categories unless force=true.
        if matches!(self.mode, SafetyMode::Guarded | SafetyMode::Strict)
            && category.is_high_risk()
            && !force
        {
            let alt = match category {
                RiskCategory::NonTabbedTabShortcut => {
                    Some("Use cu_close_window explicitly if you intend to close the window.".into())
                }
                RiskCategory::OutboundSend => {
                    Some("Leave as draft or confirm explicitly before sending.".into())
                }
                RiskCategory::PasswordField => Some(
                    "Have the human enter credentials directly into the password field.".into(),
                ),
                RiskCategory::TerminalCommand => Some(
                    "Verify the command carefully or run with explicit user confirmation.".into(),
                ),
                _ => Some("Confirm the action with the user or switch safety policy mode.".into()),
            };
            return PolicyDecision::Block {
                category,
                reason: risk_note.unwrap_or_else(|| {
                    format!(
                        "Blocked by {:?} policy: {}",
                        self.mode,
                        category.display_name()
                    )
                }),
                safer_alternative: alt,
            };
        }

        PolicyDecision::Allow {
            category,
            warning: if category.is_high_risk() {
                risk_note
            } else {
                None
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_risky_labels_accurately() {
        let ctx = ActionRiskContext::default();
        assert_eq!(
            classify_control_label("Send Email", &ctx),
            RiskCategory::OutboundSend
        );
        assert_eq!(
            classify_control_label("Empty Recycle Bin", &ctx),
            RiskCategory::PermanentDeletion
        );
        assert_eq!(
            classify_control_label("Confirm Payment", &ctx),
            RiskCategory::FinancialTransaction
        );
        assert_eq!(
            classify_control_label("Reset Settings", &ctx),
            RiskCategory::SettingOrPermissionChange
        );
        assert_eq!(
            classify_control_label("Zoom In", &ctx),
            RiskCategory::StandardInput
        );
    }

    #[test]
    fn detects_terminals_and_tabbed_apps() {
        let wt = ActionRiskContext {
            app_name: Some("WindowsTerminal.exe".into()),
            ..Default::default()
        };
        assert!(is_terminal_context(&wt));
        assert!(is_tabbed_app(&wt));

        let calc = ActionRiskContext {
            app_name: Some("CalculatorApp.exe".into()),
            window_title: Some("Calculator".into()),
            ..Default::default()
        };
        assert!(!is_terminal_context(&calc));
        assert!(!is_tabbed_app(&calc));
    }

    #[test]
    fn guarded_mode_blocks_ctrl_w_in_non_tabbed_app_and_terminals() {
        let policy = SafetyPolicy {
            mode: SafetyMode::Guarded,
            ..Default::default()
        };

        let calc_ctx = ActionRiskContext {
            app_name: Some("calc.exe".into()),
            window_title: Some("Calculator".into()),
            ..Default::default()
        };
        let d1 = policy.evaluate_action(
            &AgentAction::HotkeyStr {
                combo: "ctrl+w".into(),
            },
            &calc_ctx,
            false,
        );
        assert!(matches!(
            d1,
            PolicyDecision::Block {
                category: RiskCategory::NonTabbedTabShortcut,
                ..
            }
        ));

        let chrome_ctx = ActionRiskContext {
            app_name: Some("chrome.exe".into()),
            window_title: Some("GitHub - Google Chrome".into()),
            ..Default::default()
        };
        let d2 = policy.evaluate_action(
            &AgentAction::HotkeyStr {
                combo: "ctrl+w".into(),
            },
            &chrome_ctx,
            false,
        );
        assert!(d2.is_allowed());

        let cmd_ctx = ActionRiskContext {
            app_name: Some("cmd.exe".into()),
            ..Default::default()
        };
        let d3 = policy.evaluate_action(
            &AgentAction::TypeText {
                text: "del /f *".into(),
            },
            &cmd_ctx,
            false,
        );
        assert!(matches!(
            d3,
            PolicyDecision::Block {
                category: RiskCategory::TerminalCommand,
                ..
            }
        ));
    }

    #[test]
    fn draft_only_blocks_outbound_even_with_force() {
        let policy = SafetyPolicy {
            mode: SafetyMode::DraftOnly,
            ..Default::default()
        };
        let ctx = ActionRiskContext {
            app_name: Some("Outlook".into()),
            control_label: Some("Send".into()),
            ..Default::default()
        };
        let d = policy.evaluate_action(
            &AgentAction::ClickMark {
                mark_id: 1,
                modifiers: None,
            },
            &ctx,
            true,
        );
        assert!(matches!(
            d,
            PolicyDecision::Block {
                category: RiskCategory::OutboundSend,
                ..
            }
        ));
    }

    #[test]
    fn permissive_mode_allows_but_emits_risk_warning() {
        let policy = SafetyPolicy {
            mode: SafetyMode::Permissive,
            ..Default::default()
        };
        let ctx = ActionRiskContext {
            is_password_field: true,
            ..Default::default()
        };
        let d = policy.evaluate_action(
            &AgentAction::TypeText {
                text: "secret".into(),
            },
            &ctx,
            false,
        );
        assert!(matches!(
            d,
            PolicyDecision::Allow {
                category: RiskCategory::PasswordField,
                warning: Some(_)
            }
        ));
    }
}
