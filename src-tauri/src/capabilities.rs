//! Capability registry (spec section 9): pure logic tracking `Yes` / `No` / `Unknown` per
//! `(provider, model_id)`.
//!
//! Rules:
//! - Seed table records ONLY confirmed non-preview facts (dated 2026-12-21).
//! - `qwen/qwen3.8-27b` is Preview on Groq -> NOT seeded as approved Vision default.
//! - NO Gemini model is seeded until live `/v1beta/models` + probes + explicit approval.
//! - `browser_search` and `streaming_with_browser_search` stay `Unknown` until Phase 5.
//! - Probe error rules:
//!   - `404` / capability `400` -> `No`
//!   - **bad/unsupported parameter `400`** -> NOT recorded as `No` (reported to user!)
//!   - `429` / `5xx` / timeout / network -> keep old value, report `"couldn't test"`.

use crate::providers::{Capability, ProviderError, ProviderId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum TriState {
    Yes,
    No,
    #[default]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    Chat,
    Vision,
    Stt,
    WebSearch,
}

impl TaskKind {
    pub fn required_capabilities(self) -> &'static [Capability] {
        match self {
            Self::Chat => &[Capability::Chat],
            Self::Vision => &[Capability::Chat, Capability::Vision],
            Self::Stt => &[Capability::Stt],
            Self::WebSearch => &[Capability::Chat, Capability::BrowserSearch],
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCapabilities {
    pub chat: TriState,
    pub vision: TriState,
    pub stt: TriState,
    pub browser_search: TriState,
    pub streaming_chat: TriState,
    pub streaming_with_browser_search: TriState,
    pub probed_at_ms: Option<u64>,
}

impl ModelCapabilities {
    pub fn get(&self, cap: Capability) -> TriState {
        match cap {
            Capability::Chat => self.chat,
            Capability::Vision => self.vision,
            Capability::Stt => self.stt,
            Capability::BrowserSearch => self.browser_search,
            Capability::StreamingChat => self.streaming_chat,
            Capability::StreamingWithBrowserSearch => self.streaming_with_browser_search,
        }
    }

    pub fn set(&mut self, cap: Capability, val: TriState) {
        match cap {
            Capability::Chat => self.chat = val,
            Capability::Vision => self.vision = val,
            Capability::Stt => self.stt = val,
            Capability::BrowserSearch => self.browser_search = val,
            Capability::StreamingChat => self.streaming_chat = val,
            Capability::StreamingWithBrowserSearch => self.streaming_with_browser_search = val,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct CapabilityRegistry {
    /// Keyed by `"<provider>:<model_id>"`.
    entries: BTreeMap<String, ModelCapabilities>,
}

fn entry_key(provider: ProviderId, model_id: &str) -> String {
    format!(
        "{}:{}",
        provider.display_name().to_ascii_lowercase(),
        model_id
    )
}

impl CapabilityRegistry {
    /// Built-in seed table (no preview models, no Gemini models, no `streaming_with_browser_search: Yes`).
    pub fn seeded() -> Self {
        let mut reg = Self::default();
        for gpt_oss in ["openai/gpt-oss-20b", "openai/gpt-oss-120b"] {
            reg.entries.insert(
                entry_key(ProviderId::Groq, gpt_oss),
                ModelCapabilities {
                    chat: TriState::Yes,
                    vision: TriState::No,
                    stt: TriState::No,
                    browser_search: TriState::Unknown, // stays Unknown until Phase 5
                    streaming_chat: TriState::Unknown,
                    streaming_with_browser_search: TriState::Unknown,
                    probed_at_ms: None,
                },
            );
        }
        for whisper in ["whisper-large-v3-turbo", "whisper-large-v3"] {
            reg.entries.insert(
                entry_key(ProviderId::Groq, whisper),
                ModelCapabilities {
                    chat: TriState::No,
                    vision: TriState::No,
                    stt: TriState::Yes,
                    browser_search: TriState::No,
                    streaming_chat: TriState::No,
                    streaming_with_browser_search: TriState::No,
                    probed_at_ms: None,
                },
            );
        }
        reg
    }

    pub fn get(&self, provider: ProviderId, model_id: &str, cap: Capability) -> TriState {
        self.entries
            .get(&entry_key(provider, model_id))
            .map(|e| e.get(cap))
            .unwrap_or(TriState::Unknown)
    }

    pub fn can_do(&self, provider: ProviderId, model_id: &str, required: &[Capability]) -> bool {
        required
            .iter()
            .all(|cap| self.get(provider, model_id, *cap) == TriState::Yes)
    }

    pub fn should_stream(
        &self,
        provider: ProviderId,
        model_id: &str,
        browser_search: bool,
    ) -> bool {
        let cap = if browser_search {
            Capability::StreamingWithBrowserSearch
        } else {
            Capability::StreamingChat
        };
        self.get(provider, model_id, cap) == TriState::Yes
    }

    /// Applies the outcome of a probe according to spec section 9 + parameter-error rule:
    /// - `Ok(())` -> `Yes`
    /// - `Err(ModelRetired | CapabilityUnsupported)` -> `No`
    /// - `Err(BadParameter)` -> keeps old value and returns `Err("parameter rejected: ...")`
    /// - transient errors (`429`, `5xx`, timeout, network) -> keeps old value, returns `"couldn't test"`.
    pub fn record_probe(
        &mut self,
        provider: ProviderId,
        model_id: &str,
        cap: Capability,
        outcome: Result<(), &ProviderError>,
        now_ms: u64,
    ) -> Result<TriState, String> {
        let key = entry_key(provider, model_id);
        match outcome {
            Ok(()) => {
                let entry = self.entries.entry(key).or_default();
                entry.set(cap, TriState::Yes);
                entry.probed_at_ms = Some(now_ms);
                Ok(TriState::Yes)
            }
            Err(ProviderError::BadParameter { detail }) => {
                Err(format!("parameter rejected: {detail}"))
            }
            Err(err) if err.marks_capability_no() => {
                let entry = self.entries.entry(key).or_default();
                entry.set(cap, TriState::No);
                entry.probed_at_ms = Some(now_ms);
                Ok(TriState::No)
            }
            Err(_) => Err("couldn't test".to_string()),
        }
    }

    /// Models from `known_models` whose required capabilities for `task` are ALL `Yes`.
    pub fn eligible_for_task(
        &self,
        provider: ProviderId,
        known_models: &[String],
        task: TaskKind,
    ) -> Vec<String> {
        let req = task.required_capabilities();
        known_models
            .iter()
            .filter(|m| self.can_do(provider, m, req))
            .cloned()
            .collect()
    }

    /// Models from `known_models` that have at least one `Unknown` required capability and none `No`.
    pub fn untested_for_task(
        &self,
        provider: ProviderId,
        known_models: &[String],
        task: TaskKind,
    ) -> Vec<String> {
        let req = task.required_capabilities();
        known_models
            .iter()
            .filter(|m| {
                let states: Vec<TriState> = req.iter().map(|c| self.get(provider, m, *c)).collect();
                states.iter().all(|s| *s != TriState::No) && states.contains(&TriState::Unknown)
            })
            .cloned()
            .collect()
    }

    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create cache dir: {e}"))?;
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        fs::write(path, json).map_err(|e| e.to_string())
    }

    pub fn load_or_seeded(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::seeded();
        };
        serde_json::from_str::<Self>(&raw).unwrap_or_else(|_| Self::seeded())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seed_keeps_preview_and_browser_search_unknown() {
        let reg = CapabilityRegistry::seeded();
        assert_eq!(
            reg.get(ProviderId::Groq, "openai/gpt-oss-20b", Capability::Chat),
            TriState::Yes
        );
        assert_eq!(
            reg.get(
                ProviderId::Groq,
                "openai/gpt-oss-20b",
                Capability::BrowserSearch
            ),
            TriState::Unknown
        );
        assert_eq!(
            reg.get(
                ProviderId::Groq,
                "openai/gpt-oss-20b",
                Capability::StreamingWithBrowserSearch
            ),
            TriState::Unknown
        );
        // Preview model is NOT pre-approved as Vision Yes.
        assert_eq!(
            reg.get(ProviderId::Groq, "qwen/qwen3.8-27b", Capability::Vision),
            TriState::Unknown
        );
        assert!(!reg.should_stream(ProviderId::Groq, "openai/gpt-oss-20b", true));
    }

    #[test]
    fn probe_error_rules_respect_bad_param_and_transient_failures() {
        let mut reg = CapabilityRegistry::seeded();
        let bad_param = ProviderError::BadParameter {
            detail: "reasoning_format unsupported".to_string(),
        };
        let err = reg
            .record_probe(
                ProviderId::Groq,
                "qwen/qwen3.8-27b",
                Capability::Chat,
                Err(&bad_param),
                100,
            )
            .unwrap_err();
        assert!(err.contains("parameter rejected"));
        // Must NOT become No!
        assert_eq!(
            reg.get(ProviderId::Groq, "qwen/qwen3.8-27b", Capability::Chat),
            TriState::Unknown
        );

        // Transient 429 keeps existing Yes on gpt-oss-20b.
        let rl = ProviderError::RateLimited {
            retry_after_secs: Some(30),
        };
        let err2 = reg
            .record_probe(
                ProviderId::Groq,
                "openai/gpt-oss-20b",
                Capability::Chat,
                Err(&rl),
                200,
            )
            .unwrap_err();
        assert_eq!(err2, "couldn't test");
        assert_eq!(
            reg.get(ProviderId::Groq, "openai/gpt-oss-20b", Capability::Chat),
            TriState::Yes
        );

        // Capability 400 sets No.
        let cap_no = ProviderError::CapabilityUnsupported {
            detail: "no vision".to_string(),
        };
        let res = reg
            .record_probe(
                ProviderId::Groq,
                "some-text-model",
                Capability::Vision,
                Err(&cap_no),
                300,
            )
            .unwrap();
        assert_eq!(res, TriState::No);
    }

    #[test]
    fn filters_eligible_vs_untested_and_blocks_non_vision_model() {
        let reg = CapabilityRegistry::seeded();
        let models = vec![
            "openai/gpt-oss-20b".to_string(),
            "whisper-large-v3-turbo".to_string(),
            "qwen/qwen3.8-27b".to_string(),
        ];
        assert_eq!(
            reg.eligible_for_task(ProviderId::Groq, &models, TaskKind::Chat),
            vec!["openai/gpt-oss-20b"]
        );
        assert!(reg
            .eligible_for_task(ProviderId::Groq, &models, TaskKind::Vision)
            .is_empty());
        assert_eq!(
            reg.untested_for_task(ProviderId::Groq, &models, TaskKind::Vision),
            vec!["qwen/qwen3.8-27b"]
        );
        assert_eq!(
            reg.eligible_for_task(ProviderId::Groq, &models, TaskKind::Stt),
            vec!["whisper-large-v3-turbo"]
        );
    }

    #[test]
    fn cache_save_and_load_round_trip() {
        let mut reg = CapabilityRegistry::seeded();
        reg.record_probe(
            ProviderId::Groq,
            "qwen/qwen3.8-27b",
            Capability::Vision,
            Ok(()),
            123,
        )
        .unwrap();
        let path = std::env::temp_dir().join("tally-cap-cache-test.json");
        reg.save_to(&path).unwrap();
        let loaded = CapabilityRegistry::load_or_seeded(&path);
        assert_eq!(
            loaded.get(ProviderId::Groq, "qwen/qwen3.8-27b", Capability::Vision),
            TriState::Yes
        );
        let _ = std::fs::remove_file(&path);
    }
}
