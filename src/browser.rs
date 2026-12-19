use crate::clipboard;
use crate::error::{CuError, Result};
use crate::keyboard;
use crate::launch;
use crate::som::clean_ui_text;
use crate::types::{Rect, WindowInfo};
use crate::window;
use serde::{Deserialize, Serialize};
use std::thread;
use std::time::{Duration, Instant};
use uiautomation::core::{UIAutomation, UIElement, UITreeWalker};
use uiautomation::types::{Handle, UIProperty};

/// Metadata and state of a recognized web browser window.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserState {
    pub hwnd: isize,
    pub browser_name: String,
    pub window_title: String,
    pub active_url: Option<String>,
    pub active_tab: Option<String>,
    pub tabs: Vec<String>,
    pub is_focused: bool,
    pub rect: Rect,
}

/// A structured web page snapshot extracted from the browser's UIA accessibility tree.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserPageContent {
    pub hwnd: isize,
    pub browser_name: String,
    pub title: String,
    pub url: Option<String>,
    pub links: Vec<BrowserLink>,
    pub headings: Vec<String>,
    pub inputs: Vec<BrowserInput>,
    pub text_blocks: Vec<String>,
    pub markdown_digest: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserLink {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserInput {
    pub label: String,
    pub control_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

const KNOWN_BROWSER_SIGNATURES: &[(&str, &str)] = &[
    ("google chrome", "Chrome"),
    ("microsoft\u{200B} edge", "Edge"),
    ("microsoft edge", "Edge"),
    ("brave", "Brave"),
    ("mozilla firefox", "Firefox"),
    ("firefox", "Firefox"),
    ("opera", "Opera"),
    ("vivaldi", "Vivaldi"),
    ("arc", "Arc"),
];

/// Normalizes a raw URL or domain string into a navigable URL (or search query URL if not a domain/URL).
pub fn normalize_url_or_query(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return "about:blank".to_string();
    }
    let lower = trimmed.to_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("file://")
        || lower.starts_with("about:")
        || lower.starts_with("chrome://")
        || lower.starts_with("edge://")
        || lower.starts_with("brave://")
    {
        return trimmed.to_string();
    }
    // Check if it looks like a domain or localhost (e.g. "github.com", "localhost:3000", "127.0.0.1:8080")
    let has_spaces = trimmed.contains(' ');
    if !has_spaces && (trimmed.contains('.') || lower.starts_with("localhost")) {
        if lower.starts_with("localhost")
            || lower.starts_with("127.")
            || lower.starts_with("192.168.")
        {
            return format!("http://{}", trimmed);
        }
        return format!("https://{}", trimmed);
    }
    // Otherwise treat as a search query
    let encoded: String = trimmed
        .chars()
        .map(|c| match c {
            'A'..='Z' | 'a'..='z' | '0'..='9' | '-' | '_' | '.' | '~' => c.to_string(),
            ' ' => "+".to_string(),
            _ => {
                let mut buf = [0u8; 4];
                let bytes = c.encode_utf8(&mut buf).as_bytes();
                bytes.iter().map(|b| format!("%{:02X}", b)).collect()
            }
        })
        .collect();
    format!("https://www.google.com/search?q={}", encoded)
}

/// Builds a search engine URL for a given query and engine ("google", "bing", "duckduckgo", "github", "youtube").
pub fn build_search_url(query: &str, engine: Option<&str>) -> String {
    let encoded: String = query
        .trim()
        .chars()
        .map(|c| match c {
            'A'..='Z' | 'a'..='z' | '0'..='9' | '-' | '_' | '.' | '~' => c.to_string(),
            ' ' => "+".to_string(),
            _ => {
                let mut buf = [0u8; 4];
                let bytes = c.encode_utf8(&mut buf).as_bytes();
                bytes.iter().map(|b| format!("%{:02X}", b)).collect()
            }
        })
        .collect();

    match engine.unwrap_or("google").to_lowercase().as_str() {
        "bing" => format!("https://www.bing.com/search?q={}", encoded),
        "duckduckgo" | "ddg" => format!("https://duckduckgo.com/?q={}", encoded),
        "github" | "gh" => format!("https://github.com/search?q={}", encoded),
        "youtube" | "yt" => format!("https://www.youtube.com/results?search_query={}", encoded),
        "wikipedia" | "wiki" => format!("https://en.wikipedia.org/w/index.php?search={}", encoded),
        _ => format!("https://www.google.com/search?q={}", encoded),
    }
}

/// Identifies if a `WindowInfo` belongs to a desktop web browser and returns the browser brand name.
pub fn identify_browser_window(w: &WindowInfo) -> Option<String> {
    if !w.is_visible || w.title.is_empty() {
        return None;
    }
    let t_low = w.title.to_lowercase();
    let c_low = w.class_name.to_lowercase();

    for &(sig, brand) in KNOWN_BROWSER_SIGNATURES {
        if t_low.contains(sig) {
            return Some(brand.to_string());
        }
    }

    if c_low == "mozillawindowclass" {
        return Some("Firefox".to_string());
    }

    // Chrome_WidgetWin_1 is shared by Chrome/Edge/Brave/Electron; check if title ends with a browser suffix
    if c_low == "chrome_widgetwin_1"
        && (t_low.ends_with("- google chrome")
            || t_low.ends_with("- microsoft edge")
            || t_low.ends_with("- brave")
            || t_low.ends_with("- opera")
            || t_low.ends_with("- vivaldi"))
    {
        return Some("Chromium".to_string());
    }

    None
}

/// Finds the currently active or most prominent open browser window.
pub fn find_browser_window(preferred_browser: Option<&str>) -> Result<(WindowInfo, String)> {
    // 1. Check foreground window first
    if let Ok(fg) = window::foreground_window() {
        if let Some(brand) = identify_browser_window(&fg) {
            if let Some(pref) = preferred_browser {
                if brand.to_lowercase().contains(&pref.to_lowercase())
                    || fg.title.to_lowercase().contains(&pref.to_lowercase())
                {
                    return Ok((fg, brand));
                }
            } else {
                return Ok((fg, brand));
            }
        }
    }

    // 2. Scan all visible windows
    let wins = window::list_windows(true)?;
    for w in &wins {
        if let Some(brand) = identify_browser_window(w) {
            if let Some(pref) = preferred_browser {
                if brand.to_lowercase().contains(&pref.to_lowercase())
                    || w.title.to_lowercase().contains(&pref.to_lowercase())
                {
                    return Ok((w.clone(), brand));
                }
            } else if !w.is_minimized && w.rect.width > 100 && w.rect.height > 100 {
                return Ok((w.clone(), brand));
            }
        }
    }

    // 3. Fallback to minimized browser windows
    for w in wins {
        if let Some(brand) = identify_browser_window(&w) {
            if let Some(pref) = preferred_browser {
                if brand.to_lowercase().contains(&pref.to_lowercase())
                    || w.title.to_lowercase().contains(&pref.to_lowercase())
                {
                    return Ok((w, brand));
                }
            } else {
                return Ok((w, brand));
            }
        }
    }

    Err(CuError::NotFound(
        "No active web browser window found".into(),
    ))
}

/// Focuses an existing browser window (or optionally launches the default browser if none is running).
pub fn ensure_browser_focused(preferred_browser: Option<&str>) -> Result<(WindowInfo, String)> {
    let (win, brand) = find_browser_window(preferred_browser)?;
    window::focus_window(win.hwnd)?;
    thread::sleep(Duration::from_millis(80));
    Ok((win, brand))
}

/// Opens a URL (or search query) in a specific browser (`chrome`, `msedge`, `brave`, `firefox`) or the system default browser,
/// and reactively waits for the browser window to appear and gain focus.
pub fn open_url(
    url_or_query: &str,
    browser_exe: Option<&str>,
    new_window: bool,
) -> Result<BrowserState> {
    let target_url = normalize_url_or_query(url_or_query);

    match browser_exe.map(|s| s.trim()).filter(|s| !s.is_empty()) {
        Some(b) => {
            let b_low = b.to_lowercase();
            let exe = match b_low.as_str() {
                "chrome" | "google chrome" => "chrome.exe",
                "edge" | "msedge" | "microsoft edge" => "msedge.exe",
                "brave" => "brave.exe",
                "firefox" => "firefox.exe",
                other => other,
            };
            let params = if new_window {
                format!("--new-window \"{}\"", target_url)
            } else {
                format!("\"{}\"", target_url)
            };
            launch::launch(exe, Some(&params))?;
        }
        None => {
            // If a browser is already open and new_window is false, we can navigate or open a tab directly,
            // or delegate to ShellExecuteW with the URL which opens in the default browser.
            launch::launch(&target_url, None)?;
        }
    }

    // Reactively poll up to 3500ms for a browser window to be visible and active
    let start = Instant::now();
    while start.elapsed().as_millis() < 3500 {
        thread::sleep(Duration::from_millis(120));
        if let Ok((win, _)) = find_browser_window(browser_exe) {
            let _ = window::focus_window(win.hwnd);
            if let Ok(state) = get_browser_state(Some(win.hwnd)) {
                return Ok(state);
            }
        }
    }

    get_browser_state(None)
}

/// Navigates the currently active tab of the browser to `url_or_query` using the address bar (`Ctrl+L` -> paste -> `Enter`).
/// Optionally opens a new tab first if `new_tab` is true.
pub fn navigate(url_or_query: &str, new_tab: bool, wait_load_ms: u64) -> Result<BrowserState> {
    let target_url = normalize_url_or_query(url_or_query);

    if let Ok((win, _)) = ensure_browser_focused(None) {
        let prev_title = win.title.clone();
        if new_tab {
            keyboard::combo_str("ctrl+t")?;
            thread::sleep(Duration::from_millis(120));
        } else {
            keyboard::combo_str("ctrl+l")?;
            thread::sleep(Duration::from_millis(90));
        }

        keyboard::paste_text(&target_url)?;
        thread::sleep(Duration::from_millis(50));
        keyboard::key_press("enter")?;

        // Reactively wait for title or URL change up to wait_load_ms
        let start = Instant::now();
        let timeout = wait_load_ms.clamp(100, 10000);
        while start.elapsed().as_millis() < timeout as u128 {
            thread::sleep(Duration::from_millis(100));
            if let Ok(cur) = window::find_window_by_hwnd(win.hwnd) {
                if cur.title != prev_title && !cur.title.is_empty() {
                    break;
                }
            }
        }
        return get_browser_state(Some(win.hwnd));
    }

    // If no browser window is currently open, launch it directly
    open_url(&target_url, None, false)
}

/// Performs a web search using the specified search engine (`google`, `bing`, `duckduckgo`, `github`, `youtube`, `wikipedia`).
pub fn search_web(query: &str, engine: Option<&str>, new_tab: bool) -> Result<BrowserState> {
    let url = build_search_url(query, engine);
    navigate(&url, new_tab, 2000)
}

/// Executes a high-level browser tab or history control action:
/// - `"new_tab"` (`Ctrl+T`)
/// - `"close_tab"` (`Ctrl+W`)
/// - `"reopen_tab"` (`Ctrl+Shift+T`)
/// - `"next_tab"` (`Ctrl+Tab`)
/// - `"prev_tab"` (`Ctrl+Shift+Tab`)
/// - `"back"` (`Alt+Left`)
/// - `"forward"` (`Alt+Right`)
/// - `"reload"` / `"refresh"` (`Ctrl+R`)
/// - `"hard_reload"` (`Ctrl+Shift+R`)
/// - `"find"` (`Ctrl+F`)
/// - `"downloads"` (`Ctrl+J`)
/// - `"history"` (`Ctrl+H`)
/// - `"devtools"` (`F12`)
/// - `"zoom_in"` (`Ctrl++`)
/// - `"zoom_out"` (`Ctrl+-`)
/// - `"zoom_reset"` (`Ctrl+0`)
pub fn browser_action(action: &str, tab_index: Option<u32>) -> Result<BrowserState> {
    let (win, _) = ensure_browser_focused(None)?;
    let norm = action.trim().to_lowercase().replace('-', "_");

    if let Some(idx) = tab_index {
        if (1..=9).contains(&idx) {
            keyboard::combo_str(&format!("ctrl+{}", idx))?;
            thread::sleep(Duration::from_millis(120));
            return get_browser_state(Some(win.hwnd));
        }
    }

    match norm.as_str() {
        "new_tab" | "newtab" => keyboard::combo_str("ctrl+t")?,
        "close_tab" | "closetab" => keyboard::combo_str("ctrl+w")?,
        "reopen_tab" | "reopentab" | "restore_tab" => keyboard::combo_str("ctrl+shift+t")?,
        "next_tab" | "nexttab" => keyboard::combo_str("ctrl+tab")?,
        "prev_tab" | "prevtab" | "previous_tab" => keyboard::combo_str("ctrl+shift+tab")?,
        "back" | "go_back" => keyboard::combo_str("alt+left")?,
        "forward" | "go_forward" => keyboard::combo_str("alt+right")?,
        "reload" | "refresh" => keyboard::combo_str("ctrl+r")?,
        "hard_reload" | "hard_refresh" => keyboard::combo_str("ctrl+shift+r")?,
        "address_bar" | "focus_url" => keyboard::combo_str("ctrl+l")?,
        "find" | "search_in_page" => keyboard::combo_str("ctrl+f")?,
        "downloads" => keyboard::combo_str("ctrl+j")?,
        "history" => keyboard::combo_str("ctrl+h")?,
        "devtools" | "inspect" => keyboard::key_press("f12")?,
        "zoom_in" => keyboard::combo_str("ctrl+plus")?,
        "zoom_out" => keyboard::combo_str("ctrl+minus")?,
        "zoom_reset" => keyboard::combo_str("ctrl+0")?,
        "select_tab" => {
            let idx = tab_index.unwrap_or(1).clamp(1, 9);
            keyboard::combo_str(&format!("ctrl+{}", idx))?;
        }
        other => {
            return Err(CuError::InvalidArg(format!(
                "Unknown browser action '{}'. Valid: new_tab, close_tab, reopen_tab, next_tab, prev_tab, select_tab, back, forward, reload, hard_reload, find, downloads, history, devtools, zoom_in, zoom_out, zoom_reset",
                other
            )));
        }
    }

    thread::sleep(Duration::from_millis(150));
    get_browser_state(Some(win.hwnd))
}

/// Finds text inside the active web page using the browser's native find bar (`Ctrl+F` -> paste -> `Enter`).
pub fn find_in_page(text: &str) -> Result<BrowserState> {
    let (win, _) = ensure_browser_focused(None)?;
    keyboard::combo_str("ctrl+f")?;
    thread::sleep(Duration::from_millis(100));
    keyboard::paste_text(text)?;
    thread::sleep(Duration::from_millis(50));
    keyboard::key_press("enter")?;
    thread::sleep(Duration::from_millis(100));
    get_browser_state(Some(win.hwnd))
}

/// Reads the live browser state: active URL (via UIA address bar or optional `Ctrl+L -> Ctrl+C` fallback),
/// open tab titles, active tab, and window geometry.
pub fn get_browser_state(target_hwnd: Option<isize>) -> Result<BrowserState> {
    let (win, brand) = if let Some(h) = target_hwnd.filter(|&h| h != 0) {
        let w = window::find_window_by_hwnd(h)?;
        let b = identify_browser_window(&w).unwrap_or_else(|| "Browser".to_string());
        (w, b)
    } else {
        find_browser_window(None)?
    };

    let fg_hwnd = window::foreground_window().map(|w| w.hwnd).unwrap_or(0);
    let is_focused = fg_hwnd == win.hwnd;

    let mut active_url: Option<String> = None;
    let mut tabs: Vec<String> = Vec::new();

    if let Ok(automation) = UIAutomation::new() {
        let handle: Handle = unsafe { std::mem::transmute(win.hwnd as *mut std::ffi::c_void) };
        if let Ok(root) = automation.element_from_handle(handle) {
            if let Ok(walker) = automation.get_control_view_walker() {
                let mut visited = 0usize;
                scan_browser_chrome_uia(
                    &root,
                    &walker,
                    &mut active_url,
                    &mut tabs,
                    0,
                    &mut visited,
                );
            }
        }
    }

    // Derive active tab title from window title by stripping browser suffix (e.g. " - Google Chrome")
    let active_tab = strip_browser_suffix(&win.title);

    Ok(BrowserState {
        hwnd: win.hwnd,
        browser_name: brand,
        window_title: win.title,
        active_url,
        active_tab: Some(active_tab),
        tabs,
        is_focused,
        rect: win.rect,
    })
}

/// Extracts the active URL directly from the browser's address bar via UIA (non-intrusive),
/// or falls back to `Ctrl+L -> Ctrl+C -> Escape` (preserving user clipboard) if `fallback_clipboard` is true.
pub fn get_active_url(
    target_hwnd: Option<isize>,
    fallback_clipboard: bool,
) -> Result<Option<String>> {
    let state = get_browser_state(target_hwnd)?;
    if state.active_url.is_some() {
        return Ok(state.active_url);
    }

    if fallback_clipboard {
        window::focus_window(state.hwnd)?;
        thread::sleep(Duration::from_millis(80));
        let prev_clip = clipboard::get_text().ok();
        keyboard::combo_str("ctrl+l")?;
        thread::sleep(Duration::from_millis(80));
        let copied = keyboard::copy_selection().ok();
        let _ = keyboard::key_press("escape");
        if let Some(prev) = prev_clip {
            let _ = clipboard::set_text(&prev);
        }
        if let Some(u) = copied
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            return Ok(Some(u));
        }
    }

    Ok(None)
}

