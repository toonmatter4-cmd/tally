//! Models tab state, live `/models` drift checks, first-run auto-probes, and per-model probing
//! (spec sections 7 and 9).
//!
//! Security rules:
//! - Never returns API keys to the frontend and never logs keys or response bodies.
//! - Uses `resolve_slot_key(..., false)` so unbound keys and `http://` URLs are never used.
//! - Keeps `qwen/qwen3.8-27b` (Preview) and any Gemini model unapproved until live check +
//!   explicit user approval.
//! - Leaves `browser_search` and `streaming_with_browser_search` as `Unknown` until Phase 5.

use crate::capabilities::{
    build_first_run_targets, missing_selected_models, probe_browser_search, probe_chat,
    probe_selected_models, probe_streaming_chat, probe_streaming_with_browser_search, probe_stt,
    probe_vision, CapabilityRegistry, ModelCapabilities, TaskKind, TriState,
};
use crate::defaults::{CANDIDATE_GROQ_VISION_MODEL, DEPRECATED_MODELS};
use crate::diag::lock;
use crate::keystore::{resolve_slot_key, KeyStore, SlotHydration};
use crate::providers::gemini::GeminiAdapter;
use crate::providers::groq::GroqAdapter;
use crate::providers::{CallContext, Capability, ProviderError, ProviderId};
use crate::settings_store::{ModelSettings, SettingsState};
use crate::status::now_millis;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub struct LiveModelsCache {
    pub groq: Vec<String>,
    pub gemini: Vec<String>,
    pub groq_loaded: bool,
    pub gemini_loaded: bool,
    pub warnings: Vec<String>,
    pub notes: Vec<String>,
    pub checked_at_ms: Option<u64>,
}

pub struct ModelsRuntimeState {
    pub cache_path: PathBuf,
    pub registry: Mutex<CapabilityRegistry>,
    pub live: Mutex<LiveModelsCache>,
}

