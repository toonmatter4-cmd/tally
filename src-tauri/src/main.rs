// Hide the console window in release builds (keep it in debug builds so logs are visible).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! tally: private on-screen meeting copilot overlay.
//! Phase 1F: structured privacy-safe logging (in-memory ring + rolling daily file) and Logs tab.
//!
//! Limitation (Phase 1): Until Phase 4, capture keeps running in memory while Meeting mode is OFF;
//! Panic does not wipe the real audio buffer.

mod audio;
mod capabilities;
mod capture;
mod check_tab;
mod defaults;
mod diag;
mod errors;
mod hit_test;
mod hotkeys;
mod key_pool;
mod keystore;
mod listen_flow;
mod log;
mod models_ui;
mod operation;
mod overlay;
mod panic;
#[cfg(test)]
mod pipeline;
mod profiles;
mod prompt_builder;
mod providers;
mod see_flow;
mod settings_store;
mod status;
mod update_check;
mod web_routing;

use diag::{lock, Shared};
use hit_test::Rect;
use hotkeys::{HotkeyAction, HotkeyState};
use key_pool::{KeyPool, SlotConfig};
use keystore::{
    mask_key_tail, resolve_slot_key, scrub_secret, validate_slot, KeyStore, SlotHydration,
    WinCredentialStore, REENTER_KEY_MSG,
};
use log::{LogEntry, LogRing, RingLayer};
use models_ui::{ModelsRuntimeState, ModelsStateView, ProbeModelResult};
use operation::OperationController;
use overlay::TauriSink;
use providers::gemini::GeminiAdapter;
use providers::groq::GroqAdapter;
use providers::{CallContext, ProviderError, ProviderId};
use serde::Serialize;
use settings_store::{
    AudioSettings, DisplaySettings, KeySlotMeta, ModelSettings, Settings, SettingsState,
};
use status::StatusPayload;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant as StdInstant};
use tauri::{Emitter, Manager, WindowEvent};
use tokio::time::Instant as TokioInstant;
use tokio_util::sync::CancellationToken;
use tracing_subscriber::prelude::*;
use tracing_subscriber::EnvFilter;

const PHASE1_LIMITATION: &str =
    "Meeting mode OFF stops capture and wipes the buffer; Panic stops capture and wipes the buffer. Open gate: B4 (switching to a different output device) is not yet tested on a second device.";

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

/// Safe view of one key slot sent to the Settings UI. Contains NO raw API key field.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct KeySlotView {
    slot: u8,
    provider: ProviderId,
    enabled: bool,
    base_url: Option<String>,
    has_key: bool,
    key_mismatch: bool,
    key_state: &'static str,
    masked_tail: String,
    health: &'static str,
    notice: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct KeyTestResult {
    slot: u8,
    ok: bool,
    message: String,
    slots: Vec<KeySlotView>,
}

