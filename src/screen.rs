use crate::error::{CuError, Result};
use crate::types::{Monitor, Point, Rect, Screenshot};
use image::{ImageBuffer, Rgba};
use std::ptr;
use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject,
    EnumDisplayMonitors, GetDC, GetDIBits, GetMonitorInfoW, ReleaseDC, SelectObject, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HDC, HMONITOR, MONITORINFOEXW, SRCCOPY,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

pub fn screen_size() -> Result<(u32, u32)> {
    unsafe {
        let w = GetSystemMetrics(SM_CXSCREEN);
        let h = GetSystemMetrics(SM_CYSCREEN);
        Ok((w as u32, h as u32))
    }
}

pub fn list_monitors() -> Result<Vec<Monitor>> {
    unsafe {
        let mut monitors: Vec<Monitor> = Vec::new();
        let ptr = &mut monitors as *mut Vec<Monitor>;
        unsafe extern "system" fn cb(
            hmon: HMONITOR,
            _hdc: HDC,
            _lprect: *mut RECT,
            lparam: LPARAM,
        ) -> windows::core::BOOL {
            let monitors = &mut *(lparam.0 as *mut Vec<Monitor>);
            let mut mi = MONITORINFOEXW::default();
            mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
            if GetMonitorInfoW(hmon, &mut mi.monitorInfo).as_bool() {
                let r = mi.monitorInfo.rcMonitor;
                let wa = mi.monitorInfo.rcWork;
                let primary = (mi.monitorInfo.dwFlags & 1) != 0;
                let mut scale = 1.0f64;
                let mut dpi_x = 0u32;
                let mut dpi_y = 0u32;
                let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
                if dpi_x > 0 {
                    scale = dpi_x as f64 / 96.0;
                }
                let name = String::from_utf16_lossy(&mi.szDevice)
                    .trim_end_matches('\0')
                    .to_string();
                monitors.push(Monitor {
                    index: monitors.len() as u32,
                    name,
                    rect: Rect {
                        x: r.left,
                        y: r.top,
                        width: (r.right - r.left) as u32,
                        height: (r.bottom - r.top) as u32,
                    },
                    work_area: Rect {
                        x: wa.left,
                        y: wa.top,
                        width: (wa.right - wa.left) as u32,
                        height: (wa.bottom - wa.top) as u32,
                    },
                    is_primary: primary,
                    scale_factor: scale,
                });
            }
            windows::core::BOOL(1)
        }
        let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(ptr as isize));
        Ok(monitors)
    }
}

pub fn screenshot_full(monitor: Option<u32>) -> Result<Screenshot> {
    let monitors = list_monitors()?;
    let m = if let Some(idx) = monitor {
        monitors
            .iter()
            .find(|mm| mm.index == idx)
            .cloned()
            .ok_or_else(|| CuError::NotFound(format!("monitor {}", idx)))?
    } else {
        monitors
            .iter()
            .find(|mm| mm.is_primary)
            .cloned()
            .or_else(|| monitors.first().cloned())
            .ok_or_else(|| CuError::NotFound("no monitors".into()))?
    };
    screenshot_region(
        Rect {
            x: m.rect.x,
            y: m.rect.y,
            width: m.rect.width,
            height: m.rect.height,
        },
        Some(m.index),
    )
}

