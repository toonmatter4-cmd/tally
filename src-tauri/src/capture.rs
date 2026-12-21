//! Cursor-monitor screen capture + adaptive resize & JPEG encoding (spec section 6).
//!
//! Security & privacy:
//! - Captures strictly the monitor under the cursor into memory. **Never** writes to disk.
//! - Logs only dimensions, KB size, ladder step, and elapsed milliseconds — never image bytes.
//! - Content-protected windows (`WDA_EXCLUDEFROMCAPTURE` / affinity 17: overlay and Settings)
//!   are excluded automatically by Windows DWM/GDI capture.
//!
//! True physical pixels on scaled displays:
//! - Tauri v2 sets Per-Monitor DPI Awareness v2 (`PER_MONITOR_AWARE_V2`) on Windows by default,
//!   so `GetCursorPos` and `GetMonitorInfoW` return physical pixel coordinates (`rcMonitor`) and
//!   `BitBlt` captures 1:1 physical pixels without bitmap virtualization/scaling.
//! - Note: in `capture_cursor_monitor()`, `GetDC(None)` reads the virtual desktop DC at physical
//!   resolution from `(rc.left, rc.top)` with size `(rc.right - rc.left, rc.bottom - rc.top)`.
//!
//! OPEN ITEM (Phase 3): 1080p, 4K and scaled display (125–150%) visual readability checks are
//! not done yet (only tested on a 1366x768 @ 100% display; unit tests cover resize math).

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{ColorType, RgbImage};
use std::io::Cursor;
use thiserror::Error;

/// Adaptive longest-edge ladder (spec section 6). Never upscales smaller screens.
pub const RESIZE_LADDER: &[u32] = &[2048, 1920, 1600, 1280];
pub const DEFAULT_JPEG_QUALITY: u8 = 80;
/// Safe raw-JPEG ceiling so base64 JSON payload stays well under 4 MB.
pub const MAX_IMAGE_BYTES: usize = 3_000_000;

#[derive(Debug, Clone, Error)]
pub enum CaptureError {
    #[error("Screen capture failed: {0}")]
    Platform(String),
    #[error("Image encoding failed: {0}")]
    Encode(String),
}

#[derive(Debug, Clone)]
pub struct CapturedImage {
    pub width: u32,
    pub height: u32,
    pub jpeg_bytes: Vec<u8>,
    pub ladder_step: usize,
    pub capture_ms: u64,
}

impl CapturedImage {
    pub fn size_kb(&self) -> usize {
        self.jpeg_bytes.len().div_ceil(1024)
    }
}

/// Computes target `(width, height)` fitting within `max_edge` on the longest side.
/// **Never upscales** a smaller image.
pub fn fit_within_longest_edge(width: u32, height: u32, max_edge: u32) -> (u32, u32) {
    let longest = width.max(height);
    if longest == 0 || longest <= max_edge {
        return (width.max(1), height.max(1));
    }
    let scale = f64::from(max_edge) / f64::from(longest);
    let new_w = (f64::from(width) * scale).round().max(1.0) as u32;
    let new_h = (f64::from(height) * scale).round().max(1.0) as u32;
    (new_w, new_h)
}

