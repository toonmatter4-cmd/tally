//! Fake Listen/See pipeline for Phase 1. Drives the real `OperationController` through every
//! state transition with cancellation and deadline enforcement — no network calls, no audio or
//! screen capture, and no transcript/answer text in logs.

use crate::errors::TallyError;
use crate::operation::{InputData, LastInput, OpHandle, OpKind, OperationController};
use crate::status::OpState;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::sleep;

#[derive(Clone, Debug)]
pub struct FakePipelineConfig {
    pub capture_delay: Duration,
    pub transcribe_delay: Duration,
    pub search_delay: Duration,
    pub think_delay: Duration,
    pub chunk_delay: Duration,
    pub include_search: bool,
    pub fake_transcript: String,
    pub fake_chunks: Vec<String>,
    pub fake_sources: Vec<String>,
    pub fail_at: Option<(OpState, TallyError)>,
}

impl Default for FakePipelineConfig {
    fn default() -> Self {
        Self {
            capture_delay: Duration::from_millis(200),
            transcribe_delay: Duration::from_millis(400),
            search_delay: Duration::from_millis(400),
            think_delay: Duration::from_millis(300),
            chunk_delay: Duration::from_millis(120),
            include_search: false,
            fake_transcript: "What is the key takeaway from the last slide?".to_string(),
            fake_chunks: vec![
                "- Fake answer chunk 1 (Phase 1).\n".to_string(),
                "- Replace with real Groq adapter in Phase 2.\n".to_string(),
            ],
            fake_sources: Vec::new(),
            fail_at: None,
        }
    }
}

/// Sleeps for `delay`, aborting early if `handle.token` is cancelled or `handle.deadline` passes.
async fn wait_stage(handle: &OpHandle, delay: Duration) -> Result<(), TallyError> {
    if delay.is_zero() {
        if handle.token.is_cancelled() {
            return Err(TallyError::Cancelled);
        }
        return Ok(());
    }
    tokio::select! {
        () = handle.token.cancelled() => Err(TallyError::Cancelled),
        () = tokio::time::sleep_until(handle.deadline) => Err(TallyError::TimedOut),
        () = sleep(delay) => Ok(()),
    }
}

/// Runs a fake Listen or See operation to completion, error, cancellation, or deadline.
pub async fn run_fake_operation(
    controller: Arc<OperationController>,
    handle: OpHandle,
    retry_input: Option<LastInput>,
    cfg: FakePipelineConfig,
) {
    let check_fail = |stage: OpState| -> Option<TallyError> {
        cfg.fail_at
            .as_ref()
            .filter(|(s, _)| *s == stage)
            .map(|(_, e)| e.clone())
    };

    // Stage 1: capturing
    if let Err(e) = wait_stage(&handle, cfg.capture_delay).await {
        finish_wait_err(&controller, &handle, e);
        return;
    }
    if let Some(err) = check_fail(OpState::Capturing) {
        let _ = controller.try_fail(&handle, err);
        return;
    }

    // Stage 2: transcribing (Listen only, and skipped when retrying from an existing transcript)
    if handle.kind == OpKind::Listen {
        let already_transcribed = matches!(
            retry_input.as_ref().map(|i| &i.data),
            Some(InputData::Transcript(_))
        );
        if !already_transcribed {
            if !controller.try_set_stage(&handle, OpState::Transcribing) {
                return;
            }
            if let Err(e) = wait_stage(&handle, cfg.transcribe_delay).await {
                finish_wait_err(&controller, &handle, e);
                return;
            }
            if let Some(err) = check_fail(OpState::Transcribing) {
                let _ = controller.try_fail(&handle, err);
                return;
            }
            if !controller.try_upgrade_audio_to_transcript(&handle, cfg.fake_transcript.clone()) {
                return;
            }
            if !controller.try_emit_heard(&handle, cfg.fake_transcript.clone()) {
                return;
            }
        }
    }

    // Stage 3: optional web search
    if cfg.include_search {
        if !controller.try_set_stage(&handle, OpState::Searching) {
            return;
        }
        if let Err(e) = wait_stage(&handle, cfg.search_delay).await {
            finish_wait_err(&controller, &handle, e);
            return;
        }
        if let Some(err) = check_fail(OpState::Searching) {
            let _ = controller.try_fail(&handle, err);
            return;
        }
    }

    // Stage 4: thinking
    if !controller.try_set_stage(&handle, OpState::Thinking) {
        return;
    }
    if let Err(e) = wait_stage(&handle, cfg.think_delay).await {
        finish_wait_err(&controller, &handle, e);
        return;
    }
    if let Some(err) = check_fail(OpState::Thinking) {
        let _ = controller.try_fail(&handle, err);
        return;
    }

    // Stage 5: streaming
    for chunk in &cfg.fake_chunks {
        if !controller.try_append_answer_delta(&handle, chunk.clone()) {
            return;
        }
        if let Err(e) = wait_stage(&handle, cfg.chunk_delay).await {
            finish_wait_err(&controller, &handle, e);
            return;
        }
    }
    if let Some(err) = check_fail(OpState::Streaming) {
        let _ = controller.try_fail(&handle, err);
        return;
    }

    let tags = match handle.kind {
        OpKind::See => vec!["from screen".to_string()],
        OpKind::Listen if cfg.include_search => vec!["from web".to_string()],
        OpKind::Listen => Vec::new(),
    };
    let _ = controller.try_finish(&handle, cfg.fake_sources, tags);
}

