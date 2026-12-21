//! Key pool & failover routing (spec section 9).
//!
//! - 3 slots, ordered by provider priority (Groq first, then Gemini) then slot number.
//! - Tracks health per `(slot, model)` in memory (`Ok`, `CoolingDown`, `Invalid`).
//! - Updating a slot's key, provider, or base URL resets its health/invalid state.
//! - `cancellable_backoff` respects the operation's `CancellationToken` and 90 s deadline
//!   (never starts a retry with under `MIN_ATTEMPT_REMAINING = 3 s` left).

use crate::capabilities::{CapabilityRegistry, TaskKind};
use crate::defaults::MIN_ATTEMPT_REMAINING;
use crate::errors::TallyError;
use crate::operation::{effective_timeout, OpHandle, OperationController};
use crate::providers::gemini::GeminiAdapter;
use crate::providers::groq::GroqAdapter;
use crate::providers::{CallContext, ChatRequest, ChatResponse, ProviderError, ProviderId};
use crate::status::KeyStatus;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

pub const DEFAULT_COOLDOWN_SECS: u64 = 30;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotConfig {
    pub slot: u8,
    pub provider: ProviderId,
    pub enabled: bool,
    pub api_key: String,
    pub base_url: Option<String>,
    pub model_overrides: BTreeMap<TaskKind, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SlotHealth {
    Ok,
    CoolingDown { until: Instant },
    Invalid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub slot: u8,
    pub provider: ProviderId,
    pub model: String,
    pub api_key: String,
    pub base_url: Option<String>,
}

pub struct KeyPool {
    pub(crate) slots: BTreeMap<u8, SlotConfig>,
    /// Slot-level invalidation (401/403).
    invalid_slots: BTreeMap<u8, bool>,
    /// Slots whose key passed `Test` (models list) for the current key/provider/base URL.
    tested_ok_slots: BTreeMap<u8, bool>,
    /// Per `(slot, model)` cooldowns (429 / 5xx / timeout).
    cooldowns: BTreeMap<(u8, String), Instant>,
}

impl Default for KeyPool {
    fn default() -> Self {
        Self::new()
    }
}

impl KeyPool {
    pub fn new() -> Self {
        Self {
            slots: BTreeMap::new(),
            invalid_slots: BTreeMap::new(),
            tested_ok_slots: BTreeMap::new(),
            cooldowns: BTreeMap::new(),
        }
    }

    /// Inserts or updates a slot. If the key, provider, or base URL changed, resets that slot's
    /// invalid flag, tested flag (back to `untested`), and all cooldowns for it.
    pub fn upsert_slot(&mut self, cfg: SlotConfig) {
        let changed = match self.slots.get(&cfg.slot) {
            Some(old) => {
                old.api_key != cfg.api_key
                    || old.provider != cfg.provider
                    || old.base_url != cfg.base_url
            }
            None => true,
        };
        let slot_num = cfg.slot;
        self.slots.insert(slot_num, cfg);
        if changed {
            self.invalid_slots.remove(&slot_num);
            self.tested_ok_slots.remove(&slot_num);
            self.cooldowns.retain(|(s, _), _| *s != slot_num);
        }
    }

    pub fn slot_health(&self, slot: u8, model: &str, now: Instant) -> SlotHealth {
        if self.invalid_slots.get(&slot).copied().unwrap_or(false) {
            return SlotHealth::Invalid;
        }
        if let Some(until) = self.cooldowns.get(&(slot, model.to_string())) {
            if *until > now {
                return SlotHealth::CoolingDown { until: *until };
            }
        }
        SlotHealth::Ok
    }

    pub fn mark_invalid(&mut self, slot: u8) {
        self.tested_ok_slots.remove(&slot);
        self.invalid_slots.insert(slot, true);
    }

    /// Marks a slot as verified after `Test` succeeds.
    pub fn mark_tested_ok(&mut self, slot: u8) {
        self.invalid_slots.remove(&slot);
        self.tested_ok_slots.insert(slot, true);
    }

    /// Simple slot-level health label for the Settings > Keys UI (independent of model).
    /// Newly saved keys start as `"untested"` until `Test` succeeds.
    pub fn slot_status_label(&self, slot: u8, now: Instant) -> &'static str {
        let has_key = self
            .slots
            .get(&slot)
            .map(|c| !c.api_key.trim().is_empty())
            .unwrap_or(false);
        if !has_key {
            return "empty";
        }
        if self.invalid_slots.get(&slot).copied().unwrap_or(false) {
            return "invalid";
        }
        let cooling = self
            .cooldowns
            .iter()
            .any(|((s, _), until)| *s == slot && *until > now);
        if cooling {
            "cooling"
        } else if self.tested_ok_slots.get(&slot).copied().unwrap_or(false) {
            "ok"
        } else {
            "untested"
        }
    }

    pub fn mark_rate_limited(
        &mut self,
        slot: u8,
        model: &str,
        retry_after_secs: Option<u64>,
        now: Instant,
    ) {
        let secs = retry_after_secs.unwrap_or(DEFAULT_COOLDOWN_SECS);
        self.cooldowns
            .insert((slot, model.to_string()), now + Duration::from_secs(secs));
    }

    /// Returns healthy candidates ordered by provider priority (Groq first, then Gemini) and
    /// then by slot number, filtered by the capability registry (`Yes` only).
    pub fn candidates(
        &self,
        task: TaskKind,
        default_models: &BTreeMap<ProviderId, String>,
        registry: &CapabilityRegistry,
        now: Instant,
    ) -> Vec<Candidate> {
        let required = task.required_capabilities();
        let mut out = Vec::new();
        for cfg in self.slots.values() {
            if !cfg.enabled || cfg.api_key.trim().is_empty() {
                continue;
            }
            // STT and browser_search are Groq-only in v1.
            if matches!(task, TaskKind::Stt | TaskKind::WebSearch)
                && cfg.provider != ProviderId::Groq
            {
                continue;
            }
            let Some(model) = cfg
                .model_overrides
                .get(&task)
                .or_else(|| default_models.get(&cfg.provider))
            else {
                continue;
            };
            if !registry.can_do(cfg.provider, model, required) {
                continue;
            }
            if self.slot_health(cfg.slot, model, now) != SlotHealth::Ok {
                continue;
            }
            out.push(Candidate {
                slot: cfg.slot,
                provider: cfg.provider,
                model: model.clone(),
                api_key: cfg.api_key.clone(),
                base_url: cfg.base_url.clone(),
            });
        }
        out.sort_by_key(|c| (c.provider.priority(), c.slot));
        out
    }

    /// Returns the appropriate user-facing error when no candidate is currently usable.
    pub fn exhausted_error(&self, task: TaskKind, now: Instant) -> TallyError {
        if self
            .slots
            .values()
            .all(|s| !s.enabled || s.api_key.is_empty())
        {
            return TallyError::NoKeysConfigured;
        }
        if task == TaskKind::Stt
            && !self
                .slots
                .values()
                .any(|s| s.enabled && s.provider == ProviderId::Groq && !s.api_key.is_empty())
        {
            return TallyError::ListenNeedsGroqKey;
        }
        let soonest = self
            .cooldowns
            .values()
            .filter(|&&until| until > now)
            .map(|until| until.saturating_duration_since(now).as_secs().max(1))
            .min();
        if let Some(secs) = soonest {
            return TallyError::AllKeysExhausted {
                retry_after_secs: secs,
            };
        }
        TallyError::NoKeyForTask {
            task: format!("{task:?}").to_ascii_lowercase(),
        }
    }
}