impl ModelsRuntimeState {
    pub fn load(cache_path: PathBuf) -> Self {
        let registry = CapabilityRegistry::load_or_seeded(&cache_path);
        Self {
            cache_path,
            registry: Mutex::new(registry),
            live: Mutex::new(LiveModelsCache::default()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelBadgeItem {
    pub id: String,
    pub is_preview: bool,
    pub chat: TriState,
    pub vision: TriState,
    pub stt: TriState,
    pub stream: TriState,
    pub web: TriState,
}

impl ModelBadgeItem {
    fn from_caps(id: String, caps: ModelCapabilities) -> Self {
        Self {
            is_preview: id == CANDIDATE_GROQ_VISION_MODEL,
            id,
            chat: caps.chat,
            vision: caps.vision,
            stt: caps.stt,
            stream: caps.streaming_chat,
            web: caps.browser_search,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskModelsView {
    pub task_id: &'static str,
    pub label: &'static str,
    pub provider: ProviderId,
    pub task_kind: TaskKind,
    pub optional: bool,
    pub selected: Option<String>,
    pub tip: &'static str,
    pub note: Option<String>,
    pub eligible: Vec<ModelBadgeItem>,
    pub untested: Vec<ModelBadgeItem>,
    pub failed: Vec<ModelBadgeItem>,
    pub ineligible_count: usize,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelsStateView {
    pub selected: ModelSettings,
    pub groq_loaded: bool,
    pub gemini_loaded: bool,
    pub has_groq_key: bool,
    pub has_gemini_key: bool,
    pub warnings: Vec<String>,
    pub notes: Vec<String>,
    pub checked_at_ms: Option<u64>,
    pub tasks: Vec<TaskModelsView>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeModelResult {
    pub ok: bool,
    pub message: String,
    pub state: ModelsStateView,
}

struct TaskViewSpec {
    task_id: &'static str,
    label: &'static str,
    provider: ProviderId,
    task_kind: TaskKind,
    optional: bool,
    selected: Option<String>,
    tip: &'static str,
    note: Option<String>,
}

fn build_task_view(
    spec: TaskViewSpec,
    reg: &CapabilityRegistry,
    known_ids: &[String],
) -> TaskModelsView {
    let eligible_ids = reg.eligible_for_task(spec.provider, known_ids, spec.task_kind);
    let untested_ids = reg.untested_for_task(spec.provider, known_ids, spec.task_kind);
    let failed_ids = reg.failed_for_task(spec.provider, known_ids, spec.task_kind);
    let ineligible_count = failed_ids.len();
    let eligible = eligible_ids
        .into_iter()
        .map(|id| {
            let caps = reg.capabilities_of(spec.provider, &id);
            ModelBadgeItem::from_caps(id, caps)
        })
        .collect();
    let untested = untested_ids
        .into_iter()
        .map(|id| {
            let caps = reg.capabilities_of(spec.provider, &id);
            ModelBadgeItem::from_caps(id, caps)
        })
        .collect();
    let failed = failed_ids
        .into_iter()
        .map(|id| {
            let caps = reg.capabilities_of(spec.provider, &id);
            ModelBadgeItem::from_caps(id, caps)
        })
        .collect();
    TaskModelsView {
        task_id: spec.task_id,
        label: spec.label,
        provider: spec.provider,
        task_kind: spec.task_kind,
        optional: spec.optional,
        selected: spec.selected,
        tip: spec.tip,
        note: spec.note,
        eligible,
        untested,
        failed,
        ineligible_count,
    }
}

/// Pure builder for the Models tab view (easy to unit-test without Tauri or network).
pub fn build_models_view(
    selected: &ModelSettings,
    reg: &CapabilityRegistry,
    live: &LiveModelsCache,
    has_groq_key: bool,
    has_gemini_key: bool,
) -> ModelsStateView {
    let mut groq_known = live.groq.clone();
    if !live.groq_loaded {
        for id in [&selected.chat_groq, &selected.stt_groq, &selected.web_groq] {
            if !id.is_empty() && !groq_known.contains(id) {
                groq_known.push(id.clone());
            }
        }
        if let Some(vis) = selected.vision_groq.as_deref().filter(|s| !s.is_empty()) {
            let v = vis.to_string();
            if !groq_known.contains(&v) {
                groq_known.push(v);
            }
        }
    }
    groq_known.sort();

    let mut gemini_known = live.gemini.clone();
    if !live.gemini_loaded {
        if let Some(gem) = selected
            .gemini_fallback
            .as_deref()
            .filter(|s| !s.is_empty())
        {
            let g = gem.to_string();
            if !gemini_known.contains(&g) {
                gemini_known.push(g);
            }
        }
    }
    gemini_known.sort();

    let vision_note = Some(
        "qwen/qwen3.8-27b is Preview on Groq (verified chat=yes, vision=yes, stream=yes on 2026-12-21) and is guarded by startup drift checks."
            .to_string(),
    );

    let gemini_note = if selected.gemini_fallback.is_none() {
        Some(
            "Optional fallback. No Gemini default is hardcoded until you refresh live models, probe a candidate, and approve it."
                .to_string(),
        )
    } else {
        None
    };

    let tasks = vec![
        build_task_view(
            TaskViewSpec {
                task_id: "chat_groq",
                label: "Text (answers)",
                provider: ProviderId::Groq,
                task_kind: TaskKind::Chat,
                optional: false,
                selected: Some(selected.chat_groq.clone()),
                tip: "Primary model for Listen text answers. Only models with Chat = yes appear in the dropdown.",
                note: None,
            },
            reg,
            &groq_known,
        ),
        build_task_view(
            TaskViewSpec {
                task_id: "vision_groq",
                label: "Vision (See)",
                provider: ProviderId::Groq,
                task_kind: TaskKind::Vision,
                optional: true,
                selected: selected.vision_groq.clone(),
                tip: "Model for See screenshots. Requires both Chat = yes and Vision = yes.",
                note: vision_note,
            },
            reg,
            &groq_known,
        ),
        build_task_view(
            TaskViewSpec {
                task_id: "stt_groq",
                label: "Speech-to-text (Listen)",
                provider: ProviderId::Groq,
                task_kind: TaskKind::Stt,
                optional: false,
                selected: Some(selected.stt_groq.clone()),
                tip: "Groq Whisper model used to transcribe meeting audio.",
                note: None,
            },
            reg,
            &groq_known,
        ),
        build_task_view(
            TaskViewSpec {
                task_id: "web_groq",
                label: "Web search",
                provider: ProviderId::Groq,
                task_kind: TaskKind::WebSearch,
                optional: false,
                selected: Some(selected.web_groq.clone()),
                tip: "Groq model used with built-in browser_search.",
                note: Some("Click Test under Untested models to enable live browser_search (takes ~1-2 searches).".to_string()),
            },
            reg,
            &groq_known,
        ),
        build_task_view(
            TaskViewSpec {
                task_id: "gemini_fallback",
                label: "Gemini fallback (chat & vision)",
                provider: ProviderId::Gemini,
                task_kind: TaskKind::Chat,
                optional: true,
                selected: selected.gemini_fallback.clone(),
                tip: "Optional backup provider when Groq fails or is rate-limited. No transcription or web search.",
                note: gemini_note,
            },
            reg,
            &gemini_known,
        ),
    ];

    ModelsStateView {
        selected: selected.clone(),
        groq_loaded: live.groq_loaded,
        gemini_loaded: live.gemini_loaded,
        has_groq_key,
        has_gemini_key,
        warnings: live.warnings.clone(),
        notes: live.notes.clone(),
        checked_at_ms: live.checked_at_ms,
        tasks,
    }
}

/// Finds the first enabled slot for `provider` whose saved key matches its binding and uses HTTPS.
pub fn find_usable_slot(
    settings_state: &SettingsState,
    store: &dyn KeyStore,
    provider: ProviderId,
) -> Option<(u8, CallContext)> {
    let metas = lock(&settings_state.settings).key_slots.clone();
    for meta in metas {
        if !meta.enabled || meta.provider != provider {
            continue;
        }
        let raw_secret = store.get(meta.slot).ok().flatten();
        if let SlotHydration::Ready(secret) = resolve_slot_key(&meta, raw_secret, false) {
            return Some((
                meta.slot,
                CallContext {
                    api_key: secret,
                    base_url: meta.base_url,
                    timeout: Duration::from_secs(12),
                    cancel: CancellationToken::new(),
                },
            ));
        }
    }
    None
}

/// Returns a warning message when `model_id` is listed as deprecated.
pub fn deprecated_model_warning(model_id: &str) -> Option<String> {
    let trimmed = model_id.trim();
    DEPRECATED_MODELS
        .iter()
        .find(|(old, _)| *old == trimmed)
        .map(|(old, replacement)| {
            format!(
                "Model {old} is listed as deprecated (routes to {replacement}). Choose a current model in Settings > Models."
            )
        })
}

pub fn recompute_missing_warnings(selected: &ModelSettings, live: &mut LiveModelsCache) {
    let mut warnings = Vec::new();
    for id in [
        selected.chat_groq.as_str(),
        selected.stt_groq.as_str(),
        selected.web_groq.as_str(),
        selected.vision_groq.as_deref().unwrap_or(""),
        selected.gemini_fallback.as_deref().unwrap_or(""),
    ] {
        if let Some(w) = deprecated_model_warning(id) {
            if !warnings.contains(&w) {
                warnings.push(w);
            }
        }
    }
    if live.groq_loaded {
        let mut g_sel = vec![
            selected.chat_groq.clone(),
            selected.stt_groq.clone(),
            selected.web_groq.clone(),
        ];
        if let Some(vis) = selected.vision_groq.as_deref().filter(|s| !s.is_empty()) {
            g_sel.push(vis.to_string());
        }
        warnings.extend(missing_selected_models(&g_sel, &live.groq));
    }
    if live.gemini_loaded {
        if let Some(gem) = selected
            .gemini_fallback
            .as_deref()
            .filter(|s| !s.is_empty())
        {
            warnings.extend(missing_selected_models(&[gem.to_string()], &live.gemini));
        }
    }
    live.warnings = warnings;
}

/// Refreshes live `/models` lists using usable bound keys only (never reads unbound/HTTP keys).
pub async fn refresh_live_models_inner(
    settings_state: &Arc<SettingsState>,
    store: &Arc<dyn KeyStore>,
    models_state: &Arc<ModelsRuntimeState>,
    groq: &GroqAdapter,
    gemini: &GeminiAdapter,
) -> Vec<String> {
    let mut notes = Vec::new();
    if let Some((slot, ctx)) = find_usable_slot(settings_state, store.as_ref(), ProviderId::Groq) {
        let start = Instant::now();
        match groq.list_models(&ctx).await {
            Ok(list) => {
                let mut ids: Vec<String> = list.into_iter().map(|m| m.id).collect();
                ids.sort();
                let count = ids.len();
                let mut live = lock(&models_state.live);
                live.groq = ids;
                live.groq_loaded = true;
                live.checked_at_ms = Some(now_millis());
                tracing::info!(
                    action = "refresh_live_models",
                    slot = slot,
                    provider = "Groq",
                    latency_ms = start.elapsed().as_millis() as u64,
                    count = count,
                    "loaded live Groq models"
                );
            }
            Err(err) => {
                let msg = format!("Groq models list failed: {}", friendly_probe_error(&err));
                tracing::warn!(
                    action = "refresh_live_models",
                    slot = slot,
                    provider = "Groq",
                    error = "list_models_failed",
                    "failed to load live Groq models"
                );
                notes.push(msg);
            }
        }
    }

    if let Some((slot, ctx)) = find_usable_slot(settings_state, store.as_ref(), ProviderId::Gemini)
    {
        let start = Instant::now();
        match gemini.list_models(&ctx).await {
            Ok(list) => {
                let mut ids: Vec<String> = list.into_iter().map(|m| m.id).collect();
                ids.sort();
                let count = ids.len();
                let mut live = lock(&models_state.live);
                live.gemini = ids;
                live.gemini_loaded = true;
                live.checked_at_ms = Some(now_millis());
                tracing::info!(
                    action = "refresh_live_models",
                    slot = slot,
                    provider = "Gemini",
                    latency_ms = start.elapsed().as_millis() as u64,
                    count = count,
                    "loaded live Gemini models"
                );
            }
            Err(err) => {
                let msg = format!("Gemini models list failed: {}", friendly_probe_error(&err));
                tracing::warn!(
                    action = "refresh_live_models",
                    slot = slot,
                    provider = "Gemini",
                    error = "list_models_failed",
                    "failed to load live Gemini models"
                );
                notes.push(msg);
            }
        }
    }

    let selected = lock(&settings_state.settings).models.clone();
    let warnings = {
        let mut live = lock(&models_state.live);
        recompute_missing_warnings(&selected, &mut live);
        live.notes = notes;
        live.warnings.clone()
    };
    warnings
}

/// Runs first-run probes once when `first_run_probed` is false and a usable Groq key exists.
/// Leaves `browser_search` and `streaming_with_browser_search` as `Unknown` until Phase 5.
pub async fn run_first_run_probes_if_needed(
    settings_state: &Arc<SettingsState>,
    store: &Arc<dyn KeyStore>,
    models_state: &Arc<ModelsRuntimeState>,
    groq: &GroqAdapter,
    gemini: &GeminiAdapter,
) {
    let selected = lock(&settings_state.settings).models.clone();
    if selected.first_run_probed {
        return;
    }
    let Some((_slot, ctx)) = find_usable_slot(settings_state, store.as_ref(), ProviderId::Groq)
    else {
        return;
    };
    let targets = build_first_run_targets(&selected, ProviderId::Groq);
    if targets.is_empty() {
        return;
    }
    let mut reg_clone = lock(&models_state.registry).clone();
    let notes =
        probe_selected_models(&mut reg_clone, groq, gemini, &targets, &ctx, now_millis()).await;
    let _ = reg_clone.save_to(&models_state.cache_path);
    *lock(&models_state.registry) = reg_clone;
    if !notes.is_empty() {
        lock(&models_state.live).notes.extend(notes);
    }

    let saved = {
        let mut s = lock(&settings_state.settings);
        s.models.first_run_probed = true;
        s.clone()
    };
    let _ = crate::settings_store::save_to(&settings_state.path, &saved);
    tracing::info!(
        action = "first_run_probes",
        provider = "Groq",
        count = targets.len(),
        "completed first-run capability probes"
    );
}

/// Timeout used ONLY by the manual **Test** button in Settings > Models so slower cold
/// provider responses (e.g. Gemini) do not falsely time out. Real answer timeouts and the
/// 90 s operation deadline stay unchanged.
pub const MANUAL_PROBE_TIMEOUT: Duration = Duration::from_secs(30);

pub struct ProbeRequest<'a> {
    pub provider: ProviderId,
    pub model_id: &'a str,
    pub task: TaskKind,
}

/// Runs live capability probe(s) for one model selected in the Models tab and saves the cache.
pub async fn probe_single_model_inner(
    settings_state: &Arc<SettingsState>,
    store: &Arc<dyn KeyStore>,
    models_state: &Arc<ModelsRuntimeState>,
    groq: &GroqAdapter,
    gemini: &GeminiAdapter,
    req: ProbeRequest<'_>,
) -> (bool, String) {
    let provider = req.provider;
    let model = req.model_id.trim();
    let task = req.task;
    if model.is_empty() {
        return (false, "Pick a model ID first.".to_string());
    }
    if task == TaskKind::WebSearch && provider != ProviderId::Groq {
        return (false, "Web search is Groq-only in v1.".to_string());
    }
    let Some((_slot, mut ctx)) = find_usable_slot(settings_state, store.as_ref(), provider) else {
        return (
            false,
            format!(
                "No usable enabled {} key found. Add or re-enter one in Settings > Keys.",
                provider.display_name()
            ),
        );
    };
    ctx.timeout = MANUAL_PROBE_TIMEOUT;

    let total_start = Instant::now();
    let now = now_millis();
    let mut reg = lock(&models_state.registry).clone();
    let mut msgs = Vec::new();
    let mut all_ok = true;

    match task {
        TaskKind::Chat => {
            let t0 = Instant::now();
            let r = probe_chat(groq, gemini, provider, model, &ctx).await;
            let secs = t0.elapsed().as_secs_f64();
            record_step(
                &mut reg,
                provider,
                model,
                Capability::Chat,
                r.as_ref(),
                &ctx.api_key,
                now,
                "chat",
                secs,
                &mut msgs,
                &mut all_ok,
            );
            // For Gemini, also probe Vision so Settings > Models shows vision support directly.
            if provider == ProviderId::Gemini {
                let tv = Instant::now();
                let rv = probe_vision(groq, gemini, provider, model, &ctx).await;
                let secs_v = tv.elapsed().as_secs_f64();
                record_step(
                    &mut reg,
                    provider,
                    model,
                    Capability::Vision,
                    rv.as_ref(),
                    &ctx.api_key,
                    now,
                    "vision",
                    secs_v,
                    &mut msgs,
                    &mut all_ok,
                );
            }
            let t1 = Instant::now();
            let rs = probe_streaming_chat(groq, gemini, provider, model, &ctx).await;
            let secs1 = t1.elapsed().as_secs_f64();
            record_step(
                &mut reg,
                provider,
                model,
                Capability::StreamingChat,
                rs.as_ref(),
                &ctx.api_key,
                now,
                "stream",
                secs1,
                &mut msgs,
                &mut all_ok,
            );
        }
        TaskKind::Vision => {
            let t0 = Instant::now();
            let rc = probe_chat(groq, gemini, provider, model, &ctx).await;
            let secs0 = t0.elapsed().as_secs_f64();
            record_step(
                &mut reg,
                provider,
                model,
                Capability::Chat,
                rc.as_ref(),
                &ctx.api_key,
                now,
                "chat",
                secs0,
                &mut msgs,
                &mut all_ok,
            );
            let t1 = Instant::now();
            let rv = probe_vision(groq, gemini, provider, model, &ctx).await;
            let secs1 = t1.elapsed().as_secs_f64();
            record_step(
                &mut reg,
                provider,
                model,
                Capability::Vision,
                rv.as_ref(),
                &ctx.api_key,
                now,
                "vision",
                secs1,
                &mut msgs,
                &mut all_ok,
            );
            let t2 = Instant::now();
            let rs = probe_streaming_chat(groq, gemini, provider, model, &ctx).await;
            let secs2 = t2.elapsed().as_secs_f64();
            record_step(
                &mut reg,
                provider,
                model,
                Capability::StreamingChat,
                rs.as_ref(),
                &ctx.api_key,
                now,
                "stream",
                secs2,
                &mut msgs,
                &mut all_ok,
            );
        }
        TaskKind::Stt => {
            if provider != ProviderId::Groq {
                return (false, "Speech-to-text is Groq-only in v1.".to_string());
            }
            let t0 = Instant::now();
            let r = probe_stt(groq, model, &ctx).await;
            let secs = t0.elapsed().as_secs_f64();
            record_step(
                &mut reg,
                provider,
                model,
                Capability::Stt,
                r.as_ref(),
                &ctx.api_key,
                now,
                "stt",
                secs,
                &mut msgs,
                &mut all_ok,
            );
        }
        TaskKind::WebSearch => {
            let t0 = Instant::now();
            let r = probe_browser_search(groq, model, &ctx).await;
            let secs0 = t0.elapsed().as_secs_f64();
            record_step(
                &mut reg,
                provider,
                model,
                Capability::BrowserSearch,
                r.as_ref(),
                &ctx.api_key,
                now,
                "web",
                secs0,
                &mut msgs,
                &mut all_ok,
            );
            let t1 = Instant::now();
            let rs = probe_streaming_with_browser_search(groq, model, &ctx).await;
            let secs1 = t1.elapsed().as_secs_f64();
            record_step(
                &mut reg,
                provider,
                model,
                Capability::StreamingWithBrowserSearch,
                rs.as_ref(),
                &ctx.api_key,
                now,
                "web_stream",
                secs1,
                &mut msgs,
                &mut all_ok,
            );
        }
    }

    let total_secs = total_start.elapsed().as_secs_f64();
    let _ = reg.save_to(&models_state.cache_path);
    *lock(&models_state.registry) = reg;
    tracing::info!(
        action = "probe_model",
        provider = provider.display_name(),
        count = msgs.len(),
        latency_ms = total_start.elapsed().as_millis() as u64,
        "completed model capability probe"
    );
    (
        all_ok,
        format!("{model}: {} · total {total_secs:.1}s", msgs.join(" · ")),
    )
}

#[allow(clippy::too_many_arguments)]
fn record_step<T>(
    reg: &mut CapabilityRegistry,
    provider: ProviderId,
    model: &str,
    cap: Capability,
    res: Result<&T, &ProviderError>,
    api_key: &str,
    now_ms: u64,
    label: &str,
    elapsed_secs: f64,
    msgs: &mut Vec<String>,
    all_ok: &mut bool,
) {
    match reg.record_probe(provider, model, cap, res.map(|_| ()), now_ms) {
        Ok(TriState::Yes) => msgs.push(format!("{label}=yes ({elapsed_secs:.1}s)")),
        Ok(TriState::No) => {
            *all_ok = false;
            let detail = res
                .err()
                .map(|e| format!(" ({})", e.probe_detail(api_key)))
                .unwrap_or_default();
            msgs.push(format!("{label}=no{detail} ({elapsed_secs:.1}s)"));
        }
        Ok(TriState::Unknown) => {
            *all_ok = false;
            msgs.push(format!("{label}=unknown ({elapsed_secs:.1}s)"));
        }
        Err(reason) => {
            *all_ok = false;
            let detail = res
                .err()
                .map(|e| format!(" ({})", e.probe_detail(api_key)))
                .unwrap_or_default();
            msgs.push(format!("{label}: {reason}{detail} ({elapsed_secs:.1}s)"));
        }
    }
}

fn friendly_probe_error(err: &ProviderError) -> &'static str {
    match err {
        ProviderError::Unauthorized => "key rejected (401/403)",
        ProviderError::RateLimited { .. } => "rate-limited (429)",
        ProviderError::TimedOut => "timed out",
        ProviderError::ServerError { .. } => "server error (5xx)",
        ProviderError::Network => "network error",
        ProviderError::ModelRetired { .. } => "model not found / retired",
        ProviderError::BadParameter { .. } => "bad parameter",
        ProviderError::BadRequest { .. } => "bad request (400)",
        ProviderError::ToolUseFailed => "model declined required tool",
        ProviderError::CapabilityUnsupported { .. } => "not supported",
        ProviderError::Cancelled => "cancelled",
        ProviderError::MalformedResponse => "unexpected response format",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_view_filters_eligible_vs_untested_and_marks_qwen_preview() {
        let reg = CapabilityRegistry::seeded();
        let selected = ModelSettings::default();
        let live = LiveModelsCache {
            groq: vec![
                "openai/gpt-oss-20b".to_string(),
                "whisper-large-v3-turbo".to_string(),
                "qwen/qwen3.8-27b".to_string(),
            ],
            gemini: vec!["candidate-gemini".to_string()],
            groq_loaded: true,
            gemini_loaded: true,
            warnings: vec![],
            notes: vec![],
            checked_at_ms: Some(1),
        };
        let view = build_models_view(&selected, &reg, &live, true, true);
        let vision = view
            .tasks
            .iter()
            .find(|t| t.task_id == "vision_groq")
            .unwrap();
        assert!(vision.eligible.is_empty());
        assert_eq!(vision.untested.len(), 1);
        assert_eq!(vision.untested[0].id, "qwen/qwen3.8-27b");
        assert!(vision.untested[0].is_preview);

        let web = view.tasks.iter().find(|t| t.task_id == "web_groq").unwrap();
        assert!(web.note.as_deref().unwrap().contains("browser_search"));

        let gem = view
            .tasks
            .iter()
            .find(|t| t.task_id == "gemini_fallback")
            .unwrap();
        assert_eq!(gem.selected, None);
        assert_eq!(gem.untested[0].id, "candidate-gemini");
    }

    #[test]
    fn recompute_missing_warnings_flags_retired_default() {
        let selected = ModelSettings::default();
        let mut live = LiveModelsCache {
            groq: vec!["whisper-large-v3-turbo".to_string()],
            groq_loaded: true,
            ..Default::default()
        };
        recompute_missing_warnings(&selected, &mut live);
        assert_eq!(
            live.warnings,
            vec![
                "Model openai/gpt-oss-20b is no longer available. Choose another in Settings > Models.",
                "Model qwen/qwen3.8-27b is no longer available. Choose another in Settings > Models.",
            ]
        );
    }

    #[test]
    fn deprecated_model_warning_flags_gemini_3_5_flash() {
        let w = deprecated_model_warning("gemini-3.5-flash").unwrap();
        assert!(w.contains("deprecated"));
        assert!(w.contains("gemini-3.6-flash"));
        assert!(deprecated_model_warning("openai/gpt-oss-20b").is_none());
    }
}
