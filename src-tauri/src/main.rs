// Hide the console window in release builds (keep it in debug builds so logs are visible).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! tally: private on-screen meeting copilot overlay.
//! Phase 1B: production overlay, status events, debug diag switch (`TALLY_DEBUG_DIAG=1`).
//!
//! Limitation (Phase 1): Until Phase 4, capture keeps running in memory while Meeting mode is OFF;
//! Panic does not wipe the buffer.

// Phase 1 dead-code checklist (remaining `#[allow(dead_code)]` attributes):
// - status.rs / operation.rs / defaults.rs (display, profiles) / pipeline.rs: removed in 1B–1D
// - defaults.rs (hotkeys) / errors.rs (HotkeyConflict): removed in 1C
// - defaults.rs (buffer limits): removed in 1E (Settings Audio tab)
// - defaults.rs (step timeouts) / errors.rs (provider variants): removed in Phase 2
// Audit all remaining `#[allow(dead_code)]` at the end of Phase 1 (sub-step 1F).
mod audio;
mod defaults;
mod diag;
mod errors;
mod hit_test;
mod operation;
mod overlay;
mod pipeline;
mod status;

use diag::{lock, Shared};
use hit_test::Rect;
use operation::OperationController;
use overlay::TauriSink;
use serde::Serialize;
use status::StatusPayload;
use std::sync::Arc;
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

/// TEMPORARY (1B only; replaced by Ctrl+Alt+M in 1C): toggles the logical Meeting mode gate.
/// Refuses to run unless `TALLY_DEBUG_DIAG=1` is set.
#[tauri::command]
fn debug_toggle_meeting(
    controller: tauri::State<'_, Arc<OperationController>>,
) -> Result<(), String> {
    if !overlay::debug_diag_enabled() {
        return Err("available only with TALLY_DEBUG_DIAG=1".to_string());
    }
    let _ = controller.toggle_meeting_mode();
    Ok(())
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
    let for_setup = Arc::clone(&shared);

    let result = tauri::Builder::default()
        .manage(shared)
        .invoke_handler(tauri::generate_handler![
            set_interactive_rects,
            get_overlay_config,
            debug_toggle_meeting,
            quit_app
        ])
        .setup(move |app| {
            let sink = Arc::new(TauriSink::new(app.handle().clone(), Arc::clone(&for_setup)));
            let rt = tauri::async_runtime::handle().inner().clone();
            let controller = Arc::new(OperationController::new(sink, rt));
            use tauri::Manager;
            app.manage(Arc::clone(&controller));
            overlay::start(app.handle().clone(), Arc::clone(&for_setup), controller)?;
            Ok(())
        })
        .run(tauri::generate_context!());

    if let Err(e) = result {
        tracing::error!("tally stopped with an error: {e}");
        std::process::exit(1);
    }
}
