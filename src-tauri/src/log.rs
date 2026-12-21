//! Structured privacy-safe logging (spec section 13).
//!
//! Writes every `tracing` event to:
//! 1. An in-memory ring buffer (`LogRing`, capped at 2,000 entries) powering Settings > Logs.
//! 2. A rolling daily file in the app data folder (keeping the last 5 days) via `tracing-appender`.
//!
//! Strict allowlist: ONLY safe metadata field names are kept. API keys, transcripts, answers,
//! Heard text, screenshots, prompts, and any unknown fields are dropped and NEVER written.

use crate::diag::lock;
use serde::Serialize;
use std::collections::VecDeque;
use std::fmt;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter};
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::Context;
use tracing_subscriber::Layer;

pub const MAX_ENTRIES: usize = 2000;
pub const MAX_LOG_FILES: usize = 5;

/// Strict allowlist of safe structured log fields. Anything else (including `api_key`,
/// `transcript`, `answer`, `heard`, `screenshot`, `prompt`, `body`, `content`, `delta`, `text`)
/// is dropped before reaching the ring buffer or log file.
pub fn is_allowed_field(name: &str) -> bool {
    matches!(
        name,
        "action"
            | "op_id"
            | "opId"
            | "input_id"
            | "inputId"
            | "epoch"
            | "stage"
            | "kind"
            | "meeting"
            | "profile"
            | "latency_ms"
            | "ms"
            | "heard_len"
            | "transcript_len"
            | "answer_len"
            | "source_count"
            | "count"
            | "slot"
            | "provider"
            | "cancelled_op_id"
            | "error"
    )
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogEntry {
    pub id: u64,
    pub ts: String,
    pub level: String,
    pub target: String,
    pub message: String,
    pub fields: String,
}

impl LogEntry {
    #[cfg(test)]
    pub fn format_line(&self) -> String {
        if self.fields.is_empty() {
            format!(
                "{} {:5} {}: {}",
                self.ts, self.level, self.target, self.message
            )
        } else {
            format!(
                "{} {:5} {}: {} [{}]",
                self.ts, self.level, self.target, self.message, self.fields
            )
        }
    }
}

struct RingInner {
    next_id: u64,
    entries: VecDeque<LogEntry>,
    app: Option<AppHandle>,
}

/// Thread-safe, capped in-memory log ring shared with Settings > Logs.
pub struct LogRing {
    inner: Mutex<RingInner>,
    capacity: usize,
}

impl Default for LogRing {
    fn default() -> Self {
        Self::new(MAX_ENTRIES)
    }
}

impl LogRing {
    pub fn new(capacity: usize) -> Self {
        Self {
            inner: Mutex::new(RingInner {
                next_id: 0,
                entries: VecDeque::with_capacity(capacity.min(MAX_ENTRIES)),
                app: None,
            }),
            capacity: capacity.max(1),
        }
    }

    pub fn attach_app(&self, app: AppHandle) {
        lock(&self.inner).app = Some(app);
    }

    pub fn push(&self, level: &str, target: &str, message: String, fields: String) -> LogEntry {
        let (entry, app) = {
            let mut inner = lock(&self.inner);
            inner.next_id += 1;
            let entry = LogEntry {
                id: inner.next_id,
                ts: format_timestamp(),
                level: level.to_string(),
                target: target.to_string(),
                message,
                fields,
            };
            while inner.entries.len() >= self.capacity {
                inner.entries.pop_front();
            }
            inner.entries.push_back(entry.clone());
            (entry, inner.app.clone())
        };
        if let Some(app) = app {
            let _ = app.emit("log_entry", &entry);
        }
        entry
    }

    pub fn entries(&self, filter: &str) -> Vec<LogEntry> {
        let want = filter.trim().to_ascii_uppercase();
        lock(&self.inner)
            .entries
            .iter()
            .filter(|e| level_matches(&want, &e.level))
            .cloned()
            .collect()
    }

    pub fn clear(&self) {
        lock(&self.inner).entries.clear();
    }
}

/// True when `entry_level` passes the requested filter (`ALL`, `ERROR`, `WARN`, `INFO`).
pub fn level_matches(filter: &str, entry_level: &str) -> bool {
    match filter {
        "" | "ALL" => true,
        "ERROR" => entry_level == "ERROR",
        "WARN" => entry_level == "WARN" || entry_level == "ERROR",
        "INFO" => entry_level == "INFO" || entry_level == "WARN" || entry_level == "ERROR",
        _ => true,
    }
}

struct SafeVisitor {
    message: String,
    fields: Vec<String>,
}

impl SafeVisitor {
    fn new() -> Self {
        Self {
            message: String::new(),
            fields: Vec::new(),
        }
    }

    fn record_value(&mut self, field: &Field, value: String) {
        let name = field.name();
        if name == "message" {
            self.message = value;
        } else if is_allowed_field(name) {
            self.fields.push(format!("{name}={value}"));
        }
    }
}

impl Visit for SafeVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.record_value(field, format!("{value:?}"));
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.record_value(field, value.to_string());
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.record_value(field, value.to_string());
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.record_value(field, value.to_string());
    }

    fn record_f64(&mut self, field: &Field, value: f64) {
        self.record_value(field, format!("{value:.3}"));
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.record_value(field, value.to_string());
    }
}

