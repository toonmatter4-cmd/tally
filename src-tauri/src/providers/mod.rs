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
#[allow(dead_code)] // provider extension contract (spec section 9)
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
    pub sources: Vec<String>,
    pub fallback_no_web: bool,
}

#[allow(dead_code)] // reserved for future adapter streaming trait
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
    /// 400 caused by a bad image, malformed request, or unrecognized 400 (report to user,
    /// keep old capability value, do NOT set `No`).
    BadRequest { detail: String },
    /// 400 / SSE error `tool_use_failed` when `tool_choice: "required"` was sent but the model
    /// declined to call the tool (recoverable — re-ask once without tool and tag `"no web"`).
    ToolUseFailed,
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
            Self::BadRequest { .. } => TallyError::NetworkDown,
            Self::ToolUseFailed => TallyError::NetworkDown,
            Self::ServerError { .. } | Self::MalformedResponse => TallyError::NetworkDown,
            Self::Network => TallyError::NetworkDown,
            Self::TimedOut => TallyError::TimedOut,
            Self::Cancelled => TallyError::Cancelled,
        }
    }

    /// True when a probe failure should record capability `No` (strictly `ModelRetired` or
    /// explicit `CapabilityUnsupported`, never `BadParameter`, `BadRequest`, `429`, `5xx`, or timeouts).
    pub fn marks_capability_no(&self) -> bool {
        matches!(
            self,
            Self::ModelRetired { .. } | Self::CapabilityUnsupported { .. }
        )
    }

    /// Plain-English status + sanitized provider detail for Settings > Models probe output.
    pub fn probe_detail(&self, api_key: &str) -> String {
        match self {
            Self::Unauthorized => "HTTP 401/403: key rejected".to_string(),
            Self::RateLimited { retry_after_secs } => match retry_after_secs {
                Some(s) => format!("HTTP 429: rate-limited (retry in ~{s}s)"),
                None => "HTTP 429: rate-limited".to_string(),
            },
            Self::ModelRetired { model_id } => format!("HTTP 404: model not found ({model_id})"),
            Self::CapabilityUnsupported { detail } => {
                format!("HTTP 400: {}", sanitize_provider_detail(detail, api_key))
            }
            Self::BadParameter { detail } => {
                format!("HTTP 400: {}", sanitize_provider_detail(detail, api_key))
            }
            Self::BadRequest { detail } => {
                format!("HTTP 400: {}", sanitize_provider_detail(detail, api_key))
            }
            Self::ToolUseFailed => "model declined required tool".to_string(),
            Self::ServerError { status } => format!("HTTP {status}: server error"),
            Self::Network => "network error".to_string(),
            Self::TimedOut => "timed out".to_string(),
            Self::Cancelled => "cancelled".to_string(),
            Self::MalformedResponse => "unexpected response format".to_string(),
        }
    }
}

/// Removes any API key or base64 image data from provider error text before showing or logging it.
pub fn sanitize_provider_detail(text: &str, api_key: &str) -> String {
    let mut out = text.to_string();
    let trimmed_key = api_key.trim();
    if !trimmed_key.is_empty() {
        out = out.replace(trimmed_key, "[redacted]");
    }
    while let Some(start) = out.find("data:image/") {
        let rest = &out[start..];
        let end = rest
            .find(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == ')' || c == '}')
            .unwrap_or(rest.len());
        out.replace_range(start..start + end, "[image-data-removed]");
    }
    out.chars().take(200).collect()
}

/// Parses a `retry-after` header value (integer seconds) safely.
pub fn parse_retry_after(value: Option<&str>) -> Option<u64> {
    value?.trim().parse::<u64>().ok()
}

/// Classifies an HTTP 400 error message strictly:
/// 1. Unsupported parameter -> `BadParameter` (reported, does NOT mark `No`).
/// 2. Explicit model-lacks-capability rejection -> `CapabilityUnsupported` (marks `No`).
/// 3. Anything else (bad image, too-small image, generic 400) -> `BadRequest` (shows
///    `"couldn't test"` and keeps the old capability value).
pub fn classify_400(body: &str) -> ProviderError {
    let lower = body.to_ascii_lowercase();
    if lower.contains("tool_use_failed")
        || lower.contains("tool choice is required, but model did not call a tool")
    {
        return ProviderError::ToolUseFailed;
    }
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
    let capability_hints = [
        "does not support image",
        "does not support vision",
        "does not support multimodal",
        "not support image",
        "image input is not supported",
        "image input not supported",
        "vision is not supported",
        "vision not supported",
        "multimodal is not supported",
        "is not a vision model",
        "not a vision model",
        "model does not support audio",
        "does not support transcription",
        "does not support tool",
    ];
    if capability_hints.iter().any(|h| lower.contains(h)) {
        return ProviderError::CapabilityUnsupported {
            detail: short_detail(body),
        };
    }
    ProviderError::BadRequest {
        detail: short_detail(body),
    }
}

fn short_detail(body: &str) -> String {
    let raw = if let Ok(v) = serde_json::from_str::<serde_json::Value>(body) {
        v.get("error")
            .and_then(|e| e.get("message"))
            .and_then(|m| m.as_str())
            .map(ToString::to_string)
            .unwrap_or_else(|| body.trim().to_string())
    } else {
        body.trim().to_string()
    };
    sanitize_provider_detail(&raw, "")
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
#[allow(dead_code)] // provider extension contract (spec section 9)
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

        // Bad image / too-small image / generic 400 must NOT mark capability No!
        let e3 =
            classify_400(r#"{"error":{"message":"invalid image data: minimum size is 28x28"}}"#);
        assert!(matches!(e3, ProviderError::BadRequest { .. }));
        assert!(!e3.marks_capability_no());

        // Sanitizer strips both API key and data:image base64 payload.
        let dirty = "bad key gsk_SECRET_999 with data:image/png;base64,iVBORw0KGgoAAAANS end";
        let clean = sanitize_provider_detail(dirty, "gsk_SECRET_999");
        assert!(!clean.contains("gsk_SECRET_999"));
        assert!(!clean.contains("iVBORw0KGgo"));
        assert!(clean.contains("[redacted]"));
        assert!(clean.contains("[image-data-removed]"));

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
