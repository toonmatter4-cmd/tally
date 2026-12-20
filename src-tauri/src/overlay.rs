//! Overlay window (Phase 0 spike): protection flags, style read-back, the click-through loop and
//! the diagnostics events that the overlay page displays.

use crate::diag::{lock, Shared};
use crate::hit_test::{decide_interactive, has_see_through_gap};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, WebviewWindow};

const LABEL: &str = "overlay";
/// How often the click-through loop runs (about 40 times a second).
const TICK: Duration = Duration::from_millis(25);
const DIAG_EVERY: Duration = Duration::from_millis(200);
const LOG_EVERY: Duration = Duration::from_secs(5);
const MARGIN_PX: i32 = 24;

/// The affinity value Windows uses for "exclude from capture".
const AFFINITY_EXCLUDE_FROM_CAPTURE: u32 = 17;

pub fn start(app: AppHandle, shared: Arc<Shared>) -> Result<(), String> {
    let window = app
        .get_webview_window(LABEL)
        .ok_or_else(|| "overlay window not found".to_string())?;
    apply_flags(&window, &shared);
    place_top_right(&window);
    spawn_hit_test(window.clone(), Arc::clone(&shared));
    crate::audio::loopback::spawn(Arc::clone(&shared));
    spawn_diag_emitter(app, window, shared);
    Ok(())
}

fn es<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

/// Applies every protection flag, then reads the real window state back for the diagnostics.
fn apply_flags(window: &WebviewWindow, shared: &Shared) {
    let mut errors: Vec<String> = Vec::new();
    let mut note = |what: &str, r: tauri::Result<()>| {
        if let Err(e) = r {
            errors.push(format!("{what}: {e}"));
        }
    };
    note("content protection", window.set_content_protected(true));
    note("non-focusable", window.set_focusable(false));
    note("skip taskbar", window.set_skip_taskbar(true));
    note("always on top", window.set_always_on_top(true));
    // Start interactive; the hit-test loop takes over from here.
    note("accept mouse", window.set_ignore_cursor_events(false));

    let forced = win32::harden(window, &mut errors);
    {
        let mut d = lock(&shared.overlay);
        d.affinity_forced = forced;
        d.style_error = errors.join("; ");
    }
    refresh_overlay_diag(window, shared);
}

fn refresh_overlay_diag(window: &WebviewWindow, shared: &Shared) {
    let focused = window.is_focused().unwrap_or(false);
    let outer_size = window
        .outer_size()
        .map(|s| [s.width, s.height])
        .unwrap_or([0, 0]);
    let scale_factor = window.scale_factor().unwrap_or(1.0);
    let style = win32::read_style(window);
    let mut d = lock(&shared.overlay);
    d.focused = focused;
    d.outer_size = outer_size;
    d.scale_factor = scale_factor;
    match style {
        Ok(s) => {
            d.affinity = s.affinity;
            d.protected = s.affinity == AFFINITY_EXCLUDE_FROM_CAPTURE;
            d.no_activate = s.no_activate;
            d.tool_window = s.tool_window;
            d.ex_transparent = s.ex_transparent;
            d.ex_layered = s.ex_layered;
        }
        Err(e) => {
            if d.style_error.is_empty() {
                d.style_error = e;
            }
        }
    }
}

fn place_top_right(window: &WebviewWindow) {
    let Ok(Some(monitor)) = window.primary_monitor() else {
        return;
    };
    let Ok(size) = window.outer_size() else {
        return;
    };
    let area = monitor.size();
    let origin = monitor.position();
    let width = i32::try_from(area.width).unwrap_or(i32::MAX);
    let own = i32::try_from(size.width).unwrap_or(0);
    let x = origin.x + width - own - MARGIN_PX;
    let y = origin.y + MARGIN_PX;
    let _ = window.set_position(PhysicalPosition::new(x, y));
}

// ---------------------------------------------------------------------------------------------
// Click-through loop
// ---------------------------------------------------------------------------------------------