/// Custom `tracing_subscriber::Layer` feeding the allowlisted `LogRing`.
pub struct RingLayer {
    ring: Arc<LogRing>,
}

impl RingLayer {
    pub fn new(ring: Arc<LogRing>) -> Self {
        Self { ring }
    }
}

impl<S: Subscriber> Layer<S> for RingLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let mut visitor = SafeVisitor::new();
        event.record(&mut visitor);
        let meta = event.metadata();
        let level = match *meta.level() {
            Level::ERROR => "ERROR",
            Level::WARN => "WARN",
            Level::INFO => "INFO",
            Level::DEBUG => "DEBUG",
            Level::TRACE => "TRACE",
        };
        let _ = self.ring.push(
            level,
            meta.target(),
            visitor.message,
            visitor.fields.join(" "),
        );
    }
}

/// Keeps only the newest `keep` `tally.log*` files inside `dir`.
pub fn prune_old_logs(dir: &Path, keep: usize) {
    let Ok(read) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<_> = read
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with("tally.log"))
        .collect();
    if files.len() <= keep {
        return;
    }
    files.sort_by_key(|e| e.file_name());
    let to_remove = files.len() - keep;
    for entry in files.into_iter().take(to_remove) {
        let _ = fs::remove_file(entry.path());
    }
}

/// Creates a non-blocking daily rolling file appender inside `log_dir`, keeping the last
/// `MAX_LOG_FILES` daily files. Returns the `WorkerGuard` which must stay alive for the process.
pub fn init_file_appender(
    log_dir: &Path,
) -> Result<
    (
        tracing_appender::non_blocking::NonBlocking,
        tracing_appender::non_blocking::WorkerGuard,
    ),
    String,
> {
    fs::create_dir_all(log_dir).map_err(|e| format!("create log dir: {e}"))?;
    prune_old_logs(log_dir, MAX_LOG_FILES);
    let file_appender = tracing_appender::rolling::daily(log_dir, "tally.log");
    Ok(tracing_appender::non_blocking(file_appender))
}

