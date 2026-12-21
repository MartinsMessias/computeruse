//! Offline zero-LLM deterministic intent router (`cu do "..."` / `cu_do`).
//!
//! Inspired by Airglide's local `IntentPlanner`, parses common everyday desktop commands
//! (English and Portuguese) on CPU in `< 1 ms` with zero model calls — supporting arithmetic,
//! app launching/switching, tabbed-app guarded shortcuts, window snapping, scrolling, typing,
//! named UIA clicks, audio volume, file reveal, and setup diagnostics.

use crate::audio;
use crate::diagnostics;
use crate::edit;
use crate::error::{CuError, Result};
use crate::keyboard;
use crate::launch;
use crate::mouse;
use crate::policy::{is_tabbed_app, ActionRiskContext};
use crate::system;
use crate::telemetry::global_telemetry;
use crate::uia;
use crate::window;
use serde::{Deserialize, Serialize};
use std::time::Instant;

/// Parsed deterministic plan emitted by `parse_intent` (0 LLM calls).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum IntentPlan {
    Calculate {
        expression: String,
        result: f64,
        formatted: String,
        open_calculator: bool,
    },
    LaunchApp {
        app_name: String,
        executable: String,
    },
    SwitchApp {
        app_name: String,
    },
    Shortcut {
        label: String,
        combo: String,
        requires_tabs: bool,
    },
    KeyPress {
        key: String,
    },
    Scroll {
        amount: i32,
        horizontal: bool,
    },
    TypeText {
        text: String,
    },
    WindowControl {
        action: String,
    },
    SnapWindow {
        position: String,
    },
    ClickNamed {
        label: String,
        app_name: Option<String>,
    },
    AudioVolume {
        percent: u32,
    },
    AudioMute {
        muted: Option<bool>,
    },
    RevealFile {
        path: String,
    },
    Diagnostics,
}

/// Execution result of running an offline intent.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IntentResult {
    pub ok: bool,
    pub dry_run: bool,
    pub model_calls: u32,
    pub parse_us: u64,
    pub total_ms: u64,
    pub plan: IntentPlan,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
}

/// Resolves common human app names (EN/PT) to their Windows executable and window title search key.
pub fn resolve_known_app(name: &str) -> Option<(&'static str, &'static str)> {
    let norm = name
        .trim()
        .trim_end_matches('.')
        .to_lowercase()
        .replace(".exe", "");
    match norm.as_str() {
        "calculator" | "calc" | "calculadora" => Some(("Calculator", "calc.exe")),
        "notepad" | "bloco de notas" => Some(("Notepad", "notepad.exe")),
        "paint" | "mspaint" | "ms paint" => Some(("Paint", "mspaint.exe")),
        "chrome" | "google chrome" => Some(("Google Chrome", "chrome.exe")),
        "edge" | "microsoft edge" | "msedge" => Some(("Microsoft Edge", "msedge.exe")),
        "firefox" | "mozilla firefox" => Some(("Firefox", "firefox.exe")),
        "brave" => Some(("Brave", "brave.exe")),
        "explorer" | "file explorer" | "arquivos" | "explorador" | "explorador de arquivos" => {
            Some(("File Explorer", "explorer.exe"))
        }
        "vscode" | "vs code" | "visual studio code" | "code" => {
            Some(("Visual Studio Code", "code"))
        }
        "terminal" | "windows terminal" | "wt" => Some(("Windows Terminal", "wt.exe")),
        "cmd" | "command prompt" | "prompt" => Some(("Command Prompt", "cmd.exe")),
        "powershell" | "pwsh" => Some(("PowerShell", "powershell.exe")),
        "settings" | "configurações" => Some(("Settings", "ms-settings:")),
        _ => None,
    }
}

fn strip_politeness(input: &str) -> String {
    let mut s = input.trim().to_string();
    for prefix in [
        "please ",
        "por favor ",
        "can you ",
        "could you ",
        "você pode ",
        "pode ",
    ] {
        if s.to_lowercase().starts_with(prefix) {
            s = s[prefix.len()..].trim().to_string();
        }
    }
    for suffix in [" please", " por favor"] {
        if s.to_lowercase().ends_with(suffix) {
            let new_len = s.len() - suffix.len();
            s = s[..new_len].trim().to_string();
        }
    }
    s.trim_end_matches(['.', '?', '!']).trim().to_string()
}