/// Extracts structured page content (title, URL, headings, links, inputs, text blocks, and a compact Markdown digest)
/// directly from the browser's UIA accessibility tree — zero screenshot tokens required.
pub fn read_page_content(
    target_hwnd: Option<isize>,
    max_items: usize,
) -> Result<BrowserPageContent> {
    let state = get_browser_state(target_hwnd)?;
    let automation = UIAutomation::new().map_err(|e| CuError::Windows(e.to_string()))?;
    let handle: Handle = unsafe { std::mem::transmute(state.hwnd as *mut std::ffi::c_void) };
    let root = automation
        .element_from_handle(handle)
        .map_err(|e| CuError::Windows(e.to_string()))?;
    let walker = automation
        .get_control_view_walker()
        .map_err(|e| CuError::Windows(e.to_string()))?;

    let limit = max_items.clamp(10, 300);
    let mut links = Vec::new();
    let mut headings = Vec::new();
    let mut inputs = Vec::new();
    let mut text_blocks = Vec::new();
    let mut visited = 0usize;

    collect_web_dom_uia(
        &root,
        &walker,
        &mut links,
        &mut headings,
        &mut inputs,
        &mut text_blocks,
        limit,
        0,
        &mut visited,
    );

    let mut resolved_url = state.active_url.clone();
    if resolved_url.is_none() {
        for inp in &inputs {
            let l_low = inp.label.to_lowercase();
            if l_low.contains("address")
                || l_low.contains("endereço")
                || l_low.contains("pesquisa e endereço")
                || l_low.contains("url")
            {
                if let Some(ref v) = inp.value {
                    if !v.is_empty() {
                        resolved_url = Some(v.clone());
                        break;
                    }
                }
            }
        }
    }

    let title = state
        .active_tab
        .clone()
        .unwrap_or_else(|| state.window_title.clone());
    let mut md = format!("# {}\n", title);
    if let Some(ref u) = resolved_url {
        md.push_str(&format!(
            "**URL:** `{}` | **Browser:** {} (HWND={})\n\n",
            u, state.browser_name, state.hwnd
        ));
    } else {
        md.push_str(&format!(
            "**Browser:** {} (HWND={})\n\n",
            state.browser_name, state.hwnd
        ));
    }

    if !headings.is_empty() {
        md.push_str("## Headings\n");
        for h in headings.iter().take(20) {
            md.push_str(&format!("- **{}**\n", h));
        }
        md.push('\n');
    }

    if !inputs.is_empty() {
        md.push_str("## Inputs & Controls\n");
        for inp in inputs.iter().take(25) {
            if let Some(ref v) = inp.value {
                md.push_str(&format!(
                    "- [{}] `{}` = \"{}\"\n",
                    inp.control_type, inp.label, v
                ));
            } else {
                md.push_str(&format!("- [{}] `{}`\n", inp.control_type, inp.label));
            }
        }
        md.push('\n');
    }

    if !links.is_empty() {
        md.push_str("## Links\n");
        for l in links.iter().take(35) {
            if let Some(ref u) = l.url {
                md.push_str(&format!("- [{}]({})\n", l.text, u));
            } else {
                md.push_str(&format!("- [{}]\n", l.text));
            }
        }
        md.push('\n');
    }

    if !text_blocks.is_empty() {
        md.push_str("## Page Text\n");
        for t in text_blocks.iter().take(50) {
            md.push_str(&format!("{}\n", t));
        }
    }

    Ok(BrowserPageContent {
        hwnd: state.hwnd,
        browser_name: state.browser_name,
        title,
        url: resolved_url,
        links,
        headings,
        inputs,
        text_blocks,
        markdown_digest: md,
    })
}

