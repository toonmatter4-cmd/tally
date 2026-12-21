//! Real Listen flow (spec sections 5 & 7):
//! 1. Copies the rolling ring buffer snapshot once (or reuses `Transcript` on Retry).
//! 2. Trims leading/trailing silence (~20 ms RMS frames); `< 0.7 s` -> `"Nothing heard recently."`.
//! 3. Encodes 16 kHz mono PCM WAV strictly in memory (never touches disk).
//! 4. Transcribes via Groq Whisper (`TRANSCRIPTION_TIMEOUT = 15 s`, fails over across Groq keys
//!    only — **NEVER** Gemini).
//! 5. Applies exact full-phrase Whisper hallucination filter; empty -> `"Didn't catch anything."`.
//! 6. Emits the `Heard` line and upgrades `last_input` to `Transcript`.
//! 7. Sends the transcript through `run_chat_with_failover` (Groq first, optional Gemini fallback).
//! 8. Privacy: never logs transcript text, audio bytes, or answer text.

use crate::audio::wav::{
    encode_wav_pcm16_mono, has_enough_speech, is_whisper_hallucination, trim_silence,
    SILENCE_RMS_THRESHOLD, TARGET_SAMPLE_RATE,
};
use crate::capabilities::{CapabilityRegistry, TaskKind};
use crate::defaults::{
    BROWSER_SEARCH_FIRST_TOKEN_TIMEOUT, CHAT_FIRST_TOKEN_TIMEOUT, TRANSCRIPTION_TIMEOUT,
};
use crate::diag::lock;
use crate::errors::TallyError;
use crate::key_pool::{self, cancellable_backoff, KeyPool};
use crate::models_ui::ModelsRuntimeState;
use crate::operation::{effective_timeout, OpHandle, OperationController};
use crate::providers::groq::GroqAdapter;
use crate::providers::{CallContext, ChatRequest, ProviderError, ProviderId};
use crate::settings_store::SettingsState;
use crate::status::{KeyStatus, OpState};
use crate::web_routing::{format_web_tags, MarkerDecision, NeedsWebDetector, WebMode};
use crate::KeyRuntimeState;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::time::Instant as TokioInstant;

/// Formats the spec section 7 Listen user prompt around `transcript`.
pub fn build_listen_user_prompt(transcript: &str) -> String {
    format!(
        "This is audio that was just playing on my computer (usually a meeting): \"{transcript}\". \
         If it contains a question or request, answer the most recent one. \
         Ignore anything that is not a question or request."
    )
}

/// Converts raw little-endian PCM16 bytes stored inside `InputData::AudioSnapshot` back to `i16`.
pub fn pcm_bytes_to_i16(bytes: &[u8]) -> Vec<i16> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&[lo, hi]| i16::from_le_bytes([lo, hi]))
        .collect()
}

