// Hide the console window in release builds (keep it in debug builds so logs are visible).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! tally: private on-screen meeting copilot overlay.
//! Phase 1F: structured privacy-safe logging (in-memory ring + rolling daily file) and Logs tab.
//!
//! Limitation (Phase 1): Until Phase 4, capture keeps running in memory while Meeting mode is OFF;
//! Panic does not wipe the real audio buffer.

mod audio;
#[allow(dead_code)] // wired into UI & live chain in 2F–2H
mod capabilities;
mod defaults;
mod diag;
mod errors;
mod hit_test;
mod hotkeys;
#[allow(dead_code)] // wired into UI & live chain in 2F–2H
mod key_pool;
mod log;
mod operation;
mod overlay;
mod panic;
mod pipeline;
#[allow(dead_code)] // wired into UI & live chain in 2F–2H
mod providers;
mod settings_store;
mod status;

use diag::{lock, Shared};
use hit_test::Rect;
use hotkeys::{HotkeyAction, HotkeyState};
use log::{LogEntry, LogRing, RingLayer};
use operation::OperationController;
use overlay::TauriSink;
use serde::Serialize;
use settings_store::{AudioSettings, DisplaySettings, Settings, SettingsState};
use status::StatusPayload;
use std::sync::Arc;
use tauri::{Emitter, Manager, WindowEvent};
use tracing_subscriber::prelude::*;
use tracing_subscriber::EnvFilter;

