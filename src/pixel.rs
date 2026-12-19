use crate::error::{CuError, Result};
use crate::types::{Point, Rect};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, SRCCOPY,
};

/// Reads the true DWM-composed RGB pixel at `p` using a 1x1 GDI BitBlt + GetDIBits capture.
pub fn get_pixel(p: Point) -> Result<(u8, u8, u8)> {
    let buf = capture_raw_bgra(Rect {
        x: p.x,
        y: p.y,
        width: 1,
        height: 1,
    })?;
    Ok((buf[2], buf[1], buf[0]))
}

/// Captures raw BGRA bytes for a screen region using a single GDI BitBlt + GetDIBits call.
fn capture_raw_bgra(region: Rect) -> Result<Vec<u8>> {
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
        // Deselect bitmap before calling GetDIBits per Win32 GDI specification
        SelectObject(hdc_mem, old);
        if ok.is_err() {
            let _ = DeleteObject(hbmp.into()).as_bool();
            let _ = DeleteDC(hdc_mem).as_bool();
            ReleaseDC(None, hdc_screen);
            return Err(CuError::Windows("BitBlt failed".into()));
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
        let mut buf = vec![0u8; (w * h * 4) as usize];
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

/// Scans a rectangular screen region in <3ms for the first pixel matching `target_rgb` within `tolerance`.
pub fn find_color_in_region(
    region: Rect,
    target_rgb: (u8, u8, u8),
    tolerance: u8,
) -> Result<Option<Point>> {
    let w = region.width.max(1);
    let h = region.height.max(1);
    let buf = capture_raw_bgra(region)?;
    let (tr, tg, tb) = target_rgb;
    let tol = tolerance as i32;

    for y in 0..h {
        for x in 0..w {
            let idx = ((y * w + x) * 4) as usize;
            let b = buf[idx] as i32;
            let g = buf[idx + 1] as i32;
            let r = buf[idx + 2] as i32;
            if (r - tr as i32).abs() <= tol
                && (g - tg as i32).abs() <= tol
                && (b - tb as i32).abs() <= tol
            {
                return Ok(Some(Point {
                    x: region.x + x as i32,
                    y: region.y + y as i32,
                }));
            }
        }
    }
    Ok(None)
}

/// Counts the percentage (0.0 .. 1.0) of pixels in `region` matching `target_rgb` within `tolerance`.
pub fn count_color_ratio(
    region: Rect,
    target_rgb: (u8, u8, u8),
    tolerance: u8,
) -> Result<f64> {
    let w = region.width.max(1);
    let h = region.height.max(1);
    let total_pixels = (w * h) as f64;
    let buf = capture_raw_bgra(region)?;
    let (tr, tg, tb) = target_rgb;
    let tol = tolerance as i32;
    let mut matched = 0usize;

    for y in 0..h {
        for x in 0..w {
            let idx = ((y * w + x) * 4) as usize;
            let b = buf[idx] as i32;
            let g = buf[idx + 1] as i32;
            let r = buf[idx + 2] as i32;
            if (r - tr as i32).abs() <= tol
                && (g - tg as i32).abs() <= tol
                && (b - tb as i32).abs() <= tol
            {
                matched += 1;
            }
        }
    }
    Ok((matched as f64) / total_pixels)
}

/// Quantitative visual difference between two downsampled grayscale grids (inspired by Airglide's `PixelDiff`).
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize, Default)]
pub struct PixelDiff {
    pub total_pixels: usize,
    pub changed_pixels: usize,
    pub ratio: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region_changed_pixels: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region_total_pixels: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region_ratio: Option<f64>,
}