pub fn i16_to_pcm_bytes(samples: &[i16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * 2);
    for &s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

/// Transcribes in-memory WAV bytes across **Groq keys only** (NEVER Gemini), using
/// `TRANSCRIPTION_TIMEOUT` (15 s) and sharing the operation's 90 s deadline.
#[allow(clippy::too_many_arguments)]
pub async fn transcribe_groq_with_failover(
    controller: &Arc<OperationController>,
    handle: &OpHandle,
    pool: &Mutex<KeyPool>,
    registry: &Mutex<CapabilityRegistry>,
    groq: &GroqAdapter,
    stt_model: &str,
    wav_bytes: Vec<u8>,
    backoff_delay: Duration,
) -> Result<String, TallyError> {
    let mut default_models = BTreeMap::new();
    default_models.insert(ProviderId::Groq, stt_model.to_string());

    let (candidates, total_slots) = {
        let p = lock(pool);
        let r = lock(registry);
        let total = p.slots.len() as u8;
        (
            p.candidates(TaskKind::Stt, &default_models, &r, TokioInstant::now()),
            total,
        )
    };
    if candidates.is_empty() {
        return Err(lock(pool).exhausted_error(TaskKind::Stt, TokioInstant::now()));
    }

    let num_candidates = candidates.len();
    let mut last_err: Option<TallyError> = None;
    for (idx, cand) in candidates.into_iter().enumerate() {
        if cand.provider != ProviderId::Groq {
            continue;
        }
        if handle.token.is_cancelled() {
            return Err(TallyError::Cancelled);
        }
        let Some(timeout) = effective_timeout(TRANSCRIPTION_TIMEOUT, handle.deadline) else {
            return Err(TallyError::TimedOut);
        };
        let _ = controller.try_set_key_status(
            handle,
            KeyStatus {
                slot: cand.slot,
                total: total_slots,
                provider: "groq".to_string(),
                health: "ok".to_string(),
            },
        );
        let ctx = CallContext {
            api_key: cand.api_key.clone(),
            base_url: cand.base_url.clone(),
            timeout,
            cancel: handle.token.clone(),
        };
        let res = groq.transcribe(&ctx, &cand.model, wav_bytes.clone()).await;
        match res {
            Ok(text) => return Ok(text),
            Err(ProviderError::Cancelled) => return Err(TallyError::Cancelled),
            Err(ProviderError::TimedOut)
                if effective_timeout(TRANSCRIPTION_TIMEOUT, handle.deadline).is_none() =>
            {
                return Err(TallyError::TimedOut);
            }
            Err(ProviderError::Unauthorized) => {
                last_err = Some(TallyError::KeyInvalid { slot: cand.slot });
                lock(pool).mark_invalid(cand.slot);
                let _ = controller.try_set_key_status(
                    handle,
                    KeyStatus {
                        slot: cand.slot,
                        total: total_slots,
                        provider: "groq".to_string(),
                        health: "invalid".to_string(),
                    },
                );
            }
            Err(ProviderError::RateLimited { retry_after_secs }) => {
                last_err = Some(TallyError::AllKeysExhausted {
                    retry_after_secs: retry_after_secs.unwrap_or(key_pool::DEFAULT_COOLDOWN_SECS),
                });
                lock(pool).mark_rate_limited(
                    cand.slot,
                    &cand.model,
                    retry_after_secs,
                    TokioInstant::now(),
                );
            }
            Err(ref err) => {
                last_err = Some(err.to_tally_error(cand.slot, "stt", &cand.model));
                lock(pool).mark_rate_limited(cand.slot, &cand.model, None, TokioInstant::now());
            }
        }
        if idx + 1 < num_candidates {
            cancellable_backoff(backoff_delay, handle.deadline, &handle.token).await?;
        }
    }

    if let Some(err) = last_err {
        return Err(err);
    }
    Err(lock(pool).exhausted_error(TaskKind::Stt, TokioInstant::now()))
}

pub enum ListenInput {
    AudioSamples(Vec<i16>),
    Transcript(String),
}

pub async fn run_listen_operation(
    controller: Arc<OperationController>,
    handle: OpHandle,
    settings_state: Arc<SettingsState>,
    keys: Arc<KeyRuntimeState>,
    models_state: Arc<ModelsRuntimeState>,
    input: ListenInput,
) {
    let started = Instant::now();
    let (selected, profile) = {
        let s = lock(&settings_state.settings);
        (
            s.models.clone(),
            crate::profiles::active_profile(&s.profiles, &s.active_profile),
        )
    };

    let transcript = match input {
        ListenInput::Transcript(t) => t,
        ListenInput::AudioSamples(samples) => {
            let trimmed = trim_silence(&samples, TARGET_SAMPLE_RATE, SILENCE_RMS_THRESHOLD);
            if !has_enough_speech(trimmed, TARGET_SAMPLE_RATE) {
                tracing::info!(
                    op_id = handle.op_id,
                    action = "listen_short_audio",
                    "not enough speech in buffer"
                );
                controller.try_fail(&handle, TallyError::NothingHeardRecently);
                return;
            }
            let wav = encode_wav_pcm16_mono(trimmed, TARGET_SAMPLE_RATE);
            let wav_kb = wav.len().div_ceil(1024);
            tracing::info!(
                op_id = handle.op_id,
                action = "listen_transcribe",
                count = wav_kb,
                "sending wav to groq stt"
            );
            if !controller.try_set_stage(&handle, OpState::Transcribing) {
                return;
            }
            let raw = match transcribe_groq_with_failover(
                &controller,
                &handle,
                &keys.pool,
                &models_state.registry,
                &keys.groq,
                &selected.stt_groq,
                wav,
                Duration::from_millis(250),
            )
            .await
            {
                Ok(t) => t,
                Err(TallyError::Cancelled) => return,
                Err(err) => {
                    controller.try_fail(&handle, err);
                    return;
                }
            };
            if is_whisper_hallucination(&raw) {
                tracing::info!(
                    op_id = handle.op_id,
                    action = "listen_hallucination_filtered",
                    "transcript matched full junk phrase"
                );
                controller.try_fail(&handle, TallyError::EmptyTranscript);
                return;
            }
            let clean = raw.trim().to_string();
            let _ = controller.try_upgrade_audio_to_transcript(&handle, clean.clone());
            clean
        }
    };

    if handle.token.is_cancelled() {
        return;
    }
    if !controller.try_emit_heard(&handle, transcript.clone()) {
        return;
    }
    if !controller.try_set_stage(&handle, OpState::Streaming) {
        return;
    }

    let mut default_models = BTreeMap::new();
    default_models.insert(ProviderId::Groq, selected.chat_groq.clone());
    if let Some(gem) = selected.gemini_fallback.filter(|s| !s.is_empty()) {
        default_models.insert(ProviderId::Gemini, gem);
    }

    let user_prompt = build_listen_user_prompt(&transcript);
    let plain_system = crate::prompt_builder::build_system_prompt(&profile, false);
    let auto_system = crate::prompt_builder::build_system_prompt(&profile, true);
    let plain_req = ChatRequest {
        model: selected.chat_groq.clone(),
        system_prompt: Some(plain_system.clone()),
        user_text: user_prompt.clone(),
        image: None,
        stream: true,
        enable_browser_search: false,
    };
    let web_req = ChatRequest {
        model: selected.web_groq.clone(),
        system_prompt: Some(format!(
            "{plain_system}\nIf you cannot find the answer online, reply exactly: Not found online."
        )),
        user_text: user_prompt.clone(),
        image: None,
        stream: true,
        enable_browser_search: true,
    };

    let res = match profile.web.mode {
        WebMode::Never => {
            key_pool::run_chat_with_failover(
                &controller,
                &handle,
                &keys.pool,
                &models_state.registry,
                &keys.groq,
                &keys.gemini,
                &default_models,
                &plain_req,
                CHAT_FIRST_TOKEN_TIMEOUT,
                Duration::from_millis(250),
            )
            .await
        }
        WebMode::Always => {
            let _ = controller.try_set_stage(&handle, OpState::Searching);
            key_pool::run_web_search_with_fallback(
                &controller,
                &handle,
                &keys.pool,
                &models_state.registry,
                &keys.groq,
                &keys.gemini,
                &default_models,
                &web_req,
                &plain_req,
                BROWSER_SEARCH_FIRST_TOKEN_TIMEOUT,
                Duration::from_millis(250),
            )
            .await
        }
        WebMode::Auto => {
            // Spec section 7 `auto` first pass: ask normal text model with PRIORITY RULE and hold
            // back any prefix of `NEEDS_WEB` so a partial marker never leaks to the overlay.
            let first_pass = {
                let mut detector = NeedsWebDetector::new();
                let mut escalated = false;
                let auto_req = ChatRequest {
                    system_prompt: Some(auto_system),
                    ..plain_req.clone()
                };
                let (first_cand, total_slots) = {
                    let p = lock(&keys.pool);
                    let r = lock(&models_state.registry);
                    let total = p.slots.len() as u8;
                    (
                        p.candidates(TaskKind::Chat, &default_models, &r, TokioInstant::now())
                            .into_iter()
                            .next(),
                        total,
                    )
                };
                if let Some(cand) = first_cand {
                    if let Some(timeout) =
                        effective_timeout(CHAT_FIRST_TOKEN_TIMEOUT, handle.deadline)
                    {
                        let _ = controller.try_set_key_status(
                            &handle,
                            KeyStatus {
                                slot: cand.slot,
                                total: total_slots,
                                provider: cand.provider.display_name().to_ascii_lowercase(),
                                health: "ok".to_string(),
                            },
                        );
                        let ctx = CallContext {
                            api_key: cand.api_key.clone(),
                            base_url: cand.base_url.clone(),
                            timeout,
                            cancel: handle.token.clone(),
                        };
                        let mut req_m = auto_req;
                        req_m.model = cand.model.clone();
                        let ctrl_ref = &controller;
                        let h_ref = &handle;
                        let res = match cand.provider {
                            ProviderId::Groq => {
                                keys.groq
                                    .chat_stream(&ctx, &req_m, |d| match detector.feed(d) {
                                        MarkerDecision::Hold => {}
                                        MarkerDecision::Recognized => escalated = true,
                                        MarkerDecision::Release(t) => {
                                            if !t.is_empty() {
                                                let _ = ctrl_ref.try_append_answer_delta(h_ref, t);
                                            }
                                        }
                                    })
                                    .await
                            }
                            ProviderId::Gemini => {
                                keys.gemini
                                    .chat_stream(&ctx, &req_m, |d| match detector.feed(d) {
                                        MarkerDecision::Hold => {}
                                        MarkerDecision::Recognized => escalated = true,
                                        MarkerDecision::Release(t) => {
                                            if !t.is_empty() {
                                                let _ = ctrl_ref.try_append_answer_delta(h_ref, t);
                                            }
                                        }
                                    })
                                    .await
                            }
                        };
                        match detector.finish() {
                            MarkerDecision::Recognized => escalated = true,
                            MarkerDecision::Release(t) => {
                                if !t.is_empty() {
                                    let _ = controller.try_append_answer_delta(&handle, t);
                                }
                            }
                            MarkerDecision::Hold => {}
                        }
                        if escalated {
                            Some(Ok(None)) // escalate to browser_search in the same operation
                        } else {
                            match res {
                                Ok(r) => Some(Ok(Some(r))),
                                Err(ProviderError::Cancelled) => Some(Err(TallyError::Cancelled)),
                                Err(_) => {
                                    let _ = controller.try_clear_partial_for_retry(&handle);
                                    None
                                }
                            }
                        }
                    } else {
                        Some(Err(TallyError::TimedOut))
                    }
                } else {
                    None
                }
            };

            match first_pass {
                Some(Ok(Some(resp))) => Ok(resp),
                Some(Err(e)) => Err(e),
                Some(Ok(None)) => {
                    // Escalate to Groq browser_search inside the same opId and 90 s deadline!
                    let _ = controller.try_clear_partial_for_retry(&handle);
                    let _ = controller.try_set_stage(&handle, OpState::Searching);
                    key_pool::run_web_search_with_fallback(
                        &controller,
                        &handle,
                        &keys.pool,
                        &models_state.registry,
                        &keys.groq,
                        &keys.gemini,
                        &default_models,
                        &web_req,
                        &plain_req,
                        BROWSER_SEARCH_FIRST_TOKEN_TIMEOUT,
                        Duration::from_millis(250),
                    )
                    .await
                }
                None => {
                    key_pool::run_chat_with_failover(
                        &controller,
                        &handle,
                        &keys.pool,
                        &models_state.registry,
                        &keys.groq,
                        &keys.gemini,
                        &default_models,
                        &plain_req,
                        CHAT_FIRST_TOKEN_TIMEOUT,
                        Duration::from_millis(250),
                    )
                    .await
                }
            }
        }
    };
    let total_ms = started.elapsed().as_millis() as u64;

    match res {
        Ok(resp) => {
            let tags = format_web_tags(resp.executed_browser_search, resp.fallback_no_web);
            let sources = if profile.web.show_sources {
                resp.sources.clone()
            } else {
                Vec::new()
            };
            controller.try_finish(&handle, sources, tags);
            tracing::info!(
                op_id = handle.op_id,
                action = "listen_finished",
                latency_ms = total_ms,
                heard_len = transcript.len(),
                answer_len = resp.text.len(),
                source_count = resp.sources.len(),
                "listen operation finished"
            );
        }
        Err(TallyError::Cancelled) => {}
        Err(err) => {
            tracing::warn!(
                op_id = handle.op_id,
                action = "listen_failed",
                latency_ms = total_ms,
                error = "listen_failed",
                "listen operation failed"
            );
            controller.try_fail(&handle, err);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::key_pool::SlotConfig;
    use crate::providers::test_servers::{FakeGroqServer, GroqMode};
    use crate::status::{MeetingState, RecordingSink};

    #[tokio::test]
    async fn stt_fails_over_between_groq_keys_and_never_uses_gemini() {
        let bad = FakeGroqServer::start(GroqMode::Unauthorized).await;
        let good = FakeGroqServer::start(GroqMode::Ok).await;
        let groq = GroqAdapter::new().unwrap();
        let sink = RecordingSink::arc();
        let ctrl = Arc::new(OperationController::new(
            sink,
            tokio::runtime::Handle::current(),
        ));
        ctrl.set_meeting_state(MeetingState::Buffering, 5, 0.2);
        let reg = Mutex::new(CapabilityRegistry::seeded());

        // 1) Gemini-only pool MUST return ListenNeedsGroqKey.
        let mut p_gem = KeyPool::new();
        p_gem.upsert_slot(SlotConfig {
            slot: 1,
            provider: ProviderId::Gemini,
            enabled: true,
            api_key: "gem".to_string(),
            base_url: None,
            model_overrides: BTreeMap::new(),
        });
        let h0 = ctrl.start_listen(vec![1]).unwrap();
        let err = transcribe_groq_with_failover(
            &ctrl,
            &h0,
            &Mutex::new(p_gem),
            &reg,
            &groq,
            "whisper-large-v3-turbo",
            vec![0; 64],
            Duration::ZERO,
        )
        .await
        .unwrap_err();
        assert_eq!(err, TallyError::ListenNeedsGroqKey);
        ctrl.cancel();

        // 2) Groq slot 1 (401) -> fails over to Groq slot 2 (200).
        let mut p_groq = KeyPool::new();
        p_groq.upsert_slot(SlotConfig {
            slot: 1,
            provider: ProviderId::Groq,
            enabled: true,
            api_key: "bad".to_string(),
            base_url: Some(bad.base_url.clone()),
            model_overrides: BTreeMap::new(),
        });
        p_groq.upsert_slot(SlotConfig {
            slot: 2,
            provider: ProviderId::Groq,
            enabled: true,
            api_key: "good".to_string(),
            base_url: Some(good.base_url.clone()),
            model_overrides: BTreeMap::new(),
        });
        let h1 = ctrl.start_listen(vec![1]).unwrap();
        let text = transcribe_groq_with_failover(
            &ctrl,
            &h1,
            &Mutex::new(p_groq),
            &reg,
            &groq,
            "whisper-large-v3-turbo",
            vec![0; 64],
            Duration::ZERO,
        )
        .await
        .unwrap();
        assert_eq!(text, "Hello from fake whisper.");
        assert_eq!(ctrl.status().key.slot, 2);
    }

    #[test]
    fn pcm_bytes_round_trip() {
        let orig = vec![0i16, 1234, -5678, i16::MAX, i16::MIN];
        let bytes = i16_to_pcm_bytes(&orig);
        assert_eq!(pcm_bytes_to_i16(&bytes), orig);
    }
}