pub fn strip_browser_suffix(title: &str) -> String {
    let suffixes = [
        " - Google Chrome",
        " - Microsoft\u{200B} Edge",
        " - Microsoft Edge",
        " - Brave",
        " — Mozilla Firefox",
        " - Mozilla Firefox",
        " - Opera",
        " - Vivaldi",
    ];
    for s in suffixes {
        if let Some(idx) = title.rfind(s) {
            return title[..idx].trim().to_string();
        }
    }
    title.trim().to_string()
}

fn read_element_value(el: &UIElement) -> Option<String> {
    if let Ok(val) = el.get_property_value(UIProperty::ValueValue) {
        if let Ok(s) = val.get_string() {
            let clean = clean_ui_text(&s);
            if !clean.is_empty() {
                return Some(clean);
            }
        }
    }
    if let Ok(val) = el.get_property_value(UIProperty::LegacyIAccessibleValue) {
        if let Ok(s) = val.get_string() {
            let clean = clean_ui_text(&s);
            if !clean.is_empty() {
                return Some(clean);
            }
        }
    }
    None
}

fn is_url_like(s: &str) -> bool {
    let low = s.to_lowercase();
    low.starts_with("http://")
        || low.starts_with("https://")
        || low.starts_with("file://")
        || low.starts_with("chrome://")
        || low.starts_with("edge://")
        || low.starts_with("brave://")
        || low.starts_with("about:")
        || (!s.contains(' ') && s.contains('.') && s.len() >= 4)
}

