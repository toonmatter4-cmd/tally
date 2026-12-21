//! Fake Gemini-style HTTP server for integration tests (dev-dependencies only — never linked into
//! the shipped `tally.exe`). Uses a placeholder test model ID (`test-gemini-candidate`), never a
//! hardcoded production default. Binds strictly to `127.0.0.1:0` with no TLS.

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
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug)]
enum GeminiScenario {
    Ok,
    Unauthorized,
    RateLimited(u64),
    RetiredModel,
    BadParameter,
    CapabilityUnsupported,
    ServerError,
    Redirect,
    Slow(Duration),
}

#[derive(Clone)]
struct AppState {
    scenario: Arc<Mutex<GeminiScenario>>,
}

impl AppState {
    fn current(&self) -> GeminiScenario {
        self.scenario
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

async fn handle_models(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if headers.get("x-goog-api-key").is_none() {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": {"message": "Missing x-goog-api-key"}})),
        )
            .into_response();
    }
    match state.current() {
        GeminiScenario::Unauthorized => (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": {"message": "Invalid API key"}})),
        )
            .into_response(),
        GeminiScenario::Redirect => Response::builder()
            .status(StatusCode::FOUND)
            .header("location", "http://127.0.0.1:1/steal-key")
            .body(Body::empty())
            .unwrap(),
        _ => (
            StatusCode::OK,
            Json(json!({
                "models": [
                    { "name": "models/test-gemini-candidate" }
                ]
            })),
        )
            .into_response(),
    }
}

async fn handle_generate(State(state): State<AppState>, Json(_body): Json<Value>) -> Response {
    match state.current() {
        GeminiScenario::Unauthorized => (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": {"message": "API key invalid"}})),
        )
            .into_response(),
        GeminiScenario::RateLimited(secs) => {
            let mut resp = (
                StatusCode::TOO_MANY_REQUESTS,
                Json(json!({"error": {"message": "Quota exceeded"}})),
            )
                .into_response();
            if let Ok(v) = HeaderValue::from_str(&secs.to_string()) {
                resp.headers_mut().insert("retry-after", v);
            }
            resp
        }
        GeminiScenario::RetiredModel => (
            StatusCode::NOT_FOUND,
            Json(json!({"error": {"message": "Model not found"}})),
        )
            .into_response(),
        GeminiScenario::BadParameter => (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": {"message": "Unknown field thinkingLevel"}})),
        )
            .into_response(),
        GeminiScenario::CapabilityUnsupported => (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": {"message": "Image input not supported"}})),
        )
            .into_response(),
        GeminiScenario::ServerError => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": {"message": "Internal error"}})),
        )
            .into_response(),
        GeminiScenario::Redirect => Response::builder()
            .status(StatusCode::FOUND)
            .header("location", "http://127.0.0.1:1/steal-key")
            .body(Body::empty())
            .unwrap(),
        GeminiScenario::Slow(d) => {
            tokio::time::sleep(d).await;
            ok_json()
        }
        GeminiScenario::Ok => ok_json(),
    }
}

fn ok_json() -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "candidates": [{
                "content": {
                    "parts": [
                        { "thought": true, "text": "HIDDEN_THOUGHT" },
                        { "text": "- Fake Gemini bullet." }
                    ]
                }
            }]
        })),
    )
        .into_response()
}

async fn handle_stream(State(state): State<AppState>) -> Response {
    match state.current() {
        GeminiScenario::Unauthorized => (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": {"message": "Invalid API key"}})),
        )
            .into_response(),
        _ => {
            let body = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"thought\":true,\"text\":\"HIDE\"},{\"text\":\"- Stream \"}]}}]}\n\ndata: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"bullet.\"}]}}]}\n\n";
            Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "text/event-stream")
                .body(Body::from(body))
                .unwrap()
        }
    }
}

struct FakeGemini {
    addr: SocketAddr,
    scenario: Arc<Mutex<GeminiScenario>>,
    shutdown: CancellationToken,
}

impl FakeGemini {
    async fn start() -> Self {
        let scenario = Arc::new(Mutex::new(GeminiScenario::Ok));
        let state = AppState {
            scenario: Arc::clone(&scenario),
        };
        let app = Router::new()
            .route("/v1beta/models", get(handle_models))
            .route(
                "/v1beta/models/test-gemini-candidate:generateContent",
                post(handle_generate),
            )
            .route(
                "/v1beta/models/test-gemini-candidate:streamGenerateContent",
                post(handle_stream),
            )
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

    fn set(&self, s: GeminiScenario) {
        *self.scenario.lock().unwrap() = s;
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }
}

impl Drop for FakeGemini {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

fn ensure_rustls_ring() {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

fn no_redirect_client() -> reqwest::Client {
    ensure_rustls_ring();
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap()
}

#[tokio::test]
async fn fake_gemini_models_and_generate_and_stream_scenarios() {
    let server = FakeGemini::start().await;
    let c = no_redirect_client();

    // Missing header -> 401
    assert_eq!(
        c.get(server.url("/v1beta/models"))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );

    // Header present -> 200
    let r = c
        .get(server.url("/v1beta/models"))
        .header("x-goog-api-key", "test-key")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert!(r.text().await.unwrap().contains("test-gemini-candidate"));

    // Redirect must NOT be followed (returns 302 directly).
    server.set(GeminiScenario::Redirect);
    assert_eq!(
        c.get(server.url("/v1beta/models"))
            .header("x-goog-api-key", "test-key")
            .send()
            .await
            .unwrap()
            .status(),
        302
    );

    // Generate OK
    server.set(GeminiScenario::Ok);
    let g = c
        .post(server.url("/v1beta/models/test-gemini-candidate:generateContent"))
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(g.status(), 200);
    let g_text = g.text().await.unwrap();
    assert!(g_text.contains("Fake Gemini bullet."));

    // Error codes
    for (scen, code) in [
        (GeminiScenario::Unauthorized, 401),
        (GeminiScenario::RateLimited(15), 429),
        (GeminiScenario::RetiredModel, 404),
        (GeminiScenario::BadParameter, 400),
        (GeminiScenario::CapabilityUnsupported, 400),
        (GeminiScenario::ServerError, 500),
    ] {
        server.set(scen);
        let res = c
            .post(server.url("/v1beta/models/test-gemini-candidate:generateContent"))
            .header("content-type", "application/json")
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), code);
    }

    // Stream SSE
    server.set(GeminiScenario::Ok);
    let s = c
        .post(server.url("/v1beta/models/test-gemini-candidate:streamGenerateContent?alt=sse"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(s.contains("- Stream "));
    assert!(s.contains("bullet."));

    // Slow timeout
    server.set(GeminiScenario::Slow(Duration::from_secs(5)));
    let short = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_millis(80))
        .build()
        .unwrap();
    let err = short
        .post(server.url("/v1beta/models/test-gemini-candidate:generateContent"))
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap_err();
    assert!(err.is_timeout());
}