/// Sleeps for `min(delay, deadline - now)` while respecting `cancel` and the 3 s floor.
/// Returns `Ok(())` if it's safe to make another attempt, or `Err(Cancelled | TimedOut)`.
pub async fn cancellable_backoff(
    delay: Duration,
    deadline: Instant,
    cancel: &CancellationToken,
) -> Result<(), TallyError> {
    let now = Instant::now();
    let remaining = deadline.saturating_duration_since(now);
    if remaining < MIN_ATTEMPT_REMAINING {
        return Err(TallyError::TimedOut);
    }
    let sleep_for = delay.min(remaining.saturating_sub(MIN_ATTEMPT_REMAINING));
    if sleep_for.is_zero() {
        return if cancel.is_cancelled() {
            Err(TallyError::Cancelled)
        } else {
            Ok(())
        };
    }
    tokio::select! {
        () = cancel.cancelled() => Err(TallyError::Cancelled),
        () = tokio::time::sleep_until(deadline) => Err(TallyError::TimedOut),
        () = tokio::time::sleep(sleep_for) => Ok(()),
    }
}

/// Real async chat execution with failover across `KeyPool` candidates (Groq first, then Gemini),
/// shared 90 s deadline, 3 s floor, cancellable backoff, and automatic clearing of partial text
/// before retrying on another slot so nothing is ever duplicated.
#[allow(clippy::too_many_arguments)]
pub async fn run_chat_with_failover(
    controller: &Arc<OperationController>,
    handle: &OpHandle,
    pool: &Mutex<KeyPool>,
    registry: &Mutex<CapabilityRegistry>,
    groq: &GroqAdapter,
    gemini: &GeminiAdapter,
    default_models: &BTreeMap<ProviderId, String>,
    base_req: &ChatRequest,
    step_timeout: Duration,
    backoff_delay: Duration,
) -> Result<ChatResponse, TallyError> {
    let task = if base_req.image.is_some() {
        TaskKind::Vision
    } else if base_req.enable_browser_search {
        TaskKind::WebSearch
    } else {
        TaskKind::Chat
    };

    let (candidates, total_slots) = {
        let p = crate::diag::lock(pool);
        let r = crate::diag::lock(registry);
        let total = p.slots.len() as u8;
        (
            p.candidates(task, default_models, &r, Instant::now()),
            total,
        )
    };
    if candidates.is_empty() {
        return Err(crate::diag::lock(pool).exhausted_error(task, Instant::now()));
    }

    let mut emitted_partial = false;
    let mut last_err: Option<TallyError> = None;
    let mut tool_use_failed = false;
    let num_candidates = candidates.len();
    for (idx, cand) in candidates.into_iter().enumerate() {
        if handle.token.is_cancelled() {
            return Err(TallyError::Cancelled);
        }
        let Some(timeout) = effective_timeout(step_timeout, handle.deadline) else {
            return Err(TallyError::TimedOut);
        };
        if emitted_partial {
            let _ = controller.try_clear_partial_for_retry(handle);
            emitted_partial = false;
        }
        let _ = controller.try_set_key_status(
            handle,
            KeyStatus {
                slot: cand.slot,
                total: total_slots,
                provider: cand.provider.display_name().to_ascii_lowercase(),
                health: "ok".to_string(),
            },
        );

        let mut req = base_req.clone();
        req.model = cand.model.clone();
        let should_stream = req.stream
            && crate::diag::lock(registry).should_stream(
                cand.provider,
                &cand.model,
                req.enable_browser_search,
            );
        let ctx = CallContext {
            api_key: cand.api_key.clone(),
            base_url: cand.base_url.clone(),
            timeout,
            cancel: handle.token.clone(),
        };

        let req_started = Instant::now();
        let mut first_token_logged = false;
        let result = if should_stream {
            let ctrl_ref = controller;
            let h_ref = handle;
            let prov_name = cand.provider.display_name();
            let on_delta = |d: &str| {
                if !d.is_empty() {
                    if !first_token_logged {
                        first_token_logged = true;
                        tracing::info!(
                            op_id = h_ref.op_id,
                            provider = prov_name,
                            latency_ms = req_started.elapsed().as_millis() as u64,
                            "first token received"
                        );
                    }
                    emitted_partial = true;
                    let _ = ctrl_ref.try_append_answer_delta(h_ref, d.to_string());
                }
            };
            match cand.provider {
                ProviderId::Groq => groq.chat_stream(&ctx, &req, on_delta).await,
                ProviderId::Gemini => gemini.chat_stream(&ctx, &req, on_delta).await,
            }
        } else {
            match cand.provider {
                ProviderId::Groq => groq.chat(&ctx, &req).await,
                ProviderId::Gemini => gemini.chat(&ctx, &req).await,
            }
            .inspect(|resp| {
                if !resp.text.is_empty() {
                    emitted_partial = true;
                    let _ = controller.try_append_answer_delta(handle, resp.text.clone());
                }
            })
        };

        match result {
            Ok(resp) => return Ok(resp),
            Err(ProviderError::Cancelled) => return Err(TallyError::Cancelled),
            Err(err @ ProviderError::BadParameter { .. }) => {
                // Report parameter rejections directly; do NOT mark capability No.
                return Err(err.to_tally_error(cand.slot, "chat", &cand.model));
            }
            Err(ProviderError::TimedOut)
                if effective_timeout(step_timeout, handle.deadline).is_none() =>
            {
                return Err(TallyError::TimedOut);
            }
            Err(ProviderError::ToolUseFailed) => {
                // Rule 1: never show a raw error and never mark capability No. Clear any partial
                // text and break out to re-ask once without the search tool tagged "no web".
                tool_use_failed = true;
                break;
            }
            Err(ProviderError::Unauthorized) => {
                last_err = Some(TallyError::KeyInvalid { slot: cand.slot });
                crate::diag::lock(pool).mark_invalid(cand.slot);
                let _ = controller.try_set_key_status(
                    handle,
                    KeyStatus {
                        slot: cand.slot,
                        total: total_slots,
                        provider: cand.provider.display_name().to_ascii_lowercase(),
                        health: "invalid".to_string(),
                    },
                );
            }
            Err(ProviderError::RateLimited { retry_after_secs }) => {
                last_err = Some(TallyError::AllKeysExhausted {
                    retry_after_secs: retry_after_secs.unwrap_or(DEFAULT_COOLDOWN_SECS),
                });
                crate::diag::lock(pool).mark_rate_limited(
                    cand.slot,
                    &cand.model,
                    retry_after_secs,
                    Instant::now(),
                );
                let _ = controller.try_set_key_status(
                    handle,
                    KeyStatus {
                        slot: cand.slot,
                        total: total_slots,
                        provider: cand.provider.display_name().to_ascii_lowercase(),
                        health: "cooling".to_string(),
                    },
                );
            }
            Err(ref err) if err.marks_capability_no() => {
                last_err = Some(err.to_tally_error(
                    cand.slot,
                    if task == TaskKind::Vision {
                        "vision"
                    } else {
                        "chat"
                    },
                    &cand.model,
                ));
                let _ = crate::diag::lock(registry).record_probe(
                    cand.provider,
                    &cand.model,
                    if task == TaskKind::Vision {
                        crate::providers::Capability::Vision
                    } else {
                        crate::providers::Capability::Chat
                    },
                    Err(err),
                    crate::status::now_millis(),
                );
            }
            Err(ref err) => {
                last_err = Some(err.to_tally_error(
                    cand.slot,
                    if task == TaskKind::Vision {
                        "vision"
                    } else {
                        "chat"
                    },
                    &cand.model,
                ));
                crate::diag::lock(pool).mark_rate_limited(
                    cand.slot,
                    &cand.model,
                    None,
                    Instant::now(),
                );
            }
        }

        if idx + 1 < num_candidates {
            cancellable_backoff(backoff_delay, handle.deadline, &handle.token).await?;
        }
    }

    if tool_use_failed {
        if emitted_partial {
            let _ = controller.try_clear_partial_for_retry(handle);
        }
        return Err(TallyError::NotFoundOnline); // handled by web fallback wrapper below
    }
    if let Some(err) = last_err {
        return Err(err);
    }
    Err(crate::diag::lock(pool).exhausted_error(task, Instant::now()))
}

