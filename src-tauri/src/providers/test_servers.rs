//! Reusable fake Groq & Gemini HTTP servers for in-crate unit/adapter tests (`#[cfg(test)]`
//! only — zero bytes compiled into `tally.exe`). Binds strictly to `127.0.0.1:0` with no TLS.

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug)]
pub enum GroqMode {
    Ok,
    EmptyTranscript,
    RateLimited(u64),
    Unauthorized,
    ServerError,
    RetiredModel,
    BadParameter,
    CapabilityUnsupported,
    MalformedStream,
    MidStreamDisconnect,
    Redirect,
    #[allow(dead_code)]
    Slow(Duration),
}

#[derive(Clone)]
struct GroqState {
    mode: Arc<Mutex<GroqMode>>,
}

impl GroqState {
    fn get(&self) -> GroqMode {
        self.mode.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

async fn groq_models(State(s): State<GroqState>) -> Response {
    match s.get() {
        GroqMode::Unauthorized => (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": {"message": "Invalid API key"}})),
        )
            .into_response(),
        GroqMode::Redirect => Response::builder()
            .status(StatusCode::FOUND)
            .header("location", "http://127.0.0.1:1/leak")
            .body(Body::empty())
            .unwrap(),
        _ => (
            StatusCode::OK,
            Json(json!({"object": "list", "data": [{"id": "openai/gpt-oss-20b"}]})),
        )
            .into_response(),
    }
}

async fn groq_transcribe(State(s): State<GroqState>) -> Response {
    match s.get() {
        GroqMode::EmptyTranscript => (StatusCode::OK, Json(json!({"text": ""}))).into_response(),
        GroqMode::Unauthorized => (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": {"message": "Invalid key"}})),
        )
            .into_response(),
        GroqMode::RateLimited(secs) => rate_limit_resp(secs),
        GroqMode::RetiredModel => (
            StatusCode::NOT_FOUND,
            Json(json!({"error": {"message": "Model not found"}})),
        )
            .into_response(),
        GroqMode::ServerError => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": {"message": "boom"}})),
        )
            .into_response(),
        _ => (
            StatusCode::OK,
            Json(json!({"text": "Hello from fake whisper."})),
        )
            .into_response(),
    }
}

async fn groq_chat(State(s): State<GroqState>, Json(body): Json<Value>) -> Response {
    let stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
    match s.get() {
        GroqMode::Unauthorized => (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": {"message": "Invalid API key"}})),
        )
            .into_response(),
        GroqMode::RateLimited(secs) => rate_limit_resp(secs),
        GroqMode::RetiredModel => (
            StatusCode::NOT_FOUND,
            Json(json!({"error": {"message": "Model retired"}})),
        )
            .into_response(),
        GroqMode::BadParameter => (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": {"message": "property 'reasoning_format' is unsupported"}})),
        )
            .into_response(),
        GroqMode::CapabilityUnsupported => (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": {"message": "Model does not support image input"}})),
        )
            .into_response(),
        GroqMode::ServerError => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": {"message": "Server error"}})),
        )
            .into_response(),
        GroqMode::MalformedStream => Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "text/event-stream")
            .body(Body::from("data: {broken json\n\ndata: [DONE]\n\n"))
            .unwrap(),
        GroqMode::MidStreamDisconnect => Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "text/event-stream")
            .body(Body::from(
                "data: {\"choices\":[{\"delta\":{\"content\":\"- Partial\"}}]}\n\n",
            ))
            .unwrap(),
        GroqMode::Redirect => Response::builder()
            .status(StatusCode::FOUND)
            .header("location", "http://127.0.0.1:1/leak")
            .body(Body::empty())
            .unwrap(),
        GroqMode::Slow(d) => {
            tokio::time::sleep(d).await;
            groq_ok_resp(stream)
        }
        GroqMode::Ok | GroqMode::EmptyTranscript => groq_ok_resp(stream),
    }
}

