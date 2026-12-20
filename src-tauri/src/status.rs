//! Single source of truth for UI status, owned by Rust and emitted to the overlay (spec section 4).
//!
//! Limitation (Phase 1): Until Phase 4, capture keeps running in memory while Meeting mode is OFF;
//! Panic does not wipe the buffer.

use serde::Serialize;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// Current Meeting mode state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[allow(dead_code)]
pub enum MeetingState {
    Off,
    Starting,
    Buffering,
    DeviceLost,
}

/// Current operation state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[allow(dead_code)]
pub enum OpState {
    Idle,
    Capturing,
    Transcribing,
    Searching,
    Thinking,
    Streaming,
    Error,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct KeyStatus {
    pub slot: u8,
    pub total: u8,
    pub provider: String,
    pub health: String,
}

impl Default for KeyStatus {
    fn default() -> Self {
        Self {
            slot: 0,
            total: 0,
            provider: "fake".to_string(),
            health: "ok".to_string(),
        }
    }
}

/// Exact status object shape described in spec section 4.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct StatusPayload {
    pub meeting: MeetingState,
    pub buffer_sec: u32,
    pub level: f32,
    pub op_id: u64,
    pub op: OpState,
    pub op_since: u64,
    pub profile: String,
    pub key: KeyStatus,
    pub last_latency_ms: Option<u64>,
    pub message: Option<String>,
}

/// Tagged events emitted alongside `StatusPayload` so the overlay can drop stale chunks by `opId`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct HeardEvent {
    pub op_id: u64,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct AnswerDeltaEvent {
    pub op_id: u64,
    pub delta: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct AnswerDoneEvent {
    pub op_id: u64,
    pub sources: Vec<String>,
    pub tags: Vec<String>,
}

/// Sink for events produced by the operation controller. Production uses Tauri events (1B);
/// tests use `RecordingSink`.
#[allow(dead_code)]
pub trait StatusSink: Send + Sync {
    fn emit_status(&self, status: StatusPayload);
    fn emit_heard(&self, event: HeardEvent);
    fn emit_answer_delta(&self, event: AnswerDeltaEvent);
    fn emit_answer_done(&self, event: AnswerDoneEvent);
    fn emit_clear(&self, epoch: u64);
    fn set_overlay_visible(&self, visible: bool);
}

#[allow(dead_code)]
pub fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// In-memory event recorder used by unit tests (no Tauri window needed).
#[cfg(test)]
#[derive(Default)]
pub struct RecordingSink {
    pub statuses: Mutex<Vec<StatusPayload>>,
    pub heards: Mutex<Vec<HeardEvent>>,
    pub deltas: Mutex<Vec<AnswerDeltaEvent>>,
    pub dones: Mutex<Vec<AnswerDoneEvent>>,
    pub clears: Mutex<Vec<u64>>,
    pub visibilities: Mutex<Vec<bool>>,
}

#[cfg(test)]
impl StatusSink for RecordingSink {
    fn emit_status(&self, status: StatusPayload) {
        crate::diag::lock(&self.statuses).push(status);
    }

    fn emit_heard(&self, event: HeardEvent) {
        crate::diag::lock(&self.heards).push(event);
    }

    fn emit_answer_delta(&self, event: AnswerDeltaEvent) {
        crate::diag::lock(&self.deltas).push(event);
    }

    fn emit_answer_done(&self, event: AnswerDoneEvent) {
        crate::diag::lock(&self.dones).push(event);
    }

    fn emit_clear(&self, epoch: u64) {
        crate::diag::lock(&self.clears).push(epoch);
    }

    fn set_overlay_visible(&self, visible: bool) {
        crate::diag::lock(&self.visibilities).push(visible);
    }
}

#[cfg(test)]
impl RecordingSink {
    pub fn arc() -> Arc<Self> {
        Arc::new(Self::default())
    }
}

/// Silence unused-import warning when compiled without tests.
#[cfg(not(test))]
#[allow(dead_code)]
fn _keep_imports(_: Arc<Mutex<()>>) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_payload_serializes_camel_case_shape() {
        let payload = StatusPayload {
            meeting: MeetingState::Buffering,
            buffer_sec: 31,
            level: 0.42,
            op_id: 17,
            op: OpState::Thinking,
            op_since: 1_730_000_000_000,
            profile: "Default".to_string(),
            key: KeyStatus {
                slot: 2,
                total: 3,
                provider: "groq".to_string(),
                health: "ok".to_string(),
            },
            last_latency_ms: Some(1800),
            message: None,
        };
        let v: serde_json::Value = serde_json::to_value(payload).unwrap();
        assert_eq!(v["meeting"], "buffering");
        assert_eq!(v["bufferSec"], 31);
        assert_eq!(v["opId"], 17);
        assert_eq!(v["op"], "thinking");
        assert_eq!(v["opSince"], 1_730_000_000_000u64);
        assert_eq!(v["profile"], "Default");
        assert_eq!(v["key"]["slot"], 2);
        assert_eq!(v["key"]["total"], 3);
        assert_eq!(v["key"]["provider"], "groq");
        assert_eq!(v["key"]["health"], "ok");
        assert_eq!(v["lastLatencyMs"], 1800);
        assert!(v["message"].is_null());
    }
}
