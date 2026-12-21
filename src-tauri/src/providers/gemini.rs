//! Gemini provider adapter (spec section 9): models list, chat + vision (streaming &
//! non-streaming). No transcription and no web search in v1.
//!
//! No Gemini default model is hardcoded here (waiting for live `/v1beta/models` check, probes,
//! and explicit approval).
//!
//! Verified parameter rules:
//! - Auth via `x-goog-api-key` header (never in URL query string).
//! - `generationConfig.thinkingConfig`: `thinkingLevel: "low"` (never `"minimal"`),
//!   `includeThoughts: false`.
//! - Sends NO `temperature`, `top_p`, or `top_k`.
//! - Skips any response part with `thought: true`.
//! - Redirects are disabled by `build_http_client()`.

use super::sse::{SseEvent, SseParser};
use super::{
    build_http_client, map_http_error, CallContext, ChatRequest, ChatResponse, ModelInfo,
    ProviderAdapter, ProviderCapabilities, ProviderError, ProviderId,
};
use base64::Engine;
use futures_util::StreamExt;
use serde_json::{json, Value};

pub const DEFAULT_GEMINI_BASE_URL: &str = "https://generativelanguage.googleapis.com";

#[derive(Clone)]
pub struct GeminiAdapter {
    client: reqwest::Client,
}

impl GeminiAdapter {
    pub fn new() -> Result<Self, ProviderError> {
        Ok(Self {
            client: build_http_client()?,
        })
    }

