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
use crate::providers::ProviderId;
use std::collections::BTreeMap;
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
    slots: BTreeMap<u8, SlotConfig>,
    /// Slot-level invalidation (401/403).
    invalid_slots: BTreeMap<u8, bool>,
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
            cooldowns: BTreeMap::new(),
        }
    }

    /// Inserts or updates a slot. If the key, provider, or base URL changed, resets that slot's
    /// invalid flag and all cooldowns for it.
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
        self.invalid_slots.insert(slot, true);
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
}
