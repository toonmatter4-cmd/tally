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

use crate::providers::gemini::GeminiAdapter;
use crate::providers::groq::GroqAdapter;
use crate::providers::{
    CallContext, Capability, ChatRequest, ImagePart, ProviderError, ProviderId,
};
use crate::settings_store::ModelSettings;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

/// Vision probe image dimensions (large enough for strict vision encoders such as Qwen).
pub const VISION_PROBE_SIZE: u32 = 64;

/// Builds a valid uncompressed 64x64 solid-red RGB PNG strictly in memory (zero extra crates,
/// never written to disk) for the vision capability probe.
pub fn solid_red_png(width: u32, height: u32) -> Vec<u8> {
    fn crc32(data: &[u8]) -> u32 {
        let mut crc: u32 = 0xFFFF_FFFF;
        for &b in data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }

    fn adler32(data: &[u8]) -> u32 {
        const MOD: u32 = 65_521;
        let (mut a, mut b) = (1u32, 0u32);
        for &byte in data {
            a = (a + u32::from(byte)) % MOD;
            b = (b + a) % MOD;
        }
        (b << 16) | a
    }

    fn push_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend_from_slice(chunk_type);
        out.extend_from_slice(data);
        let crc = crc32(&out[start..]);
        out.extend_from_slice(&crc.to_be_bytes());
    }

    let row_len = 1 + (width as usize) * 3; // filter byte + RGB pixels
    let mut row = Vec::with_capacity(row_len);
    row.push(0); // filter type: None
    for _ in 0..width {
        row.extend_from_slice(&[255, 0, 0]); // solid red
    }
    let mut raw = Vec::with_capacity(row_len * (height as usize));
    for _ in 0..height {
        raw.extend_from_slice(&row);
    }

    // Valid zlib wrapper with stored (uncompressed) deflate block(s) (max 65535 bytes per block).
    let mut zlib = Vec::with_capacity(raw.len() + 32);
    zlib.extend_from_slice(&[0x78, 0x01]);
    let chunks: Vec<&[u8]> = raw.chunks(65_535).collect();
    for (i, chunk) in chunks.iter().enumerate() {
        let bfinal = u8::from(i + 1 == chunks.len());
        let len = chunk.len() as u16;
        let nlen = !len;
        zlib.push(bfinal); // BTYPE=00 (stored)
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&nlen.to_le_bytes());
        zlib.extend_from_slice(chunk);
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut png = Vec::with_capacity(zlib.len() + 64);
    png.extend_from_slice(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit RGB, no interlace
    push_chunk(&mut png, b"IHDR", &ihdr);
    push_chunk(&mut png, b"IDAT", &zlib);
    push_chunk(&mut png, b"IEND", &[]);
    png
}

/// Builds a tiny valid 16 kHz mono 16-bit silent WAV (1 second, in memory) for the STT probe.
pub fn silent_wav_1s() -> Vec<u8> {
    let sample_rate: u32 = 16_000;
    let num_samples: u32 = sample_rate;
    let data_bytes: u32 = num_samples * 2;
    let mut wav = Vec::with_capacity(44 + data_bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&(sample_rate * 2).to_le_bytes()); // byte rate
    wav.extend_from_slice(&2u16.to_le_bytes()); // block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());
    wav.resize(44 + data_bytes as usize, 0);
    wav
}

pub struct ProbeTarget {
    pub provider: ProviderId,
    pub model_id: String,
    pub task: TaskKind,
}

/// Runs a `chat` probe (tiny prompt, expects non-empty text) through the real adapter.
pub async fn probe_chat(
    groq: &GroqAdapter,
    gemini: &GeminiAdapter,
    provider: ProviderId,
    model_id: &str,
    ctx: &CallContext,
) -> Result<(), ProviderError> {
    let req = ChatRequest {
        model: model_id.to_string(),
        system_prompt: None,
        user_text: "Reply with OK.".to_string(),
        image: None,
        stream: false,
        enable_browser_search: false,
    };
    let resp = match provider {
        ProviderId::Groq => groq.chat(ctx, &req).await?,
        ProviderId::Gemini => gemini.chat(ctx, &req).await?,
    };
    if resp.text.trim().is_empty() {
        return Err(ProviderError::MalformedResponse);
    }
    Ok(())
}