/// Normalized rectangle (`0.0..=1.0`) for focused visual-diff subregions.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct NormalizedRegion {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl PixelDiff {
    /// Computes the grayscale pixel diff ratio between two equal-length luma buffers (`grid_w * grid_h`).
    /// Pixels whose absolute luma delta exceeds `threshold` (e.g., `12`) count as changed.
    pub fn compute(
        before: &[u8],
        after: &[u8],
        grid_w: usize,
        grid_h: usize,
        threshold: u8,
        focus: Option<NormalizedRegion>,
    ) -> Self {
        if before.is_empty() || before.len() != after.len() {
            return Self::default();
        }
        let mut changed = 0usize;
        for (&a, &b) in before.iter().zip(after.iter()) {
            if a.abs_diff(b) > threshold {
                changed += 1;
            }
        }
        let ratio = (changed as f64) / (before.len() as f64);

        let (region_changed_pixels, region_total_pixels, region_ratio) =
            if let Some(area) = focus {
                if grid_w > 0 && grid_h > 0 && before.len() == grid_w * grid_h {
                    let x0 = ((area.x.clamp(0.0, 1.0) * grid_w as f64).floor() as usize)
                        .min(grid_w - 1);
                    let y0 = ((area.y.clamp(0.0, 1.0) * grid_h as f64).floor() as usize)
                        .min(grid_h - 1);
                    let x1 = (((area.x + area.width).clamp(0.0, 1.0) * grid_w as f64).ceil()
                        as usize)
                        .clamp(x0 + 1, grid_w);
                    let y1 = (((area.y + area.height).clamp(0.0, 1.0) * grid_h as f64).ceil()
                        as usize)
                        .clamp(y0 + 1, grid_h);
                    let mut inside = 0usize;
                    let mut total = 0usize;
                    for y in y0..y1 {
                        let row = y * grid_w;
                        for x in x0..x1 {
                            total += 1;
                            if before[row + x].abs_diff(after[row + x]) > threshold {
                                inside += 1;
                            }
                        }
                    }
                    if total > 0 {
                        (Some(inside), Some(total), Some(inside as f64 / total as f64))
                    } else {
                        (None, None, None)
                    }
                } else {
                    (None, None, None)
                }
            } else {
                (None, None, None)
            };

        Self {
            total_pixels: before.len(),
            changed_pixels: changed,
            ratio,
            region_changed_pixels,
            region_total_pixels,
            region_ratio,
        }
    }

    /// Returns `true` when either the whole-region ratio or the focused subregion ratio exceeds thresholds.
    pub fn exceeds(&self, min_ratio: f64, min_region_ratio: f64) -> bool {
        self.ratio >= min_ratio
            || self
                .region_ratio
                .map(|r| r >= min_region_ratio)
                .unwrap_or(false)
    }
}

/// Captures a downsampled `grid_w x grid_h` grayscale luma sample (default `128x80`, 1 byte/pixel)
/// directly from a single GDI BitBlt buffer for ultra-fast noise-tolerant visual diffing.
pub fn capture_luma_grid(region: Rect, grid_w: usize, grid_h: usize) -> Result<Vec<u8>> {
    let gw = grid_w.max(1);
    let gh = grid_h.max(1);
    let w = region.width.max(1) as usize;
    let h = region.height.max(1) as usize;
    let buf = capture_raw_bgra(region)?;
    let mut out = vec![0u8; gw * gh];
    for gy in 0..gh {
        let sy = (gy * h) / gh;
        for gx in 0..gw {
            let sx = (gx * w) / gw;
            let idx = (sy * w + sx) * 4;
            if idx + 2 < buf.len() {
                let b = buf[idx] as u16;
                let g = buf[idx + 1] as u16;
                let r = buf[idx + 2] as u16;
                out[gy * gw + gx] = ((r + 2 * g + b) / 4) as u8;
            }
        }
    }
    Ok(out)
}

/// Computes a fast 64-bit FNV-1a visual fingerprint of a screen region (strided every 4th pixel).
pub fn region_visual_checksum(region: Rect) -> Result<u64> {
    let buf = capture_raw_bgra(region)?;
    let mut hash: u64 = 0xcbf29ce484222325;
    let (chunks, _) = buf.as_chunks::<16>();
    for chunk in chunks {
        hash ^= (chunk[0] as u64) | ((chunk[1] as u64) << 8) | ((chunk[2] as u64) << 16);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    Ok(hash)
}
