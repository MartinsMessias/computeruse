use computeruse::*;
use std::sync::Mutex;

/// Serializes desktop-mutating / pixel-sampling tests so parallel `cargo test` never races
/// between window resizing (`snap_window`) and screen pixel assertions.
static DESKTOP_TEST_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn screen_size_nonzero() {
    let (w, h) = ComputerUse::screen_size().unwrap();
    assert!(w > 0 && h > 0);
}

#[test]
fn monitors_nonempty() {
    let m = ComputerUse::list_monitors().unwrap();
    assert!(!m.is_empty());
    assert!(m.iter().any(|x| x.is_primary));
}

#[test]
fn cursor_roundtrip() {
    let p = ComputerUse::cursor_position().unwrap();
    ComputerUse::set_cursor_position(p).unwrap();
    let p2 = ComputerUse::cursor_position().unwrap();
    assert!((p.x - p2.x).abs() <= 2 && (p.y - p2.y).abs() <= 2);
}

#[test]
fn clipboard_roundtrip() {
    // 1. Test text clipboard roundtrip first
    let msg = "cu-test-123";
    ComputerUse::clipboard_set(msg).unwrap();
    let got = ComputerUse::clipboard_get().unwrap();
    assert_eq!(got, msg);
    // 2. Test image clipboard (CF_BITMAP) and restore text clipboard
    ComputerUse::clipboard_set_image_from_region(Rect {
        x: 10,
        y: 10,
        width: 64,
        height: 64,
    })
    .unwrap();
    let _ = ComputerUse::clipboard_set(msg);
}

#[test]
fn screenshot_nonempty() {
    let s = ComputerUse::screenshot_full(None).unwrap();
    assert!(s.width > 0 && s.height > 0);
    assert!(!s.png_base64.is_empty());
}

#[test]
fn windows_list() {
    let w = ComputerUse::list_windows(true).unwrap();
    assert!(!w.is_empty());
}

#[test]
fn screenshot_window() {
    let fg = ComputerUse::foreground_window().unwrap();
    let s = ComputerUse::screenshot_window(fg.hwnd).unwrap();
    assert!(s.width > 0 && s.height > 0);
}

#[test]
fn screenshot_all_monitors() {
    let s = ComputerUse::screenshot_all_monitors().unwrap();
    assert!(s.width > 0 && s.height > 0);
}

#[test]
fn list_processes_nonempty() {
    let p = ComputerUse::list_processes().unwrap();
    assert!(!p.is_empty());
    assert!(p.iter().any(|x| x.exe_name.to_lowercase().contains("cu")
        || x.exe_name.to_lowercase().contains("opencode")
        || x.exe_name.to_lowercase().contains("explorer")));
}

#[test]
fn uia_element_at_point() {
    let e = ComputerUse::uia_element_at_point(100, 100).unwrap();
    assert!(!e.control_type.is_empty());
}

#[test]
fn system_info_valid() {
    let s = ComputerUse::system_info().unwrap();
    assert!(s.total_memory_mb > 0);
    assert!(s.cpu_cores > 0);
    assert!(s.uptime_seconds > 0);
}

#[test]
fn system_drives_nonempty() {
    let d = ComputerUse::system_drives().unwrap();
    assert!(!d.is_empty());
    assert!(d.iter().any(|drive| drive.total_bytes > 0));
}

#[test]
fn special_folders_resolve() {
    let desk = ComputerUse::system_special_folder("desktop").unwrap();
    assert!(!desk.is_empty());
    let temp = ComputerUse::system_special_folder("temp").unwrap();
    assert!(!temp.is_empty());
}

#[test]
fn audio_volume_query() {
    // Audio device may not be present in all CI environments, so test gracefully
    if let Ok(vol) = ComputerUse::audio_get_volume() {
        assert!(vol <= 100);
    }
}

#[test]
fn som_perception_snapshot() {
    let mut env = AgentEnvironment::new();
    let obs = env.observe().unwrap();
    assert!(!obs.window_title.is_empty() || obs.window_hwnd == 0);
    assert!(!obs.compact_prompt.is_empty());
}