    fn base<'a>(&self, ctx: &'a CallContext) -> &'a str {
        ctx.base_url
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(DEFAULT_GEMINI_BASE_URL)
            .trim_end_matches('/')
    }

    /// Builds a Gemini `generateContent` JSON body with `thinkingLevel: "low"`, no sampling
    /// parameters (`temperature`/`top_p`/`top_k`), and optional inline base64 image data.
    pub fn build_generate_body(req: &ChatRequest) -> Value {
        let mut parts = vec![json!({ "text": req.user_text })];
        if let Some(img) = &req.image {
            let b64 = base64::engine::general_purpose::STANDARD.encode(&img.bytes);
            parts.push(json!({
                "inlineData": {
                    "mimeType": img.mime_type,
                    "data": b64
                }
            }));
        }
        let mut body = json!({
            "contents": [{ "role": "user", "parts": parts }],
            "generationConfig": {
                "thinkingConfig": {
                    "thinkingLevel": "low",
                    "includeThoughts": false
                }
            }
        });
        if let Some(sys) = req.system_prompt.as_deref().filter(|s| !s.is_empty()) {
            body["systemInstruction"] = json!({ "parts": [{ "text": sys }] });
        }
        body
    }

    /// Extracts visible answer text from a Gemini response, explicitly skipping `thought: true`
    /// parts.
    pub fn parse_response_text(body: &str) -> Result<String, ProviderError> {
        let (text, _) = Self::parse_response_event(body)?;
        Ok(text)
    }

    /// Extracts visible answer text and whether any candidate carried a `finishReason` (which
    /// marks the end of a Gemini SSE stream, since Gemini does not emit `data: [DONE]`).
    pub fn parse_response_event(body: &str) -> Result<(String, bool), ProviderError> {
        let v: Value = serde_json::from_str(body).map_err(|_| ProviderError::MalformedResponse)?;
        let candidate = v
            .get("candidates")
            .and_then(Value::as_array)
            .and_then(|c| c.first());
        let has_finish = candidate
            .and_then(|c| c.get("finishReason"))
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());
        let parts = candidate
            .and_then(|c| c.get("content"))
            .and_then(|c| c.get("parts"))
            .and_then(Value::as_array);
        let mut out = String::new();
        if let Some(parts) = parts {
            for part in parts {
                if part.get("thought").and_then(Value::as_bool) == Some(true) {
                    continue;
                }
                if let Some(t) = part.get("text").and_then(Value::as_str) {
                    out.push_str(t);
                }
            }
        }
        Ok((out, has_finish))
    }

    pub async fn list_models(&self, ctx: &CallContext) -> Result<Vec<ModelInfo>, ProviderError> {
        let url = format!("{}/v1beta/models", self.base(ctx));
        let send = self
            .client
            .get(url)
            .header("x-goog-api-key", &ctx.api_key)
            .timeout(ctx.timeout)
            .send();
        let resp = await_cancellable(send, ctx).await?;
        let status = resp.status().as_u16();
        if status >= 300 {
            let ra = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .map(ToString::to_string);
            let body = read_text_cancellable(resp, ctx).await.unwrap_or_default();
            return Err(map_http_error(status, ra.as_deref(), &body, ""));
        }
        let body = read_text_cancellable(resp, ctx).await?;
        let v: Value = serde_json::from_str(&body).map_err(|_| ProviderError::MalformedResponse)?;
        let models = v
            .get("models")
            .and_then(Value::as_array)
            .ok_or(ProviderError::MalformedResponse)?
            .iter()
            .filter_map(|m| m.get("name").and_then(Value::as_str))
            .map(|name| ModelInfo {
                id: name.strip_prefix("models/").unwrap_or(name).to_string(),
            })
            .collect();
        Ok(models)
    }

    pub async fn chat(
        &self,
        ctx: &CallContext,
        req: &ChatRequest,
    ) -> Result<ChatResponse, ProviderError> {
        let model = req.model.strip_prefix("models/").unwrap_or(&req.model);
        let url = format!("{}/v1beta/models/{model}:generateContent", self.base(ctx));
        let payload = Self::build_generate_body(req);
        let send = self
            .client
            .post(url)
            .header("x-goog-api-key", &ctx.api_key)
            .json(&payload)
            .timeout(ctx.timeout)
            .send();
        let resp = await_cancellable(send, ctx).await?;
        let status = resp.status().as_u16();
        if status >= 300 {
            let ra = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .map(ToString::to_string);
            let body = read_text_cancellable(resp, ctx).await.unwrap_or_default();
            return Err(map_http_error(status, ra.as_deref(), &body, model));
        }
        let body = read_text_cancellable(resp, ctx).await?;
        let text = Self::parse_response_text(&body)?;
        Ok(ChatResponse {
            text,
            executed_browser_search: false,
            sources: Vec::new(),
            fallback_no_web: false,
        })
    }

    pub async fn chat_stream<F>(
        &self,
        ctx: &CallContext,
        req: &ChatRequest,
        mut on_delta: F,
    ) -> Result<ChatResponse, ProviderError>
    where
        F: FnMut(&str),
    {
        let model = req.model.strip_prefix("models/").unwrap_or(&req.model);
        let url = format!(
            "{}/v1beta/models/{model}:streamGenerateContent?alt=sse",
            self.base(ctx)
        );
        let payload = Self::build_generate_body(req);
        let send = self
            .client
            .post(url)
            .header("x-goog-api-key", &ctx.api_key)
            .json(&payload)
            .timeout(ctx.timeout)
            .send();
        let resp = await_cancellable(send, ctx).await?;
        let status = resp.status().as_u16();
        if status >= 300 {
            let ra = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .map(ToString::to_string);
            let body = read_text_cancellable(resp, ctx).await.unwrap_or_default();
            return Err(map_http_error(status, ra.as_deref(), &body, model));
        }

        let mut parser = SseParser::new();
        let mut full_text = String::new();
        let mut saw_finish = false;
        let mut stream = resp.bytes_stream();
        loop {
            let next = tokio::select! {
                () = ctx.cancel.cancelled() => return Err(ProviderError::Cancelled),
                res = tokio::time::timeout(ctx.timeout, stream.next()) => {
                    match res {
                        Ok(item) => item,
                        Err(_) => return Err(ProviderError::TimedOut),
                    }
                }
            };
            let Some(chunk_res) = next else {
                break;
            };
            let bytes = chunk_res.map_err(|e| {
                if e.is_timeout() {
                    ProviderError::TimedOut
                } else {
                    ProviderError::Network
                }
            })?;
            let chunk_str = String::from_utf8_lossy(&bytes);
            for ev in parser.feed(&chunk_str) {
                if let SseEvent::Data(data) = ev {
                    let (delta, has_finish) = Self::parse_response_event(&data)?;
                    if has_finish {
                        saw_finish = true;
                    }
                    if !delta.is_empty() {
                        full_text.push_str(&delta);
                        on_delta(&delta);
                    }
                }
            }
        }
        for ev in parser.finish() {
            if let SseEvent::Data(data) = ev {
                let (delta, has_finish) = Self::parse_response_event(&data)?;
                if has_finish {
                    saw_finish = true;
                }
                if !delta.is_empty() {
                    full_text.push_str(&delta);
                    on_delta(&delta);
                }
            }
        }
        if !saw_finish {
            return Err(ProviderError::MalformedResponse);
        }
        Ok(ChatResponse {
            text: full_text,
            executed_browser_search: false,
            sources: Vec::new(),
            fallback_no_web: false,
        })
    }
}

