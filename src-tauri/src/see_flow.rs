//! Real See flow (spec sections 6 & 7):
//! 1. Status already shows `"Looking at screen"` before this task starts (< 100 ms).
//! 2. Captures the monitor under the cursor into memory (or reuses the stored JPEG on Retry).
//! 3. Sends JPEG to Groq Vision (`qwen/qwen3.8-27b`, `reasoning_effort: "none"`) with automatic
//!    Gemini vision fallback if configured and passing the Vision probe.
//! 4. With no usable Gemini vision model, surfaces the real Groq error directly (never crashes,
//!    never waits on Gemini).
//! 5. Tags completed answers `"from screen"`.
//! 6. Never writes screenshots to disk and never logs image bytes or base64 data.

use crate::capture;
use crate::defaults::{CHAT_FIRST_TOKEN_TIMEOUT, SEE_USER_PROMPT};
use crate::diag::lock;
use crate::errors::TallyError;
use crate::key_pool;
use crate::models_ui::ModelsRuntimeState;
use crate::operation::{OpHandle, OperationController};
use crate::providers::{ChatRequest, ImagePart, ProviderId};
use crate::settings_store::SettingsState;
use crate::status::OpState;
use crate::KeyRuntimeState;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub async fn run_see_operation(
    controller: Arc<OperationController>,
    handle: OpHandle,
    settings_state: Arc<SettingsState>,
    keys: Arc<KeyRuntimeState>,
    models_state: Arc<ModelsRuntimeState>,
    reused_jpeg: Option<Vec<u8>>,
) {
    let jpeg_bytes = match reused_jpeg {
        Some(bytes) if !bytes.is_empty() => bytes,
        _ => {
            let cap_res = tokio::task::spawn_blocking(capture::capture_cursor_monitor).await;
            if handle.token.is_cancelled() {
                return;
            }
            match cap_res {
                Ok(Ok(img)) => {
                    tracing::info!(
                        op_id = handle.op_id,
                        action = "see_capture",
                        latency_ms = img.capture_ms,
                        count = img.size_kb(),
                        "screen captured ({}x{}, step {})",
                        img.width,
                        img.height,
                        img.ladder_step
                    );
                    if !controller.try_set_see_image(&handle, img.jpeg_bytes.clone()) {
                        return;
                    }
                    img.jpeg_bytes
                }
                Ok(Err(e)) => {
                    tracing::warn!(
                        op_id = handle.op_id,
                        action = "see_capture",
                        error = "capture_failed",
                        "screen capture failed: {e}"
                    );
                    controller.try_fail(&handle, TallyError::NetworkDown);
                    return;
                }
                Err(_) => {
                    controller.try_fail(&handle, TallyError::NetworkDown);
                    return;
                }
            }
        }
    };

    if handle.token.is_cancelled() {
        return;
    }

    let _ = controller.try_set_stage(&handle, OpState::Streaming);

    // Snapshot active profile ONCE at start so switching profiles mid-answer only affects the
    // next request.
    let (selected, profile) = {
        let s = lock(&settings_state.settings);
        (
            s.models.clone(),
            crate::profiles::active_profile(&s.profiles, &s.active_profile),
        )
    };
    let mut default_models = BTreeMap::new();
    if let Some(vis) = selected.vision_groq.filter(|s| !s.is_empty()) {
        default_models.insert(ProviderId::Groq, vis);
    }
    if let Some(gem) = selected.gemini_fallback.filter(|s| !s.is_empty()) {
        default_models.insert(ProviderId::Gemini, gem);
    }

    let primary_model = default_models
        .get(&ProviderId::Groq)
        .or_else(|| default_models.get(&ProviderId::Gemini))
        .cloned()
        .unwrap_or_default();

    if primary_model.is_empty() {
        controller.try_fail(
            &handle,
            TallyError::NoKeyForTask {
                task: "vision".to_string(),
            },
        );
        return;
    }

    let req = ChatRequest {
        model: primary_model,
        system_prompt: Some(crate::prompt_builder::build_system_prompt(&profile, false)),
        user_text: SEE_USER_PROMPT.to_string(),
        image: Some(ImagePart {
            mime_type: "image/jpeg".to_string(),
            bytes: jpeg_bytes,
        }),
        stream: true,
        enable_browser_search: false,
    };

    let started = Instant::now();
    let mut res = key_pool::run_chat_with_failover(
        &controller,
        &handle,
        &keys.pool,
        &models_state.registry,
        &keys.groq,
        &keys.gemini,
        &default_models,
        &req,
        CHAT_FIRST_TOKEN_TIMEOUT,
        Duration::from_millis(250),
    )
    .await;

    // Spec section 6: if rejected for image size, re-encode one ladder step smaller and retry once
    // inside the same operation and 90 s deadline.
    if let Err(TallyError::ModelLacksCapability { ref task, .. }) = res {
        let lower = task.to_ascii_lowercase();
        if lower.contains("too large") || lower.contains("exceed") || lower.contains("payload") {
            if let Some(ref img) = req.image {
                if let Ok(smaller) = capture::reencode_jpeg_smaller(&img.bytes, 0) {
                    let size_kb = smaller.size_kb();
                    let _ = controller.try_set_see_image(&handle, smaller.jpeg_bytes.clone());
                    let mut retry_req = req.clone();
                    retry_req.image = Some(ImagePart {
                        mime_type: "image/jpeg".to_string(),
                        bytes: smaller.jpeg_bytes,
                    });
                    tracing::info!(
                        op_id = handle.op_id,
                        action = "see_reencode_retry",
                        count = size_kb,
                        "retrying see with smaller image ({}x{})",
                        smaller.width,
                        smaller.height
                    );
                    res = key_pool::run_chat_with_failover(
                        &controller,
                        &handle,
                        &keys.pool,
                        &models_state.registry,
                        &keys.groq,
                        &keys.gemini,
                        &default_models,
                        &retry_req,
                        CHAT_FIRST_TOKEN_TIMEOUT,
                        Duration::from_millis(250),
                    )
                    .await;
                }
            }
        }
    }
    let total_ms = started.elapsed().as_millis() as u64;

    match res {
        Ok(resp) => {
            controller.try_finish(&handle, vec![], vec!["from screen".to_string()]);
            tracing::info!(
                op_id = handle.op_id,
                action = "see_finished",
                latency_ms = total_ms,
                answer_len = resp.text.len(),
                "see operation finished"
            );
        }
        Err(TallyError::Cancelled) => {}
        Err(err) => {
            tracing::warn!(
                op_id = handle.op_id,
                action = "see_failed",
                latency_ms = total_ms,
                error = "vision_failed",
                "see operation failed"
            );
            controller.try_fail(&handle, err);
        }
    }
}
