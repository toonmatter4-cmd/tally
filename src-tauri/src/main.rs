// Hide the console window in release builds (keep it in debug builds so logs are visible).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! tally, Phase 0: two risk spikes.
//!
//! (a) A transparent, content-protected, non-focus overlay with automatic click-through.
//! (b) WASAPI loopback capture of system playback with a live level meter.
//!
//! Nothing here calls an AI provider yet.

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
use std::sync::Arc;
use tracing_subscriber::EnvFilter;

/// The page reports where its interactive elements are (physical pixels, relative to the window).
#[tauri::command]
fn set_interactive_rects(state: tauri::State<'_, Arc<Shared>>, rects: Vec<Rect>) {
    *lock(&state.rects) = rects;
}

/// The overlay's quit button.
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
        .invoke_handler(tauri::generate_handler![set_interactive_rects, quit_app])
        .setup(move |app| {
            overlay::start(app.handle().clone(), Arc::clone(&for_setup))?;
            Ok(())
        })
        .run(tauri::generate_context!());

    if let Err(e) = result {
        tracing::error!("tally stopped with an error: {e}");
        std::process::exit(1);
    }
}