pub fn screenshot_region(region: Rect, monitor: Option<u32>) -> Result<Screenshot> {
    let _ = crate::desktop::attach_thread_to_input_desktop();
    unsafe {
        let hdc_screen = GetDC(None);
        if hdc_screen.is_invalid() {
            return Err(CuError::Windows("GetDC failed".into()));
        }
        let hdc_mem = CreateCompatibleDC(Some(hdc_screen));
        let hbmp = CreateCompatibleBitmap(hdc_screen, region.width as i32, region.height as i32);
        let old = SelectObject(hdc_mem, hbmp.into());
        let ok = BitBlt(
            hdc_mem,
            0,
            0,
            region.width as i32,
            region.height as i32,
            Some(hdc_screen),
            region.x,
            region.y,
            SRCCOPY,
        );
        // Deselect hbmp before GetDIBits or cleanup per Win32 GDI spec
        SelectObject(hdc_mem, old);
        if ok.is_err() {
            let _ = DeleteObject(hbmp.into()).as_bool();
            let _ = DeleteDC(hdc_mem).as_bool();
            ReleaseDC(None, hdc_screen);
            return Err(CuError::Windows(format!("BitBlt failed: {:?}", ok.err())));
        }

        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: region.width as i32,
                biHeight: -(region.height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut buf: Vec<u8> = vec![0u8; (region.width * region.height * 4) as usize];
        let lines = GetDIBits(
            hdc_mem,
            hbmp,
            0,
            region.height,
            Some(buf.as_mut_ptr() as *mut _),
            &mut bmi,
            DIB_RGB_COLORS,
        );
        let _ = DeleteObject(hbmp.into()).as_bool();
        let _ = DeleteDC(hdc_mem).as_bool();
        ReleaseDC(None, hdc_screen);

        if lines == 0 {
            return Err(CuError::Windows("GetDIBits failed".into()));
        }

        // Convert BGRA -> RGBA
        let (chunks, _) = buf.as_chunks_mut::<4>();
        for chunk in chunks {
            let b = chunk[0];
            let r = chunk[2];
            chunk[0] = r;
            chunk[2] = b;
            chunk[3] = 255;
        }

        let img: ImageBuffer<Rgba<u8>, Vec<u8>> =
            ImageBuffer::from_raw(region.width, region.height, buf)
                .ok_or_else(|| CuError::Image("from_raw failed".into()))?;
        let mut png: Vec<u8> = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .map_err(|e| CuError::Image(e.to_string()))?;

        use base64::Engine;
        let b64 = base64::engine::general_purpose::STANDARD.encode(&png);

        Ok(Screenshot {
            width: region.width,
            height: region.height,
            png_base64: b64,
            monitor,
            region: Some(region),
        })
    }
}

pub fn screenshot_window(hwnd: isize) -> Result<Screenshot> {
    let w = crate::window::find_window_by_hwnd(hwnd)?;
    screenshot_region(w.rect, None)
}

pub fn screenshot_active_window() -> Result<Screenshot> {
    let w = crate::window::foreground_window()?;
    screenshot_region(w.rect, None)
}

pub fn screenshot_all_monitors() -> Result<Screenshot> {
    let monitors = list_monitors()?;
    if monitors.is_empty() {
        return Err(CuError::NotFound("no monitors".into()));
    }
    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;
    for m in &monitors {
        min_x = min_x.min(m.rect.x);
        min_y = min_y.min(m.rect.y);
        max_x = max_x.max(m.rect.x + m.rect.width as i32);
        max_y = max_y.max(m.rect.y + m.rect.height as i32);
    }
    let region = Rect {
        x: min_x,
        y: min_y,
        width: (max_x - min_x) as u32,
        height: (max_y - min_y) as u32,
    };
    screenshot_region(region, None)
}

pub fn cursor_position() -> Result<Point> {
    let _ = crate::desktop::attach_thread_to_input_desktop();
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
    unsafe {
        let mut pt = windows::Win32::Foundation::POINT::default();
        GetCursorPos(&mut pt).map_err(|e| CuError::Windows(e.to_string()))?;
        Ok(Point { x: pt.x, y: pt.y })
    }
}

pub fn set_cursor_position(p: Point) -> Result<()> {
    let _ = crate::desktop::attach_thread_to_input_desktop();
    use windows::Win32::UI::WindowsAndMessaging::SetCursorPos;
    unsafe {
        SetCursorPos(p.x, p.y).map_err(|e| CuError::Windows(e.to_string()))?;
    }
    Ok(())
}

/// Aguarda de forma eficiente até que a região especificada da tela apresente alteração visual de pixels,
/// ou até que o timeout_ms seja atingido. Usa checksum visual FNV-1a direto sobre o buffer GDI (~1.5ms/tick)
/// sem incorrer em compressão PNG ou alocação Base64.
pub fn wait_for_screen_change(
    region: Option<Rect>,
    timeout_ms: u64,
    poll_interval_ms: u64,
) -> Result<bool> {
    let reg = match region {
        Some(r) => r,
        None => {
            let (w, h) = screen_size()?;
            Rect {
                x: 0,
                y: 0,
                width: w,
                height: h,
            }
        }
    };

    let initial_hash = crate::pixel::region_visual_checksum(reg)?;
    let start = std::time::Instant::now();
    let interval = std::time::Duration::from_millis(poll_interval_ms.max(15));

    while start.elapsed().as_millis() < timeout_ms as u128 {
        std::thread::sleep(interval);
        let cur_hash = crate::pixel::region_visual_checksum(reg)?;
        if cur_hash != initial_hash {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Draws a crisp dark pointer arrow with a 2px white outline whose tip sits at `(tip_x, tip_y)`.
/// Mirrors OpenSkydive's `draw_cursor` so vision/motor models always see the live cursor position.
pub fn draw_cursor_arrow(img: &mut image::RgbImage, tip_x: i32, tip_y: i32) {
    const SPRITE: [&str; 20] = [
        "11............",
        "121...........",
        "1221..........",
        "12221.........",
        "122221........",
        "1222221.......",
        "12222221......",
        "122222221.....",
        "1222222221....",
        "12222222221...",
        "122222222221..",
        "1222222111111.",
        "12221221......",
        "1221.1221.....",
        "121..1221.....",
        "11....1221....",
        "1.....1221....",
        ".......1221...",
        ".......121....",
        "........11....",
    ];
    let w = img.width() as i32;
    let h = img.height() as i32;
    for (dy, row) in SPRITE.iter().enumerate() {
        let py = tip_y + dy as i32;
        if py < 0 || py >= h {
            continue;
        }
        for (dx, ch) in row.bytes().enumerate() {
            let px = tip_x + dx as i32;
            if px < 0 || px >= w {
                continue;
            }
            match ch {
                b'1' => img.put_pixel(px as u32, py as u32, image::Rgb([255, 255, 255])),
                b'2' => img.put_pixel(px as u32, py as u32, image::Rgb([18, 20, 24])),
                _ => {}
            }
        }
    }
}

/// Captures a screen region as a fast JPEG (optionally downscaled to `max_width` and with the
/// live cursor arrow composited in), returning `(jpeg_bytes, final_width, final_height)`.
pub fn capture_region_jpeg(
    region: Rect,
    max_width: Option<u32>,
    quality: u8,
    draw_cursor: bool,
) -> Result<(Vec<u8>, u32, u32)> {
    let w = region.width.max(1);
    let h = region.height.max(1);
    let raw_bgra = capture_bgra_region(region)?;

    let (out_w, out_h) = if let Some(mw) = max_width {
        if mw > 0 && w > mw {
            let nh = ((h as f64) * (mw as f64) / (w as f64)).round().max(1.0) as u32;
            (mw, nh)
        } else {
            (w, h)
        }
    } else {
        (w, h)
    };

    let mut rgb = Vec::with_capacity((out_w * out_h * 3) as usize);
    let sw_us = w as usize;
    let sh_us = h as usize;
    let tw_us = out_w as usize;
    let th_us = out_h as usize;
    for y in 0..th_us {
        let sy = (y * sh_us) / th_us;
        let row_off = sy * sw_us;
        for x in 0..tw_us {
            let sx = (x * sw_us) / tw_us;
            let idx = (row_off + sx) * 4;
            if idx + 2 < raw_bgra.len() {
                rgb.push(raw_bgra[idx + 2]);
                rgb.push(raw_bgra[idx + 1]);
                rgb.push(raw_bgra[idx]);
            } else {
                rgb.extend_from_slice(&[0, 0, 0]);
            }
        }
    }

    let mut img = image::RgbImage::from_raw(out_w, out_h, rgb)
        .ok_or_else(|| CuError::Image("RgbImage::from_raw failed".into()))?;
    if draw_cursor {
        if let Ok(cur) = cursor_position() {
            let local_x = ((cur.x - region.x) as f64 * (out_w as f64) / (w as f64)).round() as i32;
            let local_y = ((cur.y - region.y) as f64 * (out_h as f64) / (h as f64)).round() as i32;
            draw_cursor_arrow(&mut img, local_x, local_y);
        }
    }

    let mut out = Vec::new();
    let mut enc =
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality.clamp(30, 98));
    enc.encode_image(&img)
        .map_err(|e| CuError::Image(e.to_string()))?;
    Ok((out, out_w, out_h))
}

/// Captures the primary display resized to `(target_w, target_h)` (e.g. `1280x720`) as a fast JPEG
/// with the live cursor composited in — exact format required by OpenSkydive-9B and low-latency VLM loops.
pub fn capture_motor_frame_jpeg(
    target_w: u32,
    target_h: u32,
    quality: u8,
    draw_cursor: bool,
) -> Result<(Vec<u8>, (u32, u32), Point)> {
    let (sw, sh) = screen_size()?;
    let cur = cursor_position().unwrap_or(Point { x: 0, y: 0 });
    let raw_bgra = capture_bgra_region(Rect {
        x: 0,
        y: 0,
        width: sw,
        height: sh,
    })?;

    let tw = target_w.max(1);
    let th = target_h.max(1);
    let mut rgb = Vec::with_capacity((tw * th * 3) as usize);
    let sw_us = sw.max(1) as usize;
    let sh_us = sh.max(1) as usize;
    let tw_us = tw as usize;
    let th_us = th as usize;
    for y in 0..th_us {
        let sy = (y * sh_us) / th_us;
        let row_off = sy * sw_us;
        for x in 0..tw_us {
            let sx = (x * sw_us) / tw_us;
            let idx = (row_off + sx) * 4;
            if idx + 2 < raw_bgra.len() {
                rgb.push(raw_bgra[idx + 2]);
                rgb.push(raw_bgra[idx + 1]);
                rgb.push(raw_bgra[idx]);
            } else {
                rgb.extend_from_slice(&[0, 0, 0]);
            }
        }
    }

    let mut img = image::RgbImage::from_raw(tw, th, rgb)
        .ok_or_else(|| CuError::Image("RgbImage::from_raw failed".into()))?;
    if draw_cursor {
        let cx = ((cur.x as f64) * (tw as f64) / (sw.max(1) as f64)).round() as i32;
        let cy = ((cur.y as f64) * (th as f64) / (sh.max(1) as f64)).round() as i32;
        draw_cursor_arrow(&mut img, cx, cy);
    }

    let mut out = Vec::new();
    let mut enc =
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality.clamp(30, 98));
    enc.encode_image(&img)
        .map_err(|e| CuError::Image(e.to_string()))?;
    Ok((out, (sw, sh), cur))
}

fn capture_bgra_region(region: Rect) -> Result<Vec<u8>> {
    let _ = crate::desktop::attach_thread_to_input_desktop();
    let w = region.width.max(1);
    let h = region.height.max(1);
    unsafe {
        let hdc_screen = GetDC(None);
        if hdc_screen.is_invalid() {
            return Err(CuError::Windows("GetDC failed".into()));
        }
        let hdc_mem = CreateCompatibleDC(Some(hdc_screen));
        let hbmp = CreateCompatibleBitmap(hdc_screen, w as i32, h as i32);
        let old = SelectObject(hdc_mem, hbmp.into());
        let ok = BitBlt(
            hdc_mem,
            0,
            0,
            w as i32,
            h as i32,
            Some(hdc_screen),
            region.x,
            region.y,
            SRCCOPY,
        );
        SelectObject(hdc_mem, old);
        if ok.is_err() {
            let _ = DeleteObject(hbmp.into()).as_bool();
            let _ = DeleteDC(hdc_mem).as_bool();
            ReleaseDC(None, hdc_screen);
            return Err(CuError::Windows(format!("BitBlt failed: {:?}", ok.err())));
        }
        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut buf: Vec<u8> = vec![0u8; (w * h * 4) as usize];
        let lines = GetDIBits(
            hdc_mem,
            hbmp,
            0,
            h,
            Some(buf.as_mut_ptr() as *mut _),
            &mut bmi,
            DIB_RGB_COLORS,
        );
        let _ = DeleteObject(hbmp.into()).as_bool();
        let _ = DeleteDC(hdc_mem).as_bool();
        ReleaseDC(None, hdc_screen);
        if lines == 0 {
            return Err(CuError::Windows("GetDIBits failed".into()));
        }
        Ok(buf)
    }
}

#[allow(dead_code)]
fn _use_ptr() {
    let _ = ptr::null::<i32>();
}