/// Encodes an RGB buffer as JPEG using `RESIZE_LADDER` starting at `start_step`.
/// Steps down to smaller dimensions whenever the encoded JPEG exceeds `max_bytes`.
pub fn encode_with_ladder(
    width: u32,
    height: u32,
    rgb: Vec<u8>,
    max_bytes: usize,
    start_step: usize,
) -> Result<CapturedImage, CaptureError> {
    let src = RgbImage::from_raw(width, height, rgb)
        .ok_or_else(|| CaptureError::Encode("invalid RGB buffer size".to_string()))?;
    let start = start_step.min(RESIZE_LADDER.len() - 1);
    let mut last: Option<CapturedImage> = None;

    for (step, &max_edge) in RESIZE_LADDER.iter().enumerate().skip(start) {
        let (tw, th) = fit_within_longest_edge(width, height, max_edge);
        let resized = if (tw, th) == (width, height) {
            src.clone()
        } else {
            image::imageops::resize(&src, tw, th, FilterType::Triangle)
        };
        let mut buf = Cursor::new(Vec::new());
        let mut enc = JpegEncoder::new_with_quality(&mut buf, DEFAULT_JPEG_QUALITY);
        enc.encode(resized.as_raw(), tw, th, ColorType::Rgb8.into())
            .map_err(|e| CaptureError::Encode(e.to_string()))?;
        let jpeg_bytes = buf.into_inner();
        let fits = jpeg_bytes.len() <= max_bytes;
        let candidate = CapturedImage {
            width: tw,
            height: th,
            jpeg_bytes,
            ladder_step: step,
            capture_ms: 0,
        };
        if fits {
            return Ok(candidate);
        }
        last = Some(candidate);
    }

    last.ok_or_else(|| CaptureError::Encode("resize ladder exhausted".to_string()))
}

/// Re-encodes an existing JPEG one step smaller along `RESIZE_LADDER` (used when a provider
/// rejects a screenshot for size).
pub fn reencode_jpeg_smaller(
    jpeg_bytes: &[u8],
    current_step: usize,
) -> Result<CapturedImage, CaptureError> {
    let next_step = (current_step + 1).min(RESIZE_LADDER.len() - 1);
    let img = image::load_from_memory_with_format(jpeg_bytes, image::ImageFormat::Jpeg)
        .map_err(|e| CaptureError::Encode(e.to_string()))?
        .to_rgb8();
    let (w, h) = img.dimensions();
    encode_with_ladder(w, h, img.into_raw(), MAX_IMAGE_BYTES, next_step)
}

/// Captures the monitor currently containing the mouse cursor at true physical pixels and encodes
/// it with the adaptive JPEG ladder. Zero disk writes.
#[cfg(windows)]
pub fn capture_cursor_monitor() -> Result<CapturedImage, CaptureError> {
    use std::mem::size_of;
    use std::time::Instant;
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC,
        GetDIBits, GetMonitorInfoW, MonitorFromPoint, ReleaseDC, SelectObject, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, MONITORINFO, MONITOR_DEFAULTTONEAREST, SRCCOPY,
    };
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

    let started = Instant::now();
    // SAFETY: Standard Win32 GDI calls with matched ReleaseDC/DeleteObject/DeleteDC cleanup.
    let (w, h, bgra) = unsafe {
        let mut pt = POINT::default();
        GetCursorPos(&mut pt).map_err(|e| CaptureError::Platform(format!("GetCursorPos: {e}")))?;

        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(hmon, &mut mi).as_bool() {
            return Err(CaptureError::Platform("GetMonitorInfoW failed".to_string()));
        }
        let rc = mi.rcMonitor;
        let width = rc.right - rc.left;
        let height = rc.bottom - rc.top;
        if width <= 0 || height <= 0 {
            return Err(CaptureError::Platform(
                "invalid monitor dimensions".to_string(),
            ));
        }

        let hdc_screen = GetDC(None);
        if hdc_screen.is_invalid() {
            return Err(CaptureError::Platform("GetDC failed".to_string()));
        }
        let hdc_mem = CreateCompatibleDC(Some(hdc_screen));
        if hdc_mem.is_invalid() {
            let _ = ReleaseDC(None, hdc_screen);
            return Err(CaptureError::Platform(
                "CreateCompatibleDC failed".to_string(),
            ));
        }
        let hbmp = CreateCompatibleBitmap(hdc_screen, width, height);
        if hbmp.is_invalid() {
            let _ = DeleteDC(hdc_mem);
            let _ = ReleaseDC(None, hdc_screen);
            return Err(CaptureError::Platform(
                "CreateCompatibleBitmap failed".to_string(),
            ));
        }
        let old_obj = SelectObject(hdc_mem, hbmp.into());
        let blit_res = BitBlt(
            hdc_mem,
            0,
            0,
            width,
            height,
            Some(hdc_screen),
            rc.left,
            rc.top,
            SRCCOPY,
        );
        if let Err(e) = blit_res {
            SelectObject(hdc_mem, old_obj);
            let _ = DeleteObject(hbmp.into());
            let _ = DeleteDC(hdc_mem);
            let _ = ReleaseDC(None, hdc_screen);
            return Err(CaptureError::Platform(format!("BitBlt: {e}")));
        }

        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height, // negative => top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = vec![0u8; (width as usize) * (height as usize) * 4];
        let lines = GetDIBits(
            hdc_mem,
            hbmp,
            0,
            height as u32,
            Some(pixels.as_mut_ptr().cast()),
            &mut bmi,
            DIB_RGB_COLORS,
        );

        SelectObject(hdc_mem, old_obj);
        let _ = DeleteObject(hbmp.into());
        let _ = DeleteDC(hdc_mem);
        let _ = ReleaseDC(None, hdc_screen);

        if lines == 0 {
            return Err(CaptureError::Platform("GetDIBits returned 0".to_string()));
        }
        (width as u32, height as u32, pixels)
    };

    let mut rgb = Vec::with_capacity((w as usize) * (h as usize) * 3);
    for px in bgra.as_chunks::<4>().0 {
        rgb.push(px[2]); // R
        rgb.push(px[1]); // G
        rgb.push(px[0]); // B
    }
    let mut encoded = encode_with_ladder(w, h, rgb, MAX_IMAGE_BYTES, 0)?;
    encoded.capture_ms = started.elapsed().as_millis() as u64;
    Ok(encoded)
}

