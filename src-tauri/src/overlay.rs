//! Overlay window: protection flags, style read-back, supervised click-through loop,
//! `reset_overlay_state()`, sleep/wake detection, `TauriSink` for `OperationController`, and
//! optional debug diagnostics enabled only when `TALLY_DEBUG_DIAG=1`.

use crate::audio::loopback::{detect_sleep_wake, now_wall_ms, AudioControl};
use crate::diag::{lock, Shared};
use crate::hit_test::{decide_interactive, has_see_through_gap};
use crate::operation::OperationController;
use crate::status::{
    AnswerDeltaEvent, AnswerDoneEvent, HeardEvent, MeetingState, StatusPayload, StatusSink,
};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, WebviewWindow};

const LABEL: &str = "overlay";
pub const SETTINGS_LABEL: &str = "settings";
/// How often the click-through loop runs (about 40 times a second).
const TICK: Duration = Duration::from_millis(25);
/// How often the lightweight audio level / buffer event is sent while Meeting mode is on.
const LEVEL_EVERY: Duration = Duration::from_millis(100);
const DIAG_EVERY: Duration = Duration::from_millis(200);
const LOG_EVERY: Duration = Duration::from_secs(5);
const MARGIN_PX: i32 = 24;

/// The affinity value Windows uses for "exclude from capture".
const AFFINITY_EXCLUDE_FROM_CAPTURE: u32 = 17;

/// True when `TALLY_DEBUG_DIAG=1` is set in the environment.
pub fn debug_diag_enabled() -> bool {
    std::env::var("TALLY_DEBUG_DIAG").as_deref() == Ok("1")
}

/// Event sink backed by Tauri events targeting the overlay window.
pub struct TauriSink {
    app: AppHandle,
    shared: Arc<Shared>,
}

impl TauriSink {
    pub fn new(app: AppHandle, shared: Arc<Shared>) -> Self {
        Self { app, shared }
    }
}

impl StatusSink for TauriSink {
    fn emit_status(&self, status: StatusPayload) {
        let _ = self.app.emit("status", status);
    }

    fn emit_heard(&self, event: HeardEvent) {
        let _ = self.app.emit("heard", event);
    }

    fn emit_answer_delta(&self, event: AnswerDeltaEvent) {
        let _ = self.app.emit("answer_delta", event);
    }

    fn emit_answer_done(&self, event: AnswerDoneEvent) {
        let _ = self.app.emit("answer_done", event);
    }

    fn emit_clear(&self, epoch: u64) {
        let _ = self.app.emit("clear", epoch);
    }

    fn set_overlay_visible(&self, visible: bool) {
        if let Some(window) = self.app.get_webview_window(LABEL) {
            if visible {
                let _ = window.show();
                reset_overlay_state(&window, &self.shared);
                apply_flags(&window, &self.shared);
            } else {
                reset_overlay_state(&window, &self.shared);
                let _ = window.hide();
            }
        }
    }
}

pub fn start(
    app: AppHandle,
    shared: Arc<Shared>,
    controller: Arc<OperationController>,
    audio_ctrl: Arc<AudioControl>,
) -> Result<(), String> {
    let window = app
        .get_webview_window(LABEL)
        .ok_or_else(|| "overlay window not found".to_string())?;
    apply_flags(&window, &shared);
    reset_overlay_state(&window, &shared);
    place_top_right(&window);
    spawn_hit_test(window.clone(), Arc::clone(&shared), Arc::clone(&controller));
    crate::audio::loopback::spawn(Arc::clone(&shared), Arc::clone(&audio_ctrl));
    spawn_status_bridge(app, window, shared, controller, audio_ctrl);
    Ok(())
}

/// Resets click-through back to the default clickable state. Called at app start and on every
/// overlay show/hide (spec section 3). Sleep/wake detection is deferred to Phase 4.
pub fn reset_overlay_state(window: &WebviewWindow, shared: &Shared) {
    if let Err(e) = window.set_ignore_cursor_events(false) {
        record_error(shared, format!("reset ignore_cursor_events: {e}"));
    } else {
        win32::reapply_tool_window(window);
    }
    let mut h = lock(&shared.hit);
    h.ignoring = false;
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

pub fn reset_overlay_position(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(LABEL) {
        place_top_right(&window);
    }
}

/// Applies capture protection (`WDA_EXCLUDEFROMCAPTURE`) and `WS_EX_TOOLWINDOW` to the Settings
/// window while keeping it **focusable** (clears `WS_EX_NOACTIVATE`) and **not click-through**.
pub fn harden_settings_window(window: &WebviewWindow) -> u32 {
    let _ = window.set_content_protected(true);
    let _ = window.set_focusable(true);
    let _ = window.set_skip_taskbar(true);
    let _ = window.set_ignore_cursor_events(false);
    win32::harden_focusable_tool_window(window)
}

pub fn toggle_settings_window(app: &AppHandle) {
    let Some(window) = app.get_webview_window(SETTINGS_LABEL) else {
        return;
    };
    if window.is_visible().unwrap_or(false) {
        let _ = window.hide();
    } else {
        let _ = harden_settings_window(&window);
        let _ = window.show();
        let _ = window.set_focus();
    }
}

pub fn hide_settings_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(SETTINGS_LABEL) {
        let _ = window.hide();
    }
}

