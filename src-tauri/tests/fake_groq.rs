//! Fake Groq-style provider server for integration tests (dev-dependencies only — never linked
//! into the shipped `tally.exe`). Binds strictly to `127.0.0.1:0` with no TLS.

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode};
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
pub enum Scenario {
    Ok,
    Slow(Duration),
    SlowPerStage {
        first_byte: Duration,
        between_chunks: Duration,
    },
    RateLimited {
        retry_after_secs: u64,
    },
    Unauthorized,
    ServerError,
    MalformedStream,
    MidStreamDisconnect,
    StreamStall(Duration),
    EmptyTranscript,
    RetiredModel,
    CapabilityRejected,
    NeedsWeb,
    BrowserSearchPlaceholder,
}

#[derive(Clone)]
struct AppState {
    scenario: Arc<Mutex<Scenario>>,
}

impl AppState {
    fn current(&self) -> Scenario {
        self.scenario
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

async fn handle_models(State(state): State<AppState>) -> Response {
    match state.current() {
        Scenario::Unauthorized => (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": {"message": "Invalid API key"}})),
        )
            .into_response(),
        Scenario::ServerError => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": {"message": "Server error"}})),
        )
            .into_response(),
        _ => (
            StatusCode::OK,
            Json(json!({
                "object": "list",
                "data": [
                    {"id": "openai/gpt-oss-20b"},
                    {"id": "whisper-large-v3-turbo"},
                    {"id": "qwen/qwen3.8-27b"}
                ]
            })),
        )
            .into_response(),
    }
}

async fn handle_transcriptions(State(state): State<AppState>) -> Response {
    match state.current() {
        Scenario::EmptyTranscript => (StatusCode::OK, Json(json!({"text": ""}))).into_response(),
        Scenario::RateLimited { retry_after_secs } => rate_limited_response(retry_after_secs),
        Scenario::Unauthorized => (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": {"message": "Invalid API key"}})),
        )
            .into_response(),
        Scenario::ServerError => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": {"message": "Upstream error"}})),
        )
            .into_response(),
        Scenario::RetiredModel => (
            StatusCode::NOT_FOUND,
            Json(json!({"error": {"code": "model_not_found", "message": "Model retired"}})),
        )
            .into_response(),
        Scenario::Slow(d) => {
            tokio::time::sleep(d).await;
            (
                StatusCode::OK,
                Json(json!({"text": "Delayed fake transcript."})),
            )
                .into_response()
        }
        _ => (
            StatusCode::OK,
            Json(json!({"text": "Fake transcript question."})),
        )
            .into_response(),
    }
}

async fn handle_chat(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    let stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
    match state.current() {
        Scenario::RateLimited { retry_after_secs } => rate_limited_response(retry_after_secs),
        Scenario::Unauthorized => (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": {"message": "Invalid API key"}})),
        )
            .into_response(),
        Scenario::ServerError => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": {"message": "Server error"}})),
        )
            .into_response(),
        Scenario::RetiredModel => (
            StatusCode::NOT_FOUND,
            Json(json!({"error": {"code": "model_not_found", "message": "Model retired"}})),
        )
            .into_response(),
        Scenario::CapabilityRejected => (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": {"message": "Model does not support requested capability"}})),
        )
            .into_response(),
        Scenario::Slow(d) => {
            tokio::time::sleep(d).await;
            chat_ok_response(stream, "- Slow fake answer.")
        }
        Scenario::MalformedStream => Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "text/event-stream")
            .body(Body::from("data: {not valid json\n\ndata: [DONE]\n\n"))
            .unwrap(),
        Scenario::MidStreamDisconnect => Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "text/event-stream")
            .body(Body::from(
                "data: {\"choices\":[{\"delta\":{\"content\":\"- Partial\"}}]}\n\n",
            ))
            .unwrap(),
        Scenario::NeedsWeb => chat_ok_response(stream, "NEEDS_WEB"),
        Scenario::BrowserSearchPlaceholder => (
            StatusCode::OK,
            Json(json!({
                "choices": [{
                    "message": {
                        "role": "assistant",
                        "content": "- Placeholder web answer.",
                        "executed_tools": [{"type": "browser_search"}]
                    }
                }]
            })),
        )
            .into_response(),
        Scenario::Ok
        | Scenario::EmptyTranscript
        | Scenario::SlowPerStage { .. }
        | Scenario::StreamStall(_) => chat_ok_response(stream, "- Fake OK bullet."),
    }
}