impl ProviderAdapter for GeminiAdapter {
    fn id(&self) -> ProviderId {
        ProviderId::Gemini
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            chat: true,
            vision: true,
            stt: false,
            browser_search: false,
        }
    }
}

async fn await_cancellable(
    fut: impl std::future::Future<Output = Result<reqwest::Response, reqwest::Error>>,
    ctx: &CallContext,
) -> Result<reqwest::Response, ProviderError> {
    tokio::select! {
        () = ctx.cancel.cancelled() => Err(ProviderError::Cancelled),
        res = fut => res.map_err(|e| {
            if e.is_timeout() {
                ProviderError::TimedOut
            } else {
                ProviderError::Network
            }
        }),
    }
}

async fn read_text_cancellable(
    resp: reqwest::Response,
    ctx: &CallContext,
) -> Result<String, ProviderError> {
    tokio::select! {
        () = ctx.cancel.cancelled() => Err(ProviderError::Cancelled),
        res = resp.text() => res.map_err(|e| {
            if e.is_timeout() {
                ProviderError::TimedOut
            } else {
                ProviderError::Network
            }
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::ImagePart;

    #[test]
    fn request_sends_thinking_low_and_no_sampling_params() {
        let req = ChatRequest {
            model: "candidate-model".to_string(),
            system_prompt: Some("Be short.".to_string()),
            user_text: "Describe".to_string(),
            image: Some(ImagePart {
                mime_type: "image/jpeg".to_string(),
                bytes: vec![9, 8, 7],
            }),
            stream: false,
            enable_browser_search: false,
        };
        let body = GeminiAdapter::build_generate_body(&req);
        let gen_cfg = &body["generationConfig"];
        assert_eq!(gen_cfg["thinkingConfig"]["thinkingLevel"], "low");
        assert_eq!(gen_cfg["thinkingConfig"]["includeThoughts"], false);
        assert!(gen_cfg.get("temperature").is_none());
        assert!(gen_cfg.get("topP").is_none());
        assert!(gen_cfg.get("top_p").is_none());
        assert!(gen_cfg.get("topK").is_none());
        assert!(gen_cfg.get("top_k").is_none());
        assert_eq!(
            body["contents"][0]["parts"][1]["inlineData"]["mimeType"],
            "image/jpeg"
        );
    }

    #[test]
    fn skips_thought_parts_in_response() {
        let raw = r#"{
            "candidates": [{
                "content": {
                    "parts": [
                        { "thought": true, "text": "INTERNAL_THOUGHT_NEVER_SHOW" },
                        { "text": "- Visible answer." }
                    ]
                }
            }]
        }"#;
        let text = GeminiAdapter::parse_response_text(raw).unwrap();
        assert_eq!(text, "- Visible answer.");
        assert!(!text.contains("INTERNAL_THOUGHT_NEVER_SHOW"));
    }

    #[tokio::test]
    async fn adapter_builds_with_ring_tls_and_handles_network_error() {
        let adapter = GeminiAdapter::new().unwrap();
        let cancel = tokio_util::sync::CancellationToken::new();
        let ctx = CallContext {
            api_key: "test".to_string(),
            base_url: Some("http://127.0.0.1:1".to_string()),
            timeout: std::time::Duration::from_millis(50),
            cancel,
        };
        assert!(matches!(
            adapter.list_models(&ctx).await,
            Err(ProviderError::Network | ProviderError::TimedOut)
        ));
    }

    #[tokio::test]
    async fn real_gemini_adapter_all_scenarios_against_fake_server() {
        use super::super::test_servers::{start_stalling_sse_server, FakeGeminiServer, GeminiMode};

        let server = FakeGeminiServer::start(GeminiMode::Ok).await;
        let adapter = GeminiAdapter::new().unwrap();
        let make_ctx = |url: &str, timeout_ms: u64| CallContext {
            api_key: "test-key".to_string(),
            base_url: Some(url.to_string()),
            timeout: std::time::Duration::from_millis(timeout_ms),
            cancel: tokio_util::sync::CancellationToken::new(),
        };
        let req = ChatRequest {
            model: "test-gemini".to_string(),
            system_prompt: Some("Short".to_string()),
            user_text: "Hi".to_string(),
            image: None,
            stream: false,
            enable_browser_search: false,
        };
        let ctx = make_ctx(&server.base_url, 2000);

        // Models list strips "models/" prefix
        assert_eq!(
            adapter.list_models(&ctx).await.unwrap()[0].id,
            "test-gemini"
        );

        // Non-streaming OK (skips thought: true)
        assert_eq!(adapter.chat(&ctx, &req).await.unwrap().text, "- Gemini OK.");

        // Streaming OK (skips thought: true)
        let mut chunks = Vec::new();
        let streamed = adapter
            .chat_stream(&ctx, &req, |d| chunks.push(d.to_string()))
            .await
            .unwrap();
        assert_eq!(streamed.text, "- Gem 1 Gem 2");
        assert_eq!(chunks, vec!["- Gem 1 ", "Gem 2"]);

        // Error codes
        server.set(GeminiMode::Unauthorized);
        assert_eq!(
            adapter.chat(&ctx, &req).await.unwrap_err(),
            ProviderError::Unauthorized
        );
        server.set(GeminiMode::RateLimited(15));
        assert_eq!(
            adapter.chat(&ctx, &req).await.unwrap_err(),
            ProviderError::RateLimited {
                retry_after_secs: Some(15)
            }
        );
        server.set(GeminiMode::RetiredModel);
        assert_eq!(
            adapter.chat(&ctx, &req).await.unwrap_err(),
            ProviderError::ModelRetired {
                model_id: "test-gemini".to_string()
            }
        );
        server.set(GeminiMode::BadParameter);
        assert!(matches!(
            adapter.chat(&ctx, &req).await.unwrap_err(),
            ProviderError::BadParameter { .. }
        ));
        server.set(GeminiMode::CapabilityUnsupported);
        assert!(matches!(
            adapter.chat(&ctx, &req).await.unwrap_err(),
            ProviderError::CapabilityUnsupported { .. }
        ));
        server.set(GeminiMode::ServerError);
        assert_eq!(
            adapter.chat(&ctx, &req).await.unwrap_err(),
            ProviderError::ServerError { status: 500 }
        );
        server.set(GeminiMode::Redirect);
        assert_eq!(
            adapter.list_models(&ctx).await.unwrap_err(),
            ProviderError::MalformedResponse
        );

        // Malformed SSE stream -> MalformedResponse
        server.set(GeminiMode::MalformedStream);
        assert_eq!(
            adapter.chat_stream(&ctx, &req, |_| {}).await.unwrap_err(),
            ProviderError::MalformedResponse
        );

        // Mid-stream disconnect (no finishReason) -> MalformedResponse (partial delta still seen)
        server.set(GeminiMode::MidStreamDisconnect);
        let mut partial = String::new();
        assert_eq!(
            adapter
                .chat_stream(&ctx, &req, |d| partial.push_str(d))
                .await
                .unwrap_err(),
            ProviderError::MalformedResponse
        );
        assert_eq!(partial, "- Partial");

        // Stream stall -> TimedOut & cancel mid-stream -> Cancelled
        let (stall_url, stop) = start_stalling_sse_server(
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"- Start\"}]}}]}\n\n",
            std::time::Duration::from_secs(5),
        )
        .await;
        assert_eq!(
            adapter
                .chat_stream(&make_ctx(&stall_url, 100), &req, |_| {})
                .await
                .unwrap_err(),
            ProviderError::TimedOut
        );
        stop.cancel();

        let (stall_url2, stop2) = start_stalling_sse_server(
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"- Start\"}]}}]}\n\n",
            std::time::Duration::from_secs(5),
        )
        .await;
        let cancel_ctx = make_ctx(&stall_url2, 5000);
        let tok = cancel_ctx.cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(60)).await;
            tok.cancel();
        });
        assert_eq!(
            adapter
                .chat_stream(&cancel_ctx, &req, |_| {})
                .await
                .unwrap_err(),
            ProviderError::Cancelled
        );
        stop2.cancel();
    }
}
