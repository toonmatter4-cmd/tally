//! Serialized operation controller (spec section 4).
//!
//! Owns `opId`, `epoch`, `CancellationToken`, the 90 s deadline, `LastInput`, and all displayed
//! operation state behind one mutex so two hotkeys can never race. Every emit and state write is
//! guarded by `is_current(handle)`. Logs carry IDs and lengths only — never transcript or answer
//! text.
//!
//! Limitation (Phase 1): Until Phase 4, capture keeps running in memory while Meeting mode is OFF;
//! Panic does not wipe the buffer.

use crate::defaults::{MIN_ATTEMPT_REMAINING, OPERATION_DEADLINE, PLACEHOLDER_PROFILES};
use crate::diag::lock;
use crate::errors::TallyError;
use crate::status::{
    now_millis, AnswerDeltaEvent, AnswerDoneEvent, HeardEvent, KeyStatus, MeetingState, OpState,
    StatusPayload, StatusSink,
};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpKind {
    Listen,
    See,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputData {
    /// Raw audio snapshot bytes (in Phase 1, a small fake placeholder).
    #[allow(dead_code)] // read in Phase 4 (WAV snapshot)
    AudioSnapshot(Vec<u8>),
    /// Upgraded transcript produced from the audio snapshot.
    Transcript(String),
    /// Screenshot bytes (in Phase 1, a small fake placeholder).
    #[allow(dead_code)] // read in Phase 3 (vision request)
    Screenshot(Vec<u8>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LastInput {
    pub input_id: u64,
    #[allow(dead_code)] // inspected in Phase 5 routing/logs
    pub kind: OpKind,
    pub data: InputData,
}

/// Handle passed to a running operation task.
#[derive(Clone, Debug)]
pub struct OpHandle {
    pub op_id: u64,
    pub epoch: u64,
    pub input_id: u64,
    #[allow(dead_code)] // inspected in Phase 5 routing/logs
    pub kind: OpKind,
    pub token: CancellationToken,
    pub deadline: Instant,
    pub started_at: Instant,
}

struct ActiveOp {
    op_id: u64,
    epoch: u64,
    input_id: u64,
    token: CancellationToken,
    /// Separate private signal so the watchdog exits immediately on normal finish/fail without
    /// falsely marking `handle.token` as cancelled.
    watchdog_done: CancellationToken,
}

struct ControllerState {
    epoch: u64,
    next_op_id: u64,
    next_input_id: u64,
    current_op: Option<ActiveOp>,
    last_input: Option<LastInput>,
    meeting: MeetingState,
    buffer_sec: u32,
    level: f32,
    op_state: OpState,
    op_since: u64,
    displayed_op_id: u64,
    displayed_heard: Option<String>,
    displayed_answer: String,
    displayed_sources: Vec<String>,
    displayed_tags: Vec<String>,
    last_latency_ms: Option<u64>,
    message: Option<String>,
    profile_idx: usize,
    key: KeyStatus,
    overlay_visible: bool,
}

impl Default for ControllerState {
    fn default() -> Self {
        Self {
            epoch: 0,
            next_op_id: 0,
            next_input_id: 0,
            current_op: None,
            last_input: None,
            meeting: MeetingState::Off,
            buffer_sec: 0,
            level: 0.0,
            op_state: OpState::Idle,
            op_since: 0,
            displayed_op_id: 0,
            displayed_heard: None,
            displayed_answer: String::new(),
            displayed_sources: Vec::new(),
            displayed_tags: Vec::new(),
            last_latency_ms: None,
            message: None,
            profile_idx: 0,
            key: KeyStatus::default(),
            overlay_visible: true,
        }
    }
}

impl ControllerState {
    fn is_current(&self, handle: &OpHandle) -> bool {
        if handle.epoch != self.epoch || handle.token.is_cancelled() {
            return false;
        }
        matches!(
            &self.current_op,
            Some(active)
                if active.op_id == handle.op_id
                    && active.epoch == handle.epoch
                    && active.input_id == handle.input_id
        )
    }

    fn active_profile_name(&self) -> String {
        PLACEHOLDER_PROFILES
            .get(self.profile_idx % PLACEHOLDER_PROFILES.len())
            .copied()
            .unwrap_or("Default")
            .to_string()
    }

    fn status_payload(&self) -> StatusPayload {
        StatusPayload {
            meeting: self.meeting,
            buffer_sec: self.buffer_sec,
            level: self.level,
            op_id: self.displayed_op_id,
            op: self.op_state,
            op_since: self.op_since,
            profile: self.active_profile_name(),
            key: self.key.clone(),
            last_latency_ms: self.last_latency_ms,
            message: self.message.clone(),
        }
    }

    fn allocate_op(
        &mut self,
        kind: OpKind,
        input_id: u64,
        now: Instant,
    ) -> (OpHandle, CancellationToken) {
        self.next_op_id += 1;
        let op_id = self.next_op_id;
        let token = CancellationToken::new();
        let watchdog_done = CancellationToken::new();
        let deadline = now + OPERATION_DEADLINE;
        self.current_op = Some(ActiveOp {
            op_id,
            epoch: self.epoch,
            input_id,
            token: token.clone(),
            watchdog_done: watchdog_done.clone(),
        });
        self.displayed_op_id = op_id;
        self.op_state = OpState::Capturing;
        self.op_since = now_millis();
        self.message = None;
        let handle = OpHandle {
            op_id,
            epoch: self.epoch,
            input_id,
            kind,
            token,
            deadline,
            started_at: now,
        };
        (handle, watchdog_done)
    }
}

/// Computes `min(step, remaining)`. Returns `None` if less than `MIN_ATTEMPT_REMAINING` remains.
#[allow(dead_code)] // used in Phase 2 provider retry/failover loop
pub fn effective_timeout(step: Duration, deadline: Instant) -> Option<Duration> {
    let now = Instant::now();
    let remaining = deadline.saturating_duration_since(now);
    if remaining < MIN_ATTEMPT_REMAINING {
        return None;
    }
    Some(step.min(remaining))
}

pub struct OperationController {
    state: Mutex<ControllerState>,
    sink: Arc<dyn StatusSink>,
    runtime: tokio::runtime::Handle,
}

impl OperationController {
    pub fn new(sink: Arc<dyn StatusSink>, runtime: tokio::runtime::Handle) -> Self {
        Self {
            state: Mutex::new(ControllerState::default()),
            sink,
            runtime,
        }
    }

    pub fn status(&self) -> StatusPayload {
        lock(&self.state).status_payload()
    }

    pub fn runtime(&self) -> &tokio::runtime::Handle {
        &self.runtime
    }

    #[cfg(test)]
    pub fn epoch(&self) -> u64 {
        lock(&self.state).epoch
    }

    #[cfg(test)]
    pub fn last_input(&self) -> Option<LastInput> {
        lock(&self.state).last_input.clone()
    }

    #[cfg(test)]
    pub fn displayed_answer(&self) -> String {
        lock(&self.state).displayed_answer.clone()
    }

    #[cfg(test)]
    pub fn displayed_heard(&self) -> Option<String> {
        lock(&self.state).displayed_heard.clone()
    }

    #[cfg(test)]
    pub fn displayed_sources(&self) -> Vec<String> {
        lock(&self.state).displayed_sources.clone()
    }

    pub fn overlay_visible(&self) -> bool {
        lock(&self.state).overlay_visible
    }

    pub fn set_meeting_state(&self, meeting: MeetingState, buffer_sec: u32, level: f32) {
        let payload = {
            let mut s = lock(&self.state);
            s.meeting = meeting;
            if meeting == MeetingState::Off {
                s.buffer_sec = 0;
                s.level = 0.0;
            } else {
                s.buffer_sec = buffer_sec;
                s.level = level;
            }
            s.status_payload()
        };
        tracing::info!(meeting = ?meeting, "meeting state changed");
        self.sink.emit_status(payload);
    }

    pub fn toggle_meeting_mode(&self) -> MeetingState {
        let (next, payload) = {
            let mut s = lock(&self.state);
            let next = match s.meeting {
                MeetingState::Off => MeetingState::Buffering,
                MeetingState::Starting | MeetingState::Buffering | MeetingState::DeviceLost => {
                    MeetingState::Off
                }
            };
            s.meeting = next;
            if next == MeetingState::Off {
                // Until Phase 4, capture keeps running in memory while Meeting mode is OFF;
                // Panic does not wipe the buffer.
                s.buffer_sec = 0;
                s.level = 0.0;
            }
            (next, s.status_payload())
        };
        tracing::info!(meeting = ?next, "meeting mode toggled");
        self.sink.emit_status(payload);
        next
    }

    pub fn cycle_profile(&self) -> String {
        let (name, payload) = {
            let mut s = lock(&self.state);
            s.profile_idx = (s.profile_idx + 1) % PLACEHOLDER_PROFILES.len();
            (s.active_profile_name(), s.status_payload())
        };
        tracing::info!(profile = %name, "profile cycled");
        self.sink.emit_status(payload);
        name
    }

    pub fn set_overlay_visible(&self, visible: bool) {
        let payload = {
            let mut s = lock(&self.state);
            s.overlay_visible = visible;
            s.status_payload()
        };
        self.sink.set_overlay_visible(visible);
        self.sink.emit_status(payload);
    }

    /// Surfaces a non-fatal system/supervisor message (such as a hit-test loop restart) in
    /// `status.message` without disturbing an active operation.
    pub fn report_system_message(&self, msg: String) {
        let payload = {
            let mut s = lock(&self.state);
            if s.current_op.is_none() {
                s.message = Some(msg);
            }
            s.status_payload()
        };
        self.sink.emit_status(payload);
    }

    /// Spawns a private watchdog tied to `handle`'s `op_id`, `epoch`, `deadline`, and
    /// `watchdog_done`. Always called inside `start_listen`, `start_see`, and `retry_last`.
    fn spawn_watchdog(self: &Arc<Self>, handle: OpHandle, watchdog_done: CancellationToken) {
        let ctrl = Arc::clone(self);
        self.runtime.spawn(async move {
            tokio::select! {
                () = watchdog_done.cancelled() => {}
                () = handle.token.cancelled() => {}
                () = tokio::time::sleep_until(handle.deadline) => {
                    let _ = ctrl.try_timeout(&handle);
                }
            }
        });
    }

    /// Starts a new Listen operation. Rejects with `MeetingModeOff` or `Busy` as required by spec.
    pub fn start_listen(self: &Arc<Self>, audio_snapshot: Vec<u8>) -> Result<OpHandle, TallyError> {
        let started = {
            let _guard = self.runtime.enter();
            Instant::now()
        };
        let (res, payload) = {
            let mut s = lock(&self.state);
            if s.meeting == MeetingState::Off {
                s.message = Some(TallyError::MeetingModeOff.user_message());
                (Err(TallyError::MeetingModeOff), s.status_payload())
            } else if s.current_op.is_some() {
                s.message = Some(TallyError::Busy.user_message());
                (Err(TallyError::Busy), s.status_payload())
            } else {
                s.next_input_id += 1;
                let input_id = s.next_input_id;
                s.last_input = Some(LastInput {
                    input_id,
                    kind: OpKind::Listen,
                    data: InputData::AudioSnapshot(audio_snapshot),
                });
                let (handle, wd) = s.allocate_op(OpKind::Listen, input_id, started);
                (Ok((handle, wd)), s.status_payload())
            }
        };
        self.sink.emit_status(payload);
        match res {
            Ok((h, wd)) => {
                tracing::info!(
                    op_id = h.op_id,
                    input_id = h.input_id,
                    kind = "listen",
                    "operation started"
                );
                self.spawn_watchdog(h.clone(), wd);
                Ok(h)
            }
            Err(e) => Err(e),
        }
    }

    /// Starts a typed **Test prompt** operation from Settings > Models (Phase 2H).
    /// Does NOT require Meeting mode ON and does NOT overwrite `last_input`.
    /// Cancel (`Ctrl+Alt+X`), Panic (`Ctrl+Alt+Z`), and the 90 s watchdog all stop it cleanly.
    pub fn start_test_prompt(self: &Arc<Self>) -> Result<OpHandle, TallyError> {
        let started = {
            let _guard = self.runtime.enter();
            Instant::now()
        };
        let (res, payload) = {
            let mut s = lock(&self.state);
            if s.current_op.is_some() {
                s.message = Some(TallyError::Busy.user_message());
                (Err(TallyError::Busy), s.status_payload())
            } else {
                // input_id = 0 marks this as an ad-hoc test prompt that leaves `last_input` untouched.
                let (handle, wd) = s.allocate_op(OpKind::Listen, 0, started);
                s.op_state = OpState::Streaming;
                s.overlay_visible = true;
                (Ok((handle, wd)), s.status_payload())
            }
        };
        self.sink.set_overlay_visible(true);
        self.sink.emit_status(payload);
        match res {
            Ok((h, wd)) => {
                tracing::info!(
                    op_id = h.op_id,
                    action = "send_test_prompt",
                    "test prompt started"
                );
                self.spawn_watchdog(h.clone(), wd);
                Ok(h)
            }
            Err(e) => Err(e),
        }
    }

    /// Starts a new See operation. Rejects with `Busy` if another operation is running.
    pub fn start_see(self: &Arc<Self>, screenshot_bytes: Vec<u8>) -> Result<OpHandle, TallyError> {
        let started = {
            let _guard = self.runtime.enter();
            Instant::now()
        };
        let (res, payload) = {
            let mut s = lock(&self.state);
            if s.current_op.is_some() {
                s.message = Some(TallyError::Busy.user_message());
                (Err(TallyError::Busy), s.status_payload())
            } else {
                s.next_input_id += 1;
                let input_id = s.next_input_id;
                s.last_input = Some(LastInput {
                    input_id,
                    kind: OpKind::See,
                    data: InputData::Screenshot(screenshot_bytes),
                });
                let (handle, wd) = s.allocate_op(OpKind::See, input_id, started);
                s.message = Some("Looking at screen".to_string());
                (Ok((handle, wd)), s.status_payload())
            }
        };
        self.sink.emit_status(payload);
        match res {
            Ok((h, wd)) => {
                tracing::info!(
                    op_id = h.op_id,
                    input_id = h.input_id,
                    kind = "see",
                    "operation started"
                );
                self.spawn_watchdog(h.clone(), wd);
                Ok(h)
            }
            Err(e) => Err(e),
        }
    }

    /// Atomic Retry Last (spec section 4): cancels any active op, keeps the EXACT same `input_id`
    /// and stored input, starts a fresh `op_id` with a fresh token and 90 s deadline.
    pub fn retry_last(self: &Arc<Self>) -> Result<(OpHandle, LastInput), TallyError> {
        let started = {
            let _guard = self.runtime.enter();
            Instant::now()
        };
        let (res, payload) = {
            let mut s = lock(&self.state);
            let res = if let Some(last) = s.last_input.clone() {
                if let Some(active) = s.current_op.take() {
                    tracing::info!(op_id = active.op_id, "operation cancelled by retry");
                    active.watchdog_done.cancel();
                    active.token.cancel();
                }
                let (handle, wd) = s.allocate_op(last.kind, last.input_id, started);
                Ok((handle, wd, last))
            } else {
                s.message = Some(TallyError::NothingToRetry.user_message());
                Err(TallyError::NothingToRetry)
            };
            (res, s.status_payload())
        };
        self.sink.emit_status(payload);
        match res {
            Ok((h, wd, last)) => {
                tracing::info!(op_id = h.op_id, input_id = h.input_id, "operation retried");
                self.spawn_watchdog(h.clone(), wd);
                Ok((h, last))
            }
            Err(e) => Err(e),
        }
    }

    /// Aborts any running operation without changing Meeting mode or `last_input`.
    /// Never shows an error message.
    pub fn cancel(&self) {
        let (cancelled_id, payload) = {
            let mut s = lock(&self.state);
            let id = s.current_op.take().map(|active| {
                active.watchdog_done.cancel();
                active.token.cancel();
                active.op_id
            });
            s.op_state = OpState::Idle;
            s.message = None;
            (id, s.status_payload())
        };
        if let Some(op_id) = cancelled_id {
            tracing::info!(op_id, "operation cancelled");
        }
        self.sink.emit_status(payload);
    }

    /// Atomic Panic (spec section 4), in exact order:
    /// (1) bump epoch; (2) cancel active op & clear `current_op`; (3) emit immediate clear;
    /// (4) wipe `last_input` and displayed answer/heard/sources; (5) stop Meeting mode logically;
    /// (6) hide overlay; (7) emit new status.
    ///
    /// Limitation (Phase 1): Until Phase 4, capture keeps running in memory while Meeting mode is
    /// OFF; Panic does not wipe the buffer.
    pub fn panic(&self) {
        let (epoch, cancelled_id, payload) = {
            let mut s = lock(&self.state);
            // (1) bump epoch
            s.epoch += 1;
            let epoch = s.epoch;
            // (2) cancel current op and clear current_op
            let cancelled_id = s.current_op.take().map(|active| {
                active.watchdog_done.cancel();
                active.token.cancel();
                active.op_id
            });
            // (4) wipe last input and last answer
            s.last_input = None;
            s.displayed_heard = None;
            s.displayed_answer.clear();
            s.displayed_sources.clear();
            s.displayed_tags.clear();
            s.displayed_op_id = 0;
            s.last_latency_ms = None;
            s.op_state = OpState::Idle;
            s.message = None;
            // (5) stop Meeting mode logically (Phase 4 adds real audio stop & buffer wipe)
            s.meeting = MeetingState::Off;
            s.buffer_sec = 0;
            s.level = 0.0;
            // (6) mark overlay hidden
            s.overlay_visible = false;
            (epoch, cancelled_id, s.status_payload())
        };
        tracing::info!(epoch, cancelled_op_id = ?cancelled_id, "panic executed");
        // (3) immediate clear event to overlay
        self.sink.emit_clear(epoch);
        // (6) hide overlay
        self.sink.set_overlay_visible(false);
        // (7) emit new status
        self.sink.emit_status(payload);
    }

    /// Stores captured screenshot bytes on `last_input` only if `handle` is still current and
    /// its `input_id` matches (so a cancelled or panicked See can never store a screenshot).
    pub fn try_set_see_image(&self, handle: &OpHandle, jpeg_bytes: Vec<u8>) -> bool {
        let mut s = lock(&self.state);
        if !s.is_current(handle) {
            drop_stale(handle);
            return false;
        }
        if let Some(ref mut last) = s.last_input {
            if last.input_id == handle.input_id && last.kind == OpKind::See {
                last.data = InputData::Screenshot(jpeg_bytes);
                return true;
            }
        }
        false
    }

    pub fn try_set_stage(&self, handle: &OpHandle, stage: OpState) -> bool {
        let payload = {
            let mut s = lock(&self.state);
            if !s.is_current(handle) {
                drop_stale(handle);
                return false;
            }
            s.op_state = stage;
            s.op_since = now_millis();
            if stage == OpState::Streaming || stage == OpState::Thinking {
                s.message = None;
            }
            s.status_payload()
        };
        self.sink.emit_status(payload);
        true
    }

    /// Upgrades stored `AudioSnapshot` to `Transcript` only if `handle` is still current AND
    /// `last_input.input_id == handle.input_id`.
    pub fn try_upgrade_audio_to_transcript(&self, handle: &OpHandle, transcript: String) -> bool {
        let len = transcript.len();
        let ok = {
            let mut s = lock(&self.state);
            if !s.is_current(handle) {
                drop_stale(handle);
                return false;
            }
            if let Some(ref mut last) = s.last_input {
                if last.input_id == handle.input_id && last.kind == OpKind::Listen {
                    last.data = InputData::Transcript(transcript);
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };
        if ok {
            tracing::info!(
                op_id = handle.op_id,
                input_id = handle.input_id,
                transcript_len = len,
                "stored input upgraded to transcript"
            );
        }
        ok
    }

    pub fn try_emit_heard(&self, handle: &OpHandle, text: String) -> bool {
        let len = text.len();
        let ok = {
            let mut s = lock(&self.state);
            if !s.is_current(handle) {
                drop_stale(handle);
                return false;
            }
            s.displayed_heard = Some(text.clone());
            true
        };
        if ok {
            tracing::info!(op_id = handle.op_id, heard_len = len, "heard line emitted");
            self.sink.emit_heard(HeardEvent {
                op_id: handle.op_id,
                text,
            });
        }
        ok
    }

    /// Clears any partially displayed answer/sources before a failover or retry attempt so text
    /// is never duplicated on the overlay.
    #[allow(dead_code)] // wired into live failover chain in 2H
    pub fn try_clear_partial_for_retry(&self, handle: &OpHandle) -> bool {
        let (ok, epoch, payload) = {
            let mut s = lock(&self.state);
            if !s.is_current(handle) {
                drop_stale(handle);
                return false;
            }
            s.displayed_answer.clear();
            s.displayed_sources.clear();
            s.displayed_tags.clear();
            s.op_state = OpState::Thinking;
            s.op_since = now_millis();
            (true, s.epoch, s.status_payload())
        };
        if ok {
            tracing::info!(
                op_id = handle.op_id,
                epoch,
                "cleared partial answer before failover/retry"
            );
            self.sink.emit_status(payload);
        }
        ok
    }

    #[allow(dead_code)] // wired into live failover chain in 2H
    pub fn try_set_key_status(&self, handle: &OpHandle, key: KeyStatus) -> bool {
        let payload = {
            let mut s = lock(&self.state);
            if !s.is_current(handle) {
                drop_stale(handle);
                return false;
            }
            s.key = key;
            s.status_payload()
        };
        self.sink.emit_status(payload);
        true
    }

    pub fn try_append_answer_delta(&self, handle: &OpHandle, delta: String) -> bool {
        let (ok, payload) = {
            let mut s = lock(&self.state);
            if !s.is_current(handle) {
                drop_stale(handle);
                return false;
            }
            if s.displayed_op_id != handle.op_id || s.op_state != OpState::Streaming {
                s.displayed_answer.clear();
                s.displayed_sources.clear();
                s.displayed_tags.clear();
                s.op_state = OpState::Streaming;
                s.op_since = now_millis();
            }
            s.displayed_answer.push_str(&delta);
            (true, s.status_payload())
        };
        if ok {
            self.sink.emit_status(payload);
            self.sink.emit_answer_delta(AnswerDeltaEvent {
                op_id: handle.op_id,
                delta,
            });
        }
        ok
    }

    pub fn try_finish(&self, handle: &OpHandle, sources: Vec<String>, tags: Vec<String>) -> bool {
        let (latency_ms, payload) = {
            let mut s = lock(&self.state);
            if !s.is_current(handle) {
                drop_stale(handle);
                return false;
            }
            let latency_ms = u64::try_from(handle.started_at.elapsed().as_millis()).unwrap_or(0);
            if let Some(active) = s.current_op.take() {
                active.watchdog_done.cancel();
            }
            s.op_state = OpState::Idle;
            s.last_latency_ms = Some(latency_ms);
            s.displayed_sources = sources.clone();
            s.displayed_tags = tags.clone();
            s.message = None;
            (latency_ms, s.status_payload())
        };
        tracing::info!(
            op_id = handle.op_id,
            latency_ms,
            source_count = sources.len(),
            "operation finished"
        );
        self.sink.emit_answer_done(AnswerDoneEvent {
            op_id: handle.op_id,
            sources,
            tags,
        });
        self.sink.emit_status(payload);
        true
    }

    pub fn try_fail(&self, handle: &OpHandle, err: TallyError) -> bool {
        if err == TallyError::Cancelled {
            return false;
        }
        let msg = err.user_message();
        let payload = {
            let mut s = lock(&self.state);
            if !s.is_current(handle) {
                drop_stale(handle);
                return false;
            }
            if let Some(active) = s.current_op.take() {
                active.watchdog_done.cancel();
            }
            s.op_state = OpState::Error;
            s.message = Some(msg);
            s.status_payload()
        };
        tracing::warn!(op_id = handle.op_id, error = %err, "operation failed");
        self.sink.emit_status(payload);
        true
    }

    /// Fires the cancellation token and reports `TimedOut` if the operation is still current.
    /// Idempotent: calling it again after the op finished, timed out, was cancelled, or was
    /// replaced by a newer op does nothing and emits nothing.
    pub fn try_timeout(&self, handle: &OpHandle) -> bool {
        let payload = {
            let mut s = lock(&self.state);
            if !s.is_current(handle) {
                drop_stale(handle);
                return false;
            }
            if let Some(active) = s.current_op.take() {
                active.watchdog_done.cancel();
            }
            handle.token.cancel();
            s.op_state = OpState::Error;
            s.message = Some(TallyError::TimedOut.user_message());
            s.status_payload()
        };
        tracing::warn!(op_id = handle.op_id, "operation timed out");
        self.sink.emit_status(payload);
        true
    }
}

fn drop_stale(handle: &OpHandle) {
    tracing::debug!(
        op_id = handle.op_id,
        epoch = handle.epoch,
        "dropped stale result"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status::RecordingSink;

    #[tokio::test(start_paused = true)]
    async fn test_prompt_keeps_last_input_and_stops_on_cancel_or_panic() {
        let sink = RecordingSink::arc();
        let ctrl = Arc::new(OperationController::new(
            sink,
            tokio::runtime::Handle::current(),
        ));
        ctrl.set_meeting_state(MeetingState::Buffering, 5, 0.2);
        let h_listen = ctrl.start_listen(vec![1, 2, 3]).unwrap();
        let saved_input_id = h_listen.input_id;
        ctrl.cancel();

        // Works even when Meeting mode is OFF and must NOT replace last_input.
        ctrl.set_meeting_state(MeetingState::Off, 0, 0.0);
        let h_test = ctrl.start_test_prompt().unwrap();
        assert_eq!(h_test.input_id, 0);
        assert_eq!(ctrl.last_input().map(|i| i.input_id), Some(saved_input_id));
        assert!(ctrl.try_append_answer_delta(&h_test, "secret test chunk".to_string()));
        assert_eq!(ctrl.displayed_answer(), "secret test chunk");

        // Cancel stops it cleanly.
        ctrl.cancel();
        assert!(h_test.token.is_cancelled());
        assert_eq!(ctrl.status().op, OpState::Idle);

        // Panic stops it and clears the overlay immediately.
        let h_test2 = ctrl.start_test_prompt().unwrap();
        assert!(ctrl.try_append_answer_delta(&h_test2, "wiped on panic".to_string()));
        ctrl.panic();
        assert!(h_test2.token.is_cancelled());
        assert_eq!(ctrl.displayed_answer(), "");
        assert!(!ctrl.overlay_visible());
    }
}