fn finish_wait_err(controller: &OperationController, handle: &OpHandle, err: TallyError) {
    match err {
        TallyError::Cancelled => {}
        TallyError::TimedOut => {
            let _ = controller.try_timeout(handle);
        }
        other => {
            let _ = controller.try_fail(handle, other);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operation::effective_timeout;
    use crate::status::{MeetingState, RecordingSink};
    use tokio::time::Instant;

    async fn advance_secs(n: u64) {
        for _ in 0..n {
            tokio::task::yield_now().await;
            tokio::time::advance(Duration::from_secs(1)).await;
            tokio::task::yield_now().await;
        }
    }

    fn make_ctrl() -> (Arc<OperationController>, Arc<RecordingSink>) {
        let sink = RecordingSink::arc();
        let ctrl = Arc::new(OperationController::new(
            sink.clone(),
            tokio::runtime::Handle::current(),
        ));
        ctrl.set_meeting_state(MeetingState::Buffering, 12, 0.3);
        (ctrl, sink)
    }

    #[tokio::test(start_paused = true)]
    async fn op_ids_increase_and_busy_is_rejected() {
        let (ctrl, _) = make_ctrl();
        let h1 = ctrl.start_listen(vec![1, 2, 3]).unwrap();
        assert_eq!(ctrl.start_listen(vec![4]).unwrap_err(), TallyError::Busy);
        assert_eq!(ctrl.start_see(vec![5]).unwrap_err(), TallyError::Busy);
        ctrl.cancel();
        let h2 = ctrl.start_see(vec![6]).unwrap();
        assert!(h2.op_id > h1.op_id);
        assert!(h2.input_id > h1.input_id);
    }

    #[tokio::test(start_paused = true)]
    async fn listen_when_meeting_mode_off_errors() {
        let sink = RecordingSink::arc();
        let ctrl = Arc::new(OperationController::new(
            sink,
            tokio::runtime::Handle::current(),
        ));
        let err = ctrl.start_listen(vec![1]).unwrap_err();
        assert_eq!(err, TallyError::MeetingModeOff);
        assert_eq!(
            ctrl.status().message.as_deref(),
            Some("Turn on Meeting mode first (Ctrl+Alt+M).")
        );
    }

    #[tokio::test(start_paused = true)]
    async fn stale_result_never_overwrites_newer_operation() {
        let (ctrl, sink) = make_ctrl();
        let h1 = ctrl.start_listen(vec![1]).unwrap();
        ctrl.cancel();
        let h2 = ctrl.start_see(vec![2]).unwrap();
        assert!(ctrl.try_append_answer_delta(&h2, "NEW".to_string()));
        // Stale operation attempts every write; all must be dropped.
        assert!(!ctrl.try_set_stage(&h1, OpState::Thinking));
        assert!(!ctrl.try_emit_heard(&h1, "OLD_HEARD".to_string()));
        assert!(!ctrl.try_append_answer_delta(&h1, "OLD".to_string()));
        assert!(!ctrl.try_upgrade_audio_to_transcript(&h1, "OLD_TX".to_string()));
        assert!(!ctrl.try_finish(&h1, vec!["bad".to_string()], vec![]));
        assert!(!ctrl.try_fail(&h1, TallyError::NetworkDown));
        assert_eq!(ctrl.displayed_answer(), "NEW");
        assert_eq!(ctrl.displayed_heard(), None);
        assert_eq!(sink.deltas.lock().unwrap().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn retry_while_busy_keeps_same_input_id_and_cancels_old() {
        let (ctrl, _) = make_ctrl();
        let h1 = ctrl.start_listen(vec![9, 9]).unwrap();
        let (h2, input2) = ctrl.retry_last().unwrap();
        assert!(h1.token.is_cancelled());
        assert!(h2.op_id > h1.op_id);
        assert_eq!(h2.input_id, h1.input_id);
        assert_eq!(input2.input_id, h1.input_id);
        assert_eq!(input2.data, InputData::AudioSnapshot(vec![9, 9]));
        // Retry twice in a row keeps the same inputId.
        let (h3, input3) = ctrl.retry_last().unwrap();
        assert!(h2.token.is_cancelled());
        assert!(h3.op_id > h2.op_id);
        assert_eq!(h3.input_id, h1.input_id);
        assert_eq!(input3.input_id, h1.input_id);
        // New See replaces the stored inputId.
        ctrl.cancel();
        let h4 = ctrl.start_see(vec![7]).unwrap();
        assert!(h4.input_id > h1.input_id);
    }

    #[tokio::test(start_paused = true)]
    async fn retry_after_cancel_and_after_error_works() {
        let (ctrl, _) = make_ctrl();
        let h1 = ctrl.start_listen(vec![1]).unwrap();
        ctrl.cancel();
        let (h2, _) = ctrl.retry_last().unwrap();
        assert_eq!(h2.input_id, h1.input_id);
        assert!(ctrl.try_fail(&h2, TallyError::NetworkDown));
        let (h3, _) = ctrl.retry_last().unwrap();
        assert_eq!(h3.input_id, h1.input_id);
    }

    #[tokio::test(start_paused = true)]
    async fn retry_during_transcription_keeps_audio_snapshot_intact() {
        let (ctrl, _) = make_ctrl();
        let h1 = ctrl.start_listen(vec![42, 43]).unwrap();
        assert!(ctrl.try_set_stage(&h1, OpState::Transcribing));
        let (h2, input) = ctrl.retry_last().unwrap();
        assert_eq!(h2.input_id, h1.input_id);
        assert_eq!(input.data, InputData::AudioSnapshot(vec![42, 43]));
        // Late transcript upgrade from h1 is rejected.
        assert!(!ctrl.try_upgrade_audio_to_transcript(&h1, "late".to_string()));
        assert_eq!(
            ctrl.last_input().unwrap().data,
            InputData::AudioSnapshot(vec![42, 43])
        );
    }

    #[tokio::test(start_paused = true)]
    async fn deadline_fires_cancellation_without_real_wait() {
        let (ctrl, _) = make_ctrl();
        let h = ctrl.start_listen(vec![1]).unwrap();
        let cfg = FakePipelineConfig {
            capture_delay: Duration::from_secs(120),
            ..Default::default()
        };
        let task = tokio::spawn(run_fake_operation(ctrl.clone(), h.clone(), None, cfg));
        tokio::time::advance(Duration::from_secs(91)).await;
        task.await.unwrap();
        assert!(h.token.is_cancelled());
        assert_eq!(ctrl.status().op, OpState::Error);
        assert_eq!(
            ctrl.status().message.as_deref(),
            Some("Timed out. Press Ctrl+Alt+R to retry.")
        );
    }

    #[tokio::test(start_paused = true)]
    async fn effective_timeout_respects_deadline_and_three_second_floor() {
        let deadline = Instant::now() + Duration::from_secs(10);
        assert_eq!(
            effective_timeout(Duration::from_secs(15), deadline),
            Some(Duration::from_secs(10))
        );
        assert_eq!(
            effective_timeout(Duration::from_secs(5), deadline),
            Some(Duration::from_secs(5))
        );
        tokio::time::advance(Duration::from_secs(8)).await;
        assert_eq!(effective_timeout(Duration::from_secs(5), deadline), None);
    }

    #[tokio::test(start_paused = true)]
    async fn panic_during_every_stage_clears_and_drops_results() {
        for fail_stage in [
            OpState::Capturing,
            OpState::Transcribing,
            OpState::Searching,
            OpState::Thinking,
            OpState::Streaming,
        ] {
            let (ctrl, sink) = make_ctrl();
            let h = ctrl.start_listen(vec![1, 2]).unwrap();
            let cfg = FakePipelineConfig {
                include_search: true,
                capture_delay: Duration::from_secs(5),
                transcribe_delay: Duration::from_secs(5),
                search_delay: Duration::from_secs(5),
                think_delay: Duration::from_secs(5),
                chunk_delay: Duration::from_secs(5),
                ..Default::default()
            };
            let task = tokio::spawn(run_fake_operation(ctrl.clone(), h.clone(), None, cfg));
            let advance = match fail_stage {
                OpState::Capturing => Duration::from_secs(1),
                OpState::Transcribing => Duration::from_secs(6),
                OpState::Searching => Duration::from_secs(11),
                OpState::Thinking => Duration::from_secs(16),
                OpState::Streaming => Duration::from_secs(21),
                _ => Duration::ZERO,
            };
            advance_secs(advance.as_secs()).await;
            assert_eq!(ctrl.status().op, fail_stage);
            ctrl.panic();
            task.await.unwrap();

            assert!(h.token.is_cancelled());
            assert_eq!(ctrl.status().meeting, MeetingState::Off);
            assert!(!ctrl.overlay_visible());
            assert_eq!(ctrl.displayed_answer(), "");
            assert_eq!(ctrl.displayed_heard(), None);
            assert!(ctrl.displayed_sources().is_empty());
            assert!(!sink.clears.lock().unwrap().is_empty());
            assert_eq!(ctrl.retry_last().unwrap_err(), TallyError::NothingToRetry);
            assert_eq!(
                ctrl.start_listen(vec![3]).unwrap_err(),
                TallyError::MeetingModeOff
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn full_fake_listen_happy_path() {
        let (ctrl, sink) = make_ctrl();
        let h = ctrl.start_listen(vec![1, 2, 3]).unwrap();
        let cfg = FakePipelineConfig {
            include_search: true,
            fake_sources: vec!["example.com".to_string()],
            ..Default::default()
        };
        let task = tokio::spawn(run_fake_operation(ctrl.clone(), h.clone(), None, cfg));
        tokio::time::advance(Duration::from_secs(10)).await;
        task.await.unwrap();

        assert_eq!(ctrl.status().op, OpState::Idle);
        assert!(ctrl.displayed_heard().is_some());
        assert!(!ctrl.displayed_answer().is_empty());
        assert_eq!(ctrl.displayed_sources(), vec!["example.com".to_string()]);
        assert_eq!(sink.dones.lock().unwrap().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn retry_while_busy_during_every_stage_drops_old_results() {
        for retry_stage in [
            OpState::Capturing,
            OpState::Transcribing,
            OpState::Searching,
            OpState::Streaming,
        ] {
            let (ctrl, sink) = make_ctrl();
            let h1 = ctrl.start_listen(vec![10, 20]).unwrap();
            let old_cfg = FakePipelineConfig {
                include_search: true,
                capture_delay: Duration::from_secs(5),
                transcribe_delay: Duration::from_secs(5),
                search_delay: Duration::from_secs(5),
                think_delay: Duration::from_secs(5),
                chunk_delay: Duration::from_secs(5),
                fake_transcript: "OLD_TRANSCRIPT".to_string(),
                fake_chunks: vec!["OLD_PARTIAL".to_string(), "OLD_TAIL".to_string()],
                ..Default::default()
            };
            let task1 = tokio::spawn(run_fake_operation(ctrl.clone(), h1.clone(), None, old_cfg));
            let advance = match retry_stage {
                OpState::Capturing => Duration::from_secs(1),
                OpState::Transcribing => Duration::from_secs(6),
                OpState::Searching => Duration::from_secs(11),
                OpState::Streaming => Duration::from_secs(21),
                _ => Duration::ZERO,
            };
            advance_secs(advance.as_secs()).await;
            assert_eq!(ctrl.status().op, retry_stage);

            let (h2, retry_input) = ctrl.retry_last().unwrap();
            assert!(h1.token.is_cancelled());
            assert!(h2.op_id > h1.op_id);
            assert_eq!(h2.input_id, h1.input_id);
            assert_eq!(retry_input.input_id, h1.input_id);

            let new_cfg = FakePipelineConfig {
                capture_delay: Duration::from_millis(10),
                transcribe_delay: Duration::from_millis(10),
                think_delay: Duration::from_millis(10),
                chunk_delay: Duration::from_millis(10),
                fake_transcript: "NEW_TRANSCRIPT".to_string(),
                fake_chunks: vec!["NEW_ANSWER".to_string()],
                ..Default::default()
            };
            let task2 = tokio::spawn(run_fake_operation(
                ctrl.clone(),
                h2.clone(),
                Some(retry_input),
                new_cfg,
            ));
            tokio::time::advance(Duration::from_secs(1)).await;
            task1.await.unwrap();
            task2.await.unwrap();

            // Even after task1 exits, stale writes from h1 are rejected.
            assert!(!ctrl.try_append_answer_delta(&h1, "LATE_OLD".to_string()));
            assert!(!ctrl.try_emit_heard(&h1, "LATE_HEARD".to_string()));
            assert_eq!(ctrl.displayed_answer(), "NEW_ANSWER");
            assert_eq!(ctrl.last_input().unwrap().input_id, h1.input_id);
            assert_eq!(
                sink.deltas
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|d| d.op_id == h2.op_id)
                    .map(|d| d.delta.as_str())
                    .collect::<Vec<_>>(),
                vec!["NEW_ANSWER"]
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn retry_then_panic_clears_and_reports_nothing_to_retry() {
        let (ctrl, sink) = make_ctrl();
        let h1 = ctrl.start_listen(vec![1]).unwrap();
        let (h2, _) = ctrl.retry_last().unwrap();
        assert!(h1.token.is_cancelled());
        assert!(h2.op_id > h1.op_id);
        ctrl.panic();
        assert!(h2.token.is_cancelled());
        assert_eq!(ctrl.status().meeting, MeetingState::Off);
        assert!(!ctrl.overlay_visible());
        assert_eq!(ctrl.displayed_answer(), "");
        assert_eq!(ctrl.displayed_heard(), None);
        assert!(!sink.clears.lock().unwrap().is_empty());
        assert_eq!(ctrl.retry_last().unwrap_err(), TallyError::NothingToRetry);
        assert_eq!(ctrl.status().message.as_deref(), Some("Nothing to retry."));
    }

    #[tokio::test(start_paused = true)]
    async fn panic_during_streaming_wipes_partial_answer() {
        let (ctrl, sink) = make_ctrl();
        let h = ctrl.start_listen(vec![1, 2]).unwrap();
        let cfg = FakePipelineConfig {
            capture_delay: Duration::from_secs(1),
            transcribe_delay: Duration::from_secs(1),
            think_delay: Duration::from_secs(1),
            chunk_delay: Duration::from_secs(5),
            fake_chunks: vec!["PARTIAL_CHUNK".to_string(), "NEVER_SEEN".to_string()],
            ..Default::default()
        };
        let task = tokio::spawn(run_fake_operation(ctrl.clone(), h.clone(), None, cfg));
        advance_secs(4).await;
        assert_eq!(ctrl.status().op, OpState::Streaming);
        assert_eq!(ctrl.displayed_answer(), "PARTIAL_CHUNK");

        ctrl.panic();
        task.await.unwrap();

        assert!(h.token.is_cancelled());
        assert_eq!(ctrl.displayed_answer(), "");
        assert_eq!(ctrl.displayed_heard(), None);
        assert!(!sink.clears.lock().unwrap().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn fresh_retry_with_nothing_stored_sets_message() {
        let sink = RecordingSink::arc();
        let ctrl = Arc::new(OperationController::new(
            sink,
            tokio::runtime::Handle::current(),
        ));
        assert_eq!(ctrl.retry_last().unwrap_err(), TallyError::NothingToRetry);
        assert_eq!(ctrl.status().message.as_deref(), Some("Nothing to retry."));
    }

    #[tokio::test(start_paused = true)]
    async fn double_press_sets_busy_message() {
        let (ctrl, _) = make_ctrl();
        let _h1 = ctrl.start_listen(vec![1]).unwrap();
        assert_eq!(ctrl.start_listen(vec![2]).unwrap_err(), TallyError::Busy);
        assert_eq!(
            ctrl.status().message.as_deref(),
            Some("Busy, Ctrl+Alt+X to cancel.")
        );
        assert_eq!(ctrl.start_see(vec![3]).unwrap_err(), TallyError::Busy);
        assert_eq!(
            ctrl.status().message.as_deref(),
            Some("Busy, Ctrl+Alt+X to cancel.")
        );
    }

    #[tokio::test(start_paused = true)]
    async fn new_listen_and_see_replace_previous_input_id() {
        let (ctrl, _) = make_ctrl();
        let h_listen1 = ctrl.start_listen(vec![1]).unwrap();
        ctrl.cancel();
        // See replaces Listen.
        let h_see = ctrl.start_see(vec![2]).unwrap();
        assert!(h_see.input_id > h_listen1.input_id);
        assert_eq!(ctrl.last_input().unwrap().kind, OpKind::See);
        // Retry leaves See input unchanged.
        let (h_retry, retry_input) = ctrl.retry_last().unwrap();
        assert_eq!(h_retry.input_id, h_see.input_id);
        assert_eq!(retry_input.kind, OpKind::See);
        assert_eq!(retry_input.data, InputData::Screenshot(vec![2]));
        ctrl.cancel();
        // Listen replaces See.
        let h_listen2 = ctrl.start_listen(vec![3]).unwrap();
        assert!(h_listen2.input_id > h_see.input_id);
        assert_eq!(ctrl.last_input().unwrap().kind, OpKind::Listen);
    }

    #[tokio::test(start_paused = true)]
    async fn listen_during_panic_serializes_cleanly() {
        let (ctrl, sink) = make_ctrl();
        let c1 = ctrl.clone();
        let c2 = ctrl.clone();

        let panic_task = tokio::task::spawn_blocking(move || {
            c1.panic();
        });
        let listen_task = tokio::task::spawn_blocking(move || c2.start_listen(vec![9]));

        panic_task.await.unwrap();
        let listen_res = listen_task.await.unwrap();

        match listen_res {
            // (a) Listen ordered before Panic: Panic cancelled it and dropped its state.
            Ok(h) => {
                assert!(h.token.is_cancelled());
                assert!(!ctrl.try_append_answer_delta(&h, "STALE".to_string()));
            }
            // (b) Listen ordered after Panic: rejected cleanly with MeetingModeOff.
            Err(e) => {
                assert_eq!(e, TallyError::MeetingModeOff);
                assert_eq!(
                    ctrl.status().message.as_deref(),
                    Some("Turn on Meeting mode first (Ctrl+Alt+M).")
                );
            }
        }
        assert_eq!(ctrl.status().meeting, MeetingState::Off);
        assert!(!ctrl.overlay_visible());
        assert_eq!(ctrl.displayed_answer(), "");
        assert_eq!(ctrl.displayed_heard(), None);
        assert_eq!(ctrl.retry_last().unwrap_err(), TallyError::NothingToRetry);
        assert!(!sink.clears.lock().unwrap().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn watchdog_times_out_even_when_stage_ignores_token() {
        let (ctrl, sink) = make_ctrl();
        let h = ctrl.start_listen(vec![1]).unwrap();
        // Deliberately misbehaving stage: sleeps forever and ignores both token and deadline.
        let bad_stage = tokio::spawn(async {
            tokio::time::sleep(Duration::from_secs(300)).await;
        });
        tokio::time::advance(Duration::from_secs(91)).await;
        tokio::task::yield_now().await;

        assert!(h.token.is_cancelled());
        assert_eq!(ctrl.status().op, OpState::Error);
        assert_eq!(
            ctrl.status().message.as_deref(),
            Some("Timed out. Press Ctrl+Alt+R to retry.")
        );
        assert!(!ctrl.try_append_answer_delta(&h, "LATE".to_string()));
        let timeouts = sink
            .statuses
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.message.as_deref() == Some("Timed out. Press Ctrl+Alt+R to retry."))
            .count();
        assert_eq!(timeouts, 1);
        bad_stage.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn watchdog_exits_on_normal_finish_and_never_changes_state() {
        let (ctrl, sink) = make_ctrl();
        let h = ctrl.start_listen(vec![1]).unwrap();
        assert!(ctrl.try_append_answer_delta(&h, "OK_ANSWER".to_string()));
        assert!(ctrl.try_finish(&h, vec![], vec![]));
        let events_at_finish = sink.statuses.lock().unwrap().len();
        assert!(!h.token.is_cancelled());

        // Advance well past 90 s: watchdog must already have exited cleanly and touch nothing.
        tokio::time::advance(Duration::from_secs(120)).await;
        tokio::task::yield_now().await;

        assert!(!h.token.is_cancelled());
        assert_eq!(ctrl.status().op, OpState::Idle);
        assert_eq!(ctrl.displayed_answer(), "OK_ANSWER");
        assert!(ctrl.status().message.is_none());
        assert_eq!(sink.statuses.lock().unwrap().len(), events_at_finish);
    }

    #[tokio::test(start_paused = true)]
    async fn watchdog_from_op_a_never_touches_op_b() {
        let (ctrl, _) = make_ctrl();
        let h_a = ctrl.start_listen(vec![1]).unwrap();
        tokio::time::advance(Duration::from_secs(60)).await;
        tokio::task::yield_now().await;

        // Replace A with B at t=60 s (so A's old deadline would have been t=90 s, B's is t=150 s).
        let (h_b, _) = ctrl.retry_last().unwrap();
        assert!(h_a.token.is_cancelled());
        assert!(ctrl.try_append_answer_delta(&h_b, "B_PROGRESS".to_string()));

        // Pass A's old deadline (t=95 s): B must be completely untouched.
        tokio::time::advance(Duration::from_secs(35)).await;
        tokio::task::yield_now().await;

        assert!(!h_b.token.is_cancelled());
        assert_eq!(ctrl.status().op_id, h_b.op_id);
        assert_eq!(ctrl.status().op, OpState::Streaming);
        assert_eq!(ctrl.displayed_answer(), "B_PROGRESS");
        assert!(ctrl.status().message.is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn pipeline_and_watchdog_racing_at_deadline_emit_one_timeout() {
        let (ctrl, sink) = make_ctrl();
        let h = ctrl.start_listen(vec![1]).unwrap();
        let cfg = FakePipelineConfig {
            capture_delay: Duration::from_secs(120),
            ..Default::default()
        };
        let task = tokio::spawn(run_fake_operation(ctrl.clone(), h.clone(), None, cfg));
        // Jump straight to the exact deadline instant so both the pipeline and watchdog wake up.
        tokio::time::advance(Duration::from_secs(90)).await;
        tokio::task::yield_now().await;
        task.await.unwrap();

        // Also call try_timeout directly again to prove idempotency.
        assert!(!ctrl.try_timeout(&h));
        assert!(h.token.is_cancelled());
        assert_eq!(ctrl.status().op, OpState::Error);
        assert_eq!(
            ctrl.status().message.as_deref(),
            Some("Timed out. Press Ctrl+Alt+R to retry.")
        );
        let timeouts = sink
            .statuses
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.message.as_deref() == Some("Timed out. Press Ctrl+Alt+R to retry."))
            .count();
        assert_eq!(timeouts, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn watchdog_arms_when_start_listen_called_from_std_thread() {
        let (ctrl, _) = make_ctrl();
        let for_thread = Arc::clone(&ctrl);
        // Plain OS thread: has NO current Tokio runtime.
        let h = std::thread::spawn(move || for_thread.start_listen(vec![1]).unwrap())
            .join()
            .unwrap();
        tokio::time::advance(Duration::from_secs(91)).await;
        tokio::task::yield_now().await;

        assert!(h.token.is_cancelled());
        assert_eq!(ctrl.status().op, OpState::Error);
        assert_eq!(
            ctrl.status().message.as_deref(),
            Some("Timed out. Press Ctrl+Alt+R to retry.")
        );
    }

    #[tokio::test(start_paused = true)]
    async fn failover_clears_partial_text_before_new_answer() {
        let (ctrl, _) = make_ctrl();
        let h = ctrl.start_listen(vec![1]).unwrap();
        assert!(ctrl.try_set_key_status(
            &h,
            crate::status::KeyStatus {
                slot: 1,
                total: 3,
                provider: "groq".to_string(),
                health: "ok".to_string(),
            }
        ));
        assert!(ctrl.try_append_answer_delta(&h, "- Partial from slot 1".to_string()));
        assert_eq!(ctrl.displayed_answer(), "- Partial from slot 1");

        // Failover to slot 2 clears partial text first so nothing is duplicated.
        assert!(ctrl.try_clear_partial_for_retry(&h));
        assert_eq!(ctrl.displayed_answer(), "");
        assert!(ctrl.try_set_key_status(
            &h,
            crate::status::KeyStatus {
                slot: 2,
                total: 3,
                provider: "groq".to_string(),
                health: "ok".to_string(),
            }
        ));
        assert!(ctrl.try_append_answer_delta(&h, "- Full from slot 2".to_string()));
        assert_eq!(ctrl.displayed_answer(), "- Full from slot 2");
        assert_eq!(ctrl.status().key.slot, 2);
    }
}
