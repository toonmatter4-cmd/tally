//! Groq provider adapter (spec section 9): models list, chat (streaming & non-streaming),
//! vision `image_url`, transcription multipart, and `browser_search` tool hook.
//!
//! Parameter rules (verified against console.groq.com/docs/reasoning):
//! - `openai/gpt-oss-*`: send `reasoning_effort: "low"` and `include_reasoning: false` — NEVER
//!   `reasoning_format` (GPT-OSS does not support it). Still ignore any `reasoning` field returned.
//! - `qwen/*`: send `reasoning_effort: "none"`.
//! - Redirects are disabled by `build_http_client()`.

use super::sse::{SseEvent, SseParser};
use super::{
    build_http_client, map_http_error, CallContext, ChatRequest, ChatResponse, ModelInfo,
    ProviderAdapter, ProviderCapabilities, ProviderError, ProviderId,
};
use crate::web_routing;
use base64::Engine;
use futures_util::StreamExt;
use reqwest::multipart::{Form, Part};
use serde_json::{json, Value};

pub const DEFAULT_GROQ_BASE_URL: &str = "https://api.groq.com";

#[derive(Clone)]
pub struct GroqAdapter {
    client: reqwest::Client,
}

impl GroqAdapter {
    pub fn new() -> Result<Self, ProviderError> {
        Ok(Self {
            client: build_http_client()?,
        })
    }