const PHASE1_LIMITATION: &str =
    "Until Phase 4, capture keeps running in memory while Meeting mode is OFF; Panic does not wipe the real audio buffer.";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OverlayConfig {
    debug_diag: bool,
    status: StatusPayload,
    display: DisplaySettings,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HotkeyEntry {
    id: &'static str,
    label: &'static str,
    combo: String,
    default_combo: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SettingsResponse {
    settings: Settings,
    actions: Vec<HotkeyEntry>,
    version: &'static str,
    protection_affinity: u32,
    limitation: &'static str,
}

fn build_settings_response(app: &tauri::AppHandle) -> SettingsResponse {
    let s_state = app.state::<Arc<SettingsState>>();
    let hk_state = app.state::<Arc<HotkeyState>>();
    let settings = lock(&s_state.settings).clone();
    let bindings = lock(&hk_state.bindings);
    let actions = HotkeyAction::ALL
        .into_iter()
        .map(|a| HotkeyEntry {
            id: a.id(),
            label: a.label(),
            combo: bindings
                .get(&a)
                .cloned()
                .unwrap_or_else(|| a.default_combo().to_string()),
            default_combo: a.default_combo(),
        })
        .collect();
    SettingsResponse {
        settings,
        actions,
        version: env!("CARGO_PKG_VERSION"),
        protection_affinity: overlay::settings_protection_affinity(app),
        limitation: PHASE1_LIMITATION,
    }
}

#[tauri::command]
fn set_interactive_rects(state: tauri::State<'_, Arc<Shared>>, rects: Vec<Rect>) {
    *lock(&state.rects) = rects;
}

#[tauri::command]
fn get_overlay_config(
    controller: tauri::State<'_, Arc<OperationController>>,
    settings_state: tauri::State<'_, Arc<SettingsState>>,
) -> OverlayConfig {
    let display = lock(&settings_state.settings).display.clone();
    OverlayConfig {
        debug_diag: overlay::debug_diag_enabled(),
        status: controller.status(),
        display,
    }
}

#[tauri::command]
fn get_settings(app: tauri::AppHandle) -> SettingsResponse {
    build_settings_response(&app)
}

#[tauri::command]
fn update_display_settings(
    app: tauri::AppHandle,
    settings_state: tauri::State<'_, Arc<SettingsState>>,
    mut display: DisplaySettings,
) -> Result<DisplaySettings, String> {
    display.clamp();
    let saved = {
        let mut s = lock(&settings_state.settings);
        s.display = display.clone();
        s.clone()
    };
    settings_store::save_to(&settings_state.path, &saved)?;
    let _ = app.emit("display_changed", &display);
    Ok(display)
}

#[tauri::command]
fn reset_display_settings(
    app: tauri::AppHandle,
    settings_state: tauri::State<'_, Arc<SettingsState>>,
) -> Result<DisplaySettings, String> {
    update_display_settings(app, settings_state, DisplaySettings::default())
}

#[tauri::command]
fn reset_overlay_position(app: tauri::AppHandle) {
    overlay::reset_overlay_position(&app);
}

#[tauri::command]
fn update_audio_settings(
    settings_state: tauri::State<'_, Arc<SettingsState>>,
    mut audio: AudioSettings,
) -> Result<AudioSettings, String> {
    audio.clamp();
    let saved = {
        let mut s = lock(&settings_state.settings);
        s.audio = audio.clone();
        s.clone()
    };
    settings_store::save_to(&settings_state.path, &saved)?;
    Ok(audio)
}

#[tauri::command]
fn reset_audio_settings(
    settings_state: tauri::State<'_, Arc<SettingsState>>,
) -> Result<AudioSettings, String> {
    update_audio_settings(settings_state, AudioSettings::default())
}

#[tauri::command]
fn rebind_hotkey(
    app: tauri::AppHandle,
    action_id: String,
    combo: String,
) -> Result<SettingsResponse, String> {
    let action =
        HotkeyAction::from_id(&action_id).ok_or_else(|| "Unknown hotkey action.".to_string())?;
    hotkeys::rebind_action(&app, action, &combo)?;
    Ok(build_settings_response(&app))
}

#[tauri::command]
fn reset_hotkey(app: tauri::AppHandle, action_id: String) -> Result<SettingsResponse, String> {
    let action =
        HotkeyAction::from_id(&action_id).ok_or_else(|| "Unknown hotkey action.".to_string())?;
    hotkeys::rebind_action(&app, action, action.default_combo())?;
    Ok(build_settings_response(&app))
}

#[tauri::command]
fn reset_all_hotkeys(app: tauri::AppHandle) -> Result<SettingsResponse, String> {
    hotkeys::reset_all_to_defaults(&app)?;
    Ok(build_settings_response(&app))
}

#[tauri::command]
fn get_logs(ring: tauri::State<'_, Arc<LogRing>>, level: String) -> Vec<LogEntry> {
    ring.entries(&level)
}

#[tauri::command]
fn clear_logs(ring: tauri::State<'_, Arc<LogRing>>) {
    ring.clear();
}

#[tauri::command]
fn hide_settings(app: tauri::AppHandle) {
    overlay::hide_settings_window(&app);
}

#[tauri::command]
fn quit_app(app: tauri::AppHandle) {
    app.exit(0);
}

fn init_logging(
    ring: Arc<LogRing>,
    log_dir: Option<std::path::PathBuf>,
) -> Option<tracing_appender::non_blocking::WorkerGuard> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let (file_layer, guard) = match log_dir.and_then(|d| log::init_file_appender(&d).ok()) {
        Some((non_blocking, guard)) => {
            let layer = tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(non_blocking);
            (Some(layer), Some(guard))
        }
        None => (None, None),
    };
    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(tracing_subscriber::fmt::layer())
        .with(RingLayer::new(ring))
        .with(file_layer)
        .try_init();
    guard
}

fn main() {
    let log_ring = Arc::new(LogRing::default());
    let log_dir = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .map(|p| p.join("dev.tally.overlay").join("logs"));
    let _log_guard = init_logging(Arc::clone(&log_ring), log_dir);

    let shared = Arc::new(Shared::default());
    let hotkey_state = Arc::new(HotkeyState::default());
    let for_setup = Arc::clone(&shared);
    let hk_for_setup = Arc::clone(&hotkey_state);
    let ring_for_setup = Arc::clone(&log_ring);

    let result = tauri::Builder::default()
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(hotkeys::on_shortcut_event)
                .build(),
        )
        .manage(shared)
        .manage(hotkey_state)
        .manage(log_ring)
        .on_window_event(|window, event| {
            // Closing Settings with its title-bar x hides it instead of quitting tally.
            if window.label() == overlay::SETTINGS_LABEL {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            set_interactive_rects,
            get_overlay_config,
            get_settings,
            update_display_settings,
            reset_display_settings,
            reset_overlay_position,
            update_audio_settings,
            reset_audio_settings,
            rebind_hotkey,
            reset_hotkey,
            reset_all_hotkeys,
            get_logs,
            clear_logs,
            hide_settings,
            quit_app
        ])
        .setup(move |app| {
            ring_for_setup.attach_app(app.handle().clone());

            let config_dir = app
                .path()
                .app_config_dir()
                .unwrap_or_else(|_| std::env::current_dir().unwrap_or_default());
            let settings_state = Arc::new(SettingsState::load(config_dir.join("settings.json")));
            {
                let saved_hotkeys = lock(&settings_state.settings).hotkey_map();
                *lock(&hk_for_setup.bindings) = saved_hotkeys;
            }
            app.manage(settings_state);

            if let Some(settings_win) = app.get_webview_window(overlay::SETTINGS_LABEL) {
                let _ = overlay::harden_settings_window(&settings_win);
            }

            let sink = Arc::new(TauriSink::new(app.handle().clone(), Arc::clone(&for_setup)));
            let rt = tauri::async_runtime::handle().inner().clone();
            let controller = Arc::new(OperationController::new(sink, rt));
            app.manage(Arc::clone(&controller));
            overlay::start(
                app.handle().clone(),
                Arc::clone(&for_setup),
                Arc::clone(&controller),
            )?;
            hotkeys::register_all(app.handle(), &controller);
            Ok(())
        })
        .run(tauri::generate_context!());

    if let Err(e) = result {
        tracing::error!("tally stopped with an error: {e}");
        std::process::exit(1);
    }
}