pub(crate) struct KeyRuntimeState {
    pub(crate) store: Arc<dyn KeyStore>,
    pub(crate) pool: Mutex<KeyPool>,
    pub(crate) groq: GroqAdapter,
    pub(crate) gemini: GeminiAdapter,
    pub(crate) store_error: Mutex<Option<String>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SettingsResponse {
    settings: Settings,
    actions: Vec<HotkeyEntry>,
    key_slots: Vec<KeySlotView>,
    keystore_error: Option<String>,
    version: &'static str,
    protection_affinity: u32,
    limitation: &'static str,
}

fn build_key_slot_views(
    settings_state: &SettingsState,
    keys: &KeyRuntimeState,
) -> (Vec<KeySlotView>, Option<String>) {
    let metas = lock(&settings_state.settings).key_slots.clone();
    let pool = lock(&keys.pool);
    let now = TokioInstant::now();
    let mut store_err = lock(&keys.store_error).clone();
    let mut views = Vec::with_capacity(metas.len());
    for meta in metas {
        let raw_secret = match keys.store.get(meta.slot) {
            Ok(opt) => opt,
            Err(e) => {
                store_err = Some(e.to_string());
                None
            }
        };
        let has_key = raw_secret.as_deref().is_some_and(|s| !s.trim().is_empty());
        let masked_tail = raw_secret.as_deref().map(mask_key_tail).unwrap_or_default();
        let (key_mismatch, key_state, health, notice) =
            match resolve_slot_key(&meta, raw_secret, false) {
                SlotHydration::Empty => (false, "not set", "empty", None),
                SlotHydration::NeedsReenter => (
                    true,
                    "re-enter key",
                    "re-enter",
                    Some(REENTER_KEY_MSG.to_string()),
                ),
                SlotHydration::InvalidBaseUrl(msg) => (true, "blocked", "invalid", Some(msg)),
                SlotHydration::Ready(_) => {
                    (false, "set", pool.slot_status_label(meta.slot, now), None)
                }
            };
        views.push(KeySlotView {
            slot: meta.slot,
            provider: meta.provider,
            enabled: meta.enabled,
            base_url: meta.base_url,
            has_key,
            key_mismatch,
            key_state,
            masked_tail,
            health,
            notice,
        });
    }
    (views, store_err)
}

fn hydrate_slot_in_pool(keys: &KeyRuntimeState, meta: &KeySlotMeta) -> Result<(), String> {
    let raw_secret = match keys.store.get(meta.slot) {
        Ok(opt) => {
            *lock(&keys.store_error) = None;
            opt
        }
        Err(e) => {
            let msg = e.to_string();
            *lock(&keys.store_error) = Some(msg.clone());
            return Err(msg);
        }
    };
    let usable_key = match resolve_slot_key(meta, raw_secret, false) {
        SlotHydration::Ready(s) => s,
        SlotHydration::Empty | SlotHydration::NeedsReenter | SlotHydration::InvalidBaseUrl(_) => {
            // Fail closed: keep saved key in Credential Manager, do NOT load it into KeyPool.
            String::new()
        }
    };
    lock(&keys.pool).upsert_slot(SlotConfig {
        slot: meta.slot,
        provider: meta.provider,
        enabled: meta.enabled,
        api_key: usable_key,
        base_url: meta.base_url.clone(),
        model_overrides: BTreeMap::new(),
    });
    Ok(())
}

fn build_settings_response(app: &tauri::AppHandle) -> SettingsResponse {
    let s_state = app.state::<Arc<SettingsState>>();
    let hk_state = app.state::<Arc<HotkeyState>>();
    let key_state = app.state::<Arc<KeyRuntimeState>>();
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
    let (key_slots, keystore_error) = build_key_slot_views(&s_state, &key_state);
    SettingsResponse {
        settings,
        actions,
        key_slots,
        keystore_error,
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
    audio_ctrl: tauri::State<'_, Arc<audio::loopback::AudioControl>>,
    mut audio: AudioSettings,
) -> Result<AudioSettings, String> {
    audio.clamp();
    let saved = {
        let mut s = lock(&settings_state.settings);
        s.audio = audio.clone();
        s.clone()
    };
    settings_store::save_to(&settings_state.path, &saved)?;
    audio_ctrl.set_buffer_seconds(audio.buffer_secs);
    Ok(audio)
}

#[tauri::command]
fn reset_audio_settings(
    settings_state: tauri::State<'_, Arc<SettingsState>>,
    audio_ctrl: tauri::State<'_, Arc<audio::loopback::AudioControl>>,
) -> Result<AudioSettings, String> {
    update_audio_settings(settings_state, audio_ctrl, AudioSettings::default())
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
fn get_key_slots(
    settings_state: tauri::State<'_, Arc<SettingsState>>,
    keys: tauri::State<'_, Arc<KeyRuntimeState>>,
) -> Vec<KeySlotView> {
    build_key_slot_views(&settings_state, &keys).0
}

#[tauri::command]
fn save_key_slot_meta(
    settings_state: tauri::State<'_, Arc<SettingsState>>,
    keys: tauri::State<'_, Arc<KeyRuntimeState>>,
    slot: u8,
    provider: ProviderId,
    enabled: bool,
    base_url: Option<String>,
) -> Result<Vec<KeySlotView>, String> {
    validate_slot(slot).map_err(|e| e.to_string())?;
    let cleaned_url = settings_store::validate_base_url(base_url.as_deref(), false)?;
    let (meta, saved) = {
        let mut s = lock(&settings_state.settings);
        let (bound_provider, bound_url) = s
            .key_slots
            .iter()
            .find(|k| k.slot == slot)
            .map(|k| (k.key_bound_provider, k.key_bound_base_url.clone()))
            .unwrap_or((None, None));
        let meta = KeySlotMeta {
            slot,
            provider,
            enabled,
            base_url: cleaned_url,
            key_bound_provider: bound_provider,
            key_bound_base_url: bound_url,
        };
        if let Some(existing) = s.key_slots.iter_mut().find(|k| k.slot == slot) {
            *existing = meta.clone();
        } else {
            s.key_slots.push(meta.clone());
        }
        s.sanitize();
        (meta, s.clone())
    };
    settings_store::save_to(&settings_state.path, &saved)?;
    // Re-hydrate pool: if provider or base_url changed, the old key stays in Credential Manager
    // but is unloaded from KeyPool until re-entered.
    let _ = hydrate_slot_in_pool(&keys, &meta);
    tracing::info!(
        action = "save_key_slot_meta",
        slot = slot,
        provider = provider.display_name(),
        "updated key slot metadata"
    );
    Ok(build_key_slot_views(&settings_state, &keys).0)
}

#[tauri::command]
fn save_api_key(
    settings_state: tauri::State<'_, Arc<SettingsState>>,
    keys: tauri::State<'_, Arc<KeyRuntimeState>>,
    slot: u8,
    api_key: String,
) -> Result<Vec<KeySlotView>, String> {
    validate_slot(slot).map_err(|e| e.to_string())?;
    let trimmed = api_key.trim().to_string();
    if trimmed.is_empty() {
        return Err("API key cannot be empty.".to_string());
    }
    let (meta, saved) = {
        let mut s = lock(&settings_state.settings);
        let entry = s
            .key_slots
            .iter_mut()
            .find(|k| k.slot == slot)
            .ok_or_else(|| "Unknown key slot.".to_string())?;
        let validated_url = settings_store::validate_base_url(entry.base_url.as_deref(), false)?;
        entry.base_url = validated_url;
        entry.bind_key();
        let cloned = entry.clone();
        (cloned, s.clone())
    };
    keys.store
        .set(slot, &trimmed)
        .map_err(|_| crate::errors::TallyError::CredentialStore.user_message())?;
    settings_store::save_to(&settings_state.path, &saved)?;
    *lock(&keys.store_error) = None;
    lock(&keys.pool).upsert_slot(SlotConfig {
        slot: meta.slot,
        provider: meta.provider,
        enabled: meta.enabled,
        api_key: trimmed,
        base_url: meta.base_url.clone(),
        model_overrides: BTreeMap::new(),
    });
    tracing::info!(
        action = "save_api_key",
        slot = slot,
        provider = meta.provider.display_name(),
        "saved api key to Credential Manager"
    );
    Ok(build_key_slot_views(&settings_state, &keys).0)
}

#[tauri::command]
fn remove_api_key(
    settings_state: tauri::State<'_, Arc<SettingsState>>,
    keys: tauri::State<'_, Arc<KeyRuntimeState>>,
    slot: u8,
) -> Result<Vec<KeySlotView>, String> {
    validate_slot(slot).map_err(|e| e.to_string())?;
    keys.store.delete(slot).map_err(|e| e.to_string())?;
    *lock(&keys.store_error) = None;
    let (meta, saved) = {
        let mut s = lock(&settings_state.settings);
        let entry = s
            .key_slots
            .iter_mut()
            .find(|k| k.slot == slot)
            .ok_or_else(|| "Unknown key slot.".to_string())?;
        entry.clear_key_binding();
        let cloned = entry.clone();
        (cloned, s.clone())
    };
    let _ = settings_store::save_to(&settings_state.path, &saved);
    lock(&keys.pool).upsert_slot(SlotConfig {
        slot: meta.slot,
        provider: meta.provider,
        enabled: meta.enabled,
        api_key: String::new(),
        base_url: meta.base_url.clone(),
        model_overrides: BTreeMap::new(),
    });
    tracing::info!(
        action = "remove_api_key",
        slot = slot,
        provider = meta.provider.display_name(),
        "removed api key from Credential Manager"
    );
    Ok(build_key_slot_views(&settings_state, &keys).0)
}

/// Resets ONLY non-secret slot metadata (provider, enabled, base URL). Never deletes saved keys.
#[tauri::command]
fn reset_key_slots_defaults(
    settings_state: tauri::State<'_, Arc<SettingsState>>,
    keys: tauri::State<'_, Arc<KeyRuntimeState>>,
) -> Result<Vec<KeySlotView>, String> {
    let saved = {
        let mut s = lock(&settings_state.settings);
        s.key_slots = settings_store::reset_key_slot_defaults_keeping_bindings(&s.key_slots);
        s.sanitize();
        s.clone()
    };
    settings_store::save_to(&settings_state.path, &saved)?;
    for meta in &saved.key_slots {
        let _ = hydrate_slot_in_pool(&keys, meta);
    }
    tracing::info!(
        action = "reset_key_slots_defaults",
        "reset key slot metadata without deleting keys"
    );
    Ok(build_key_slot_views(&settings_state, &keys).0)
}

/// Tests a saved API key using ONLY the provider's models list endpoint.
/// For Gemini, makes NO generate call (no Gemini model is approved yet) and states clearly that
/// it checked the key only.
#[tauri::command]
async fn test_key_slot(
    settings_state: tauri::State<'_, Arc<SettingsState>>,
    keys: tauri::State<'_, Arc<KeyRuntimeState>>,
    slot: u8,
) -> Result<KeyTestResult, String> {
    validate_slot(slot).map_err(|e| e.to_string())?;
    let meta = lock(&settings_state.settings)
        .key_slots
        .iter()
        .find(|k| k.slot == slot)
        .cloned()
        .ok_or_else(|| "Unknown key slot.".to_string())?;
    let raw_secret = keys.store.get(slot).map_err(|e| e.to_string())?;
    let secret = match resolve_slot_key(&meta, raw_secret, false) {
        SlotHydration::Ready(s) => s,
        SlotHydration::Empty => return Err("No key saved in this slot yet.".to_string()),
        SlotHydration::NeedsReenter => return Err(format!("{REENTER_KEY_MSG}.")),
        SlotHydration::InvalidBaseUrl(msg) => return Err(msg),
    };
    let ctx = CallContext {
        api_key: secret.clone(),
        base_url: meta.base_url.clone(),
        timeout: Duration::from_secs(10),
        cancel: CancellationToken::new(),
    };
    let start = StdInstant::now();
    let res = match meta.provider {
        ProviderId::Groq => keys.groq.list_models(&ctx).await,
        ProviderId::Gemini => keys.gemini.list_models(&ctx).await,
    };
    let elapsed_ms = start.elapsed().as_millis() as u64;
    let (ok, message) = match res {
        Ok(models) => {
            lock(&keys.pool).mark_tested_ok(slot);
            let count = models.len();
            tracing::info!(
                action = "test_key_slot",
                slot = slot,
                provider = meta.provider.display_name(),
                latency_ms = elapsed_ms,
                count = count,
                "key test succeeded"
            );
            let msg = match meta.provider {
                ProviderId::Gemini => format!(
                    "Key OK — checked key only via models list (no Gemini model approved yet). {count} models visible."
                ),
                ProviderId::Groq => {
                    format!("Key OK (checked via models list). {count} models visible.")
                }
            };
            (true, msg)
        }
        Err(ProviderError::Unauthorized) => {
            lock(&keys.pool).mark_invalid(slot);
            tracing::warn!(
                action = "test_key_slot",
                slot = slot,
                provider = meta.provider.display_name(),
                latency_ms = elapsed_ms,
                error = "unauthorized",
                "key test rejected"
            );
            (
                false,
                "Key rejected (401/403). Check the key in this slot.".to_string(),
            )
        }
        Err(ProviderError::RateLimited { retry_after_secs }) => {
            let secs = retry_after_secs.unwrap_or(key_pool::DEFAULT_COOLDOWN_SECS);
            tracing::warn!(
                action = "test_key_slot",
                slot = slot,
                provider = meta.provider.display_name(),
                latency_ms = elapsed_ms,
                error = "rate_limited",
                "key test rate limited"
            );
            (false, format!("Rate-limited (429). Retry in ~{secs}s."))
        }
        Err(ProviderError::TimedOut) => {
            tracing::warn!(
                action = "test_key_slot",
                slot = slot,
                provider = meta.provider.display_name(),
                latency_ms = elapsed_ms,
                error = "timeout",
                "key test timed out"
            );
            (
                false,
                "Timed out reaching provider models list.".to_string(),
            )
        }
        Err(err) => {
            let raw = format!("{err:?}");
            let safe = scrub_secret(&raw, &secret);
            tracing::warn!(
                action = "test_key_slot",
                slot = slot,
                provider = meta.provider.display_name(),
                latency_ms = elapsed_ms,
                error = %safe,
                "key test failed"
            );
            (false, format!("Couldn't verify key: {safe}"))
        }
    };
    let slots = build_key_slot_views(&settings_state, &keys).0;
    Ok(KeyTestResult {
        slot,
        ok,
        message,
        slots,
    })
}

fn build_models_state_view(
    settings_state: &SettingsState,
    keys: &KeyRuntimeState,
    models_state: &ModelsRuntimeState,
) -> ModelsStateView {
    let selected = lock(&settings_state.settings).models.clone();
    let reg = lock(&models_state.registry);
    let live = lock(&models_state.live);
    let has_groq =
        models_ui::find_usable_slot(settings_state, keys.store.as_ref(), ProviderId::Groq)
            .is_some();
    let has_gemini =
        models_ui::find_usable_slot(settings_state, keys.store.as_ref(), ProviderId::Gemini)
            .is_some();
    models_ui::build_models_view(&selected, &reg, &live, has_groq, has_gemini)
}

#[tauri::command]
fn get_models_state(
    settings_state: tauri::State<'_, Arc<SettingsState>>,
    keys: tauri::State<'_, Arc<KeyRuntimeState>>,
    models_state: tauri::State<'_, Arc<ModelsRuntimeState>>,
) -> ModelsStateView {
    build_models_state_view(&settings_state, &keys, &models_state)
}

#[tauri::command]
async fn refresh_live_models(
    settings_state: tauri::State<'_, Arc<SettingsState>>,
    keys: tauri::State<'_, Arc<KeyRuntimeState>>,
    models_state: tauri::State<'_, Arc<ModelsRuntimeState>>,
) -> Result<ModelsStateView, String> {
    let _ = models_ui::refresh_live_models_inner(
        settings_state.inner(),
        &keys.store,
        models_state.inner(),
        &keys.groq,
        &keys.gemini,
    )
    .await;
    Ok(build_models_state_view(
        settings_state.inner(),
        keys.inner(),
        models_state.inner(),
    ))
}

#[tauri::command]
async fn probe_model(
    settings_state: tauri::State<'_, Arc<SettingsState>>,
    keys: tauri::State<'_, Arc<KeyRuntimeState>>,
    models_state: tauri::State<'_, Arc<ModelsRuntimeState>>,
    provider: ProviderId,
    model_id: String,
    task: capabilities::TaskKind,
) -> Result<ProbeModelResult, String> {
    let (ok, message) = models_ui::probe_single_model_inner(
        settings_state.inner(),
        &keys.store,
        models_state.inner(),
        &keys.groq,
        &keys.gemini,
        models_ui::ProbeRequest {
            provider,
            model_id: &model_id,
            task,
        },
    )
    .await;
    Ok(ProbeModelResult {
        ok,
        message,
        state: build_models_state_view(settings_state.inner(), keys.inner(), models_state.inner()),
    })
}

#[tauri::command]
fn save_model_selection(
    settings_state: tauri::State<'_, Arc<SettingsState>>,
    keys: tauri::State<'_, Arc<KeyRuntimeState>>,
    models_state: tauri::State<'_, Arc<ModelsRuntimeState>>,
    mut models: ModelSettings,
) -> Result<ModelsStateView, String> {
    let saved = {
        let mut s = lock(&settings_state.settings);
        models.first_run_probed = s.models.first_run_probed;
        models.sanitize();
        s.models = models;
        s.clone()
    };
    settings_store::save_to(&settings_state.path, &saved)?;
    {
        let mut live = lock(&models_state.live);
        models_ui::recompute_missing_warnings(&saved.models, &mut live);
    }
    Ok(build_models_state_view(
        settings_state.inner(),
        keys.inner(),
        models_state.inner(),
    ))
}

#[tauri::command]
fn reset_model_settings(
    settings_state: tauri::State<'_, Arc<SettingsState>>,
    keys: tauri::State<'_, Arc<KeyRuntimeState>>,
    models_state: tauri::State<'_, Arc<ModelsRuntimeState>>,
) -> Result<ModelsStateView, String> {
    let defaults = ModelSettings {
        first_run_probed: lock(&settings_state.settings).models.first_run_probed,
        ..Default::default()
    };
    save_model_selection(settings_state, keys, models_state, defaults)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TestPromptResult {
    ok: bool,
    message: String,
}

/// Sends a typed prompt through the real Groq/Gemini failover chain and streams the answer
/// into the overlay card (Phase 2H).
/// - NEVER logs the prompt text.
/// - Does NOT replace `last_input`.
/// - Stopped immediately by Cancel (`Ctrl+Alt+X`) or Panic (`Ctrl+Alt+Z`).
#[tauri::command]
async fn send_test_prompt(
    controller: tauri::State<'_, Arc<OperationController>>,
    settings_state: tauri::State<'_, Arc<SettingsState>>,
    keys: tauri::State<'_, Arc<KeyRuntimeState>>,
    models_state: tauri::State<'_, Arc<ModelsRuntimeState>>,
    prompt: String,
) -> Result<TestPromptResult, String> {
    let trimmed = prompt.trim();
    if trimmed.is_empty() {
        return Err("Type a prompt first.".to_string());
    }
    let handle = controller
        .start_test_prompt()
        .map_err(|e| e.user_message())?;

    let mut default_models = BTreeMap::new();
    let selected = lock(&settings_state.settings).models.clone();
    default_models.insert(ProviderId::Groq, selected.chat_groq.clone());
    if let Some(gem) = selected.gemini_fallback.filter(|s| !s.is_empty()) {
        default_models.insert(ProviderId::Gemini, gem);
    }

    let req = providers::ChatRequest {
        model: selected.chat_groq,
        system_prompt: Some(
            "Reply concisely in 2 to 3 short bullet points. No filler.".to_string(),
        ),
        user_text: trimmed.to_string(),
        image: None,
        stream: true,
        enable_browser_search: false,
    };

    let started = StdInstant::now();
    let res = key_pool::run_chat_with_failover(
        controller.inner(),
        &handle,
        &keys.pool,
        &models_state.registry,
        &keys.groq,
        &keys.gemini,
        &default_models,
        &req,
        defaults::CHAT_FIRST_TOKEN_TIMEOUT,
        Duration::from_millis(250),
    )
    .await;
    let latency_ms = started.elapsed().as_millis() as u64;

    match res {
        Ok(resp) => {
            controller.try_finish(&handle, vec![], vec![]);
            tracing::info!(
                action = "send_test_prompt",
                op_id = handle.op_id,
                latency_ms = latency_ms,
                answer_len = resp.text.len(),
                "test prompt finished"
            );
            Ok(TestPromptResult {
                ok: true,
                message: format!("Streamed to overlay in {latency_ms} ms."),
            })
        }
        Err(errors::TallyError::Cancelled) => Ok(TestPromptResult {
            ok: false,
            message: "Cancelled.".to_string(),
        }),
        Err(err) => {
            let msg = err.user_message();
            controller.try_fail(&handle, err);
            tracing::warn!(
                action = "send_test_prompt",
                op_id = handle.op_id,
                latency_ms = latency_ms,
                error = "failed",
                "test prompt failed"
            );
            Ok(TestPromptResult {
                ok: false,
                message: msg,
            })
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProfilesStateView {
    profiles: Vec<profiles::Profile>,
    active_profile: String,
}

#[tauri::command]
fn get_profiles_state(settings_state: tauri::State<'_, Arc<SettingsState>>) -> ProfilesStateView {
    let s = lock(&settings_state.settings);
    ProfilesStateView {
        profiles: s.profiles.clone(),
        active_profile: s.active_profile.clone(),
    }
}

/// Saves ONLY `profiles` and `active_profile`, preserving all other settings and key slots.
/// Never logs `context` or `extra_instructions`.
#[tauri::command]
fn save_profiles_state(
    settings_state: tauri::State<'_, Arc<SettingsState>>,
    controller: tauri::State<'_, Arc<OperationController>>,
    profiles: Vec<profiles::Profile>,
    active_profile: String,
) -> Result<ProfilesStateView, String> {
    let saved = {
        let mut s = lock(&settings_state.settings);
        let inner = &mut *s;
        inner.profiles = profiles;
        inner.active_profile = active_profile;
        profiles::sanitize_profiles(&mut inner.profiles, &mut inner.active_profile);
        inner.clone()
    };
    settings_store::save_to(&settings_state.path, &saved)?;
    controller.set_active_profile_name(saved.active_profile.clone());
    tracing::info!(
        action = "save_profiles",
        count = saved.profiles.len(),
        profile = %saved.active_profile,
        "saved instruction profiles"
    );
    Ok(ProfilesStateView {
        profiles: saved.profiles,
        active_profile: saved.active_profile,
    })
}

#[tauri::command]
fn reset_profiles_defaults(
    settings_state: tauri::State<'_, Arc<SettingsState>>,
    controller: tauri::State<'_, Arc<OperationController>>,
) -> Result<ProfilesStateView, String> {
    save_profiles_state(
        settings_state,
        controller,
        profiles::default_profiles(),
        "Default".to_string(),
    )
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
async fn run_pre_meeting_check(
    shared: tauri::State<'_, Arc<Shared>>,
    audio_ctrl: tauri::State<'_, Arc<audio::loopback::AudioControl>>,
    settings_state: tauri::State<'_, Arc<SettingsState>>,
    keys: tauri::State<'_, Arc<KeyRuntimeState>>,
    models_state: tauri::State<'_, Arc<ModelsRuntimeState>>,
) -> Result<Vec<check_tab::CheckItem>, String> {
    Ok(check_tab::run_all_checks(
        Arc::clone(&shared),
        Arc::clone(&audio_ctrl),
        Arc::clone(&settings_state),
        Arc::clone(&keys),
        Arc::clone(&models_state),
    )
    .await)
}

#[tauri::command]
fn complete_wizard(settings_state: tauri::State<'_, Arc<SettingsState>>) -> Result<(), String> {
    let saved = {
        let mut s = lock(&settings_state.settings);
        s.wizard_completed = true;
        s.clone()
    };
    settings_store::save_to(&settings_state.path, &saved)?;
    tracing::info!(action = "complete_wizard", "first-run wizard completed");
    Ok(())
}

#[tauri::command]
async fn check_for_updates() -> Option<update_check::UpdateNotice> {
    update_check::check_default().await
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
            get_key_slots,
            save_key_slot_meta,
            save_api_key,
            remove_api_key,
            reset_key_slots_defaults,
            test_key_slot,
            get_models_state,
            refresh_live_models,
            probe_model,
            save_model_selection,
            reset_model_settings,
            send_test_prompt,
            get_profiles_state,
            save_profiles_state,
            reset_profiles_defaults,
            run_pre_meeting_check,
            complete_wizard,
            check_for_updates,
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
            let initial_slots = {
                let s = lock(&settings_state.settings);
                let saved_hotkeys = s.hotkey_map();
                *lock(&hk_for_setup.bindings) = saved_hotkeys;
                s.key_slots.clone()
            };
            let groq = GroqAdapter::new()
                .map_err(|e| std::io::Error::other(format!("init Groq adapter: {e:?}")))?;
            let gemini = GeminiAdapter::new()
                .map_err(|e| std::io::Error::other(format!("init Gemini adapter: {e:?}")))?;
            let key_runtime = Arc::new(KeyRuntimeState {
                store: Arc::new(WinCredentialStore::new()),
                pool: Mutex::new(KeyPool::new()),
                groq,
                gemini,
                store_error: Mutex::new(None),
            });
            for meta in &initial_slots {
                if let Err(err) = hydrate_slot_in_pool(&key_runtime, meta) {
                    tracing::warn!(
                        action = "hydrate_key_slot",
                        slot = meta.slot,
                        error = %err,
                        "credential store read failed"
                    );
                }
            }
            let models_state = Arc::new(ModelsRuntimeState::load(
                config_dir.join("capabilities.json"),
            ));
            let s_bg = Arc::clone(&settings_state);
            let k_bg = Arc::clone(&key_runtime);
            let m_bg = Arc::clone(&models_state);
            let (initial_buffer_secs, show_wizard) = {
                let s = lock(&settings_state.settings);
                (s.audio.buffer_secs, !s.wizard_completed)
            };
            let audio_ctrl = Arc::new(audio::loopback::AudioControl::new(initial_buffer_secs));
            app.manage(Arc::clone(&audio_ctrl));
            app.manage(settings_state);
            app.manage(key_runtime);
            app.manage(models_state);

            if let Some(settings_win) = app.get_webview_window(overlay::SETTINGS_LABEL) {
                let _ = overlay::harden_settings_window(&settings_win);
                if show_wizard {
                    let _ = settings_win.show();
                }
            }

            let sink = Arc::new(TauriSink::new(app.handle().clone(), Arc::clone(&for_setup)));
            let rt = tauri::async_runtime::handle().inner().clone();
            let controller = Arc::new(OperationController::new(sink, rt));
            app.manage(Arc::clone(&controller));
            overlay::start(
                app.handle().clone(),
                Arc::clone(&for_setup),
                Arc::clone(&controller),
                audio_ctrl,
            )?;
            hotkeys::register_all(app.handle(), &controller);
            // Non-blocking startup drift check + first-run probes using usable bound keys only.
            let ctrl_bg = Arc::clone(&controller);
            tauri::async_runtime::spawn(async move {
                let warnings = models_ui::refresh_live_models_inner(
                    &s_bg,
                    &k_bg.store,
                    &m_bg,
                    &k_bg.groq,
                    &k_bg.gemini,
                )
                .await;
                if let Some(first) = warnings.first() {
                    ctrl_bg.report_system_message(first.clone());
                    tracing::warn!(
                        action = "startup_model_check",
                        "configured model missing: {first}"
                    );
                }
                models_ui::run_first_run_probes_if_needed(
                    &s_bg,
                    &k_bg.store,
                    &m_bg,
                    &k_bg.groq,
                    &k_bg.gemini,
                )
                .await;
            });
            Ok(())
        })
        .run(tauri::generate_context!());

    if let Err(e) = result {
        tracing::error!("tally stopped with an error: {e}");
        std::process::exit(1);
    }
}