    fn base<'a>(&self, ctx: &'a CallContext) -> &'a str {
        ctx.base_url
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(DEFAULT_GROQ_BASE_URL)
            .trim_end_matches('/')
    }

    /// Builds the `/openai/v1/chat/completions` JSON payload following Groq's exact parameter
    /// rules (never sends `reasoning_format` on GPT-OSS).
    pub fn build_chat_body(req: &ChatRequest) -> Value {
        let mut messages = Vec::new();
        if let Some(sys) = req.system_prompt.as_deref().filter(|s| !s.is_empty()) {
            messages.push(json!({ "role": "system", "content": sys }));
        }
        let user_content = if let Some(img) = &req.image {
            let b64 = base64::engine::general_purpose::STANDARD.encode(&img.bytes);
            json!([
                { "type": "text", "text": req.user_text },
                {
                    "type": "image_url",
                    "image_url": { "url": format!("data:{};base64,{b64}", img.mime_type) }
                }
            ])
        } else {
            json!(req.user_text)
        };
        messages.push(json!({ "role": "user", "content": user_content }));

        let mut body = json!({
            "model": req.model,
            "messages": messages,
            "stream": req.stream,
        });

        let model_lc = req.model.to_ascii_lowercase();
        if model_lc.starts_with("openai/gpt-oss") {
            body["reasoning_effort"] = json!("low");
            body["include_reasoning"] = json!(false);
        } else if model_lc.starts_with("qwen/") {
            body["reasoning_effort"] = json!("none");
        }

        if req.enable_browser_search {
            body["tools"] = json!([{ "type": "browser_search" }]);
            body["tool_choice"] = json!("required");
        }

        body
    }

    /// Parses a non-streaming chat response. Explicitly ignores any `reasoning` field.
    pub fn parse_chat_response(body: &str) -> Result<ChatResponse, ProviderError> {
        let v: Value = serde_json::from_str(body).map_err(|_| ProviderError::MalformedResponse)?;
        let msg = v
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(|c| c.get("message"))
            .ok_or(ProviderError::MalformedResponse)?;
        let text = msg
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let executed_tools = msg
            .get("executed_tools")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let executed_browser_search = web_routing::tools_executed_search(&executed_tools);
        let sources = if web_routing::should_attach_sources(&text, executed_browser_search) {
            web_routing::extract_sources_from_tools(&executed_tools, 3)
        } else {
            Vec::new()
        };
        Ok(ChatResponse {
            text,
            executed_browser_search,
            sources,
            fallback_no_web: false,
        })
    }

    /// Parses a single SSE JSON payload from Groq streaming. Ignores any `reasoning` field.
    pub fn parse_stream_delta(data: &str) -> Result<Option<String>, ProviderError> {
        let v: Value = serde_json::from_str(data).map_err(|_| ProviderError::MalformedResponse)?;
        let delta = v
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(|c| c.get("delta"));
        Ok(delta
            .and_then(|d| d.get("content"))
            .and_then(Value::as_str)
            .map(ToString::to_string))
    }

    pub async fn list_models(&self, ctx: &CallContext) -> Result<Vec<ModelInfo>, ProviderError> {
        let url = format!("{}/openai/v1/models", self.base(ctx));
        let send = self
            .client
            .get(url)
            .bearer_auth(&ctx.api_key)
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
            .get("data")
            .and_then(Value::as_array)
            .ok_or(ProviderError::MalformedResponse)?
            .iter()
            .filter_map(|m| m.get("id").and_then(Value::as_str))
            .map(|id| ModelInfo { id: id.to_string() })
            .collect();
        Ok(models)
    }

    pub async fn chat(
        &self,
        ctx: &CallContext,
        req: &ChatRequest,
    ) -> Result<ChatResponse, ProviderError> {
        let mut r = req.clone();
        r.stream = false;
        let url = format!("{}/openai/v1/chat/completions", self.base(ctx));
        let payload = Self::build_chat_body(&r);
        let send = self
            .client
            .post(url)
            .bearer_auth(&ctx.api_key)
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
            return Err(map_http_error(status, ra.as_deref(), &body, &r.model));
        }
        let body = read_text_cancellable(resp, ctx).await?;
        Self::parse_chat_response(&body)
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
        let mut r = req.clone();
        r.stream = true;
        let url = format!("{}/openai/v1/chat/completions", self.base(ctx));
        let payload = Self::build_chat_body(&r);
        let send = self
            .client
            .post(url)
            .bearer_auth(&ctx.api_key)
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
            return Err(map_http_error(status, ra.as_deref(), &body, &r.model));
        }

        let mut parser = SseParser::new();
        let mut full_text = String::new();
        let mut executed_tools: Vec<Value> = Vec::new();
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
                match ev {
                    SseEvent::Error(err_data) => {
                        return Err(super::classify_400(&err_data));
                    }
                    SseEvent::Data(data) => {
                        collect_executed_tools(&data, &mut executed_tools);
                        if let Some(delta) = Self::parse_stream_delta(&data)? {
                            if !delta.is_empty() {
                                full_text.push_str(&delta);
                                on_delta(&delta);
                            }
                        }
                    }
                    SseEvent::Done => {
                        let executed_browser_search =
                            web_routing::tools_executed_search(&executed_tools);
                        let sources = if web_routing::should_attach_sources(
                            &full_text,
                            executed_browser_search,
                        ) {
                            web_routing::extract_sources_from_tools(&executed_tools, 3)
                        } else {
                            Vec::new()
                        };
                        return Ok(ChatResponse {
                            text: full_text,
                            executed_browser_search,
                            sources,
                            fallback_no_web: false,
                        });
                    }
                }
            }
        }
        for ev in parser.finish() {
            match ev {
                SseEvent::Error(err_data) => return Err(super::classify_400(&err_data)),
                SseEvent::Data(data) => {
                    collect_executed_tools(&data, &mut executed_tools);
                    if let Some(delta) = Self::parse_stream_delta(&data)? {
                        if !delta.is_empty() {
                            full_text.push_str(&delta);
                            on_delta(&delta);
                        }
                    }
                }
                SseEvent::Done => {}
            }
        }
        if !parser.saw_done() {
            return Err(ProviderError::MalformedResponse);
        }
        let executed_browser_search = web_routing::tools_executed_search(&executed_tools);
        let sources = if web_routing::should_attach_sources(&full_text, executed_browser_search) {
            web_routing::extract_sources_from_tools(&executed_tools, 3)
        } else {
            Vec::new()
        };
        Ok(ChatResponse {
            text: full_text,
            executed_browser_search,
            sources,
            fallback_no_web: false,
        })
    }

    pub async fn transcribe(
        &self,
        ctx: &CallContext,
        model: &str,
        wav_bytes: Vec<u8>,
    ) -> Result<String, ProviderError> {
        let url = format!("{}/openai/v1/audio/transcriptions", self.base(ctx));
        let file_part = Part::bytes(wav_bytes)
            .file_name("audio.wav")
            .mime_str("audio/wav")
            .map_err(|_| ProviderError::MalformedResponse)?;
        let form = Form::new()
            .part("file", file_part)
            .text("model", model.to_string())
            .text("language", "en")
            .text("response_format", "json")
            .text("temperature", "0");
        let send = self
            .client
            .post(url)
            .bearer_auth(&ctx.api_key)
            .multipart(form)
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
        let v: Value = serde_json::from_str(&body).map_err(|_| ProviderError::MalformedResponse)?;
        Ok(v.get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string())
    }
}

impl ProviderAdapter for GroqAdapter {
    fn id(&self) -> ProviderId {
        ProviderId::Groq
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            chat: true,
            vision: true,
            stt: true,
            browser_search: true,
        }
    }
}

