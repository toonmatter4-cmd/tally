//! Incremental Server-Sent Events (SSE) parser for streaming provider responses.
//! Handles arbitrary chunk splits, `\r\n` and `\n` line endings, `[DONE]`, `event: error`,
//! comments, and malformed payloads without panicking.

/// One decoded SSE frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SseEvent {
    Data(String),
    Error(String),
    Done,
}

#[derive(Default)]
pub struct SseParser {
    buffer: String,
    current_event: Option<String>,
    saw_done: bool,
}

impl SseParser {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn saw_done(&self) -> bool {
        self.saw_done
    }

    /// Feeds the next UTF-8 chunk and returns all complete SSE events parsed so far.
    pub fn feed(&mut self, chunk: &str) -> Vec<SseEvent> {
        self.buffer.push_str(chunk);
        let mut events = Vec::new();
        while let Some(pos) = self.buffer.find('\n') {
            let line = self.buffer[..pos].trim_end_matches('\r').to_string();
            self.buffer.drain(..=pos);
            if let Some(ev) = self.parse_line(&line) {
                if ev == SseEvent::Done {
                    self.saw_done = true;
                }
                events.push(ev);
            }
        }
        events
    }

    /// Flushes any trailing line without a newline at EOF.
    pub fn finish(&mut self) -> Vec<SseEvent> {
        if self.buffer.is_empty() {
            return Vec::new();
        }
        let line = std::mem::take(&mut self.buffer);
        let line = line.trim_end_matches('\r');
        match self.parse_line(line) {
            Some(ev) => {
                if ev == SseEvent::Done {
                    self.saw_done = true;
                }
                vec![ev]
            }
            None => Vec::new(),
        }
    }

    fn parse_line(&mut self, line: &str) -> Option<SseEvent> {
        if line.is_empty() {
            self.current_event = None;
            return None;
        }
        if line.starts_with(':') {
            return None;
        }
        if let Some(ev_name) = line.strip_prefix("event:") {
            self.current_event = Some(ev_name.trim().to_ascii_lowercase());
            return None;
        }
        let rest = line.strip_prefix("data:")?;
        let payload = rest.strip_prefix(' ').unwrap_or(rest).trim();
        if payload.is_empty() {
            return None;
        }
        if payload == "[DONE]" {
            self.current_event = None;
            return Some(SseEvent::Done);
        }
        if self.current_event.as_deref() == Some("error") {
            return Some(SseEvent::Error(payload.to_string()));
        }
        Some(SseEvent::Data(payload.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_normal_stream_and_done() {
        let mut p = SseParser::new();
        let evs = p.feed(": keep-alive\n\ndata: {\"a\":1}\n\ndata: [DONE]\n\n");
        assert_eq!(
            evs,
            vec![SseEvent::Data("{\"a\":1}".to_string()), SseEvent::Done]
        );
        assert!(p.saw_done());
    }

    #[test]
    fn parses_sse_error_event_frame() {
        let mut p = SseParser::new();
        let evs = p.feed(
            "data: {\"x\":1}\n\nevent: error\ndata: {\"error\":{\"code\":\"tool_use_failed\"}}\n\n",
        );
        assert_eq!(
            evs,
            vec![
                SseEvent::Data("{\"x\":1}".to_string()),
                SseEvent::Error("{\"error\":{\"code\":\"tool_use_failed\"}}".to_string()),
            ]
        );
    }

    #[test]
    fn handles_split_chunks_and_crlf() {
        let mut p = SseParser::new();
        assert!(p.feed("da").is_empty());
        assert!(p.feed("ta: {\"x\":\"h").is_empty());
        let ev1 = p.feed("i\"}\r\n\r\n");
        assert_eq!(ev1, vec![SseEvent::Data("{\"x\":\"hi\"}".to_string())]);
        let ev2 = p.feed("data: [DO");
        assert!(ev2.is_empty());
        assert_eq!(p.feed("NE]\n"), vec![SseEvent::Done]);
        assert!(p.saw_done());
    }

    #[test]
    fn early_disconnect_without_done_leaves_saw_done_false() {
        let mut p = SseParser::new();
        let evs = p.feed("data: {\"partial\":true}\n\n");
        assert_eq!(evs, vec![SseEvent::Data("{\"partial\":true}".to_string())]);
        assert!(p.finish().is_empty());
        assert!(!p.saw_done());
    }

    #[test]
    fn malformed_json_payload_passes_through_for_caller_error_handling() {
        let mut p = SseParser::new();
        let evs = p.feed("data: {not json\n\n");
        assert_eq!(evs, vec![SseEvent::Data("{not json".to_string())]);
        assert!(serde_json::from_str::<serde_json::Value>("{not json").is_err());
    }

    #[test]
    fn finish_flushes_trailing_data_without_newline() {
        let mut p = SseParser::new();
        assert!(p.feed("data: [DONE]").is_empty());
        assert_eq!(p.finish(), vec![SseEvent::Done]);
        assert!(p.saw_done());
    }
}