#[cfg(not(windows))]
pub fn capture_cursor_monitor() -> Result<CapturedImage, CaptureError> {
    Err(CaptureError::Platform(
        "screen capture is supported on Windows only".to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_rgb(w: u32, h: u32, color: [u8; 3]) -> Vec<u8> {
        let mut out = Vec::with_capacity((w as usize) * (h as usize) * 3);
        for _ in 0..(w * h) {
            out.extend_from_slice(&color);
        }
        out
    }

    #[test]
    fn never_upscales_smaller_displays_and_scales_4k_to_2048() {
        assert_eq!(fit_within_longest_edge(1366, 768, 2048), (1366, 768));
        assert_eq!(fit_within_longest_edge(1920, 1080, 2048), (1920, 1080));
        assert_eq!(fit_within_longest_edge(3840, 2160, 2048), (2048, 1152));
        assert_eq!(fit_within_longest_edge(3840, 2160, 1280), (1280, 720));
    }

    #[test]
    fn encodes_valid_jpeg_and_steps_down_when_over_budget() {
        let rgb = solid_rgb(1366, 768, [40, 90, 180]);
        let img = encode_with_ladder(1366, 768, rgb, MAX_IMAGE_BYTES, 0).unwrap();
        assert_eq!((img.width, img.height), (1366, 768));
        assert_eq!(&img.jpeg_bytes[0..2], &[0xFF, 0xD8]);
        assert!(img.jpeg_bytes.len() <= MAX_IMAGE_BYTES);

        // Force step-down with a tiny budget on a 4K image.
        let rgb_4k = solid_rgb(3840, 2160, [20, 20, 20]);
        let stepped = encode_with_ladder(3840, 2160, rgb_4k, 1, 0).unwrap();
        assert_eq!(stepped.ladder_step, RESIZE_LADDER.len() - 1);
        assert_eq!((stepped.width, stepped.height), (1280, 720));
    }

    #[test]
    fn reencode_smaller_advances_ladder_and_stays_valid_jpeg() {
        let rgb = solid_rgb(2400, 1350, [100, 150, 200]);
        let initial = encode_with_ladder(2400, 1350, rgb, MAX_IMAGE_BYTES, 0).unwrap();
        let smaller = reencode_jpeg_smaller(&initial.jpeg_bytes, initial.ladder_step).unwrap();
        assert!(smaller.ladder_step > initial.ladder_step);
        assert_eq!(&smaller.jpeg_bytes[0..2], &[0xFF, 0xD8]);
        assert!(smaller.width <= 1920);
    }
}
