//! Central defaults for timeouts, buffer length, display settings, hotkeys, and Phase 1
//! placeholder profiles. Model IDs live here starting in Phase 2 (last verified: 2026-12-16).

use std::time::Duration;

/// Step timeouts and the overall operation deadline (spec section 10).
#[allow(dead_code)]
pub const TRANSCRIPTION_TIMEOUT: Duration = Duration::from_secs(15);
#[allow(dead_code)]
pub const CHAT_FIRST_TOKEN_TIMEOUT: Duration = Duration::from_secs(12);
#[allow(dead_code)]
pub const BROWSER_SEARCH_FIRST_TOKEN_TIMEOUT: Duration = Duration::from_secs(25);
#[allow(dead_code)]
pub const STREAM_STALL_TIMEOUT: Duration = Duration::from_secs(15);
#[allow(dead_code)]
pub const OPERATION_DEADLINE: Duration = Duration::from_secs(90);
/// Do not start a new retry/failover attempt if less than this remains on the deadline.
#[allow(dead_code)]
pub const MIN_ATTEMPT_REMAINING: Duration = Duration::from_secs(3);

/// Rolling audio buffer defaults (spec section 5).
#[allow(dead_code)]
pub const DEFAULT_BUFFER_SECS: u32 = 45;
#[allow(dead_code)]
pub const MIN_BUFFER_SECS: u32 = 15;
#[allow(dead_code)]
pub const MAX_BUFFER_SECS: u32 = 120;

/// Overlay display defaults (spec section 3).
#[allow(dead_code)]
pub const DEFAULT_FONT_SIZE_PX: u32 = 16;
#[allow(dead_code)]
pub const DEFAULT_OPACITY_PERCENT: u32 = 70;

/// Placeholder profile names cycled by `Ctrl+Alt+P` until Phase 6 adds the profile editor.
#[allow(dead_code)]
pub const PLACEHOLDER_PROFILES: &[&str] = &["Default", "Sales demo", "Client review"];

/// Default global hotkeys (spec section 3).
#[allow(dead_code)]
pub const DEFAULT_HOTKEY_MEETING: &str = "Ctrl+Alt+M";
#[allow(dead_code)]
pub const DEFAULT_HOTKEY_LISTEN: &str = "Ctrl+Alt+L";
#[allow(dead_code)]
pub const DEFAULT_HOTKEY_SEE: &str = "Ctrl+Alt+S";
#[allow(dead_code)]
pub const DEFAULT_HOTKEY_RETRY: &str = "Ctrl+Alt+R";
#[allow(dead_code)]
pub const DEFAULT_HOTKEY_CANCEL: &str = "Ctrl+Alt+X";
#[allow(dead_code)]
pub const DEFAULT_HOTKEY_PANIC: &str = "Ctrl+Alt+Z";
#[allow(dead_code)]
pub const DEFAULT_HOTKEY_TOGGLE_OVERLAY: &str = "Ctrl+Alt+H";
#[allow(dead_code)]
pub const DEFAULT_HOTKEY_NEXT_PROFILE: &str = "Ctrl+Alt+P";
#[allow(dead_code)]
pub const DEFAULT_HOTKEY_SETTINGS: &str = "Ctrl+Alt+,";
#[allow(dead_code)]
pub const DEFAULT_HOTKEY_QUIT: &str = "Ctrl+Alt+Q";
