//! Panic (`Ctrl+Alt+Z`): atomic wipe-and-hide routine (spec section 4).
//!
//! Runs the exact 7-step atomic sequence inside `OperationController::panic()`:
//! 1. Bump the global epoch.
//! 2. Cancel the active operation's token & watchdog and clear `currentOp`.
//! 3. Emit an immediate `clear` command to the overlay (drops anything still in flight).
//! 4. Wipe `last_input`, displayed answer, Heard line, sources, and tags.
//! 5. Stop Meeting mode (logical gate) and reset buffer/level counters to 0.
//! 6. Hide the overlay.
//! 7. Emit the new status.
//!
//! Limitation (Phase 1): Until Phase 4, capture keeps running in memory while Meeting mode is OFF;
//! Panic does not wipe the real audio buffer.

use crate::operation::OperationController;

/// Executes Panic atomically. Safe to call from any thread (including hotkey callbacks).
pub fn trigger_panic(controller: &OperationController) {
    controller.panic();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::errors::TallyError;
    use crate::pipeline::{run_fake_operation, FakePipelineConfig};
    use crate::status::{MeetingState, OpState, RecordingSink};
    use std::sync::Arc;
    use std::time::Duration;

    fn make_ctrl() -> (Arc<OperationController>, Arc<RecordingSink>) {
        let sink = RecordingSink::arc();
        let ctrl = Arc::new(OperationController::new(
            sink.clone(),
            tokio::runtime::Handle::current(),
        ));
        ctrl.set_meeting_state(MeetingState::Buffering, 25, 0.5);
        (ctrl, sink)
    }

    #[tokio::test(start_paused = true)]
    async fn panic_from_every_stage_clears_and_drops_late_results() {
        for stage in [
            OpState::Capturing,
            OpState::Transcribing,
            OpState::Searching,
            OpState::Thinking,
            OpState::Streaming,
        ] {
            let (ctrl, sink) = make_ctrl();
            let epoch_before = ctrl.epoch();
            let h = ctrl.start_listen(vec![1, 2, 3]).unwrap();
            let cfg = FakePipelineConfig {
                include_search: true,
                capture_delay: Duration::from_secs(5),
                transcribe_delay: Duration::from_secs(5),
                search_delay: Duration::from_secs(5),
                think_delay: Duration::from_secs(5),
                chunk_delay: Duration::from_secs(5),
                fake_transcript: "SENSITIVE_HEARD".to_string(),
                fake_chunks: vec!["PARTIAL_ANSWER".to_string(), "LATE_TAIL".to_string()],
                fake_sources: vec!["src.example".to_string()],
                ..Default::default()
            };
            let task = tokio::spawn(run_fake_operation(ctrl.clone(), h.clone(), None, cfg));
            let steps = match stage {
                OpState::Capturing => 1,
                OpState::Transcribing => 6,
                OpState::Searching => 11,
                OpState::Thinking => 16,
                OpState::Streaming => 21,
                _ => 0,
            };
            for _ in 0..steps {
                tokio::task::yield_now().await;
                tokio::time::advance(Duration::from_secs(1)).await;
                tokio::task::yield_now().await;
            }
            assert_eq!(ctrl.status().op, stage);

            trigger_panic(&ctrl);
            task.await.unwrap();

            assert!(ctrl.epoch() > epoch_before);
            assert!(h.token.is_cancelled());
            assert_eq!(ctrl.displayed_answer(), "");
            assert_eq!(ctrl.displayed_heard(), None);
            assert!(ctrl.displayed_sources().is_empty());
            assert!(ctrl.last_input().is_none());
            assert_eq!(ctrl.status().meeting, MeetingState::Off);
            assert_eq!(ctrl.status().buffer_sec, 0);
            assert_eq!(ctrl.status().level, 0.0);
            assert!(!ctrl.overlay_visible());
            assert!(!sink.clears.lock().unwrap().is_empty());
            // Late writes from before Panic must be rejected.
            assert!(!ctrl.try_append_answer_delta(&h, "LATE".to_string()));
            assert!(!ctrl.try_emit_heard(&h, "LATE_HEARD".to_string()));
            assert!(!ctrl.try_finish(&h, vec!["late.example".to_string()], vec![]));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn panic_while_idle_is_safe() {
        let sink = RecordingSink::arc();
        let ctrl = Arc::new(OperationController::new(
            sink.clone(),
            tokio::runtime::Handle::current(),
        ));
        trigger_panic(&ctrl);
        assert_eq!(ctrl.epoch(), 1);
        assert_eq!(ctrl.status().meeting, MeetingState::Off);
        assert!(!ctrl.overlay_visible());
        assert_eq!(ctrl.displayed_answer(), "");
        assert_eq!(sink.clears.lock().unwrap().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn panic_twice_in_a_row_is_safe() {
        let (ctrl, sink) = make_ctrl();
        let _h = ctrl.start_listen(vec![1]).unwrap();
        trigger_panic(&ctrl);
        let e1 = ctrl.epoch();
        trigger_panic(&ctrl);
        assert!(ctrl.epoch() > e1);
        assert_eq!(ctrl.status().meeting, MeetingState::Off);
        assert!(!ctrl.overlay_visible());
        assert_eq!(sink.clears.lock().unwrap().len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn retry_and_listen_after_panic_show_expected_messages() {
        let (ctrl, _) = make_ctrl();
        let _h = ctrl.start_listen(vec![1]).unwrap();
        trigger_panic(&ctrl);

        assert_eq!(ctrl.retry_last().unwrap_err(), TallyError::NothingToRetry);
        assert_eq!(ctrl.status().message.as_deref(), Some("Nothing to retry."));

        assert_eq!(
            ctrl.start_listen(vec![2]).unwrap_err(),
            TallyError::MeetingModeOff
        );
        assert_eq!(
            ctrl.status().message.as_deref(),
            Some("Turn on Meeting mode first (Ctrl+Alt+M).")
        );
    }

    #[tokio::test(start_paused = true)]
    async fn panic_then_meeting_on_then_listen_works() {
        let (ctrl, _) = make_ctrl();
        let h1 = ctrl.start_listen(vec![1]).unwrap();
        trigger_panic(&ctrl);
        assert!(h1.token.is_cancelled());

        ctrl.set_overlay_visible(true);
        assert_eq!(ctrl.toggle_meeting_mode(), MeetingState::Buffering);
        let h2 = ctrl.start_listen(vec![2]).unwrap();
        assert!(h2.op_id > h1.op_id);
        assert!(!h2.token.is_cancelled());
        assert!(ctrl.try_append_answer_delta(&h2, "FRESH".to_string()));
        assert_eq!(ctrl.displayed_answer(), "FRESH");
    }

    #[tokio::test(start_paused = true)]
    async fn panic_from_std_thread_hotkey_path_works() {
        let (ctrl, sink) = make_ctrl();
        let h = ctrl.start_listen(vec![1]).unwrap();
        let for_thread = Arc::clone(&ctrl);
        std::thread::spawn(move || trigger_panic(&for_thread))
            .join()
            .unwrap();

        assert!(h.token.is_cancelled());
        assert_eq!(ctrl.status().meeting, MeetingState::Off);
        assert!(!ctrl.overlay_visible());
        assert!(ctrl.last_input().is_none());
        assert!(!sink.clears.lock().unwrap().is_empty());
    }
}
