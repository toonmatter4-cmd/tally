//! Central defaults for timeouts, buffer length, display settings, hotkeys, and Phase 1
//! placeholder profiles. Model IDs live here starting in Phase 2 (last verified: 2026-12-16).

use std::time::Duration;

/// Step timeouts and the overall operation deadline (spec section 10).
/// Step timeouts are consumed starting in Phase 2 (provider adapters).
#[allow(dead_code)]
pub const TRANSCRIPTION_TIMEOUT: Duration = Duration::from_secs(15);
#[allow(dead_code)]
pub const CHAT_FIRST_TOKEN_TIMEOUT: Duration = Duration::from_secs(15);
#[allow(dead_code)]
pub const BROWSER_SEARCH_FIRST_TOKEN_TIMEOUT: Duration = Duration::from_secs(25);
#[allow(dead_code)]
pub const STREAM_STALL_TIMEOUT: Duration = Duration::from_secs(15);
pub const OPERATION_DEADLINE: Duration = Duration::from_secs(90);
/// Do not start a new retry/failover attempt if less than this remains on the deadline.
#[allow(dead_code)] // used in Phase 2 failover loop
pub const MIN_ATTEMPT_REMAINING: Duration = Duration::from_secs(3);

/// Rolling audio buffer defaults (spec section 5).
pub const DEFAULT_BUFFER_SECS: u32 = 45;
pub const MIN_BUFFER_SECS: u32 = 15;
pub const MAX_BUFFER_SECS: u32 = 120;

/// Overlay display defaults (spec section 3).
pub const DEFAULT_FONT_SIZE_PX: u32 = 16;
pub const DEFAULT_OPACITY_PERCENT: u32 = 70;

/// Verified default model IDs (last verified: 2026-12-21).
/// - `qwen/qwen3.8-27b` is Preview on Groq; approved by user on 2026-12-21 after live probe
///   passed `chat=yes, vision=yes, stream=yes` (guarded by startup drift checks).
/// - No Gemini default model is hardcoded until live `/v1beta/models`, probes, and user approval.
pub const DEFAULT_GROQ_CHAT_MODEL: &str = "openai/gpt-oss-20b";
pub const DEFAULT_GROQ_VISION_MODEL: &str = "qwen/qwen3.8-27b";
pub const DEFAULT_GROQ_STT_MODEL: &str = "whisper-large-v3-turbo";
pub const DEFAULT_GROQ_WEB_MODEL: &str = "openai/gpt-oss-20b";
pub const CANDIDATE_GROQ_VISION_MODEL: &str = "qwen/qwen3.8-27b";

/// See flow prompt (spec section 7).
pub const SEE_USER_PROMPT: &str =
    "This is my screen. Answer what is being asked or shown, following the rules.";

/// Known deprecated model IDs mapped to their replacement so Settings > Models warns the user.
pub const DEPRECATED_MODELS: &[(&str, &str)] = &[("gemini-3.5-flash", "gemini-3.6-flash")];

/// Placeholder profile names cycled by `Ctrl+Alt+P` until Phase 6 adds the profile editor.
pub const PLACEHOLDER_PROFILES: &[&str] = &["Default", "Sales demo", "Client review"];

/// Placeholder GitHub Releases API URL used by `update_check.rs`.
/// Replace `OWNER/tally` with your real GitHub username/repo before cutting a public release.
pub const UPDATE_REPO_API_URL: &str = "https://api.github.com/repos/OWNER/tally/releases/latest";

/// Default global hotkeys (spec section 3).
pub const DEFAULT_HOTKEY_MEETING: &str = "Ctrl+Alt+M";
pub const DEFAULT_HOTKEY_LISTEN: &str = "Ctrl+Alt+L";
pub const DEFAULT_HOTKEY_SEE: &str = "Ctrl+Alt+S";
pub const DEFAULT_HOTKEY_RETRY: &str = "Ctrl+Alt+R";
pub const DEFAULT_HOTKEY_CANCEL: &str = "Ctrl+Alt+X";
pub const DEFAULT_HOTKEY_PANIC: &str = "Ctrl+Alt+Z";
pub const DEFAULT_HOTKEY_TOGGLE_OVERLAY: &str = "Ctrl+Alt+H";
pub const DEFAULT_HOTKEY_NEXT_PROFILE: &str = "Ctrl+Alt+P";
pub const DEFAULT_HOTKEY_SETTINGS: &str = "Ctrl+Alt+,";
pub const DEFAULT_HOTKEY_QUIT: &str = "Ctrl+Alt+Q";