#[test]
fn dynamic_canvas_math_coordinates() {
    let canvas = DynamicCanvas::new(Rect {
        x: 100,
        y: 200,
        width: 1000,
        height: 500,
    });
    assert!((canvas.aspect_ratio - 2.0).abs() < 0.01);
    let center = canvas.pt(0.5, 0.5);
    assert_eq!(center.x, 600);
    assert_eq!(center.y, 450);

    let polar = canvas.polar_pt(0.5, 0.5, 0.2, 0.0);
    // (0.5 + 0.2/2.0) = 0.6 -> 100 + 600 = 700
    assert_eq!(polar.x, 700);
    assert_eq!(polar.y, 450);
}

#[test]
fn pillar1_som_categorized_truncation() {
    use computeruse::som::{InteractiveElement, SomSnapshot};
    let snap = SomSnapshot {
        hwnd: 1234,
        pid: 42,
        title: "TestApp".into(),
        window_rect: Rect {
            x: 0,
            y: 0,
            width: 800,
            height: 600,
        },
        elements: vec![
            InteractiveElement {
                mark_id: 1,
                name: "Submit".into(),
                control_type: "Button".into(),
                automation_id: "btnSubmit".into(),
                value: None,
                rect: Rect {
                    x: 10,
                    y: 10,
                    width: 80,
                    height: 30,
                },
                center: Point { x: 50, y: 25 },
                rel_center: (0.06, 0.04),
                is_enabled: true,
            },
            InteractiveElement {
                mark_id: 2,
                name: "Search Query".into(),
                control_type: "Edit".into(),
                automation_id: "txtSearch".into(),
                value: Some("rust".into()),
                rect: Rect {
                    x: 100,
                    y: 10,
                    width: 200,
                    height: 30,
                },
                center: Point { x: 200, y: 25 },
                rel_center: (0.25, 0.04),
                is_enabled: true,
            },
            InteractiveElement {
                mark_id: 3,
                name: "This is a very long passive status text that exceeds thirty five characters"
                    .into(),
                control_type: "Text".into(),
                automation_id: "lblStatus".into(),
                value: None,
                rect: Rect {
                    x: 10,
                    y: 500,
                    width: 600,
                    height: 20,
                },
                center: Point { x: 310, y: 510 },
                rel_center: (0.38, 0.85),
                is_enabled: true,
            },
        ],
    };
    let digest = snap.to_compact_prompt();
    assert!(digest.contains("Tools/Buttons (1): [01] \"Submit\" (50,25)"));
    assert!(digest.contains("Inputs/Controls (1): [02] \"Search Query\"=\"rust\" (200,25)"));
    assert!(
        digest.contains("Menus/Other (1): [03] \"This is a very long passive stat...\" (310,510)")
    );
}

#[test]
fn pillar2_flexible_batch_action_parsing() {
    let a1 = serde_json::json!({"action": "click_name", "name": "File"});
    let a2 = serde_json::json!({"type": "type", "text": "Hello World"});
    let a3 = serde_json::json!({"ClickMark": {"mark_id": 7}});
    let a4 = serde_json::json!({"type": "wait_for_change", "timeout_ms": 500});

    assert!(
        matches!(AgentAction::from_flexible_json(&a1).unwrap(), AgentAction::ClickName { ref name } if name == "File")
    );
    assert!(
        matches!(AgentAction::from_flexible_json(&a2).unwrap(), AgentAction::TypeText { ref text } if text == "Hello World")
    );
    assert!(matches!(
        AgentAction::from_flexible_json(&a3).unwrap(),
        AgentAction::ClickMark { mark_id: 7, .. }
    ));
    assert!(matches!(
        AgentAction::from_flexible_json(&a4).unwrap(),
        AgentAction::WaitForChange { timeout_ms: 500 }
    ));
}

#[test]
fn pillar3_per_monitor_dpi_v2_and_virtual_desktop() {
    computeruse::desktop::enable_per_monitor_dpi_v2();
    let attached = computeruse::desktop::attach_thread_to_input_desktop();
    assert!(attached.is_ok());
}

#[test]
fn pillar4_reactive_wait_for_change() {
    let mut env = AgentEnvironment::new().with_settle_delay(10);
    let (delta, obs, elapsed) = env.wait_for_change(60).unwrap();
    assert!(elapsed >= 20);
    assert!(!obs.compact_prompt.is_empty());
    assert!(!delta.summary.is_empty());
}