fn spawn_hit_test(window: WebviewWindow, shared: Arc<Shared>) {
    let for_thread = Arc::clone(&shared);
    let builder = thread::Builder::new().name("tally-hit-test".to_string());
    let spawned = builder.spawn(move || loop {
        let outcome = catch_unwind(AssertUnwindSafe(|| hit_loop(&window, &for_thread)));
        // hit_loop never returns normally, so getting here means it panicked. Fail safe: make the
        // overlay clickable again, count the restart and start over.
        let _ = outcome;
        let _ = window.set_ignore_cursor_events(false);
        {
            let mut h = lock(&for_thread.hit);
            h.restarts += 1;
            h.ignoring = false;
            h.last_error = "hit-test loop panicked; restarted".to_string();
        }
        thread::sleep(Duration::from_millis(500));
    });
    if let Err(e) = spawned {
        tracing::error!("could not start the hit-test thread: {e}");
        let mut h = lock(&shared.hit);
        h.last_error = format!("could not start: {e}");
    }
}

fn hit_loop(window: &WebviewWindow, shared: &Shared) {
    let mut interactive = true;
    {
        let mut h = lock(&shared.hit);
        h.running = true;
        h.ignoring = false;
    }
    let mut avg_ms = 0.0f64;
    let mut max_ms = 0.0f64;
    loop {
        let started = Instant::now();
        match tick(window, shared, interactive) {
            Ok(want_interactive) => {
                if want_interactive != interactive {
                    match window.set_ignore_cursor_events(!want_interactive) {
                        Ok(()) => {
                            interactive = want_interactive;
                            win32::reapply_tool_window(window);
                            lock(&shared.hit).toggles += 1;
                        }
                        Err(e) => record_error(shared, format!("set_ignore_cursor_events: {e}")),
                    }
                }
            }
            Err(e) => {
                // Fail-safe: never stay stuck in click-through when something goes wrong.
                if !interactive && window.set_ignore_cursor_events(false).is_ok() {
                    interactive = true;
                }
                record_error(shared, e);
            }
        }
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        avg_ms = avg_ms * 0.95 + ms * 0.05;
        max_ms = (max_ms * 0.999).max(ms);
        {
            let rects = lock(&shared.rects).clone();
            let [win_w, win_h] = lock(&shared.overlay).outer_size;
            let gap = has_see_through_gap(&rects, f64::from(win_w), f64::from(win_h));
            let mut h = lock(&shared.hit);
            h.heartbeat += 1;
            h.ignoring = !interactive;
            h.avg_tick_ms = avg_ms;
            h.max_tick_ms = max_ms;
            h.rect_count = rects.len();
            h.rects = rects;
            h.see_through_gap = gap;
        }
        thread::sleep(TICK.saturating_sub(started.elapsed()));
    }
}

fn tick(window: &WebviewWindow, shared: &Shared, interactive: bool) -> Result<bool, String> {
    let rects = lock(&shared.rects).clone();
    let cursor = window.cursor_position().map_err(es)?;
    let origin = window.inner_position().map_err(es)?;
    let rel = (
        cursor.x - f64::from(origin.x),
        cursor.y - f64::from(origin.y),
    );
    lock(&shared.hit).cursor_rel = Some(rel);
    Ok(decide_interactive(
        &rects,
        rel,
        win32::left_button_down(),
        interactive,
    ))
}

fn record_error(shared: &Shared, message: String) {
    let mut h = lock(&shared.hit);
    h.errors += 1;
    h.last_error = message;
}

// ---------------------------------------------------------------------------------------------
// Diagnostics events
// ---------------------------------------------------------------------------------------------

fn spawn_diag_emitter(app: AppHandle, window: WebviewWindow, shared: Arc<Shared>) {
    let builder = thread::Builder::new().name("tally-diag".to_string());
    let spawned = builder.spawn(move || {
        let mut last_log = Instant::now();
        loop {
            thread::sleep(DIAG_EVERY);
            refresh_overlay_diag(&window, &shared);
            let snapshot = shared.snapshot();
            let _ = app.emit("diag", snapshot.clone());
            if last_log.elapsed() >= LOG_EVERY {
                last_log = Instant::now();
                tracing::info!(
                    "diag {}",
                    serde_json::to_string(&snapshot).unwrap_or_default()
                );
            }
        }
    });
    if let Err(e) = spawned {
        tracing::error!("could not start the diagnostics thread: {e}");
    }
}

// ---------------------------------------------------------------------------------------------
// Windows-only window styles
// ---------------------------------------------------------------------------------------------

