// Hide the console window in release builds (keep it in debug builds so logs are visible).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! tally: private on-screen meeting copilot overlay.
//! Phase 1C: global hotkeys, validation, conflict handling, fake Listen/See/Retry/Cancel.
//!
//! Limitation (Phase 1): Until Phase 4, capture keeps running in memory while Meeting mode is OFF;
//! Panic does not wipe the buffer.

// Phase 1 dead-code checklist (remaining `#[allow(dead_code)]` attributes):
// - status.rs / operation.rs / defaults.rs (display, profiles) / pipeline.rs: removed in 1B–1D
// - defaults.rs (buffer limits): removed in 1E (Settings Audio tab)
// - defaults.rs (step timeouts) / errors.rs (provider variants): removed in Phase 2
// Audit all remaining `#[allow(dead_code)]` at the end of Phase 1 (sub-step 1F).
mod audio;
mod defaults;
mod diag;
mod errors;
mod hit_test;
mod hotkeys;
mod operation;
mod overlay;
mod pipeline;
mod status;

use diag::{lock, Shared};
use hit_test::Rect;
use hotkeys::HotkeyState;
use operation::OperationController;
use overlay::TauriSink;
use serde::Serialize;
use status::StatusPayload;
use std::sync::Arc;
use tauri::Manager;
use tracing_subscriber::EnvFilter;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OverlayConfig {
    debug_diag: bool,
    status: StatusPayload,
}

/// The page reports where its interactive elements are (physical pixels, relative to the window).
#[tauri::command]
fn set_interactive_rects(state: tauri::State<'_, Arc<Shared>>, rects: Vec<Rect>) {
    *lock(&state.rects) = rects;
}

/// Returns initial overlay configuration and the current Rust-owned status.
#[tauri::command]
fn get_overlay_config(controller: tauri::State<'_, Arc<OperationController>>) -> OverlayConfig {
    OverlayConfig {
        debug_diag: overlay::debug_diag_enabled(),
        status: controller.status(),
    }
}

/// The overlay's quit button (safety exit if hotkeys fail).
#[tauri::command]
fn quit_app(app: tauri::AppHandle) {
    app.exit(0);
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let shared = Arc::new(Shared::default());
    let hotkey_state = Arc::new(HotkeyState::default());
    let for_setup = Arc::clone(&shared);

    let result = tauri::Builder::default()
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(hotkeys::on_shortcut_event)
                .build(),
        )
        .manage(shared)
        .manage(hotkey_state)
        .invoke_handler(tauri::generate_handler![
            set_interactive_rects,
            get_overlay_config,
            quit_app
        ])
        .setup(move |app| {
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
