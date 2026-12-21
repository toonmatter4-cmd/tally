//! Exact `NEEDS_WEB` marker detector & web routing types (spec sections 7 & 11).
//!
//! NOTE: Source extraction from Groq `browser_search` responses is intentionally NOT implemented
//! here yet — it will be written in Phase 5C strictly from the real captured fixtures produced by
//! `scripts/capture-browser-search.ps1`.

use serde::{Deserialize, Serialize};
use std::mem;

pub const NEEDS_WEB_MARKER: &str = "NEEDS_WEB";

/// Added at the top of the system prompt ONLY in the first (normal text model) pass of `auto`.
#[allow(dead_code)] // wired into listen_flow in 5C after fixture capture
pub const NEEDS_WEB_PRIORITY_RULE: &str =
    "PRIORITY RULE, overriding every other rule below including \"Not found.\": if answering correctly needs current or real-time information you cannot reliably know (prices, news, \"latest\", \"today\", recent dates, scores, who currently holds a role), reply with exactly NEEDS_WEB and nothing else.";

#[allow(dead_code)] // wired into listen_flow in 5C after fixture capture
pub const NEEDS_WEB_PRIORITY_NOTE: &str = " (the PRIORITY RULE above always wins)";

#[allow(dead_code)] // wired into listen_flow in 5C after fixture capture
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WebMode {
    #[default]
    Auto,
    Always,
    Never,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarkerDecision {
    /// Still a prefix of `NEEDS_WEB` (or bare `NEEDS_WEB` awaiting next char/EOS) — emit nothing.
    Hold,
    /// Confirmed `NEEDS_WEB` marker — discard buffer and escalate to web search.
    Recognized,
    /// Conclusively NOT `NEEDS_WEB` — emit the released text (may be empty if already released).
    Release(String),
}

/// Strips leading whitespace and at most one leading bullet (`-`, `*`, or `•`) + following space.
fn strip_leading_bullet(s: &str) -> &str {
    let trimmed = s.trim_start();
    let mut chars = trimmed.chars();
    let Some(first) = chars.next() else {
        return trimmed;
    };
    if matches!(first, '-' | '*' | '•') {
        let rest = chars.as_str();
        rest.strip_prefix(' ').unwrap_or(rest)
    } else {
        trimmed
    }
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Stateful streaming detector for `NEEDS_WEB` (spec section 7).
/// Holds back all output until the marker is either conclusively recognized or ruled out,
/// so a partial marker can **never** leak to the overlay.
#[derive(Default)]
pub struct NeedsWebDetector {
    accumulated: String,
    decided: bool,
    recognized: bool,
}

impl NeedsWebDetector {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds one streamed delta chunk and returns whether to `Hold`, `Recognized`, or `Release`.
    pub fn feed(&mut self, chunk: &str) -> MarkerDecision {
        if self.decided {
            return if self.recognized {
                MarkerDecision::Recognized
            } else {
                MarkerDecision::Release(chunk.to_string())
            };
        }

        self.accumulated.push_str(chunk);
        let cand = strip_leading_bullet(&self.accumulated);

        if cand.is_empty() {
            return MarkerDecision::Hold;
        }
        // Only a lone bullet character so far (e.g. "-" or "- ") — wait for more.
        if matches!(self.accumulated.trim(), "-" | "*" | "•") {
            return MarkerDecision::Hold;
        }

        if cand.len() < NEEDS_WEB_MARKER.len() {
            if NEEDS_WEB_MARKER.starts_with(cand) {
                return MarkerDecision::Hold;
            }
            self.decided = true;
            return MarkerDecision::Release(mem::take(&mut self.accumulated));
        }

        if let Some(after) = cand.strip_prefix(NEEDS_WEB_MARKER) {
            match after.chars().next() {
                None => MarkerDecision::Hold, // wait for next char or finish()
                Some(ch) if is_word_char(ch) => {
                    self.decided = true;
                    MarkerDecision::Release(mem::take(&mut self.accumulated))
                }
                Some(_) => {
                    self.decided = true;
                    self.recognized = true;
                    self.accumulated.clear();
                    MarkerDecision::Recognized
                }
            }
        } else {
            self.decided = true;
            MarkerDecision::Release(mem::take(&mut self.accumulated))
        }
    }

    /// Called when the stream finishes. Bare `NEEDS_WEB` is recognized; an incomplete prefix
    /// (such as `"NEED"`) is ruled out and released as a normal answer.
    pub fn finish(&mut self) -> MarkerDecision {
        if self.decided {
            return if self.recognized {
                MarkerDecision::Recognized
            } else {
                MarkerDecision::Release(String::new())
            };
        }
        self.decided = true;
        let cand = strip_leading_bullet(&self.accumulated);
        if let Some(after) = cand.strip_prefix(NEEDS_WEB_MARKER) {
            match after.chars().next() {
                None => {
                    self.recognized = true;
                    self.accumulated.clear();
                    MarkerDecision::Recognized
                }
                Some(ch) if !is_word_char(ch) => {
                    self.recognized = true;
                    self.accumulated.clear();
                    MarkerDecision::Recognized
                }
                _ => MarkerDecision::Release(mem::take(&mut self.accumulated)),
            }
        } else {
            MarkerDecision::Release(mem::take(&mut self.accumulated))
        }
    }
}

/// Non-streamed equivalent of `NeedsWebDetector`.
#[allow(dead_code)] // used in Phase 5C non-streamed auto path
pub fn is_needs_web_response(full_text: &str) -> bool {
    let mut d = NeedsWebDetector::new();
    matches!(d.feed(full_text), MarkerDecision::Recognized)
        || matches!(d.finish(), MarkerDecision::Recognized)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_stream(chunks: &[&str]) -> (bool, String) {
        let mut d = NeedsWebDetector::new();
        let mut emitted = String::new();
        let mut recognized = false;
        let partial_markers = [
            "N",
            "NE",
            "NEE",
            "NEED",
            "NEEDS",
            "NEEDS_",
            "NEEDS_W",
            "NEEDS_WE",
            "NEEDS_WEB",
        ];
        for c in chunks {
            match d.feed(c) {
                MarkerDecision::Hold => {}
                MarkerDecision::Recognized => {
                    recognized = true;
                    emitted.clear();
                    break;
                }
                MarkerDecision::Release(text) => {
                    // Partial marker must NEVER be emitted on its own while still ambiguous.
                    if emitted.is_empty() && !text.is_empty() {
                        assert!(!partial_markers.contains(&strip_leading_bullet(&text)));
                    }
                    emitted.push_str(&text);
                }
            }
        }
        if !recognized {
            match d.finish() {
                MarkerDecision::Recognized => {
                    recognized = true;
                    emitted.clear();
                }
                MarkerDecision::Release(text) => emitted.push_str(&text),
                MarkerDecision::Hold => {}
            }
        }
        (recognized, emitted)
    }

    #[test]
    fn recognizes_marker_split_across_chunks_and_with_bullet_or_whitespace() {
        assert_eq!(run_stream(&["NEEDS_", "WEB"]), (true, String::new()));
        assert_eq!(run_stream(&["N", "EEDS_WEB"]), (true, String::new()));
        assert_eq!(
            run_stream(&["  - ", "NEEDS_", "WEB"]),
            (true, String::new())
        );
        assert_eq!(run_stream(&["* ", "NEEDS_WEB"]), (true, String::new()));
        assert_eq!(run_stream(&["• ", "NEEDS_WEB."]), (true, String::new()));
        assert_eq!(
            run_stream(&["NEEDS_WEB", " for latest price"]),
            (true, String::new())
        );
        assert!(is_needs_web_response("  - NEEDS_WEB"));
        assert!(is_needs_web_response("NEEDS_WEB!"));
    }

    #[test]
    fn rejects_word_continuation_and_releases_diverging_prefix_intact() {
        assert_eq!(
            run_stream(&["NEEDS_WEB", "SITE is great"]),
            (false, "NEEDS_WEBSITE is great".to_string())
        );
        assert_eq!(
            run_stream(&["NEED", "ED more details."]),
            (false, "NEEDED more details.".to_string())
        );
        assert_eq!(run_stream(&["NEED"]), (false, "NEED".to_string()));
        assert_eq!(
            run_stream(&["- ", "Paris is the capital."]),
            (false, "- Paris is the capital.".to_string())
        );
        assert!(!is_needs_web_response("NEEDS_WEB_2"));
        assert!(!is_needs_web_response("NEED"));
        assert!(!is_needs_web_response("Paris is the capital of France."));
    }
}