fn rate_limited_response(retry_after_secs: u64) -> Response {
    let mut resp = (
        StatusCode::TOO_MANY_REQUESTS,
        Json(json!({"error": {"message": "Rate limit reached"}})),
    )
        .into_response();
    if let Ok(val) = HeaderValue::from_str(&retry_after_secs.to_string()) {
        resp.headers_mut().insert("retry-after", val);
    }
    resp
}

fn chat_ok_response(stream: bool, content: &str) -> Response {
    if stream {
        let body = format!(
            "data: {{\"choices\":[{{\"delta\":{{\"content\":{}}}}}]}}\n\ndata: [DONE]\n\n",
            serde_json::to_string(content).unwrap()
        );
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
                        "content": content
                    }
                }]
            })),
        )
            .into_response()
    }
}

struct FakeServer {
    addr: SocketAddr,
    scenario: Arc<Mutex<Scenario>>,
    shutdown: CancellationToken,
}

impl FakeServer {
    async fn start(initial: Scenario) -> Self {
        let scenario = Arc::new(Mutex::new(initial));
        let state = AppState {
            scenario: Arc::clone(&scenario),
        };
        let app = Router::new()
            .route("/openai/v1/models", get(handle_models))
            .route(
                "/openai/v1/audio/transcriptions",
                post(handle_transcriptions),
            )
            .route("/openai/v1/chat/completions", post(handle_chat))
            .with_state(state);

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
            addr,
            scenario,
            shutdown,
        }
    }

    fn set(&self, s: Scenario) {
        *self.scenario.lock().unwrap() = s;
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

/// Starts a tiny raw chunked HTTP/1.1 SSE responder on `127.0.0.1:0` so `SlowPerStage` and
/// `StreamStall` exercise genuine TCP pauses without adding any extra streaming crate.
async fn start_chunked_sse_server(
    first_byte: Duration,
    chunk1: &'static str,
    between_chunks: Duration,
    chunk2: Option<&'static str>,
) -> (SocketAddr, CancellationToken) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let shutdown = CancellationToken::new();
    let token = shutdown.clone();
    tokio::spawn(async move {
        if let Ok((mut socket, _)) = listener.accept().await {
            let mut buf = [0u8; 1024];
            let _ = socket.read(&mut buf).await;
            tokio::select! {
                () = token.cancelled() => return,
                () = tokio::time::sleep(first_byte) => {}
            }
            let headers = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n";
            if socket.write_all(headers.as_bytes()).await.is_err() {
                return;
            }
            let c1 = format!("{:x}\r\n{}\r\n", chunk1.len(), chunk1);
            if socket.write_all(c1.as_bytes()).await.is_err() {
                return;
            }
            let _ = socket.flush().await;
            tokio::select! {
                () = token.cancelled() => return,
                () = tokio::time::sleep(between_chunks) => {}
            }
            if let Some(c2_body) = chunk2 {
                let c2 = format!("{:x}\r\n{}\r\n0\r\n\r\n", c2_body.len(), c2_body);
                let _ = socket.write_all(c2.as_bytes()).await;
                let _ = socket.flush().await;
            }
        }
    });
    (addr, shutdown)
}