pub fn settings_protection_affinity(app: &AppHandle) -> u32 {
    app.get_webview_window(SETTINGS_LABEL)
        .and_then(|w| win32::read_style(&w).ok().map(|s| s.affinity))
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------------------------
// Supervised click-through loop
// ---------------------------------------------------------------------------------------------

fn spawn_hit_test(
    window: WebviewWindow,
    shared: Arc<Shared>,
    controller: Arc<OperationController>,
) {
    let for_thread = Arc::clone(&shared);
    let builder = thread::Builder::new().name("tally-hit-test".to_string());
    let spawned = builder.spawn(move || loop {
        let outcome = catch_unwind(AssertUnwindSafe(|| hit_loop(&window, &for_thread)));
        // hit_loop never returns normally, so reaching here means it panicked or stopped.
        let _ = outcome;
        reset_overlay_state(&window, &for_thread);
        {
            let mut h = lock(&for_thread.hit);
            h.running = false;
            h.restarts += 1;
            h.ignoring = false;
            h.last_error = "hit-test loop stopped; restarted".to_string();
        }
        tracing::error!("hit-test loop stopped unexpectedly; restarted");
        controller.report_system_message("Click-through loop restarted.".to_string());
        thread::sleep(Duration::from_millis(500));
    });
    if let Err(e) = spawned {
        tracing::error!("could not start the hit-test thread: {e}");
        let mut h = lock(&shared.hit);
        h.running = false;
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
                    win32::reapply_tool_window(window);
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
// Status / level bridge + optional debug diagnostics
// ---------------------------------------------------------------------------------------------

fn spawn_status_bridge(
    app: AppHandle,
    window: WebviewWindow,
    shared: Arc<Shared>,
    controller: Arc<OperationController>,
    audio_ctrl: Arc<AudioControl>,
) {
    let diag_on = debug_diag_enabled();
    let builder = thread::Builder::new().name("tally-status".to_string());
    let spawned = builder.spawn(move || {
        let mono_start = Instant::now();
        let mut prev_wall = now_wall_ms();
        let mut prev_mono = 0u64;
        let mut last_diag = Instant::now();
        let mut last_log = Instant::now();
        let mut last_meeting_sent = controller.status().meeting;
        loop {
            thread::sleep(LEVEL_EVERY);
            let now_wall = now_wall_ms();
            let now_mono = mono_start.elapsed().as_millis() as u64;
            if detect_sleep_wake(prev_wall, prev_mono, now_wall, now_mono) {
                tracing::info!(
                    action = "sleep_wake_detected",
                    "system wake detected; reconnecting audio and resetting overlay"
                );
                audio_ctrl.request_reconnect();
                reset_overlay_state(&window, &shared);
            }
            prev_wall = now_wall;
            prev_mono = now_mono;

            let current = controller.status().meeting;
            if current != MeetingState::Off {
                let (audio_state, level, buffer_sec) = {
                    let a = lock(&shared.audio);
                    (a.state.clone(), a.level, a.buffer_seconds.round() as u32)
                };
                let next_meeting = match audio_state.as_str() {
                    "capturing" => MeetingState::Buffering,
                    "off" | "starting" | "recovering" => MeetingState::Starting,
                    _ => MeetingState::DeviceLost,
                };
                if next_meeting != last_meeting_sent {
                    last_meeting_sent = next_meeting;
                    controller.set_meeting_state(next_meeting, buffer_sec, level);
                    if next_meeting == MeetingState::DeviceLost {
                        controller.report_system_message(
                            crate::errors::TallyError::AudioDeviceLost.user_message(),
                        );
                    }
                } else {
                    let _ = app.emit(
                        "level",
                        serde_json::json!({
                            "meeting": next_meeting,
                            "bufferSec": buffer_sec,
                            "level": level,
                        }),
                    );
                }
            } else {
                last_meeting_sent = MeetingState::Off;
            }

            if diag_on && last_diag.elapsed() >= DIAG_EVERY {
                last_diag = Instant::now();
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
        }
    });
    if let Err(e) = spawned {
        tracing::error!("could not start the status bridge thread: {e}");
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

    /// For the Settings window: sets `WS_EX_TOOLWINDOW` and `WDA_EXCLUDEFROMCAPTURE`, while
    /// explicitly clearing `WS_EX_NOACTIVATE` and `WS_EX_TRANSPARENT` so keyboard input works.
    pub fn harden_focusable_tool_window(window: &WebviewWindow) -> u32 {
        let Ok(hwnd) = window.hwnd() else {
            return 0;
        };
        let mut affinity = 0u32;
        // SAFETY: `hwnd` is a live window handle owned by this process.
        unsafe {
            let current = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let wanted = (current | WS_EX_TOOLWINDOW.0 as isize)
                & !(WS_EX_NOACTIVATE.0 as isize | WS_EX_TRANSPARENT.0 as isize);
            if wanted != current {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, wanted);
            }
            if GetWindowDisplayAffinity(hwnd, &mut affinity).is_ok()
                && affinity != WDA_EXCLUDEFROMCAPTURE.0
                && SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE).is_ok()
            {
                affinity = WDA_EXCLUDEFROMCAPTURE.0;
            }
        }
        affinity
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

    pub fn harden_focusable_tool_window(_window: &WebviewWindow) -> u32 {
        0
    }

    pub fn read_style(_window: &WebviewWindow) -> Result<StyleReport, String> {
        Err("window styles are only read on Windows".to_string())
    }
}