#[test]
fn keyboard_punctuation_vk_resolution() {
    for key in [
        "+", "plus", "-", "minus", "=", "/", ".", ",", ";", "'", "[", "]", "\\", "`", "apps",
    ] {
        assert!(
            computeruse::keyboard::resolve_vk(key).is_some(),
            "Failed to resolve VK for '{}'",
            key
        );
    }
}

#[test]
fn uia_read_window_text_nonempty() {
    let lines = ComputerUse::uia_read_window_text(0).unwrap();
    assert!(!lines.is_empty());
}

#[test]
fn som_annotated_image_generation() {
    let fg = ComputerUse::foreground_window().unwrap();
    let som = ComputerUse::som_snapshot(fg.hwnd).unwrap();
    let png_bytes = som.generate_annotated_image().unwrap();
    assert!(png_bytes.len() > 100);
}

#[test]
fn pixel_visual_checksum_and_color_search() {
    let _guard = DESKTOP_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let reg = Rect {
        x: 50,
        y: 50,
        width: 64,
        height: 64,
    };
    let h = ComputerUse::region_visual_checksum(reg).unwrap();
    assert!(h != 0);
    let sample = ComputerUse::get_pixel(Point { x: 60, y: 60 }).unwrap();
    let found = ComputerUse::find_color_in_region(reg, sample, 5).unwrap();
    assert!(found.is_some());
}

#[test]
fn window_lookup_o1_and_visible_priority() {
    let fg = ComputerUse::foreground_window().unwrap();
    let start = std::time::Instant::now();
    let by_hwnd = computeruse::window::find_window_by_hwnd(fg.hwnd).unwrap();
    let elapsed_us = start.elapsed().as_micros();
    assert_eq!(by_hwnd.hwnd, fg.hwnd);
    // O(1) lookup should complete in well under 5,000 microseconds (5ms)
    assert!(
        elapsed_us < 5000,
        "find_window_by_hwnd took {}us",
        elapsed_us
    );
    assert!(computeruse::window::find_window_by_hwnd(0).is_err());
    assert!(computeruse::window::find_window_by_hwnd(-99999999).is_err());
}

#[test]
fn audio_com_guard_and_beep_safety() {
    // Call audio volume multiple times on the same thread after UIA has initialized COM
    let _ = ComputerUse::uia_focused_element();
    let vol1 = ComputerUse::audio_get_volume().unwrap();
    let vol2 = ComputerUse::audio_get_volume().unwrap();
    assert_eq!(vol1, vol2);
    // Ensure UIA still works afterwards (ComGuard didn't tear down UIA's COM apartment!)
    assert!(ComputerUse::uia_focused_element().is_ok());
}

#[test]
fn agent_high_leverage_actions_parsing_and_wait_for_text() {
    let f1 = serde_json::json!({"type": "fill_mark", "mark_id": 3, "text": "hello", "clear": true, "submit": true});
    let f2 = serde_json::json!({"action": "right_click_mark", "mark_id": 5});
    let f3 = serde_json::json!({"action": "hover_mark", "mark_id": 2});
    let f4 = serde_json::json!({"type": "wait_for_text", "text": "Window", "timeout_ms": 500});

    assert!(
        matches!(AgentAction::from_flexible_json(&f1).unwrap(), AgentAction::FillMark { mark_id: 3, ref text, clear: Some(true), submit: Some(true) } if text == "hello")
    );
    assert!(matches!(
        AgentAction::from_flexible_json(&f2).unwrap(),
        AgentAction::RightClickMark { mark_id: 5 }
    ));
    assert!(matches!(
        AgentAction::from_flexible_json(&f3).unwrap(),
        AgentAction::HoverMark { mark_id: 2 }
    ));
    assert!(
        matches!(AgentAction::from_flexible_json(&f4).unwrap(), AgentAction::WaitForText { ref text, timeout_ms: Some(500) } if text == "Window")
    );

    // Test wait_for_text against the active foreground window's own title
    let fg = ComputerUse::foreground_window().unwrap();
    if !fg.title.is_empty() {
        let mut env = AgentEnvironment::new().with_settle_delay(10);
        let token: String = fg.title.chars().take(4).collect();
        let (obs, elapsed) = env.wait_for_text(&token, 1500).unwrap();
        assert!(elapsed <= 1500);
        assert!(!obs.window_title.is_empty());
    }
}

