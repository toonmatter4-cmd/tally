//! Exact `NEEDS_WEB` marker detector, web routing types, and fixture-backed source extractor
//! (spec sections 7, 8, & 11).
//!
//! Source extraction format (verified against real captured fixtures in
//! `src-tauri/tests/fixtures/browser_search/`):
//! - Non-streaming: `choices[0].message.executed_tools[].search_results.results[].url`
//! - Streaming: `choices[0].delta.executed_tools[].search_results.results[].url`
//! - Prefers `browser.open` URLs (actually opened) first, then `browser.search` URLs.
//! - Extracts up to 3 unique hostnames (stripping `www.`).
//! - Never attaches unrelated sources when the answer is `"Not found online."`.
//! - Tags `"from web"` ONLY when a search tool actually ran.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::mem;

pub const NEEDS_WEB_MARKER: &str = "NEEDS_WEB";

/// Added at the top of the system prompt ONLY in the first (normal text model) pass of `auto`.
pub const NEEDS_WEB_PRIORITY_RULE: &str =
    "PRIORITY RULE, overriding every other rule below including \"Not found.\": if answering correctly needs current or real-time information you cannot reliably know (prices, news, \"latest\", \"today\", recent dates, scores, who currently holds a role), reply with exactly NEEDS_WEB and nothing else.";

pub const NEEDS_WEB_PRIORITY_NOTE: &str = " (the PRIORITY RULE above always wins)";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[allow(dead_code)] // user-selectable profile mode in Phase 6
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
                None => MarkerDecision::Hold,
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

#[allow(dead_code)] // used for non-streamed auto checks
pub fn is_needs_web_response(full_text: &str) -> bool {
    let mut d = NeedsWebDetector::new();
    matches!(d.feed(full_text), MarkerDecision::Recognized)
        || matches!(d.finish(), MarkerDecision::Recognized)
}

/// True when any `executed_tools` entry actually executed a browser search/open tool.
pub fn tools_executed_search(executed_tools: &[Value]) -> bool {
    executed_tools.iter().any(|t| {
        let ty = t.get("type").and_then(Value::as_str).unwrap_or("");
        let name = t.get("name").and_then(Value::as_str).unwrap_or("");
        matches!(ty, "browser_search" | "browser.open")
            || matches!(name, "browser.search" | "browser.open")
    })
}

/// Returns `false` if no search tool ran or if the model replied `"Not found online."` (so we
/// never attach unrelated URLs from `finds_nothing_nonstream.json`).
pub fn should_attach_sources(answer_text: &str, executed_browser_search: bool) -> bool {
    if !executed_browser_search {
        return false;
    }
    let trimmed = answer_text
        .trim()
        .trim_end_matches(['.', '!', '?'])
        .trim()
        .to_ascii_lowercase();
    trimmed != "not found online" && trimmed != "not found"
}

/// Extracts up to `max_sources` unique clean hostnames from Groq `executed_tools[]`, preferring
/// `browser.open` entries first and then `browser.search` entries.
pub fn extract_sources_from_tools(executed_tools: &[Value], max_sources: usize) -> Vec<String> {
    let mut out = Vec::new();
    let push_urls = |tool: &Value, dest: &mut Vec<String>| {
        let Some(results) = tool
            .get("search_results")
            .and_then(|s| s.get("results"))
            .and_then(Value::as_array)
        else {
            return;
        };
        for item in results {
            if dest.len() >= max_sources {
                break;
            }
            let Some(url) = item.get("url").and_then(Value::as_str) else {
                continue;
            };
            if let Some(host) = extract_clean_host(url) {
                if !dest.contains(&host) {
                    dest.push(host);
                }
            }
        }
    };

    for tool in executed_tools {
        let name = tool.get("name").and_then(Value::as_str).unwrap_or("");
        let ty = tool.get("type").and_then(Value::as_str).unwrap_or("");
        if name == "browser.open" || ty == "browser.open" {
            push_urls(tool, &mut out);
        }
    }
    for tool in executed_tools {
        if out.len() >= max_sources {
            break;
        }
        let name = tool.get("name").and_then(Value::as_str).unwrap_or("");
        let ty = tool.get("type").and_then(Value::as_str).unwrap_or("");
        if name != "browser.open" && ty != "browser.open" {
            push_urls(tool, &mut out);
        }
    }
    out
}