fn groq_ok_resp(stream: bool) -> Response {
    if stream {
        let body = "data: {\"choices\":[{\"delta\":{\"reasoning\":\"HIDE\",\"content\":\"- Chunk 1 \"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"Chunk 2\"}}]}\n\ndata: [DONE]\n\n";
        Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "text/event-stream")
            .body(Body::from(body))
            .unwrap()
    } else {
        (
            StatusCode::OK,
            Json(json!({
                "choices": [{
                    "message": {
                        "role": "assistant",
                        "reasoning": "HIDE",
                        "content": "- Groq OK."
                    }
                }]
            })),
        )
            .into_response()
    }
}

pub struct FakeGroqServer {
    pub base_url: String,
    mode: Arc<Mutex<GroqMode>>,
    shutdown: CancellationToken,
}

impl FakeGroqServer {
    pub async fn start(initial: GroqMode) -> Self {
        let mode = Arc::new(Mutex::new(initial));
        let app = Router::new()
            .route("/openai/v1/models", get(groq_models))
            .route("/openai/v1/audio/transcriptions", post(groq_transcribe))
            .route("/openai/v1/chat/completions", post(groq_chat))
            .with_state(GroqState {
                mode: Arc::clone(&mode),
            });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let shutdown = CancellationToken::new();
        let token = shutdown.clone();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move { token.cancelled().await })
                .await;
        });
        Self {
            base_url: format!("http://{addr}"),
            mode,
            shutdown,
        }
    }

    pub fn set(&self, m: GroqMode) {
        *self.mode.lock().unwrap() = m;
    }
}

impl Drop for FakeGroqServer {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

#[derive(Clone, Debug)]
pub enum GeminiMode {
    Ok,
    Unauthorized,
    RateLimited(u64),
    RetiredModel,
    BadParameter,
    CapabilityUnsupported,
    ServerError,
    MalformedStream,
    MidStreamDisconnect,
    Redirect,
    #[allow(dead_code)]
    Slow(Duration),
}

#[derive(Clone)]
struct GeminiState {
    mode: Arc<Mutex<GeminiMode>>,
}

impl GeminiState {
    fn get(&self) -> GeminiMode {
        self.mode.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

async fn gem_models(State(s): State<GeminiState>, headers: HeaderMap) -> Response {
    if headers.get("x-goog-api-key").is_none() {
        return (StatusCode::UNAUTHORIZED, Json(json!({}))).into_response();
    }
    match s.get() {
        GeminiMode::Unauthorized => (StatusCode::UNAUTHORIZED, Json(json!({}))).into_response(),
        GeminiMode::Redirect => Response::builder()
            .status(StatusCode::FOUND)
            .header("location", "http://127.0.0.1:1/leak")
            .body(Body::empty())
            .unwrap(),
        _ => (
            StatusCode::OK,
            Json(json!({"models": [{"name": "models/test-gemini"}]})),
        )
            .into_response(),
    }
}

async fn gem_generate(State(s): State<GeminiState>) -> Response {
    match s.get() {
        GeminiMode::Unauthorized => (StatusCode::UNAUTHORIZED, Json(json!({}))).into_response(),
        GeminiMode::RateLimited(secs) => rate_limit_resp(secs),
        GeminiMode::RetiredModel => (StatusCode::NOT_FOUND, Json(json!({}))).into_response(),
        GeminiMode::BadParameter => (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": {"message": "Unknown field thinkingLevel"}})),
        )
            .into_response(),
        GeminiMode::CapabilityUnsupported => (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": {"message": "Image input not supported"}})),
        )
            .into_response(),
        GeminiMode::ServerError => {
            (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({}))).into_response()
        }
        GeminiMode::MalformedStream | GeminiMode::MidStreamDisconnect => gem_ok_json(),
        GeminiMode::Redirect => Response::builder()
            .status(StatusCode::FOUND)
            .header("location", "http://127.0.0.1:1/leak")
            .body(Body::empty())
            .unwrap(),
        GeminiMode::Slow(d) => {
            tokio::time::sleep(d).await;
            gem_ok_json()
        }
        GeminiMode::Ok => gem_ok_json(),
    }
}

fn gem_ok_json() -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "candidates": [{
                "content": {
                    "parts": [
                        {"thought": true, "text": "THOUGHT_HIDDEN"},
                        {"text": "- Gemini OK."}
                    ]
                }
            }]
        })),
    )
        .into_response()
}