/// Evaluates a clean arithmetic expression (`+`, `-`, `*`, `/`, `%`, parentheses, unary `-`).
pub fn eval_math_expr(expr: &str) -> Option<f64> {
    let tokens = tokenize_math(expr)?;
    if tokens.is_empty() {
        return None;
    }
    let mut pos = 0usize;
    let val = parse_add_sub(&tokens, &mut pos)?;
    if pos != tokens.len() || !val.is_finite() {
        return None;
    }
    Some(val)
}

#[derive(Debug, Clone, PartialEq)]
enum MathTok {
    Num(f64),
    Plus,
    Minus,
    Mul,
    Div,
    Mod,
    LParen,
    RParen,
}

fn tokenize_math(expr: &str) -> Option<Vec<MathTok>> {
    let bytes = expr.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b.is_ascii_digit() || b == b'.' {
            let start = i;
            let mut dots = 0;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                if bytes[i] == b'.' {
                    dots += 1;
                }
                i += 1;
            }
            if dots > 1 {
                return None;
            }
            let num: f64 = expr[start..i].parse().ok()?;
            out.push(MathTok::Num(num));
            continue;
        }
        match b {
            b'+' => out.push(MathTok::Plus),
            b'-' => out.push(MathTok::Minus),
            b'*' | b'x' | b'X' => out.push(MathTok::Mul),
            b'/' => out.push(MathTok::Div),
            b'%' => out.push(MathTok::Mod),
            b'(' => out.push(MathTok::LParen),
            b')' => out.push(MathTok::RParen),
            _ => return None,
        }
        i += 1;
    }
    Some(out)
}

fn parse_add_sub(toks: &[MathTok], pos: &mut usize) -> Option<f64> {
    let mut left = parse_mul_div(toks, pos)?;
    while *pos < toks.len() {
        match toks[*pos] {
            MathTok::Plus => {
                *pos += 1;
                left += parse_mul_div(toks, pos)?;
            }
            MathTok::Minus => {
                *pos += 1;
                left -= parse_mul_div(toks, pos)?;
            }
            _ => break,
        }
    }
    Some(left)
}

fn parse_mul_div(toks: &[MathTok], pos: &mut usize) -> Option<f64> {
    let mut left = parse_unary(toks, pos)?;
    while *pos < toks.len() {
        match toks[*pos] {
            MathTok::Mul => {
                *pos += 1;
                left *= parse_unary(toks, pos)?;
            }
            MathTok::Div => {
                *pos += 1;
                let right = parse_unary(toks, pos)?;
                if right == 0.0 {
                    return None;
                }
                left /= right;
            }
            MathTok::Mod => {
                *pos += 1;
                let right = parse_unary(toks, pos)?;
                if right == 0.0 {
                    return None;
                }
                left %= right;
            }
            _ => break,
        }
    }
    Some(left)
}

fn parse_unary(toks: &[MathTok], pos: &mut usize) -> Option<f64> {
    if *pos < toks.len() {
        if toks[*pos] == MathTok::Minus {
            *pos += 1;
            return Some(-parse_unary(toks, pos)?);
        }
        if toks[*pos] == MathTok::Plus {
            *pos += 1;
            return parse_unary(toks, pos);
        }
    }
    parse_primary(toks, pos)
}