fn ensure_rustls_ring() {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

fn client() -> reqwest::Client {
    ensure_rustls_ring();
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap()
}

async fn post_chat(server: &FakeServer, stream: bool) -> reqwest::Response {
    client()
        .post(server.url("/openai/v1/chat/completions"))
        .header("content-type", "application/json")
        .body(json!({"model": "openai/gpt-oss-20b", "stream": stream}).to_string())
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn models_ok_unauthorized_and_server_error() {
    let server = FakeServer::start(Scenario::Ok).await;
    let resp = client()
        .get(server.url("/openai/v1/models"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = serde_json::from_str(&resp.text().await.unwrap()).unwrap();
    assert!(body["data"].as_array().unwrap().len() >= 3);

    server.set(Scenario::Unauthorized);
    assert_eq!(
        client()
            .get(server.url("/openai/v1/models"))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );

    server.set(Scenario::ServerError);
    assert_eq!(
        client()
            .get(server.url("/openai/v1/models"))
            .send()
            .await
            .unwrap()
            .status(),
        500
    );
}

#[tokio::test]
async fn chat_non_streaming_and_streaming_scenarios() {
    let server = FakeServer::start(Scenario::Ok).await;

    let r = post_chat(&server, false).await;
    assert_eq!(r.status(), 200);
    let v: Value = serde_json::from_str(&r.text().await.unwrap()).unwrap();
    assert_eq!(v["choices"][0]["message"]["content"], "- Fake OK bullet.");

    let rs = post_chat(&server, true).await;
    assert_eq!(rs.status(), 200);
    let text = rs.text().await.unwrap();
    assert!(text.contains("- Fake OK bullet."));
    assert!(text.contains("[DONE]"));

    server.set(Scenario::RateLimited {
        retry_after_secs: 42,
    });
    let rl = post_chat(&server, false).await;
    assert_eq!(rl.status(), 429);
    assert_eq!(rl.headers().get("retry-after").unwrap(), "42");

    server.set(Scenario::RetiredModel);
    assert_eq!(post_chat(&server, false).await.status(), 404);

    server.set(Scenario::CapabilityRejected);
    assert_eq!(post_chat(&server, false).await.status(), 400);

    server.set(Scenario::MalformedStream);
    let m = post_chat(&server, true).await.text().await.unwrap();
    assert!(m.contains("{not valid json"));

    server.set(Scenario::MidStreamDisconnect);
    let disc = post_chat(&server, true).await.text().await.unwrap();
    assert!(disc.contains("Partial"));
    assert!(!disc.contains("[DONE]"));

    server.set(Scenario::NeedsWeb);
    let nw: Value =
        serde_json::from_str(&post_chat(&server, false).await.text().await.unwrap()).unwrap();
    assert_eq!(nw["choices"][0]["message"]["content"], "NEEDS_WEB");

    server.set(Scenario::BrowserSearchPlaceholder);
    let bs: Value =
        serde_json::from_str(&post_chat(&server, false).await.text().await.unwrap()).unwrap();
    assert_eq!(
        bs["choices"][0]["message"]["executed_tools"][0]["type"],
        "browser_search"
    );
}

#[tokio::test]
async fn transcriptions_ok_and_empty() {
    let server = FakeServer::start(Scenario::Ok).await;
    let r = client()
        .post(server.url("/openai/v1/audio/transcriptions"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let v: Value = serde_json::from_str(&r.text().await.unwrap()).unwrap();
    assert!(!v["text"].as_str().unwrap().is_empty());

    server.set(Scenario::EmptyTranscript);
    let r2 = client()
        .post(server.url("/openai/v1/audio/transcriptions"))
        .send()
        .await
        .unwrap();
    let v2: Value = serde_json::from_str(&r2.text().await.unwrap()).unwrap();
    assert_eq!(v2["text"], "");
}

#[tokio::test]
async fn slow_request_respects_timeout_and_cancellation() {
    let server = FakeServer::start(Scenario::Slow(Duration::from_secs(5))).await;
    let short = reqwest::Client::builder()
        .timeout(Duration::from_millis(80))
        .build()
        .unwrap();
    let err = short
        .post(server.url("/openai/v1/chat/completions"))
        .header("content-type", "application/json")
        .body("{\"stream\":false}")
        .send()
        .await
        .unwrap_err();
    assert!(err.is_timeout());

    let token = CancellationToken::new();
    let cancel_t = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        cancel_t.cancel();
    });
    let cancelled = tokio::select! {
        () = token.cancelled() => true,
        _ = client()
            .post(server.url("/openai/v1/chat/completions"))
            .header("content-type", "application/json")
            .body("{\"stream\":false}")
            .send() => false,
    };
    assert!(cancelled);
}

#[tokio::test]
async fn slow_per_stage_and_stream_stall_exercise_real_chunks() {
    // SlowPerStage: delivers both chunks across staged pauses.
    let (addr, shutdown) = start_chunked_sse_server(
        Duration::from_millis(20),
        "data: {\"choices\":[{\"delta\":{\"content\":\"- Part 1 \"}}]}\n\n",
        Duration::from_millis(30),
        Some("data: {\"choices\":[{\"delta\":{\"content\":\"Part 2\"}}]}\n\ndata: [DONE]\n\n"),
    )
    .await;
    let body = client()
        .post(format!("http://{addr}/openai/v1/chat/completions"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(body.contains("Part 1"));
    assert!(body.contains("Part 2"));
    assert!(body.contains("[DONE]"));
    shutdown.cancel();

    // StreamStall: sends first chunk then stalls past client timeout.
    let (addr2, shutdown2) = start_chunked_sse_server(
        Duration::from_millis(10),
        "data: {\"choices\":[{\"delta\":{\"content\":\"- Start\"}}]}\n\n",
        Duration::from_secs(5),
        None,
    )
    .await;
    let short = reqwest::Client::builder()
        .timeout(Duration::from_millis(100))
        .build()
        .unwrap();
    let res = short
        .post(format!("http://{addr2}/openai/v1/chat/completions"))
        .send()
        .await
        .unwrap();
    let err = res.text().await.unwrap_err();
    assert!(err.is_timeout());
    shutdown2.cancel();
}
