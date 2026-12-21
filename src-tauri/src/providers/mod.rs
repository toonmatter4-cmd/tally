//! Provider adapter interface and shared request/response types (spec section 9).
//!
//! Adding a provider later means adding one new adapter module implementing `ProviderAdapter`,
//! its registry entries, and tests — without changing the pipeline, key pool, or overlay.

pub mod gemini;
pub mod groq;
pub mod sse;
#[cfg(test)]
pub mod test_servers;

use crate::errors::TallyError;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderId {
    Groq,
    Gemini,
}

impl ProviderId {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Groq => "Groq",
            Self::Gemini => "Gemini",
        }
    }

    /// Provider priority order from spec section 9: Groq first, then Gemini.
    pub fn priority(self) -> u8 {
        match self {
            Self::Groq => 0,
            Self::Gemini => 1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    Chat,
    Vision,
    Stt,
    BrowserSearch,
    StreamingChat,
    StreamingWithBrowserSearch,
}

/// What a provider adapter can ever support (before per-model probing).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProviderCapabilities {
    pub chat: bool,
    pub vision: bool,
    pub stt: bool,
    pub browser_search: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImagePart {
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatRequest {
    pub model: String,
    pub system_prompt: Option<String>,
    pub user_text: String,
    pub image: Option<ImagePart>,
    pub stream: bool,
    pub enable_browser_search: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatResponse {
    pub text: String,
    pub executed_browser_search: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamChunk {
    pub delta: String,
    pub done: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
}

#[derive(Clone, Debug)]
pub struct CallContext {
    pub api_key: String,
    pub base_url: Option<String>,
    pub timeout: Duration,
    pub cancel: CancellationToken,
}

/// Typed provider error distinguishing permanent capability rejections, bad parameters
/// (reported to user, NOT recorded as capability `No`), auth errors, rate limits, and
/// transient failures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProviderError {
    /// 401 / 403 — mark slot invalid.
    Unauthorized,
    /// 429 — cool down slot+model (`retry_after_secs` when header present).
    RateLimited { retry_after_secs: Option<u64> },
    /// 404 model not found / retired.
    ModelRetired { model_id: String },
    /// 400 indicating the model itself does not support the capability (sets registry `No`).
    CapabilityUnsupported { detail: String },
    /// 400 caused by a bad or unsupported request parameter (report to user, do NOT set `No`).
    BadParameter { detail: String },
    /// 5xx or transient HTTP error.
    ServerError { status: u16 },
    /// Network / connection error.
    Network,
    /// Timeout or deadline reached.
    TimedOut,
    /// Cancelled by operation token.
    Cancelled,
    /// Malformed or truncated response / SSE stream.
    MalformedResponse,
}

impl ProviderError {
    /// Maps a provider error to a plain user-facing `TallyError` where applicable.
    pub fn to_tally_error(&self, slot: u8, task: &str, model_id: &str) -> TallyError {
        match self {
            Self::Unauthorized => TallyError::KeyInvalid { slot },
            Self::RateLimited { retry_after_secs } => TallyError::AllKeysExhausted {
                retry_after_secs: retry_after_secs.unwrap_or(30),
            },
            Self::ModelRetired { model_id: m } => TallyError::ModelRetired {
                model_id: m.clone(),
            },
            Self::CapabilityUnsupported { .. } => TallyError::ModelLacksCapability {
                model_id: model_id.to_string(),
                task: task.to_string(),
            },
            Self::BadParameter { detail } => TallyError::ModelLacksCapability {
                model_id: model_id.to_string(),
                task: format!("{task} (parameter rejected: {detail})"),
            },
            Self::ServerError { .. } | Self::MalformedResponse => TallyError::NetworkDown,
            Self::Network => TallyError::NetworkDown,
            Self::TimedOut => TallyError::TimedOut,
            Self::Cancelled => TallyError::Cancelled,
        }
    }

    /// True when a probe failure should record capability `No` (strictly `ModelRetired` or
    /// `CapabilityUnsupported`, never `BadParameter`, `429`, `5xx`, or timeouts).
    pub fn marks_capability_no(&self) -> bool {
        matches!(
            self,
            Self::ModelRetired { .. } | Self::CapabilityUnsupported { .. }
        )
    }
}

/// Parses a `retry-after` header value (integer seconds) safely.
pub fn parse_retry_after(value: Option<&str>) -> Option<u64> {
    value?.trim().parse::<u64>().ok()
}

/// Classifies an HTTP 400 error message as either an unsupported **parameter** (reported to
/// the user, never marks the model incapable) or an unsupported **capability**.
pub fn classify_400(body: &str) -> ProviderError {
    let lower = body.to_ascii_lowercase();
    let param_hints = [
        "reasoning_format",
        "reasoning_effort",
        "include_reasoning",
        "thinkingconfig",
        "thinkinglevel",
        "thinking_level",
        "temperature",
        "top_p",
        "top_k",
        "unknown field",
        "unrecognized field",
        "invalid parameter",
        "unsupported parameter",
        "extra_forbidden",
    ];
    if param_hints.iter().any(|h| lower.contains(h)) {
        return ProviderError::BadParameter {
            detail: short_detail(body),
        };
    }
    ProviderError::CapabilityUnsupported {
        detail: short_detail(body),
    }
}

fn short_detail(body: &str) -> String {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(body) {
        if let Some(msg) = v
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(|m| m.as_str())
        {
            return msg.chars().take(120).collect();
        }
    }
    body.trim().chars().take(120).collect()
}

/// Installs the `ring` rustls crypto provider once (no CMake/NASM/LLVM needed on Windows)
/// and builds a shared `reqwest::Client` with **HTTP redirects disabled** so API keys can never
/// be forwarded to another host.
pub fn build_http_client() -> Result<reqwest::Client, ProviderError> {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        // `ring` avoids requiring CMake/NASM/LLVM on Windows (unlike `aws-lc-rs`).
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| ProviderError::Network)
}

/// Maps an HTTP error status + body to a typed `ProviderError`.
pub fn map_http_error(
    status: u16,
    retry_after_header: Option<&str>,
    body: &str,
    model_id: &str,
) -> ProviderError {
    match status {
        401 | 403 => ProviderError::Unauthorized,
        429 => ProviderError::RateLimited {
            retry_after_secs: parse_retry_after(retry_after_header),
        },
        404 => ProviderError::ModelRetired {
            model_id: model_id.to_string(),
        },
        400 => classify_400(body),
        s if s >= 500 => ProviderError::ServerError { status: s },
        _ => ProviderError::MalformedResponse,
    }
}

/// Common interface implemented by `groq::GroqAdapter` (2B) and `gemini::GeminiAdapter` (2C).
pub trait ProviderAdapter: Send + Sync {
    fn id(&self) -> ProviderId;
    fn capabilities(&self) -> ProviderCapabilities;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_priority_is_groq_before_gemini() {
        assert!(ProviderId::Groq.priority() < ProviderId::Gemini.priority());
    }

    #[test]
    fn bad_parameter_400_does_not_mark_capability_no() {
        let e1 = classify_400(
            r#"{"error":{"message":"property 'reasoning_format' is unsupported on this model"}}"#,
        );
        assert!(matches!(e1, ProviderError::BadParameter { .. }));
        assert!(!e1.marks_capability_no());

        let e2 = classify_400(r#"{"error":{"message":"Model does not support image input"}}"#);
        assert!(matches!(e2, ProviderError::CapabilityUnsupported { .. }));
        assert!(e2.marks_capability_no());

        assert!(!ProviderError::RateLimited {
            retry_after_secs: Some(30)
        }
        .marks_capability_no());
        assert!(!ProviderError::ServerError { status: 500 }.marks_capability_no());
        assert!(!ProviderError::TimedOut.marks_capability_no());
    }

    #[test]
    fn parses_retry_after_seconds() {
        assert_eq!(parse_retry_after(Some("42")), Some(42));
        assert_eq!(parse_retry_after(Some(" 7 ")), Some(7));
        assert_eq!(parse_retry_after(Some("not-a-number")), None);
        assert_eq!(parse_retry_after(None), None);
    }
}