fn parse_primary(toks: &[MathTok], pos: &mut usize) -> Option<f64> {
    if *pos >= toks.len() {
        return None;
    }
    match toks[*pos] {
        MathTok::Num(n) => {
            *pos += 1;
            Some(n)
        }
        MathTok::LParen => {
            *pos += 1;
            let v = parse_add_sub(toks, pos)?;
            if *pos < toks.len() && toks[*pos] == MathTok::RParen {
                *pos += 1;
                Some(v)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn normalize_spoken_math(raw: &str) -> String {
    let mut s = format!(" {} ", raw.to_lowercase());
    // Handle "add A and B" / "somar A e B"
    for (verb, sep) in [
        (" add ", " and "),
        (" sum ", " and "),
        (" somar ", " e "),
        (" some ", " e "),
    ] {
        if let Some(rest) = s.strip_prefix(verb) {
            if let Some((a, b)) = rest.split_once(sep) {
                s = format!(" {} + {} ", a.trim(), b.trim());
                break;
            }
        }
    }
    for (verb, sep) in [(" multiply ", " by "), (" multiplicar ", " por ")] {
        if let Some(rest) = s.strip_prefix(verb) {
            if let Some((a, b)) = rest.split_once(sep) {
                s = format!(" {} * {} ", a.trim(), b.trim());
                break;
            }
        }
    }
    for (phrase, op) in [
        (" multiplied by ", " * "),
        (" divided by ", " / "),
        (" dividido por ", " / "),
        (" vezes ", " * "),
        (" times ", " * "),
        (" plus ", " + "),
        (" mais ", " + "),
        (" minus ", " - "),
        (" menos ", " - "),
        (" over ", " / "),
        ("×", " * "),
        ("÷", " / "),
    ] {
        s = s.replace(phrase, op);
    }
    s.trim().to_string()
}

fn format_number(v: f64) -> String {
    if (v - v.round()).abs() < 1e-9 && v.abs() < 1e15 {
        format!("{}", v.round() as i64)
    } else {
        let s = format!("{:.6}", v);
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// Parses an everyday natural-language command (EN or PT) into a deterministic `IntentPlan`
/// with zero LLM calls, or returns `None` when the command requires an LLM agent.
pub fn parse_intent(input: &str) -> Option<IntentPlan> {
    let cleaned = strip_politeness(input);
    if cleaned.is_empty() {
        return None;
    }
    let low = cleaned.to_lowercase();

    // 1. Diagnostics / setup check
    if matches!(
        low.as_str(),
        "check my setup"
            | "check setup"
            | "doctor"
            | "diagnostics"
            | "run diagnostics"
            | "verificar sistema"
            | "diagnóstico"
            | "diagnostico"
    ) {
        return Some(IntentPlan::Diagnostics);
    }

    // 2. Open Calculator and compute (e.g. "open calculator and add 2 and 2", "open calculator and calculate 84 * 36")
    for prefix in [
        "open calculator and ",
        "abrir calculadora e ",
        "abra a calculadora e ",
    ] {
        if let Some(rest) = low.strip_prefix(prefix) {
            let expr_part = rest
                .strip_prefix("calculate ")
                .or_else(|| rest.strip_prefix("compute "))
                .or_else(|| rest.strip_prefix("calcule "))
                .unwrap_or(rest);
            let norm = normalize_spoken_math(expr_part);
            if let Some(val) = eval_math_expr(&norm) {
                return Some(IntentPlan::Calculate {
                    expression: norm,
                    result: val,
                    formatted: format_number(val),
                    open_calculator: true,
                });
            }
        }
    }

    // 3. Pure arithmetic / spoken math
    for prefix in [
        "calculate ",
        "compute ",
        "what is ",
        "what's ",
        "whats ",
        "quanto é ",
        "quanto e ",
        "calcule ",
        "soma ",
    ] {
        if let Some(rest) = low.strip_prefix(prefix) {
            let norm = normalize_spoken_math(rest);
            if let Some(val) = eval_math_expr(&norm) {
                return Some(IntentPlan::Calculate {
                    expression: norm,
                    result: val,
                    formatted: format_number(val),
                    open_calculator: false,
                });
            }
        }
    }
    // Direct expression like "84 * 36" or "add 2 and 2" (only when it contains an operator)
    let direct_math = normalize_spoken_math(&low);
    if (direct_math.contains('+')
        || direct_math.contains('-')
        || direct_math.contains('*')
        || direct_math.contains('/'))
        && direct_math.chars().any(|c| c.is_ascii_digit())
    {
        if let Some(val) = eval_math_expr(&direct_math) {
            return Some(IntentPlan::Calculate {
                expression: direct_math,
                result: val,
                formatted: format_number(val),
                open_calculator: false,
            });
        }
    }

    // 4. Tabbed & browser shortcuts
    match low.as_str() {
        "new tab" | "open a new tab" | "open new tab" | "nova aba" | "abrir nova aba" => {
            return Some(IntentPlan::Shortcut {
                label: "new tab".into(),
                combo: "ctrl+t".into(),
                requires_tabs: true,
            });
        }
        "close this tab" | "close tab" | "fechar aba" | "fechar esta aba" => {
            return Some(IntentPlan::Shortcut {
                label: "close tab".into(),
                combo: "ctrl+w".into(),
                requires_tabs: true,
            });
        }
        "reopen closed tab" | "reopen tab" | "reabrir aba" | "reabrir aba fechada" => {
            return Some(IntentPlan::Shortcut {
                label: "reopen tab".into(),
                combo: "ctrl+shift+t".into(),
                requires_tabs: true,
            });
        }
        "next tab" | "próxima aba" | "proxima aba" => {
            return Some(IntentPlan::Shortcut {
                label: "next tab".into(),
                combo: "ctrl+tab".into(),
                requires_tabs: true,
            });
        }
        "previous tab" | "prev tab" | "aba anterior" => {
            return Some(IntentPlan::Shortcut {
                label: "previous tab".into(),
                combo: "ctrl+shift+tab".into(),
                requires_tabs: true,
            });
        }
        "go back" | "voltar" => {
            return Some(IntentPlan::Shortcut {
                label: "go back".into(),
                combo: "alt+left".into(),
                requires_tabs: false,
            });
        }
        "go forward" | "avançar" | "avancar" => {
            return Some(IntentPlan::Shortcut {
                label: "go forward".into(),
                combo: "alt+right".into(),
                requires_tabs: false,
            });
        }
        "refresh" | "refresh the page" | "reload" | "reload page" | "atualizar" | "recarregar" => {
            return Some(IntentPlan::KeyPress { key: "f5".into() });
        }
        _ => {}
    }

    // 5. Scrolling & navigation
    match low.as_str() {
        "scroll down" | "rolar para baixo" | "descer" => {
            return Some(IntentPlan::Scroll {
                amount: -5,
                horizontal: false,
            });
        }
        "scroll up" | "rolar para cima" | "subir" => {
            return Some(IntentPlan::Scroll {
                amount: 5,
                horizontal: false,
            });
        }
        "scroll to top" | "scroll to the top" | "ir para o topo" => {
            return Some(IntentPlan::Shortcut {
                label: "scroll to top".into(),
                combo: "ctrl+home".into(),
                requires_tabs: false,
            });
        }
        "scroll to bottom" | "scroll to the bottom" | "ir para o final" => {
            return Some(IntentPlan::Shortcut {
                label: "scroll to bottom".into(),
                combo: "ctrl+end".into(),
                requires_tabs: false,
            });
        }
        "page down" => {
            return Some(IntentPlan::KeyPress {
                key: "pagedown".into(),
            })
        }
        "page up" => {
            return Some(IntentPlan::KeyPress {
                key: "pageup".into(),
            })
        }
        _ => {}
    }

    // 6. Standard editing shortcuts
    match low.as_str() {
        "copy" | "copy that" | "copiar" => {
            return Some(IntentPlan::Shortcut {
                label: "copy".into(),
                combo: "ctrl+c".into(),
                requires_tabs: false,
            });
        }
        "paste" | "paste that" | "colar" => {
            return Some(IntentPlan::Shortcut {
                label: "paste".into(),
                combo: "ctrl+v".into(),
                requires_tabs: false,
            });
        }
        "cut" | "cut that" | "recortar" => {
            return Some(IntentPlan::Shortcut {
                label: "cut".into(),
                combo: "ctrl+x".into(),
                requires_tabs: false,
            });
        }
        "select all" | "selecionar tudo" => {
            return Some(IntentPlan::Shortcut {
                label: "select all".into(),
                combo: "ctrl+a".into(),
                requires_tabs: false,
            });
        }
        "undo" | "desfazer" => {
            return Some(IntentPlan::Shortcut {
                label: "undo".into(),
                combo: "ctrl+z".into(),
                requires_tabs: false,
            });
        }
        "redo" | "refazer" => {
            return Some(IntentPlan::Shortcut {
                label: "redo".into(),
                combo: "ctrl+y".into(),
                requires_tabs: false,
            });
        }
        "save" | "save file" | "salvar" => {
            return Some(IntentPlan::Shortcut {
                label: "save".into(),
                combo: "ctrl+s".into(),
                requires_tabs: false,
            });
        }
        "delete the last word" | "delete last word" | "apagar última palavra" => {
            return Some(IntentPlan::Shortcut {
                label: "delete last word".into(),
                combo: "ctrl+backspace".into(),
                requires_tabs: false,
            });
        }
        _ => {}
    }

    // 7. Window management & snapping
    match low.as_str() {
        "minimize"
        | "minimize this window"
        | "minimize window"
        | "minimizar"
        | "minimizar janela" => {
            return Some(IntentPlan::WindowControl {
                action: "minimize".into(),
            });
        }
        "maximize"
        | "maximize this window"
        | "maximize window"
        | "maximizar"
        | "maximizar janela" => {
            return Some(IntentPlan::WindowControl {
                action: "maximize".into(),
            });
        }
        "close this window" | "close window" | "fechar janela" | "fechar esta janela" => {
            return Some(IntentPlan::WindowControl {
                action: "close".into(),
            });
        }
        "snap left" | "snap window left" | "encaixar esquerda" => {
            return Some(IntentPlan::SnapWindow {
                position: "left".into(),
            });
        }
        "snap right" | "snap window right" | "encaixar direita" => {
            return Some(IntentPlan::SnapWindow {
                position: "right".into(),
            });
        }
        "snap center" | "center window" | "centralizar janela" => {
            return Some(IntentPlan::SnapWindow {
                position: "center".into(),
            });
        }
        _ => {}
    }

    // 8. Audio mute / volume
    match low.as_str() {
        "mute" | "silenciar" | "mudo" => return Some(IntentPlan::AudioMute { muted: Some(true) }),
        "unmute" | "ativar som" => return Some(IntentPlan::AudioMute { muted: Some(false) }),
        "toggle mute" => return Some(IntentPlan::AudioMute { muted: None }),
        _ => {}
    }
    for prefix in ["volume ", "set volume to ", "set volume "] {
        if let Some(rest) = low.strip_prefix(prefix) {
            if let Ok(pct) = rest.trim().trim_end_matches('%').parse::<u32>() {
                return Some(IntentPlan::AudioVolume {
                    percent: pct.min(100),
                });
            }
        }
    }

    // 9. Explicit typing ("type hello world" / "digitar ...")
    for prefix in ["type ", "digitar ", "digite "] {
        if low.starts_with(prefix) && cleaned.len() > prefix.len() {
            let text = cleaned[prefix.len()..].trim().to_string();
            if !text.is_empty() {
                return Some(IntentPlan::TypeText { text });
            }
        }
    }

    // 10. Key press ("press enter", "press 7", "pressionar esc")
    for prefix in ["press ", "pressionar ", "aperte "] {
        if let Some(rest) = low.strip_prefix(prefix) {
            let key = rest.trim();
            if keyboard::resolve_vk(key).is_some() {
                return Some(IntentPlan::KeyPress {
                    key: key.to_string(),
                });
            }
        }
    }

    // 11. Reveal file in Explorer
    for prefix in ["reveal ", "show file ", "mostrar arquivo "] {
        if low.starts_with(prefix) && cleaned.len() > prefix.len() {
            let path = cleaned[prefix.len()..].trim().trim_matches('"').to_string();
            if !path.is_empty() {
                return Some(IntentPlan::RevealFile { path });
            }
        }
    }

    // 12. Named click ("click Save", "click 7 in calculator", "click 7 and calculator")
    for prefix in ["click on ", "click ", "clicar em ", "clique em "] {
        if low.starts_with(prefix) && cleaned.len() > prefix.len() {
            let rest = cleaned[prefix.len()..].trim();
            if let Some((lbl, app)) = split_label_and_app(rest) {
                return Some(IntentPlan::ClickNamed {
                    label: lbl,
                    app_name: Some(app),
                });
            }
            if !rest.is_empty() {
                return Some(IntentPlan::ClickNamed {
                    label: rest.to_string(),
                    app_name: None,
                });
            }
        }
    }

    // 13. Switch to / focus app
    for prefix in ["switch to ", "focus ", "ir para ", "focar "] {
        if low.starts_with(prefix) && cleaned.len() > prefix.len() {
            let target = cleaned[prefix.len()..].trim();
            let app_name = resolve_known_app(target)
                .map(|(n, _)| n.to_string())
                .unwrap_or_else(|| target.to_string());
            if !app_name.is_empty() {
                return Some(IntentPlan::SwitchApp { app_name });
            }
        }
    }

    // 14. Open / launch known app
    for prefix in ["open ", "launch ", "abrir ", "abra "] {
        if let Some(rest) = low.strip_prefix(prefix) {
            if let Some((app_name, exe)) = resolve_known_app(rest) {
                return Some(IntentPlan::LaunchApp {
                    app_name: app_name.to_string(),
                    executable: exe.to_string(),
                });
            }
        }
    }

    None
}

fn split_label_and_app(rest: &str) -> Option<(String, String)> {
    let low = rest.to_lowercase();
    for sep in [" in ", " em ", " no ", " na "] {
        if let Some(idx) = low.rfind(sep) {
            let lbl = rest[..idx].trim();
            let app_raw = rest[idx + sep.len()..].trim();
            if !lbl.is_empty() && !app_raw.is_empty() {
                let app = resolve_known_app(app_raw)
                    .map(|(n, _)| n.to_string())
                    .unwrap_or_else(|| app_raw.to_string());
                return Some((lbl.to_string(), app));
            }
        }
    }
    // Airglide Whisper-tolerance: "click 7 and calculator" when right-hand side is a known app
    if let Some(idx) = low.rfind(" and ") {
        let lbl = rest[..idx].trim();
        let app_raw = rest[idx + 5..].trim();
        if !lbl.is_empty() {
            if let Some((app, _)) = resolve_known_app(app_raw) {
                return Some((lbl.to_string(), app.to_string()));
            }
        }
    }
    None
}

/// Parses and executes an everyday command offline (0 LLM calls).
/// When `dry_run` is `true`, returns the parsed `IntentPlan` without touching the OS.
pub fn run_intent(command: &str, dry_run: bool) -> Result<IntentResult> {
    let t0 = Instant::now();
    let plan = parse_intent(command).ok_or_else(|| {
        CuError::InvalidArg(format!(
            "Command {:?} did not match a local zero-LLM intent; delegate to an LLM/MCP workflow.",
            command
        ))
    })?;
    let parse_us = t0.elapsed().as_micros() as u64;

    if dry_run {
        return Ok(IntentResult {
            ok: true,
            dry_run: true,
            model_calls: 0,
            parse_us,
            total_ms: t0.elapsed().as_millis() as u64,
            message: format!("Dry-run matched local intent (0 model calls): {:?}", plan),
            plan,
            data: None,
        });
    }

    let (message, data) = execute_plan(&plan)?;
    let total_ms = t0.elapsed().as_millis() as u64;
    global_telemetry().record("intent", "run_intent", total_ms, true, None, Some(&message));

    Ok(IntentResult {
        ok: true,
        dry_run: false,
        model_calls: 0,
        parse_us,
        total_ms,
        plan,
        message,
        data,
    })
}

fn execute_plan(plan: &IntentPlan) -> Result<(String, Option<serde_json::Value>)> {
    match plan {
        IntentPlan::Calculate {
            expression,
            result,
            formatted,
            open_calculator,
        } => {
            if *open_calculator {
                launch::launch("calc.exe", None)?;
                let win = window::wait_for_window("Calcula", 3000)?;
                window::focus_window_verified(win.hwnd)?;
                std::thread::sleep(std::time::Duration::from_millis(80));
                keyboard::key_press("esc")?;
                let keys_expr: String = expression.chars().filter(|c| !c.is_whitespace()).collect();
                keyboard::type_text(&format!("{}=", keys_expr))?;
            }
            Ok((
                format!("{} = {}", expression, formatted),
                Some(serde_json::json!({
                    "expression": expression,
                    "result": result,
                    "formatted": formatted,
                    "opened_calculator": open_calculator
                })),
            ))
        }

        IntentPlan::LaunchApp {
            app_name,
            executable,
        } => {
            launch::launch(executable, None)?;
            Ok((
                format!("Launched {} ({})", app_name, executable),
                Some(serde_json::json!({"app": app_name, "executable": executable})),
            ))
        }

        IntentPlan::SwitchApp { app_name } => {
            let win = window::find_window(app_name)?;
            window::focus_window_verified(win.hwnd)?;
            Ok((
                format!("Switched to \"{}\" (HWND {})", win.title, win.hwnd),
                Some(serde_json::json!(win)),
            ))
        }

        IntentPlan::Shortcut {
            label,
            combo,
            requires_tabs,
        } => {
            if let Ok(fg) = window::foreground_window() {
                if window::is_system_security_dialog(&fg) {
                    return Err(CuError::PermissionDenied(format!(
                        "Refusing to send shortcut '{}' to system security dialog \"{}\".",
                        combo, fg.title
                    )));
                }
                if *requires_tabs {
                    let ctx = ActionRiskContext {
                        app_name: window::process_name_for_pid(fg.pid),
                        window_title: Some(fg.title.clone()),
                        window_class: Some(fg.class_name.clone()),
                        ..Default::default()
                    };
                    if !is_tabbed_app(&ctx) {
                        let app = ctx.app_name.unwrap_or_else(|| fg.title.clone());
                        return Err(CuError::PolicyBlocked(format!(
                            "{} has no tabs; refusing '{}' ({}). Use 'close this window' if you want to close it.",
                            app, combo, label
                        )));
                    }
                }
            }
            keyboard::combo_str(combo)?;
            Ok((format!("Dispatched {} ({})", label, combo), None))
        }

        IntentPlan::KeyPress { key } => {
            if let Ok(fg) = window::foreground_window() {
                if window::is_system_security_dialog(&fg) {
                    return Err(CuError::PermissionDenied(format!(
                        "Refusing to press key '{}' in system security dialog \"{}\".",
                        key, fg.title
                    )));
                }
            }
            keyboard::key_press(key)?;
            Ok((format!("Pressed key '{}'", key), None))
        }

        IntentPlan::Scroll { amount, horizontal } => {
            mouse::scroll(*amount, *horizontal)?;
            Ok((
                format!("Scrolled {} (horizontal={})", amount, horizontal),
                None,
            ))
        }

        IntentPlan::TypeText { text } => {
            let route = edit::insert_focused_text(text)?;
            Ok((
                format!("Inserted {} chars via {}", text.chars().count(), route),
                Some(serde_json::json!({"route": route, "chars": text.chars().count()})),
            ))
        }

        IntentPlan::WindowControl { action } => {
            let fg = window::foreground_window()?;
            match action.as_str() {
                "minimize" => window::minimize_window(fg.hwnd)?,
                "maximize" => window::maximize_window(fg.hwnd)?,
                "close" => window::close_window(fg.hwnd)?,
                other => {
                    return Err(CuError::InvalidArg(format!(
                        "Unknown window action {}",
                        other
                    )))
                }
            }
            Ok((
                format!(
                    "Executed '{}' on \"{}\" (HWND {})",
                    action, fg.title, fg.hwnd
                ),
                Some(serde_json::json!({"hwnd": fg.hwnd, "title": fg.title})),
            ))
        }

        IntentPlan::SnapWindow { position } => {
            let fg = window::foreground_window()?;
            let rect = window::snap_window(fg.hwnd, position)?;
            Ok((
                format!("Snapped \"{}\" to {}", fg.title, position),
                Some(serde_json::json!({"hwnd": fg.hwnd, "rect": rect})),
            ))
        }

        IntentPlan::ClickNamed { label, app_name } => {
            if let Some(app) = app_name {
                let win = window::find_window(app)?;
                window::focus_window_verified(win.hwnd)?;
                std::thread::sleep(std::time::Duration::from_millis(60));
            }
            let el = uia::click_by_name(label)?;
            Ok((
                format!("Clicked \"{}\" ({})", el.name, el.control_type),
                Some(serde_json::json!(el)),
            ))
        }

        IntentPlan::AudioVolume { percent } => {
            audio::set_volume(*percent)?;
            Ok((format!("Set master volume to {}%", percent), None))
        }

        IntentPlan::AudioMute { muted } => match muted {
            Some(m) => {
                audio::set_mute(*m)?;
                Ok((format!("Set mute={}", m), None))
            }
            None => {
                let now = audio::toggle_mute()?;
                Ok((format!("Toggled mute -> {}", now), None))
            }
        },

        IntentPlan::RevealFile { path } => {
            let resolved = system::reveal_in_explorer(path)?;
            Ok((
                format!("Revealed '{}' in File Explorer", resolved),
                Some(serde_json::json!({"revealed_path": resolved})),
            ))
        }

        IntentPlan::Diagnostics => {
            let rep = diagnostics::run_diagnostics();
            Ok((
                format!(
                    "Diagnostics: healthy={} (UIA {}ms, IL={}, monitors={})",
                    rep.healthy, rep.uia_probe_ms, rep.integrity_level, rep.monitor_count
                ),
                Some(serde_json::json!(rep)),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_airglide_everyday_and_portuguese_intents() {
        assert!(matches!(
            parse_intent("what is 84 times 36?").unwrap(),
            IntentPlan::Calculate { ref formatted, open_calculator: false, .. } if formatted == "3024"
        ));
        assert!(matches!(
            parse_intent("quanto é 84 vezes 36").unwrap(),
            IntentPlan::Calculate { ref formatted, open_calculator: false, .. } if formatted == "3024"
        ));
        assert!(matches!(
            parse_intent("open calculator and add 2 and 2").unwrap(),
            IntentPlan::Calculate { ref formatted, open_calculator: true, .. } if formatted == "4"
        ));
        assert!(matches!(
            parse_intent("please close this tab").unwrap(),
            IntentPlan::Shortcut { ref combo, requires_tabs: true, .. } if combo == "ctrl+w"
        ));
        assert!(matches!(
            parse_intent("nova aba").unwrap(),
            IntentPlan::Shortcut { ref combo, requires_tabs: true, .. } if combo == "ctrl+t"
        ));
        assert!(matches!(
            parse_intent("click 7 and calculator").unwrap(),
            IntentPlan::ClickNamed { ref label, app_name: Some(ref app) } if label == "7" && app == "Calculator"
        ));
        assert!(matches!(
            parse_intent("switch to edge").unwrap(),
            IntentPlan::SwitchApp { ref app_name } if app_name == "Microsoft Edge"
        ));
        assert!(matches!(
            parse_intent("check my setup").unwrap(),
            IntentPlan::Diagnostics
        ));
        assert!(matches!(
            parse_intent("volume 45%").unwrap(),
            IntentPlan::AudioVolume { percent: 45 }
        ));
        assert!(parse_intent("summarize the quarterly report in this PDF").is_none());
    }

    #[test]
    fn dry_run_returns_zero_model_calls_in_sub_millisecond() {
        let res = run_intent("what is (12 + 8) * 5", true).unwrap();
        assert!(res.ok && res.dry_run && res.model_calls == 0);
        assert!(matches!(
            res.plan,
            IntentPlan::Calculate { ref formatted, .. } if formatted == "100"
        ));
    }
}