#[test]
fn human_parity_scancodes_modifiers_and_image_clipboard() {
    // 1. Hardware scancode + ExtendedKey bit verification
    let up_inp = computeruse::keyboard::make_keyboard_input(0x26, 0, 0); // VK_UP
    unsafe {
        assert!(
            up_inp.Anonymous.ki.wScan != 0,
            "Hardware scancode must be populated"
        );
        assert!(
            (up_inp.Anonymous.ki.dwFlags.0 & 1) != 0,
            "KEYEVENTF_EXTENDEDKEY must be set for arrow keys"
        );
    }

    // 2. Modified Click / DragMarkToMark / TripleClick JSON parsing
    let m1 =
        serde_json::json!({"type": "click_mark", "mark_id": 4, "modifiers": ["ctrl", "shift"]});
    let m2 = serde_json::json!({"type": "drag_mark_to_mark", "from_mark": 1, "to_mark": 9, "modifiers": ["alt"]});
    let m3 = serde_json::json!({"type": "triple_click", "mark_id": 2});
    assert!(
        matches!(AgentAction::from_flexible_json(&m1).unwrap(), AgentAction::ClickMark { mark_id: 4, modifiers: Some(ref mods) } if mods.len() == 2)
    );
    assert!(
        matches!(AgentAction::from_flexible_json(&m2).unwrap(), AgentAction::DragMarkToMark { from_mark: 1, to_mark: 9, modifiers: Some(ref mods) } if mods[0] == "alt")
    );
    assert!(matches!(
        AgentAction::from_flexible_json(&m3).unwrap(),
        AgentAction::TripleClick {
            mark_id: Some(2),
            ..
        }
    ));
}

#[test]
fn system_file_association_and_sound() {
    // .txt is guaranteed to have an associated application on all Windows systems (notepad)
    let assoc = ComputerUse::system_resolve_association(".txt");
    assert!(assoc.is_ok(), "Expected .txt association to resolve");
    let exe = assoc.unwrap().to_lowercase();
    assert!(exe.contains("notepad") || exe.contains(".exe"));

    // play_system_sound test
    let res = ComputerUse::system_play_sound("default");
    assert!(res.is_ok());

    // Window snap validation (restore original state afterwards so tests don't disrupt user's window)
    {
        let _guard = DESKTOP_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let fg = ComputerUse::foreground_window().unwrap();
        let was_max = fg.is_maximized;
        let orig_rect = fg.rect;
        let snapped = ComputerUse::snap_window(fg.hwnd, "center");
        assert!(snapped.is_ok());
        if was_max {
            let _ = ComputerUse::maximize_window(fg.hwnd);
        } else {
            let _ = ComputerUse::move_resize_window(fg.hwnd, orig_rect);
        }
    }

    // Color ratio test
    let sample = ComputerUse::get_pixel(Point { x: 50, y: 50 }).unwrap();
    let reg = Rect {
        x: 45,
        y: 45,
        width: 20,
        height: 20,
    };
    let ratio = ComputerUse::count_color_ratio(reg, sample, 255).unwrap();
    assert!((ratio - 1.0).abs() < 1e-4);
}

#[test]
fn work_area_and_long_click() {
    let monitors = ComputerUse::list_monitors().unwrap();
    assert!(!monitors.is_empty());
    for m in &monitors {
        assert!(m.work_area.width > 0 && m.work_area.height > 0);
        // Work area should never exceed the total monitor rectangle
        assert!(m.work_area.width <= m.rect.width);
        assert!(m.work_area.height <= m.rect.height);
    }

    // Test long_click execution (short duration for fast test)
    let cur = ComputerUse::cursor_position().unwrap();
    let res = ComputerUse::long_click(MouseButton::Left, Some(cur), 20);
    assert!(res.is_ok());

    // Test browser navigation keys
    let back_vk = computeruse::keyboard::resolve_vk("browser_back").unwrap();
    assert_eq!(back_vk, 0xA6);
}

#[test]
fn speed_optimizations_and_fuzzy_search() {
    // 1. UIA fuzzy search fallback: search for common Windows UI tokens
    let found = ComputerUse::uia_find_by_name("window");
    assert!(found.is_ok());

    // 2. DynamicCanvas resolution in foreground window
    if let Ok(fg) = ComputerUse::foreground_window() {
        let _ = computeruse::DynamicCanvas::find_in_window(fg.hwnd);
    }
}