#[cfg(windows)]
mod win32 {
    use tauri::WebviewWindow;
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowDisplayAffinity, GetWindowLongPtrW, SetWindowDisplayAffinity, SetWindowLongPtrW,
        GWL_EXSTYLE, WDA_EXCLUDEFROMCAPTURE, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
        WS_EX_TRANSPARENT,
    };

    pub struct StyleReport {
        pub affinity: u32,
        pub no_activate: bool,
        pub tool_window: bool,
        pub ex_transparent: bool,
        pub ex_layered: bool,
    }

    /// True while the left mouse button is held down.
    pub fn left_button_down() -> bool {
        // SAFETY: GetAsyncKeyState has no preconditions; the high bit means "currently down".
        let state = unsafe { GetAsyncKeyState(i32::from(VK_LBUTTON.0)) };
        (state as u16 & 0x8000) != 0
    }

    /// Adds "tool window" (no Alt+Tab entry) and "no activate" (never takes focus), and makes sure
    /// the capture exclusion is the strong kind. Returns true if the exclusion had to be forced.
    pub fn harden(window: &WebviewWindow, errors: &mut Vec<String>) -> bool {
        let hwnd = match window.hwnd() {
            Ok(h) => h,
            Err(e) => {
                errors.push(format!("window handle: {e}"));
                return false;
            }
        };
        let mut forced = false;
        // SAFETY: `hwnd` is a live window handle owned by this process.
        unsafe {
            let current = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let wanted = current | WS_EX_TOOLWINDOW.0 as isize | WS_EX_NOACTIVATE.0 as isize;
            if wanted != current {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, wanted);
            }
            let mut affinity = 0u32;
            if GetWindowDisplayAffinity(hwnd, &mut affinity).is_ok()
                && affinity != WDA_EXCLUDEFROMCAPTURE.0
            {
                match SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) {
                    Ok(()) => forced = true,
                    Err(e) => errors.push(format!("display affinity: {e}")),
                }
            }
        }
        forced
    }

    /// Re-applies `WS_EX_TOOLWINDOW` on the UI thread after `tao`'s `set_ignore_cursor_events`,
    /// because `tao` overwrites `GWL_EXSTYLE` from scratch on every flag toggle.
    pub fn reapply_tool_window(window: &WebviewWindow) {
        let w = window.clone();
        let _ = window.run_on_main_thread(move || {
            let Ok(hwnd) = w.hwnd() else {
                return;
            };
            // SAFETY: `hwnd` is a live window handle owned by this process.
            unsafe {
                let current = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
                let wanted = current | WS_EX_TOOLWINDOW.0 as isize | WS_EX_NOACTIVATE.0 as isize;
                if wanted != current {
                    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, wanted);
                }
            }
        });
    }

    pub fn read_style(window: &WebviewWindow) -> Result<StyleReport, String> {
        let hwnd = window.hwnd().map_err(|e| e.to_string())?;
        let mut affinity = 0u32;
        // SAFETY: `hwnd` is a live window handle owned by this process.
        let ex_style = unsafe {
            GetWindowDisplayAffinity(hwnd, &mut affinity).map_err(|e| e.to_string())?;
            GetWindowLongPtrW(hwnd, GWL_EXSTYLE)
        };
        Ok(StyleReport {
            affinity,
            no_activate: ex_style & WS_EX_NOACTIVATE.0 as isize != 0,
            tool_window: ex_style & WS_EX_TOOLWINDOW.0 as isize != 0,
            ex_transparent: ex_style & WS_EX_TRANSPARENT.0 as isize != 0,
            ex_layered: ex_style & WS_EX_LAYERED.0 as isize != 0,
        })
    }
}

#[cfg(not(windows))]
mod win32 {
    use tauri::WebviewWindow;

    pub struct StyleReport {
        pub affinity: u32,
        pub no_activate: bool,
        pub tool_window: bool,
        pub ex_transparent: bool,
        pub ex_layered: bool,
    }

    pub fn left_button_down() -> bool {
        false
    }

    pub fn harden(_window: &WebviewWindow, _errors: &mut Vec<String>) -> bool {
        false
    }

    pub fn reapply_tool_window(_window: &WebviewWindow) {}

    pub fn read_style(_window: &WebviewWindow) -> Result<StyleReport, String> {
        Err("window styles are only read on Windows".to_string())
    }
}