fn scan_browser_chrome_uia(
    el: &UIElement,
    walker: &UITreeWalker,
    active_url: &mut Option<String>,
    tabs: &mut Vec<String>,
    depth: usize,
    visited: &mut usize,
) {
    if depth > 9 || *visited >= 220 || (active_url.is_some() && tabs.len() >= 25) {
        return;
    }
    *visited += 1;

    let ctrl_type = el
        .get_control_type()
        .map(|t| format!("{:?}", t))
        .unwrap_or_default();
    let name = clean_ui_text(&el.get_name().unwrap_or_default());
    let auto_id = el.get_automation_id().unwrap_or_default().to_lowercase();
    let name_low = name.to_lowercase();

    if ctrl_type == "TabItem" && !name.is_empty() && tabs.len() < 30 && !tabs.contains(&name) {
        tabs.push(name.clone());
    }

    if active_url.is_none()
        && (ctrl_type == "Edit" || ctrl_type == "ComboBox" || ctrl_type == "Document")
    {
        let is_address_bar = name_low.contains("address and search bar")
            || name_low.contains("barra de pesquisa e endereço")
            || name_low.contains("barra de endereços")
            || name_low.contains("address bar")
            || name_low.contains("search or enter web address")
            || auto_id.contains("address")
            || auto_id.contains("urlbar")
            || auto_id.contains("omnibox");

        if is_address_bar {
            if let Some(val) = read_element_value(el) {
                if !val.is_empty() {
                    *active_url = Some(val);
                }
            }
        } else if depth <= 6 {
            if let Some(val) = read_element_value(el) {
                if is_url_like(&val) {
                    *active_url = Some(val);
                }
            }
        }
    }

    // Do not recurse into the web Document content when only scanning top browser chrome (tabs + address bar)
    if ctrl_type == "Document" {
        return;
    }

    if let Ok(mut child) = walker.get_first_child(el) {
        loop {
            scan_browser_chrome_uia(&child, walker, active_url, tabs, depth + 1, visited);
            match walker.get_next_sibling(&child) {
                Ok(next) => child = next,
                Err(_) => break,
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_web_dom_uia(
    el: &UIElement,
    walker: &UITreeWalker,
    links: &mut Vec<BrowserLink>,
    headings: &mut Vec<String>,
    inputs: &mut Vec<BrowserInput>,
    text_blocks: &mut Vec<String>,
    limit: usize,
    depth: usize,
    visited: &mut usize,
) {
    if depth > 14
        || *visited >= 650
        || (links.len() + headings.len() + inputs.len() + text_blocks.len()) >= limit
    {
        return;
    }
    *visited += 1;

    let ctrl_type = el
        .get_control_type()
        .map(|t| format!("{:?}", t))
        .unwrap_or_default();
    let name = clean_ui_text(&el.get_name().unwrap_or_default());
    let val = read_element_value(el);

    match ctrl_type.as_str() {
        "Hyperlink" => {
            if !name.is_empty() && links.len() < limit && !links.iter().any(|l| l.text == name) {
                links.push(BrowserLink {
                    text: name,
                    url: val,
                });
            }
        }
        "Edit" | "ComboBox" | "CheckBox" | "RadioButton" => {
            if (!name.is_empty() || val.is_some()) && inputs.len() < limit {
                let label = if name.is_empty() {
                    ctrl_type.clone()
                } else {
                    name
                };
                inputs.push(BrowserInput {
                    label,
                    control_type: ctrl_type.clone(),
                    value: val,
                });
            }
        }
        "Header" | "HeaderItem" => {
            if !name.is_empty() && headings.len() < limit && !headings.contains(&name) {
                headings.push(name);
            }
        }
        "Text"
            if name.len() >= 2
                && text_blocks.len() < limit
                && text_blocks.last() != Some(&name) =>
        {
            text_blocks.push(name);
        }
        _ => {}
    }

    if let Ok(mut child) = walker.get_first_child(el) {
        loop {
            collect_web_dom_uia(
                &child,
                walker,
                links,
                headings,
                inputs,
                text_blocks,
                limit,
                depth + 1,
                visited,
            );
            match walker.get_next_sibling(&child) {
                Ok(next) => child = next,
                Err(_) => break,
            }
        }
    }
}