#[test]
fn som_sanitization_crop_annotation_and_modal_check() {
    // 1. Verify clean_ui_text strips \r, \n, and Unicode bidi control marks
    let dirty = "Clock 21:53\r\n\u{200e}03/\u{200e}11/\u{200e}2026   Extra";
    assert_eq!(
        computeruse::som::clean_ui_text(dirty),
        "Clock 21:53 03/11/2026 Extra"
    );

    // 2. Verify modal check runs cleanly
    let modal = ComputerUse::get_blocking_modal(0).unwrap();
    let _ = modal;

    // 3. Verify fast wait_for_screen_change timeout on static 32x32 region
    let changed = ComputerUse::wait_for_screen_change(
        Some(Rect {
            x: 10,
            y: 10,
            width: 32,
            height: 32,
        }),
        40,
        15,
    )
    .unwrap();
    let _ = changed;

    // 4. Verify cropped screenshot badge annotation
    let fg = ComputerUse::foreground_window().unwrap();
    let som = ComputerUse::som_snapshot(fg.hwnd).unwrap();
    let crop = Rect {
        x: fg.rect.x,
        y: fg.rect.y,
        width: 120,
        height: 80,
    };
    let shot = ComputerUse::screenshot_region(crop, None).unwrap();
    use base64::Engine;
    let raw_bytes = base64::engine::general_purpose::STANDARD
        .decode(&shot.png_base64)
        .unwrap();
    let annotated = som.annotate_png_bytes(&raw_bytes, crop).unwrap();
    assert!(annotated.len() > 50);
}

#[test]
fn native_browser_use_utilities_and_actions() {
    // 1. URL & domain normalization
    assert_eq!(
        computeruse::browser::normalize_url_or_query("https://rust-lang.org"),
        "https://rust-lang.org"
    );
    assert_eq!(
        computeruse::browser::normalize_url_or_query("github.com/MartinsMessias/computeruse"),
        "https://github.com/MartinsMessias/computeruse"
    );
    assert_eq!(
        computeruse::browser::normalize_url_or_query("localhost:8080/api"),
        "http://localhost:8080/api"
    );
    assert_eq!(
        computeruse::browser::normalize_url_or_query("rust ui automation"),
        "https://www.google.com/search?q=rust+ui+automation"
    );

    // 2. Search engine URL builders
    assert_eq!(
        computeruse::browser::build_search_url("computeruse rust", Some("github")),
        "https://github.com/search?q=computeruse+rust"
    );
    assert_eq!(
        computeruse::browser::build_search_url("windows mcp", Some("duckduckgo")),
        "https://duckduckgo.com/?q=windows+mcp"
    );

    // 3. Browser window identification & title suffix stripping
    let chrome_win = WindowInfo {
        hwnd: 9999,
        title: "GitHub - MartinsMessias/computeruse - Google Chrome".into(),
        class_name: "Chrome_WidgetWin_1".into(),
        pid: 1234,
        rect: Rect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        },
        is_visible: true,
        is_minimized: false,
        is_maximized: true,
    };
    assert_eq!(
        computeruse::browser::identify_browser_window(&chrome_win).as_deref(),
        Some("Chrome")
    );
    assert_eq!(
        computeruse::browser::strip_browser_suffix(&chrome_win.title),
        "GitHub - MartinsMessias/computeruse"
    );

    // 4. Flexible AgentAction parsing for browser actions
    let b1 =
        serde_json::json!({"action": "browser_navigate", "url": "github.com", "new_tab": true});
    let b2 = serde_json::json!({"type": "browser_search", "query": "rust mcp", "engine": "google"});
    let b3 = serde_json::json!({"action": "browser_action", "cmd": "next_tab"});

    assert!(
        matches!(AgentAction::from_flexible_json(&b1).unwrap(), AgentAction::BrowserNavigate { ref url, new_tab: Some(true) } if url == "github.com")
    );
    assert!(
        matches!(AgentAction::from_flexible_json(&b2).unwrap(), AgentAction::BrowserSearch { ref query, ref engine, .. } if query == "rust mcp" && engine.as_deref() == Some("google"))
    );
    assert!(
        matches!(AgentAction::from_flexible_json(&b3).unwrap(), AgentAction::BrowserAction { ref browser_action, .. } if browser_action == "next_tab")
    );
}