/// Runs a `vision` probe (64x64 solid red PNG in memory) through the real adapter.
pub async fn probe_vision(
    groq: &GroqAdapter,
    gemini: &GeminiAdapter,
    provider: ProviderId,
    model_id: &str,
    ctx: &CallContext,
) -> Result<(), ProviderError> {
    let req = ChatRequest {
        model: model_id.to_string(),
        system_prompt: None,
        user_text: "What color is this image?".to_string(),
        image: Some(ImagePart {
            mime_type: "image/png".to_string(),
            bytes: solid_red_png(VISION_PROBE_SIZE, VISION_PROBE_SIZE),
        }),
        stream: false,
        enable_browser_search: false,
    };
    let resp = match provider {
        ProviderId::Groq => groq.chat(ctx, &req).await?,
        ProviderId::Gemini => gemini.chat(ctx, &req).await?,
    };
    if resp.text.trim().is_empty() {
        return Err(ProviderError::MalformedResponse);
    }
    Ok(())
}

/// Runs an `stt` probe (1 s silent WAV in memory) through Groq. Empty transcript counts as OK.
pub async fn probe_stt(
    groq: &GroqAdapter,
    model_id: &str,
    ctx: &CallContext,
) -> Result<(), ProviderError> {
    let _ = groq.transcribe(ctx, model_id, silent_wav_1s()).await?;
    Ok(())
}

/// Runs a `streaming_chat` probe through the real adapter.
pub async fn probe_streaming_chat(
    groq: &GroqAdapter,
    gemini: &GeminiAdapter,
    provider: ProviderId,
    model_id: &str,
    ctx: &CallContext,
) -> Result<(), ProviderError> {
    let req = ChatRequest {
        model: model_id.to_string(),
        system_prompt: None,
        user_text: "Reply with OK.".to_string(),
        image: None,
        stream: true,
        enable_browser_search: false,
    };
    let mut got_any = false;
    let resp = match provider {
        ProviderId::Groq => {
            groq.chat_stream(ctx, &req, |d| {
                if !d.is_empty() {
                    got_any = true;
                }
            })
            .await?
        }
        ProviderId::Gemini => {
            gemini
                .chat_stream(ctx, &req, |d| {
                    if !d.is_empty() {
                        got_any = true;
                    }
                })
                .await?
        }
    };
    if !got_any && resp.text.trim().is_empty() {
        return Err(ProviderError::MalformedResponse);
    }
    Ok(())
}

/// Runs a `browser_search` probe (Groq only, requires the tool to actually execute).
pub async fn probe_browser_search(
    groq: &GroqAdapter,
    model_id: &str,
    ctx: &CallContext,
) -> Result<(), ProviderError> {
    let req = ChatRequest {
        model: model_id.to_string(),
        system_prompt: None,
        user_text: "What is the current price of Bitcoin in USD? Reply in 1 short sentence."
            .to_string(),
        image: None,
        stream: false,
        enable_browser_search: true,
    };
    let resp = groq.chat(ctx, &req).await?;
    if !resp.executed_browser_search {
        return Err(ProviderError::CapabilityUnsupported {
            detail: "browser_search tool did not execute".to_string(),
        });
    }
    Ok(())
}

/// Runs a streaming `browser_search` probe (Groq only).
pub async fn probe_streaming_with_browser_search(
    groq: &GroqAdapter,
    model_id: &str,
    ctx: &CallContext,
) -> Result<(), ProviderError> {
    let req = ChatRequest {
        model: model_id.to_string(),
        system_prompt: None,
        user_text: "What is the current price of Bitcoin in USD? Reply in 1 short sentence."
            .to_string(),
        image: None,
        stream: true,
        enable_browser_search: true,
    };
    let mut got_any = false;
    let resp = groq
        .chat_stream(ctx, &req, |d| {
            if !d.is_empty() {
                got_any = true;
            }
        })
        .await?;
    if !resp.executed_browser_search || (!got_any && resp.text.trim().is_empty()) {
        return Err(ProviderError::MalformedResponse);
    }
    Ok(())
}