/// Runs a Groq `browser_search` attempt with automatic failover, and on `tool_use_failed` OR
/// `429` exhaustion immediately clears any partial text and answers **once** without the search
/// tool tagged `"no web"` (Rules 1 & 3 — no raw error, no long waiting).
#[allow(clippy::too_many_arguments)]
pub async fn run_web_search_with_fallback(
    controller: &Arc<OperationController>,
    handle: &OpHandle,
    pool: &Mutex<KeyPool>,
    registry: &Mutex<CapabilityRegistry>,
    groq: &GroqAdapter,
    gemini: &GeminiAdapter,
    default_models: &BTreeMap<ProviderId, String>,
    web_req: &ChatRequest,
    plain_fallback_req: &ChatRequest,
    step_timeout: Duration,
    backoff_delay: Duration,
) -> Result<ChatResponse, TallyError> {
    let web_res = run_chat_with_failover(
        controller,
        handle,
        pool,
        registry,
        groq,
        gemini,
        default_models,
        web_req,
        step_timeout,
        backoff_delay,
    )
    .await;

    match web_res {
        Ok(resp) => Ok(resp),
        Err(TallyError::Cancelled) => Err(TallyError::Cancelled),
        Err(TallyError::TimedOut) => Err(TallyError::TimedOut),
        Err(_) => {
            // Clear any partial text from a failed web stream (e.g. no_search_stream.sse.txt),
            // then answer once without the search tool and tag it "no web".
            // If every key was cooled down by the 2,500-token web_search 429, clear only those
            // cooldowns for the tiny plain-chat fallback so we answer immediately (no long wait).
            let _ = controller.try_clear_partial_for_retry(handle);
            let mut plain_res = run_chat_with_failover(
                controller,
                handle,
                pool,
                registry,
                groq,
                gemini,
                default_models,
                plain_fallback_req,
                step_timeout,
                Duration::ZERO,
            )
            .await;
            if matches!(plain_res, Err(TallyError::AllKeysExhausted { .. })) {
                crate::diag::lock(pool).cooldowns.clear();
                plain_res = run_chat_with_failover(
                    controller,
                    handle,
                    pool,
                    registry,
                    groq,
                    gemini,
                    default_models,
                    plain_fallback_req,
                    step_timeout,
                    Duration::ZERO,
                )
                .await;
            }
            let mut plain = plain_res?;
            plain.executed_browser_search = false;
            plain.sources.clear();
            plain.fallback_no_web = true;
            Ok(plain)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::Capability;

    fn test_registry() -> CapabilityRegistry {
        let mut reg = CapabilityRegistry::seeded();
        let _ = reg.record_probe(
            ProviderId::Gemini,
            "cand-gemini",
            Capability::Chat,
            Ok(()),
            1,
        );
        reg
    }

    fn defaults() -> BTreeMap<ProviderId, String> {
        let mut m = BTreeMap::new();
        m.insert(ProviderId::Groq, "openai/gpt-oss-20b".to_string());
        m.insert(ProviderId::Gemini, "cand-gemini".to_string());
        m
    }

    fn slot(num: u8, provider: ProviderId, key: &str) -> SlotConfig {
        SlotConfig {
            slot: num,
            provider,
            enabled: true,
            api_key: key.to_string(),
            base_url: None,
            model_overrides: BTreeMap::new(),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn prioritizes_groq_before_gemini_then_slot_number() {
        let mut pool = KeyPool::new();
        pool.upsert_slot(slot(1, ProviderId::Gemini, "gem-1"));
        pool.upsert_slot(slot(3, ProviderId::Groq, "groq-3"));
        pool.upsert_slot(slot(2, ProviderId::Groq, "groq-2"));
        let cands = pool.candidates(
            TaskKind::Chat,
            &defaults(),
            &test_registry(),
            Instant::now(),
        );
        let order: Vec<(u8, ProviderId)> = cands.iter().map(|c| (c.slot, c.provider)).collect();
        assert_eq!(
            order,
            vec![
                (2, ProviderId::Groq),
                (3, ProviderId::Groq),
                (1, ProviderId::Gemini),
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn cooldown_401_and_slot_reset_on_change() {
        let mut pool = KeyPool::new();
        pool.upsert_slot(slot(1, ProviderId::Groq, "old-key"));
        pool.upsert_slot(slot(2, ProviderId::Gemini, "gem-key"));
        let now = Instant::now();

        pool.mark_rate_limited(1, "openai/gpt-oss-20b", Some(45), now);
        assert_eq!(
            pool.candidates(TaskKind::Chat, &defaults(), &test_registry(), now)[0].slot,
            2
        );
        // After 46 s cooldown expires.
        assert_eq!(
            pool.candidates(
                TaskKind::Chat,
                &defaults(),
                &test_registry(),
                now + Duration::from_secs(46)
            )[0]
            .slot,
            1
        );

        pool.mark_invalid(1);
        assert_eq!(
            pool.slot_health(1, "openai/gpt-oss-20b", now),
            SlotHealth::Invalid
        );
        // Changing key resets invalid + cooldown state immediately.
        pool.upsert_slot(slot(1, ProviderId::Groq, "new-key"));
        assert_eq!(
            pool.slot_health(1, "openai/gpt-oss-20b", now),
            SlotHealth::Ok
        );
        // Changing base URL also resets.
        pool.mark_invalid(1);
        let mut changed_url = slot(1, ProviderId::Groq, "new-key");
        changed_url.base_url = Some("http://127.0.0.1:9999".to_string());
        pool.upsert_slot(changed_url);
        assert_eq!(
            pool.slot_health(1, "openai/gpt-oss-20b", now),
            SlotHealth::Ok
        );
    }

    #[tokio::test(start_paused = true)]
    async fn newly_saved_key_is_untested_until_test_succeeds() {
        let mut pool = KeyPool::new();
        let now = Instant::now();
        assert_eq!(pool.slot_status_label(1, now), "empty");

        pool.upsert_slot(slot(1, ProviderId::Groq, "key-one"));
        assert_eq!(pool.slot_status_label(1, now), "untested");

        pool.mark_tested_ok(1);
        assert_eq!(pool.slot_status_label(1, now), "ok");

        // Replacing the key resets it back to untested.
        pool.upsert_slot(slot(1, ProviderId::Groq, "key-two"));
        assert_eq!(pool.slot_status_label(1, now), "untested");

        pool.mark_invalid(1);
        assert_eq!(pool.slot_status_label(1, now), "invalid");

        // Removing the key makes it empty again.
        pool.upsert_slot(slot(1, ProviderId::Groq, ""));
        assert_eq!(pool.slot_status_label(1, now), "empty");
    }

    #[tokio::test(start_paused = true)]
    async fn gemini_only_listen_reports_needs_groq_key() {
        let mut pool = KeyPool::new();
        pool.upsert_slot(slot(1, ProviderId::Gemini, "gem-key"));
        let now = Instant::now();
        let err = pool.exhausted_error(TaskKind::Stt, now);
        assert_eq!(err, TallyError::ListenNeedsGroqKey);
        assert_eq!(
            err.user_message(),
            "Listen needs a Groq key. Add one in Settings."
        );
    }

    #[tokio::test(start_paused = true)]
    async fn cancellable_backoff_exits_on_cancel_and_respects_deadline_floor() {
        let token = CancellationToken::new();
        let deadline = Instant::now() + Duration::from_secs(90);

        let cancel_copy = token.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            cancel_copy.cancel();
        });
        let res = cancellable_backoff(Duration::from_secs(30), deadline, &token).await;
        assert_eq!(res, Err(TallyError::Cancelled));

        // Less than 3 s left on deadline -> refuses retry immediately.
        let short_token = CancellationToken::new();
        let short_deadline = Instant::now() + Duration::from_secs(2);
        let res2 = cancellable_backoff(Duration::from_secs(1), short_deadline, &short_token).await;
        assert_eq!(res2, Err(TallyError::TimedOut));
    }

    #[tokio::test]
    async fn failover_loop_invalid_slot1_to_slot2_and_groq_to_gemini_and_clears_partial() {
        use crate::providers::test_servers::{
            FakeGeminiServer, FakeGroqServer, GeminiMode, GroqMode,
        };
        use crate::status::{MeetingState, RecordingSink};

        let groq_bad = FakeGroqServer::start(GroqMode::Unauthorized).await;
        let groq_good = FakeGroqServer::start(GroqMode::Ok).await;
        let gem_good = FakeGeminiServer::start(GeminiMode::Ok).await;

        let groq = GroqAdapter::new().unwrap();
        let gemini = GeminiAdapter::new().unwrap();
        let sink = RecordingSink::arc();
        let ctrl = Arc::new(OperationController::new(
            sink,
            tokio::runtime::Handle::current(),
        ));
        ctrl.set_meeting_state(MeetingState::Buffering, 10, 0.2);

        let mut reg = CapabilityRegistry::seeded();
        let _ = reg.record_probe(
            ProviderId::Groq,
            "openai/gpt-oss-20b",
            Capability::StreamingChat,
            Ok(()),
            1,
        );
        let _ = reg.record_probe(
            ProviderId::Gemini,
            "test-gemini",
            Capability::Chat,
            Ok(()),
            1,
        );
        let _ = reg.record_probe(
            ProviderId::Gemini,
            "test-gemini",
            Capability::StreamingChat,
            Ok(()),
            1,
        );
        let reg = Mutex::new(reg);
        let defaults_map = {
            let mut m = BTreeMap::new();
            m.insert(ProviderId::Groq, "openai/gpt-oss-20b".to_string());
            m.insert(ProviderId::Gemini, "test-gemini".to_string());
            m
        };
        let req = ChatRequest {
            model: "openai/gpt-oss-20b".to_string(),
            system_prompt: None,
            user_text: "Hello".to_string(),
            image: None,
            stream: true,
            enable_browser_search: false,
        };

        // 1) Invalid slot 1 (401) -> fails over to Groq slot 2 (200).
        let mut p1 = KeyPool::new();
        p1.upsert_slot(SlotConfig {
            slot: 1,
            provider: ProviderId::Groq,
            enabled: true,
            api_key: "bad".to_string(),
            base_url: Some(groq_bad.base_url.clone()),
            model_overrides: BTreeMap::new(),
        });
        p1.upsert_slot(SlotConfig {
            slot: 2,
            provider: ProviderId::Groq,
            enabled: true,
            api_key: "good".to_string(),
            base_url: Some(groq_good.base_url.clone()),
            model_overrides: BTreeMap::new(),
        });
        let p1 = Mutex::new(p1);
        let h1 = ctrl.start_listen(vec![1]).unwrap();
        let resp1 = run_chat_with_failover(
            &ctrl,
            &h1,
            &p1,
            &reg,
            &groq,
            &gemini,
            &defaults_map,
            &req,
            Duration::from_secs(5),
            Duration::ZERO,
        )
        .await
        .unwrap();
        assert_eq!(resp1.text, "- Chunk 1 Chunk 2");
        assert_eq!(ctrl.status().key.slot, 2);
        assert_eq!(
            crate::diag::lock(&p1).slot_health(1, "openai/gpt-oss-20b", Instant::now()),
            SlotHealth::Invalid
        );
        ctrl.try_finish(&h1, vec![], vec![]);

        // 2) Invalid Groq slot 1 -> falls back to Gemini slot 2.
        let mut p2 = KeyPool::new();
        p2.upsert_slot(SlotConfig {
            slot: 1,
            provider: ProviderId::Groq,
            enabled: true,
            api_key: "bad".to_string(),
            base_url: Some(groq_bad.base_url.clone()),
            model_overrides: BTreeMap::new(),
        });
        p2.upsert_slot(SlotConfig {
            slot: 2,
            provider: ProviderId::Gemini,
            enabled: true,
            api_key: "gem".to_string(),
            base_url: Some(gem_good.base_url.clone()),
            model_overrides: BTreeMap::new(),
        });
        let p2 = Mutex::new(p2);
        let h2 = ctrl.start_listen(vec![2]).unwrap();
        let resp2 = run_chat_with_failover(
            &ctrl,
            &h2,
            &p2,
            &reg,
            &groq,
            &gemini,
            &defaults_map,
            &req,
            Duration::from_secs(5),
            Duration::ZERO,
        )
        .await
        .unwrap();
        assert_eq!(resp2.text, "- Gem 1 Gem 2");
        assert_eq!(ctrl.status().key.provider, "gemini");
        ctrl.try_finish(&h2, vec![], vec![]);

        // 3) Partial text from slot 1 (MidStreamDisconnect) is cleared before slot 2 streams.
        let groq_disc = FakeGroqServer::start(GroqMode::MidStreamDisconnect).await;
        let mut p3 = KeyPool::new();
        p3.upsert_slot(SlotConfig {
            slot: 1,
            provider: ProviderId::Groq,
            enabled: true,
            api_key: "disc".to_string(),
            base_url: Some(groq_disc.base_url.clone()),
            model_overrides: BTreeMap::new(),
        });
        p3.upsert_slot(SlotConfig {
            slot: 2,
            provider: ProviderId::Groq,
            enabled: true,
            api_key: "good".to_string(),
            base_url: Some(groq_good.base_url.clone()),
            model_overrides: BTreeMap::new(),
        });
        let p3 = Mutex::new(p3);
        let h3 = ctrl.start_listen(vec![3]).unwrap();
        let resp3 = run_chat_with_failover(
            &ctrl,
            &h3,
            &p3,
            &reg,
            &groq,
            &gemini,
            &defaults_map,
            &req,
            Duration::from_secs(5),
            Duration::ZERO,
        )
        .await
        .unwrap();
        assert_eq!(resp3.text, "- Chunk 1 Chunk 2");
        assert_eq!(ctrl.displayed_answer(), "- Chunk 1 Chunk 2");
        assert!(!ctrl.displayed_answer().contains("Partial"));
        ctrl.try_finish(&h3, vec![], vec![]);

        // 4) All keys exhausted (429 retry-after) -> AllKeysExhausted message.
        let groq_rl = FakeGroqServer::start(GroqMode::RateLimited(40)).await;
        let mut p4 = KeyPool::new();
        p4.upsert_slot(SlotConfig {
            slot: 1,
            provider: ProviderId::Groq,
            enabled: true,
            api_key: "rl".to_string(),
            base_url: Some(groq_rl.base_url.clone()),
            model_overrides: BTreeMap::new(),
        });
        let p4 = Mutex::new(p4);
        let h4 = ctrl.start_listen(vec![4]).unwrap();
        let err4 = run_chat_with_failover(
            &ctrl,
            &h4,
            &p4,
            &reg,
            &groq,
            &gemini,
            &defaults_map,
            &req,
            Duration::from_secs(5),
            Duration::ZERO,
        )
        .await
        .unwrap_err();
        assert!(matches!(err4, TallyError::AllKeysExhausted { .. }));
        assert!(err4.user_message().contains("All keys rate-limited."));
        ctrl.cancel();

        // 5) Under 3 s left on deadline -> refuses to start any new attempt.
        let mut h5 = ctrl.start_listen(vec![5]).unwrap();
        let remaining = h5.deadline.saturating_duration_since(Instant::now());
        assert!(
            remaining > Duration::from_secs(85) && remaining <= Duration::from_secs(90),
            "default operation deadline must be 90 s, got {remaining:?}"
        );
        h5.deadline = Instant::now() + Duration::from_secs(2);
        let err5 = run_chat_with_failover(
            &ctrl,
            &h5,
            &p1,
            &reg,
            &groq,
            &gemini,
            &defaults_map,
            &req,
            Duration::from_secs(5),
            Duration::ZERO,
        )
        .await
        .unwrap_err();
        assert_eq!(err5, TallyError::TimedOut);
        ctrl.cancel();

        // 6) Slow provider capped by remaining deadline (never hangs past deadline).
        let groq_slow = FakeGroqServer::start(GroqMode::Slow(Duration::from_secs(5))).await;
        let mut p6 = KeyPool::new();
        p6.upsert_slot(SlotConfig {
            slot: 1,
            provider: ProviderId::Groq,
            enabled: true,
            api_key: "slow".to_string(),
            base_url: Some(groq_slow.base_url.clone()),
            model_overrides: BTreeMap::new(),
        });
        let p6 = Mutex::new(p6);
        let mut h6 = ctrl.start_listen(vec![6]).unwrap();
        h6.deadline = Instant::now() + Duration::from_millis(3200);
        let err6 = run_chat_with_failover(
            &ctrl,
            &h6,
            &p6,
            &reg,
            &groq,
            &gemini,
            &defaults_map,
            &req,
            Duration::from_secs(30),
            Duration::ZERO,
        )
        .await
        .unwrap_err();
        assert_eq!(err6, TallyError::TimedOut);
        ctrl.cancel();
    }

    #[tokio::test]
    async fn web_search_tool_use_failed_and_429_fall_back_to_no_web() {
        use crate::status::{MeetingState, RecordingSink};
        use axum::body::Body;
        use axum::http::StatusCode;
        use axum::response::{IntoResponse, Response};
        use axum::routing::post;
        use axum::{Json, Router};
        use serde_json::Value;
        use tokio::net::TcpListener;

        let no_ns = include_str!("../tests/fixtures/browser_search/no_search_nonstream.json");
        let no_s = include_str!("../tests/fixtures/browser_search/no_search_stream.sse.txt");
        let rl_body = include_str!("../tests/fixtures/browser_search/finds_nothing_stream.sse.txt");

        async fn start_web_srv(mode: &'static str, body_text: &'static str) -> String {
            let app = Router::new().route(
                "/openai/v1/chat/completions",
                post(move |Json(payload): Json<Value>| async move {
                    let has_tool = payload.get("tools").is_some();
                    if has_tool {
                        match mode {
                            "nonstream_fail" => Response::builder()
                                .status(StatusCode::BAD_REQUEST)
                                .header("content-type", "application/json")
                                .body(Body::from(body_text))
                                .unwrap(),
                            "stream_fail" => Response::builder()
                                .status(StatusCode::OK)
                                .header("content-type", "text/event-stream")
                                .body(Body::from(body_text))
                                .unwrap(),
                            _ => (
                                StatusCode::TOO_MANY_REQUESTS,
                                Json(serde_json::from_str::<Value>(body_text).unwrap()),
                            )
                                .into_response(),
                        }
                    } else {
                        Response::builder()
                            .status(StatusCode::OK)
                            .header("content-type", "text/event-stream")
                            .body(Body::from(
                                "data: {\"choices\":[{\"delta\":{\"content\":\"- Fallback answer.\"}}]}\n\ndata: [DONE]\n\n",
                            ))
                            .unwrap()
                    }
                }),
            );
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move {
                let _ = axum::serve(listener, app).await;
            });
            format!("http://{addr}")
        }

        let groq = GroqAdapter::new().unwrap();
        let gemini = GeminiAdapter::new().unwrap();
        let sink = RecordingSink::arc();
        let ctrl = Arc::new(OperationController::new(
            sink,
            tokio::runtime::Handle::current(),
        ));
        ctrl.set_meeting_state(MeetingState::Buffering, 5, 0.2);

        let mut reg = CapabilityRegistry::seeded();
        let _ = reg.record_probe(
            ProviderId::Groq,
            "openai/gpt-oss-20b",
            Capability::StreamingChat,
            Ok(()),
            1,
        );
        let _ = reg.record_probe(
            ProviderId::Groq,
            "openai/gpt-oss-20b",
            Capability::BrowserSearch,
            Ok(()),
            1,
        );
        let _ = reg.record_probe(
            ProviderId::Groq,
            "openai/gpt-oss-20b",
            Capability::StreamingWithBrowserSearch,
            Ok(()),
            1,
        );
        let reg = Mutex::new(reg);
        let mut defaults_map = BTreeMap::new();
        defaults_map.insert(ProviderId::Groq, "openai/gpt-oss-20b".to_string());

        let web_req = ChatRequest {
            model: "openai/gpt-oss-20b".to_string(),
            system_prompt: None,
            user_text: "What is the capital of France?".to_string(),
            image: None,
            stream: true,
            enable_browser_search: true,
        };
        let plain_req = ChatRequest {
            enable_browser_search: false,
            ..web_req.clone()
        };

        for (label, mode, fixture) in [
            ("nonstream", "nonstream_fail", no_ns),
            ("stream", "stream_fail", no_s),
            ("429", "rl", rl_body),
        ] {
            let url = start_web_srv(mode, fixture).await;
            let mut p = KeyPool::new();
            p.upsert_slot(SlotConfig {
                slot: 1,
                provider: ProviderId::Groq,
                enabled: true,
                api_key: "k".to_string(),
                base_url: Some(url),
                model_overrides: BTreeMap::new(),
            });
            let h = ctrl.start_listen(vec![1]).unwrap();
            let resp = run_web_search_with_fallback(
                &ctrl,
                &h,
                &Mutex::new(p),
                &reg,
                &groq,
                &gemini,
                &defaults_map,
                &web_req,
                &plain_req,
                Duration::from_secs(5),
                Duration::ZERO,
            )
            .await
            .unwrap_or_else(|e| panic!("{label} failed: {e}"));
            assert_eq!(resp.text, "- Fallback answer.", "{label}");
            assert!(!resp.executed_browser_search, "{label}");
            assert!(resp.fallback_no_web, "{label}");
            assert!(!ctrl.displayed_answer().contains("Paris."), "{label}");
            ctrl.try_finish(&h, vec![], vec!["no web".to_string()]);
        }
    }
}