fn collect_executed_tools(data: &str, dest: &mut Vec<Value>) {
    let Ok(v) = serde_json::from_str::<Value>(data) else {
        return;
    };
    if let Some(arr) = v
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|c| c.first())
        .and_then(|c| c.get("delta"))
        .and_then(|d| d.get("executed_tools"))
        .and_then(Value::as_array)
    {
        dest.extend(arr.iter().cloned());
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
    fn gpt_oss_sends_include_reasoning_false_and_never_reasoning_format() {
        let req = ChatRequest {
            model: "openai/gpt-oss-20b".to_string(),
            system_prompt: Some("Be brief.".to_string()),
            user_text: "Hi".to_string(),
            image: None,
            stream: false,
            enable_browser_search: false,
        };
        let body = GroqAdapter::build_chat_body(&req);
        assert_eq!(body["reasoning_effort"], "low");
        assert_eq!(body["include_reasoning"], false);
        assert!(body.get("reasoning_format").is_none());
        assert!(body.get("tools").is_none());
    }

    #[test]
    fn qwen_sends_reasoning_effort_none_and_base64_image() {
        let req = ChatRequest {
            model: "qwen/qwen3.8-27b".to_string(),
            system_prompt: None,
            user_text: "What chart?".to_string(),
            image: Some(ImagePart {
                mime_type: "image/jpeg".to_string(),
                bytes: vec![1, 2, 3],
            }),
            stream: true,
            enable_browser_search: false,
        };
        let body = GroqAdapter::build_chat_body(&req);
        assert_eq!(body["reasoning_effort"], "none");
        assert!(body.get("reasoning_format").is_none());
        let url = body["messages"][0]["content"][1]["image_url"]["url"]
            .as_str()
            .unwrap();
        assert!(url.starts_with("data:image/jpeg;base64,"));
    }

    #[test]
    fn ignores_reasoning_field_in_response_and_stream() {
        let resp = r#"{"choices":[{"message":{"role":"assistant","reasoning":"SECRET THINKING","content":"- Answer."}}]}"#;
        let parsed = GroqAdapter::parse_chat_response(resp).unwrap();
        assert_eq!(parsed.text, "- Answer.");
        assert!(!parsed.text.contains("SECRET THINKING"));

        let chunk = r#"{"choices":[{"delta":{"reasoning":"HIDDEN","content":"- Chunk"}}]}"#;
        assert_eq!(
            GroqAdapter::parse_stream_delta(chunk).unwrap().as_deref(),
            Some("- Chunk")
        );
    }

    #[test]
    fn browser_search_adds_tool_without_structured_outputs() {
        let req = ChatRequest {
            model: "openai/gpt-oss-20b".to_string(),
            system_prompt: None,
            user_text: "Latest score?".to_string(),
            image: None,
            stream: false,
            enable_browser_search: true,
        };
        let body = GroqAdapter::build_chat_body(&req);
        assert_eq!(body["tools"][0]["type"], "browser_search");
        assert_eq!(body["tool_choice"], "required");
        assert!(body.get("response_format").is_none());
        assert!(body.get("reasoning_format").is_none());
    }

    #[tokio::test]
    async fn adapter_builds_with_ring_tls_and_handles_http_errors() {
        let adapter = GroqAdapter::new().unwrap();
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

    fn make_ctx(base_url: &str, timeout_ms: u64) -> CallContext {
        CallContext {
            api_key: "test-key".to_string(),
            base_url: Some(base_url.to_string()),
            timeout: std::time::Duration::from_millis(timeout_ms),
            cancel: tokio_util::sync::CancellationToken::new(),
        }
    }

    fn sample_req(stream: bool) -> ChatRequest {
        ChatRequest {
            model: "openai/gpt-oss-20b".to_string(),
            system_prompt: Some("Be brief.".to_string()),
            user_text: "Hi".to_string(),
            image: None,
            stream,
            enable_browser_search: false,
        }
    }

    #[tokio::test]
    async fn real_groq_adapter_all_scenarios_against_fake_server() {
        use super::super::test_servers::{start_stalling_sse_server, FakeGroqServer, GroqMode};

        let server = FakeGroqServer::start(GroqMode::Ok).await;
        let adapter = GroqAdapter::new().unwrap();
        let ctx = make_ctx(&server.base_url, 2000);

        // Non-streaming OK (reasoning stripped)
        let ok = adapter.chat(&ctx, &sample_req(false)).await.unwrap();
        assert_eq!(ok.text, "- Groq OK.");

        // Streaming OK (deltas collected, reasoning stripped)
        let mut chunks = Vec::new();
        let streamed = adapter
            .chat_stream(&ctx, &sample_req(true), |d| chunks.push(d.to_string()))
            .await
            .unwrap();
        assert_eq!(streamed.text, "- Chunk 1 Chunk 2");
        assert_eq!(chunks, vec!["- Chunk 1 ", "Chunk 2"]);

        // Models list OK
        let models = adapter.list_models(&ctx).await.unwrap();
        assert_eq!(models[0].id, "openai/gpt-oss-20b");

        // Transcribe OK & empty
        assert_eq!(
            adapter
                .transcribe(&ctx, "whisper-large-v3-turbo", vec![0; 64])
                .await
                .unwrap(),
            "Hello from fake whisper."
        );
        server.set(GroqMode::EmptyTranscript);
        assert_eq!(
            adapter
                .transcribe(&ctx, "whisper-large-v3-turbo", vec![0; 64])
                .await
                .unwrap(),
            ""
        );

        // 429 with retry-after
        server.set(GroqMode::RateLimited(42));
        assert_eq!(
            adapter.chat(&ctx, &sample_req(false)).await.unwrap_err(),
            ProviderError::RateLimited {
                retry_after_secs: Some(42)
            }
        );

        // 401
        server.set(GroqMode::Unauthorized);
        assert_eq!(
            adapter.chat(&ctx, &sample_req(false)).await.unwrap_err(),
            ProviderError::Unauthorized
        );

        // 404 retired model
        server.set(GroqMode::RetiredModel);
        assert_eq!(
            adapter.chat(&ctx, &sample_req(false)).await.unwrap_err(),
            ProviderError::ModelRetired {
                model_id: "openai/gpt-oss-20b".to_string()
            }
        );

        // 400 bad parameter vs missing capability
        server.set(GroqMode::BadParameter);
        assert!(matches!(
            adapter.chat(&ctx, &sample_req(false)).await.unwrap_err(),
            ProviderError::BadParameter { .. }
        ));
        server.set(GroqMode::CapabilityUnsupported);
        assert!(matches!(
            adapter.chat(&ctx, &sample_req(false)).await.unwrap_err(),
            ProviderError::CapabilityUnsupported { .. }
        ));

        // 500
        server.set(GroqMode::ServerError);
        assert_eq!(
            adapter.chat(&ctx, &sample_req(false)).await.unwrap_err(),
            ProviderError::ServerError { status: 500 }
        );

        // Malformed stream
        server.set(GroqMode::MalformedStream);
        assert_eq!(
            adapter
                .chat_stream(&ctx, &sample_req(true), |_| {})
                .await
                .unwrap_err(),
            ProviderError::MalformedResponse
        );

        // Mid-stream disconnect (no [DONE])
        server.set(GroqMode::MidStreamDisconnect);
        let mut seen = String::new();
        assert_eq!(
            adapter
                .chat_stream(&ctx, &sample_req(true), |d| seen.push_str(d))
                .await
                .unwrap_err(),
            ProviderError::MalformedResponse
        );
        assert_eq!(seen, "- Partial");

        // Redirect must NOT be followed (returns 302 -> MalformedResponse, never hits leak port).
        server.set(GroqMode::Redirect);
        assert_eq!(
            adapter.list_models(&ctx).await.unwrap_err(),
            ProviderError::MalformedResponse
        );

        // Stream stall -> TimedOut
        let (stall_url, stall_stop) = start_stalling_sse_server(
            "data: {\"choices\":[{\"delta\":{\"content\":\"- Start\"}}]}\n\n",
            std::time::Duration::from_secs(5),
        )
        .await;
        let short_ctx = make_ctx(&stall_url, 100);
        let mut got = String::new();
        assert_eq!(
            adapter
                .chat_stream(&short_ctx, &sample_req(true), |d| got.push_str(d))
                .await
                .unwrap_err(),
            ProviderError::TimedOut
        );
        assert_eq!(got, "- Start");
        stall_stop.cancel();

        // Cancel mid-stream -> Cancelled
        let (stall_url2, stall_stop2) = start_stalling_sse_server(
            "data: {\"choices\":[{\"delta\":{\"content\":\"- Start\"}}]}\n\n",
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
                .chat_stream(&cancel_ctx, &sample_req(true), |_| {})
                .await
                .unwrap_err(),
            ProviderError::Cancelled
        );
        stall_stop2.cancel();
    }
}