#[test]
fn p0_input_provenance_uipi_integrity_and_hittest() {
    // 1. Verify every synthetic keyboard input carries CU_OWN_INPUT_TAG
    let key_inp = computeruse::keyboard::make_keyboard_input(0x41, 0, 0);
    unsafe {
        assert!(
            computeruse::desktop::is_own_input_tag(key_inp.Anonymous.ki.dwExtraInfo),
            "Synthetic keyboard events must carry CU_OWN_INPUT_TAG"
        );
    }

    // 2. Verify process integrity level & UIPI helper on current process
    let il = computeruse::desktop::current_process_integrity_level().unwrap();
    assert!(il >= computeruse::desktop::INTEGRITY_MEDIUM);
    assert!(computeruse::desktop::can_drive_process(std::process::id()));
    assert!(computeruse::desktop::is_input_desktop_open());

    // 3. Verify foreground window UIPI check & hit-test on a non-minimized foreground window
    let fg = ComputerUse::foreground_window().unwrap();
    assert!(ComputerUse::ensure_can_drive_window(fg.hwnd).is_ok());
    assert!(computeruse::window::process_name_for_pid(std::process::id()).is_some());
}

#[test]
fn p0_som_target_revalidation_and_pixel_diff() {
    let fg = ComputerUse::foreground_window().unwrap();
    let mut som = ComputerUse::som_snapshot(fg.hwnd).unwrap();
    assert_eq!(som.pid, fg.pid);

    // Fresh snapshot revalidates cleanly
    assert!(som.revalidate_window(4, false).is_ok());
    assert!(matches!(
        som.revalidate_mark(999_999, 4, false),
        Err(StaleTargetReason::MarkNotFound { mark_id: 999_999 })
    ));

    // Shifted window rect is immediately flagged as WindowMoved
    som.window_rect.x += 500;
    assert!(matches!(
        som.revalidate_window(4, false),
        Err(StaleTargetReason::WindowMoved { dx: -500, dy: 0 })
    ));

    // Quantitative grayscale PixelDiff on synthetic & live luma grids
    let before = vec![100u8; 32 * 20];
    let mut after = before.clone();
    assert_eq!(
        PixelDiff::compute(&before, &after, 32, 20, 12, None).changed_pixels,
        0
    );
    for px in after.iter_mut().take(64) {
        *px = 200;
    }
    let diff = PixelDiff::compute(
        &before,
        &after,
        32,
        20,
        12,
        Some(NormalizedRegion {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 0.2,
        }),
    );
    assert_eq!(diff.changed_pixels, 64);
    assert!(diff.exceeds(0.05, 0.2));

    let live_grid = computeruse::pixel::capture_luma_grid(
        Rect {
            x: 10,
            y: 10,
            width: 64,
            height: 40,
        },
        16,
        10,
    )
    .unwrap();
    assert_eq!(live_grid.len(), 160);
}

#[test]
fn p1_diagnostics_doctor_and_focused_edit() {
    let report = ComputerUse::diagnostics();
    assert!(report.dpi_v2_initialized);
    assert!(report.input_desktop_open);
    assert!(report.uia_responsive);
    assert!(report.screen_capture_ok);
    assert!(report.monitor_count >= 1);
    assert!(report.healthy);
    assert!(!report.integrity_level.is_empty());

    // Focused edit inspection should never panic (may return Ok or NotFound depending on focus)
    let _ = ComputerUse::focused_edit();
}

#[test]
fn p1_safety_policy_takeover_and_mcp_tool_uniqueness() {
    // 1. Guarded policy blocks risky action inside AgentEnvironment before injecting input
    let mut env = AgentEnvironment::new().with_safety_policy(SafetyPolicy {
        mode: SafetyMode::DraftOnly,
        ..Default::default()
    });
    let err = env
        .step(AgentAction::ClickName {
            name: "Send Email".into(),
        })
        .unwrap_err();
    assert!(matches!(err, CuError::PolicyBlocked(_)));

    // 2. Explicit HumanTakeover pause blocks AgentEnvironment::step until resume
    env.set_policy(SafetyPolicy::default());
    env.takeover_mut().pause("Integration test takeover pause");
    let err2 = env.step(AgentAction::Wait { ms: 1 }).unwrap_err();
    assert!(matches!(err2, CuError::HumanTakeover(_)));
    env.takeover_mut().resume();

    // 3. Verify all MCP tools are registered with unique names (68 tools)
    let tools = computeruse::mcp::get_all_tools();
    assert_eq!(tools.len(), 68, "Expected exactly 68 unique MCP tools");
    let mut names = std::collections::HashSet::new();
    for t in &tools {
        let name = t.get("name").and_then(|v| v.as_str()).unwrap();
        assert!(
            names.insert(name.to_string()),
            "Duplicate MCP tool name: {}",
            name
        );
    }
}

