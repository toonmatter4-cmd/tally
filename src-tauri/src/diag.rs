//! State shared between the overlay, the hit-test loop and the audio thread, plus the diagnostics
//! payload that the overlay shows. Phase 0 only: it exists so every claim can be checked on screen.

use crate::hit_test::Rect;
use serde::Serialize;
use std::sync::{Mutex, MutexGuard};

/// Locks a mutex and keeps going even if another thread panicked while holding it.
pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct HitDiag {
    pub running: bool,
    pub heartbeat: u64,
    /// True while the window is click-through (ignoring the mouse).
    pub ignoring: bool,
    pub toggles: u64,
    pub rect_count: usize,
    pub rects: Vec<Rect>,
    pub see_through_gap: bool,
    pub cursor_rel: Option<(f64, f64)>,
    pub avg_tick_ms: f64,
    pub max_tick_ms: f64,
    pub errors: u64,
    pub restarts: u64,
    pub last_error: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct OverlayDiag {
    /// True when Windows reports "exclude from capture" for the window.
    pub protected: bool,
    /// Raw display-affinity value (17 = exclude from capture, 1 = black box, 0 = none).
    pub affinity: u32,
    pub affinity_forced: bool,
    pub no_activate: bool,
    pub tool_window: bool,
    pub ex_transparent: bool,
    pub ex_layered: bool,
    pub outer_size: [u32; 2],
    pub scale_factor: f64,
    pub focused: bool,
    pub style_error: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct AudioDiag {
    pub state: String,
    pub device_name: String,
    pub device_id: String,
    pub format: String,
    /// Smoothed level, 0..1 on a dB scale.
    pub level: f32,
    pub buffer_seconds: f32,
    pub buffer_capacity_seconds: f32,
    pub packets: u64,
    pub frames_in: u64,
    pub samples_out: u64,
    pub silence_inserted_ms: u64,
    pub ms_since_data: u64,
    pub device_changes: u32,
    pub recoveries: u32,
    pub restarts: u32,
    pub last_error: String,
    #[serde(skip)]
    #[cfg_attr(not(windows), allow(dead_code))]
    pub recovery_pending: bool,
}

impl Default for AudioDiag {
    fn default() -> Self {
        Self {
            state: "not started".to_string(),
            device_name: String::new(),
            device_id: String::new(),
            format: String::new(),
            level: 0.0,
            buffer_seconds: 0.0,
            buffer_capacity_seconds: 0.0,
            packets: 0,
            frames_in: 0,
            samples_out: 0,
            silence_inserted_ms: 0,
            ms_since_data: 0,
            device_changes: 0,
            recoveries: 0,
            restarts: 0,
            last_error: String::new(),
            recovery_pending: false,
        }
    }
}

#[derive(Default)]
pub struct Shared {
    pub rects: Mutex<Vec<Rect>>,
    pub hit: Mutex<HitDiag>,
    pub overlay: Mutex<OverlayDiag>,
    pub audio: Mutex<AudioDiag>,
}

#[derive(Clone, Debug, Serialize)]
pub struct DiagPayload {
    pub hit: HitDiag,
    pub overlay: OverlayDiag,
    pub audio: AudioDiag,
}

impl Shared {
    pub fn snapshot(&self) -> DiagPayload {
        DiagPayload {
            hit: lock(&self.hit).clone(),
            overlay: lock(&self.overlay).clone(),
            audio: lock(&self.audio).clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_serializes_and_hides_internal_flag() {
        let shared = Shared::default();
        lock(&shared.audio).recovery_pending = true;
        let json = serde_json::to_string(&shared.snapshot()).unwrap_or_default();
        assert!(json.contains("\"state\":\"not started\""));
        assert!(!json.contains("recovery_pending"));
    }

    #[test]
    fn lock_survives_poisoning() {
        let m = std::sync::Arc::new(Mutex::new(1));
        let m2 = m.clone();
        let _ = std::thread::spawn(move || {
            let _g = m2.lock().unwrap();
            panic!("poison it");
        })
        .join();
        assert_eq!(*lock(&m), 1);
    }
}