fn extract_clean_host(url: &str) -> Option<String> {
    let rest = url
        .trim()
        .strip_prefix("https://")
        .or_else(|| url.trim().strip_prefix("http://"))?;
    let host_port = rest.split('/').next()?;
    let host = host_port.split(':').next()?.trim().to_ascii_lowercase();
    let cleaned = host.strip_prefix("www.").unwrap_or(&host);
    if cleaned.is_empty() || !cleaned.contains('.') {
        return None;
    }
    Some(cleaned.to_string())
}

/// Returns the answer origin tag strictly following Rule 2:
/// `"from web"` ONLY if a search tool actually ran; `"no web"` on fallback without search.
pub fn format_web_tags(executed_browser_search: bool, fallback_no_web: bool) -> Vec<String> {
    if fallback_no_web {
        vec!["no web".to_string()]
    } else if executed_browser_search {
        vec!["from web".to_string()]
    } else {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::sse::{SseEvent, SseParser};
    use crate::providers::{classify_400, ProviderError};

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

    #[test]
    fn extracts_sources_from_real_captured_fixtures() {
        // 1) Non-streaming needs_search fixture
        let raw_ns = include_str!("../tests/fixtures/browser_search/needs_search_nonstream.json");
        let v: Value = serde_json::from_str(raw_ns).unwrap();
        let tools = v["choices"][0]["message"]["executed_tools"]
            .as_array()
            .unwrap();
        let content = v["choices"][0]["message"]["content"].as_str().unwrap();
        assert!(tools_executed_search(tools));
        assert!(should_attach_sources(content, true));
        assert_eq!(
            extract_sources_from_tools(tools, 3),
            vec!["exa.ai", "coinmarketcap.com", "coingecko.com"]
        );
        assert_eq!(format_web_tags(true, false), vec!["from web"]);

        // 2) Streaming needs_search fixture
        let raw_s = include_str!("../tests/fixtures/browser_search/needs_search_stream.sse.txt");
        let mut p = SseParser::new();
        let mut collected = Vec::new();
        for ev in p.feed(raw_s).into_iter().chain(p.finish()) {
            if let SseEvent::Data(data) = ev {
                let chunk: Value = serde_json::from_str(&data).unwrap();
                if let Some(arr) = chunk["choices"][0]["delta"]["executed_tools"].as_array() {
                    collected.extend(arr.iter().cloned());
                }
            }
        }
        assert!(tools_executed_search(&collected));
        assert_eq!(
            extract_sources_from_tools(&collected, 3),
            vec!["exa.ai", "coinmarketcap.com", "coingecko.com"]
        );

        // 3) finds_nothing fixture MUST NOT attach unrelated URLs
        let raw_nf = include_str!("../tests/fixtures/browser_search/finds_nothing_nonstream.json");
        let nf: Value = serde_json::from_str(raw_nf).unwrap();
        let nf_content = nf["choices"][0]["message"]["content"].as_str().unwrap();
        assert!(!should_attach_sources(nf_content, true));

        // 4) Both no_search fixtures produce ToolUseFailed (never CapabilityUnsupported)
        let raw_no_ns = include_str!("../tests/fixtures/browser_search/no_search_nonstream.json");
        assert_eq!(classify_400(raw_no_ns), ProviderError::ToolUseFailed);

        let raw_no_s = include_str!("../tests/fixtures/browser_search/no_search_stream.sse.txt");
        let mut p2 = SseParser::new();
        let err_event = p2
            .feed(raw_no_s)
            .into_iter()
            .find_map(|ev| match ev {
                SseEvent::Error(e) => Some(e),
                _ => None,
            })
            .expect("no_search_stream must contain an SSE error frame");
        assert_eq!(classify_400(&err_event), ProviderError::ToolUseFailed);

        // 5) "from web" MUST NOT appear if no search tool ran.
        assert!(format_web_tags(false, false).is_empty());
        assert_eq!(format_web_tags(false, true), vec!["no web"]);
    }
}