/// Runs probes for the selected models at first run (spec section 9).
/// `browser_search` and `streaming_with_browser_search` are intentionally skipped and stay
/// `Unknown` until Phase 5. Returns any non-fatal warning strings (e.g. parameter rejections).
pub async fn probe_selected_models(
    reg: &mut CapabilityRegistry,
    groq: &GroqAdapter,
    gemini: &GeminiAdapter,
    targets: &[ProbeTarget],
    ctx: &CallContext,
    now_ms: u64,
) -> Vec<String> {
    let mut notes = Vec::new();
    for target in targets {
        match target.task {
            TaskKind::Chat => {
                let r = probe_chat(groq, gemini, target.provider, &target.model_id, ctx).await;
                if let Err(m) = reg.record_probe(
                    target.provider,
                    &target.model_id,
                    Capability::Chat,
                    r.as_ref().map(|_| ()),
                    now_ms,
                ) {
                    notes.push(format!("{}: {m}", target.model_id));
                }
                let rs = probe_streaming_chat(groq, gemini, target.provider, &target.model_id, ctx)
                    .await;
                if let Err(m) = reg.record_probe(
                    target.provider,
                    &target.model_id,
                    Capability::StreamingChat,
                    rs.as_ref().map(|_| ()),
                    now_ms,
                ) {
                    notes.push(format!("{}: {m}", target.model_id));
                }
            }
            TaskKind::Vision => {
                let r = probe_vision(groq, gemini, target.provider, &target.model_id, ctx).await;
                if let Err(m) = reg.record_probe(
                    target.provider,
                    &target.model_id,
                    Capability::Vision,
                    r.as_ref().map(|_| ()),
                    now_ms,
                ) {
                    notes.push(format!("{}: {m}", target.model_id));
                }
            }
            TaskKind::Stt if target.provider == ProviderId::Groq => {
                let r = probe_stt(groq, &target.model_id, ctx).await;
                if let Err(m) = reg.record_probe(
                    target.provider,
                    &target.model_id,
                    Capability::Stt,
                    r.as_ref().map(|_| ()),
                    now_ms,
                ) {
                    notes.push(format!("{}: {m}", target.model_id));
                }
            }
            TaskKind::Stt | TaskKind::WebSearch => {
                // WebSearch & streaming_with_browser_search stay Unknown until Phase 5.
            }
        }
    }
    notes
}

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

    /// Returns the full capability record for `(provider, model_id)` (all `Unknown` if unseen).
    pub fn capabilities_of(&self, provider: ProviderId, model_id: &str) -> ModelCapabilities {
        self.entries
            .get(&entry_key(provider, model_id))
            .cloned()
            .unwrap_or_default()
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

    /// Models from `known_models` that have at least one `No` required capability (so the UI can
    /// still offer a `Test` button to re-probe and replace a stale/wrong cached `No`).
    pub fn failed_for_task(
        &self,
        provider: ProviderId,
        known_models: &[String],
        task: TaskKind,
    ) -> Vec<String> {
        let req = task.required_capabilities();
        known_models
            .iter()
            .filter(|m| {
                req.iter()
                    .any(|c| self.get(provider, m, *c) == TriState::No)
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

/// Checks configured model IDs against a provider's live models list and returns spec section 7
/// drift messages for any model that is no longer available.
pub fn missing_selected_models(selected: &[String], live_ids: &[String]) -> Vec<String> {
    let mut warnings = Vec::new();
    let mut seen = Vec::new();
    for id in selected {
        let trimmed = id.trim();
        if trimmed.is_empty() || seen.contains(&trimmed) {
            continue;
        }
        seen.push(trimmed);
        if !live_ids.iter().any(|live| live == trimmed) {
            warnings.push(format!(
                "Model {trimmed} is no longer available. Choose another in Settings > Models."
            ));
        }
    }
    warnings
}

/// Builds the list of first-run probe targets from the user's selected models.
/// Web search is intentionally excluded (stays `Unknown` until Phase 5).
pub fn build_first_run_targets(models: &ModelSettings, provider: ProviderId) -> Vec<ProbeTarget> {
    let mut targets = Vec::new();
    match provider {
        ProviderId::Groq => {
            if !models.chat_groq.trim().is_empty() {
                targets.push(ProbeTarget {
                    provider: ProviderId::Groq,
                    model_id: models.chat_groq.clone(),
                    task: TaskKind::Chat,
                });
            }
            if let Some(vis) = models.vision_groq.as_deref().filter(|s| !s.is_empty()) {
                targets.push(ProbeTarget {
                    provider: ProviderId::Groq,
                    model_id: vis.to_string(),
                    task: TaskKind::Vision,
                });
            }
            if !models.stt_groq.trim().is_empty() {
                targets.push(ProbeTarget {
                    provider: ProviderId::Groq,
                    model_id: models.stt_groq.clone(),
                    task: TaskKind::Stt,
                });
            }
        }
        ProviderId::Gemini => {
            if let Some(gem) = models.gemini_fallback.as_deref().filter(|s| !s.is_empty()) {
                targets.push(ProbeTarget {
                    provider: ProviderId::Gemini,
                    model_id: gem.to_string(),
                    task: TaskKind::Chat,
                });
            }
        }
    }
    targets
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

    #[tokio::test]
    async fn real_probe_runners_work_and_leave_browser_search_unknown() {
        use crate::providers::test_servers::{
            FakeGeminiServer, FakeGroqServer, GeminiMode, GroqMode,
        };

        let groq_srv = FakeGroqServer::start(GroqMode::Ok).await;
        let gem_srv = FakeGeminiServer::start(GeminiMode::Ok).await;
        let groq = GroqAdapter::new().unwrap();
        let gemini = GeminiAdapter::new().unwrap();
        let mut reg = CapabilityRegistry::seeded();

        let groq_ctx = CallContext {
            api_key: "test".to_string(),
            base_url: Some(groq_srv.base_url.clone()),
            timeout: std::time::Duration::from_secs(2),
            cancel: tokio_util::sync::CancellationToken::new(),
        };
        let targets = vec![
            ProbeTarget {
                provider: ProviderId::Groq,
                model_id: "openai/gpt-oss-20b".to_string(),
                task: TaskKind::Chat,
            },
            ProbeTarget {
                provider: ProviderId::Groq,
                model_id: "qwen/qwen3.8-27b".to_string(),
                task: TaskKind::Vision,
            },
            ProbeTarget {
                provider: ProviderId::Groq,
                model_id: "whisper-large-v3-turbo".to_string(),
                task: TaskKind::Stt,
            },
            ProbeTarget {
                provider: ProviderId::Groq,
                model_id: "openai/gpt-oss-20b".to_string(),
                task: TaskKind::WebSearch,
            },
        ];
        let notes = probe_selected_models(&mut reg, &groq, &gemini, &targets, &groq_ctx, 500).await;
        assert!(notes.is_empty());
        assert_eq!(
            reg.get(
                ProviderId::Groq,
                "openai/gpt-oss-20b",
                Capability::StreamingChat
            ),
            TriState::Yes
        );
        assert_eq!(
            reg.get(ProviderId::Groq, "qwen/qwen3.8-27b", Capability::Vision),
            TriState::Yes
        );
        assert_eq!(
            reg.get(ProviderId::Groq, "whisper-large-v3-turbo", Capability::Stt),
            TriState::Yes
        );
        // Must remain Unknown until Phase 5!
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

        // Gemini probe works too.
        let gem_ctx = CallContext {
            api_key: "test".to_string(),
            base_url: Some(gem_srv.base_url.clone()),
            timeout: std::time::Duration::from_secs(2),
            cancel: tokio_util::sync::CancellationToken::new(),
        };
        let gem_notes = probe_selected_models(
            &mut reg,
            &groq,
            &gemini,
            &[ProbeTarget {
                provider: ProviderId::Gemini,
                model_id: "test-gemini".to_string(),
                task: TaskKind::Chat,
            }],
            &gem_ctx,
            600,
        )
        .await;
        assert!(gem_notes.is_empty());
        assert_eq!(
            reg.get(ProviderId::Gemini, "test-gemini", Capability::Chat),
            TriState::Yes
        );
        assert_eq!(
            reg.get(ProviderId::Gemini, "test-gemini", Capability::StreamingChat),
            TriState::Yes
        );

        // BadParameter during probe must be reported and NOT set No.
        groq_srv.set(GroqMode::BadParameter);
        let bp_notes = probe_selected_models(
            &mut reg,
            &groq,
            &gemini,
            &[ProbeTarget {
                provider: ProviderId::Groq,
                model_id: "new-model".to_string(),
                task: TaskKind::Vision,
            }],
            &groq_ctx,
            700,
        )
        .await;
        assert!(bp_notes[0].contains("parameter rejected"));
        assert_eq!(
            reg.get(ProviderId::Groq, "new-model", Capability::Vision),
            TriState::Unknown
        );
    }

    #[test]
    fn missing_selected_models_formats_spec_message_and_deduplicates() {
        let selected = vec![
            "openai/gpt-oss-20b".to_string(),
            "old-retired-model".to_string(),
            "old-retired-model".to_string(),
        ];
        let live = vec!["openai/gpt-oss-20b".to_string()];
        let warnings = missing_selected_models(&selected, &live);
        assert_eq!(
            warnings,
            vec!["Model old-retired-model is no longer available. Choose another in Settings > Models."]
        );
    }

    #[test]
    fn build_first_run_targets_excludes_web_search_and_unset_models() {
        let m = ModelSettings::default();
        let groq_targets = build_first_run_targets(&m, ProviderId::Groq);
        let tasks: Vec<TaskKind> = groq_targets.iter().map(|t| t.task).collect();
        assert_eq!(tasks, vec![TaskKind::Chat, TaskKind::Vision, TaskKind::Stt]);
        assert!(build_first_run_targets(&m, ProviderId::Gemini).is_empty());
    }

    #[test]
    fn bad_request_keeps_old_value_and_wrong_cached_no_can_be_overwritten_by_reprobe() {
        let mut reg = CapabilityRegistry::seeded();
        let bad_img = ProviderError::BadRequest {
            detail: "image is too small".to_string(),
        };
        let err = reg
            .record_probe(
                ProviderId::Groq,
                "qwen/qwen3.8-27b",
                Capability::Vision,
                Err(&bad_img),
                100,
            )
            .unwrap_err();
        assert_eq!(err, "couldn't test");
        assert_eq!(
            reg.get(ProviderId::Groq, "qwen/qwen3.8-27b", Capability::Vision),
            TriState::Unknown
        );

        // Simulate a wrong cached No, verify it appears in failed_for_task (re-testable),
        // then overwrite it with Yes on a passing re-probe.
        let cap_no = ProviderError::CapabilityUnsupported {
            detail: "does not support image input".to_string(),
        };
        reg.record_probe(
            ProviderId::Groq,
            "qwen/qwen3.8-27b",
            Capability::Vision,
            Err(&cap_no),
            200,
        )
        .unwrap();
        assert_eq!(
            reg.failed_for_task(
                ProviderId::Groq,
                &["qwen/qwen3.8-27b".to_string()],
                TaskKind::Vision
            ),
            vec!["qwen/qwen3.8-27b"]
        );
        reg.record_probe(
            ProviderId::Groq,
            "qwen/qwen3.8-27b",
            Capability::Vision,
            Ok(()),
            300,
        )
        .unwrap();
        assert_eq!(
            reg.get(ProviderId::Groq, "qwen/qwen3.8-27b", Capability::Vision),
            TriState::Yes
        );
    }

    #[test]
    fn solid_red_png_has_valid_header_and_64x64_dimensions() {
        let png = solid_red_png(VISION_PROBE_SIZE, VISION_PROBE_SIZE);
        assert_eq!(
            &png[0..8],
            &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]
        );
        assert_eq!(&png[12..16], b"IHDR");
        let w = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
        let h = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
        assert_eq!((w, h), (64, 64));
    }
}