#[test]
fn p1_telemetry_and_reveal_error_handling() {
    let rec = computeruse::telemetry::global_telemetry();
    rec.record("test", "p1_probe", 7, true, Some("hidden"), None);
    let summary = ComputerUse::telemetry_summary(10);
    assert!(summary.total_events >= 1);
    assert!(summary
        .recent
        .iter()
        .any(|r| r.name == "p1_probe" && r.chars == Some(6) && r.text.is_none()));

    let missing = ComputerUse::reveal_in_explorer("C:\\__definitely_nonexistent_cu_path_12345.txt");
    assert!(matches!(missing, Err(CuError::NotFound(_))));
}

#[test]
fn openskydive_motor_protocol_and_cursor_jpeg_capture() {
    // 1. Live 1280x720 JPEG motor frame with composited cursor arrow
    let (jpeg, (sw, sh), _cur) =
        ComputerUse::capture_motor_frame_jpeg(1280, 720, 78, true).unwrap();
    assert!(sw > 0 && sh > 0);
    assert!(jpeg.len() > 2000, "JPEG frame unexpectedly small");
    assert_eq!(
        &jpeg[..2],
        &[0xFF, 0xD8],
        "Must begin with valid JPEG SOI marker"
    );

    // 2. Live MotorExecutor dry-run on OpenSkydive 6-slice click_align chunk
    let mut ex = MotorExecutor::new();
    ex.dry_run = true;
    ex.slice_ms = 0;
    let raw = "<|thought_start|>Click Save.<|thought_end|><|action_start|>34 -12 0<|action_sep|><|action_sep|> LB<|action_sep|> LB<|action_sep|><|action_sep|><|action_sep|><|action_end|>";
    let res = ex.execute_raw(raw).unwrap();
    assert!(res.ok && res.executed);
    assert_eq!(res.mode, "click_align");
    assert!(!res.done);

    // 3. Pause blocks execution until resume
    ex.pause();
    let paused_res = ex.execute_raw(raw).unwrap();
    assert!(!paused_res.executed && paused_res.paused);
    ex.resume();
    let done_raw = "<|thought_start|>Task finished. DONE<|thought_end|><|action_start|>0 0 0<|action_sep|><|action_sep|><|action_sep|><|action_sep|><|action_sep|><|action_sep|><|action_end|>";
    let done_res = ex.execute_raw(done_raw).unwrap();
    assert!(done_res.ok && done_res.done && done_res.noop);
}

#[test]
fn offline_intent_router_and_target_window_guards() {
    // 1. Offline zero-LLM math & diagnostics intents
    let calc = ComputerUse::run_intent("what is 84 times 36", false).unwrap();
    assert_eq!(calc.model_calls, 0);
    assert!(calc.message.contains("3024"));

    let diag = ComputerUse::run_intent("check my setup", false).unwrap();
    assert_eq!(diag.model_calls, 0);
    assert!(diag.ok);

    // 2. System security dialog classification in SafetyPolicy
    let sec_policy = SafetyPolicy {
        mode: SafetyMode::Guarded,
        ..Default::default()
    };
    let sec_ctx = ActionRiskContext {
        app_name: Some("PickerHost.exe".into()),
        window_title: Some("Windows Security".into()),
        window_class: Some("Shell_SystemDialog".into()),
        ..Default::default()
    };
    let dec = sec_policy.evaluate_action(
        &AgentAction::TypeText {
            text: "never-type-here".into(),
        },
        &sec_ctx,
        false,
    );
    assert!(matches!(
        dec,
        PolicyDecision::Block {
            category: RiskCategory::SystemSecurityDialog,
            ..
        }
    ));

    // 3. Target-window guard rejects mismatched expected_hwnd cleanly without typing
    let mismatch = ComputerUse::insert_focused_text_in_window("nope", Some(999_999_999));
    assert!(matches!(
        mismatch,
        Err(CuError::StaleTarget(_)) | Err(CuError::PermissionDenied(_))
    ));
}