/// Simple HH:MM:SS UTC-style clock stamp from `SystemTime` (no extra date crate needed).
fn format_timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let day_secs = secs % 86_400;
    let h = day_secs / 3_600;
    let m = (day_secs % 3_600) / 60;
    let s = day_secs % 60;
    format!("{h:02}:{m:02}:{s:02}Z")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operation::OperationController;
    use crate::pipeline::{run_fake_operation, FakePipelineConfig};
    use crate::status::{MeetingState, RecordingSink};
    use std::io::Write;
    use std::time::Duration;
    use tracing_subscriber::prelude::*;

    #[test]
    fn ring_cap_drops_oldest_entries() {
        let ring = LogRing::new(5);
        for i in 1..=8 {
            ring.push("INFO", "test", format!("msg-{i}"), String::new());
        }
        let all = ring.entries("ALL");
        assert_eq!(all.len(), 5);
        assert_eq!(all[0].message, "msg-4");
        assert_eq!(all[4].message, "msg-8");
    }

    #[test]
    fn level_filtering_matches_all_error_warn_info() {
        let ring = LogRing::new(20);
        ring.push("ERROR", "t", "e".to_string(), String::new());
        ring.push("WARN", "t", "w".to_string(), String::new());
        ring.push("INFO", "t", "i".to_string(), String::new());
        ring.push("DEBUG", "t", "d".to_string(), String::new());

        assert_eq!(ring.entries("ALL").len(), 4);
        assert_eq!(ring.entries("ERROR").len(), 1);
        assert_eq!(ring.entries("WARN").len(), 2);
        assert_eq!(ring.entries("INFO").len(), 3);

        ring.clear();
        assert!(ring.entries("ALL").is_empty());
    }

    #[test]
    fn redacts_and_drops_secret_transcript_answer_fields() {
        let ring = Arc::new(LogRing::new(50));
        let subscriber = tracing_subscriber::registry().with(RingLayer::new(Arc::clone(&ring)));
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(
                op_id = 7,
                api_key = "gsk_SECRET_KEY_MARKER_111",
                transcript = "TX_MARKER_222",
                answer = "ANS_MARKER_333",
                heard = "HEARD_MARKER_444",
                screenshot = "IMG_BYTES_555",
                "safe event"
            );
        });
        let entries = ring.entries("ALL");
        assert_eq!(entries.len(), 1);
        let line = entries[0].format_line();
        assert!(line.contains("op_id=7"));
        for secret in [
            "gsk_SECRET_KEY_MARKER_111",
            "TX_MARKER_222",
            "ANS_MARKER_333",
            "HEARD_MARKER_444",
            "IMG_BYTES_555",
        ] {
            assert!(!line.contains(secret), "leaked secret marker: {secret}");
        }
    }

    #[derive(Clone)]
    struct SharedBuf(Arc<Mutex<Vec<u8>>>);

    impl Write for SharedBuf {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            lock(&self.0).extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[tokio::test(start_paused = true)]
    async fn fake_pipeline_leak_test_markers_never_appear_in_ring_or_file() {
        let ring = Arc::new(LogRing::new(200));
        let file_buf = Arc::new(Mutex::new(Vec::<u8>::new()));
        let writer_buf = SharedBuf(Arc::clone(&file_buf));
        let subscriber = tracing_subscriber::registry()
            .with(RingLayer::new(Arc::clone(&ring)))
            .with(
                tracing_subscriber::fmt::layer()
                    .with_ansi(false)
                    .with_writer(move || writer_buf.clone()),
            );
        let _guard = tracing::subscriber::set_default(subscriber);

        let tx_marker = "ZZZ_UNIQUE_TRANSCRIPT_MARKER_99182";
        let ans_marker = "ZZZ_UNIQUE_ANSWER_MARKER_77341";

        let sink = RecordingSink::arc();
        let ctrl = Arc::new(OperationController::new(
            sink,
            tokio::runtime::Handle::current(),
        ));
        ctrl.set_meeting_state(MeetingState::Buffering, 10, 0.3);
        let h = ctrl.start_listen(vec![1, 2, 3]).unwrap();
        let cfg = FakePipelineConfig {
            fake_transcript: tx_marker.to_string(),
            fake_chunks: vec![ans_marker.to_string()],
            include_search: true,
            ..Default::default()
        };
        let task = tokio::spawn(run_fake_operation(ctrl.clone(), h, None, cfg));
        for _ in 0..10 {
            tokio::task::yield_now().await;
            tokio::time::advance(Duration::from_secs(1)).await;
            tokio::task::yield_now().await;
        }
        task.await.unwrap();

        let ring_text = ring
            .entries("ALL")
            .into_iter()
            .map(|e| e.format_line())
            .collect::<Vec<_>>()
            .join("\n");
        let file_text = String::from_utf8_lossy(&lock(&file_buf)).to_string();

        assert!(!ring_text.is_empty());
        assert!(!file_text.is_empty());
        assert!(!ring_text.contains(tx_marker));
        assert!(!ring_text.contains(ans_marker));
        assert!(!file_text.contains(tx_marker));
        assert!(!file_text.contains(ans_marker));
        assert!(ring_text.contains("heard_len="));
    }
}