async fn gem_stream(State(s): State<GeminiState>) -> Response {
    match s.get() {
        GeminiMode::Unauthorized => (StatusCode::UNAUTHORIZED, Json(json!({}))).into_response(),
        GeminiMode::MalformedStream => Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "text/event-stream")
            .body(Body::from("data: {broken json\n\n"))
            .unwrap(),
        GeminiMode::MidStreamDisconnect => Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "text/event-stream")
            .body(Body::from(
                "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"- Partial\"}]}}]}\n\n",
            ))
            .unwrap(),
        GeminiMode::Slow(d) => {
            tokio::time::sleep(d).await;
            gem_ok_sse()
        }
        _ => gem_ok_sse(),
    }
}

fn gem_ok_sse() -> Response {
    let body = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"thought\":true,\"text\":\"HIDE\"},{\"text\":\"- Gem 1 \"}]}}]}\n\ndata: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Gem 2\"}]},\"finishReason\":\"STOP\"}]}\n\n";
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/event-stream")
        .body(Body::from(body))
        .unwrap()
}

pub struct FakeGeminiServer {
    pub base_url: String,
    mode: Arc<Mutex<GeminiMode>>,
    shutdown: CancellationToken,
}

impl FakeGeminiServer {
    pub async fn start(initial: GeminiMode) -> Self {
        let mode = Arc::new(Mutex::new(initial));
        let app = Router::new()
            .route("/v1beta/models", get(gem_models))
            .route(
                "/v1beta/models/test-gemini:generateContent",
                post(gem_generate),
            )
            .route(
                "/v1beta/models/test-gemini:streamGenerateContent",
                post(gem_stream),
            )
            .with_state(GeminiState {
                mode: Arc::clone(&mode),
            });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let shutdown = CancellationToken::new();
        let token = shutdown.clone();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move { token.cancelled().await })
                .await;
        });
        Self {
            base_url: format!("http://{addr}"),
            mode,
            shutdown,
        }
    }

    pub fn set(&self, m: GeminiMode) {
        *self.mode.lock().unwrap() = m;
    }
}

impl Drop for FakeGeminiServer {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

/// Raw chunked SSE server for testing genuine mid-stream stalls and cancellation mid-stream.
pub async fn start_stalling_sse_server(
    chunk1: &'static str,
    stall: Duration,
) -> (String, CancellationToken) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    let shutdown = CancellationToken::new();
    let token = shutdown.clone();
    tokio::spawn(async move {
        if let Ok((mut socket, _)) = listener.accept().await {
            let mut buf = [0u8; 2048];
            let _ = socket.read(&mut buf).await;
            let hdr = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n";
            if socket.write_all(hdr.as_bytes()).await.is_err() {
                return;
            }
            let c1 = format!("{:x}\r\n{}\r\n", chunk1.len(), chunk1);
            let _ = socket.write_all(c1.as_bytes()).await;
            let _ = socket.flush().await;
            tokio::select! {
                () = token.cancelled() => {}
                () = tokio::time::sleep(stall) => {}
            }
        }
    });
    (format!("http://{addr}"), shutdown)
}

fn rate_limit_resp(secs: u64) -> Response {
    let mut resp = (
        StatusCode::TOO_MANY_REQUESTS,
        Json(json!({"error": {"message": "Rate limit reached"}})),
    )
        .into_response();
    if let Ok(v) = HeaderValue::from_str(&secs.to_string()) {
        resp.headers_mut().insert("retry-after", v);
    }
    resp
}
