//! Typed errors mapped to the plain one-line overlay messages in spec section 10.
//! Errors shown to the user never include stack traces or secrets.

use thiserror::Error;

#[derive(Clone, Debug, Error, PartialEq, Eq)]
#[allow(dead_code)] // provider/audio variants used in Phases 2–5
pub enum TallyError {
    #[error("no keys configured")]
    NoKeysConfigured,
    #[error("meeting mode off")]
    MeetingModeOff,
    #[error("buffer has no speech")]
    NothingHeardRecently,
    #[error("empty transcript")]
    EmptyTranscript,
    #[error("audio device lost")]
    AudioDeviceLost,
    #[error("all keys exhausted; retry in {retry_after_secs}s")]
    AllKeysExhausted { retry_after_secs: u64 },
    #[error("key in slot {slot} is invalid")]
    KeyInvalid { slot: u8 },
    #[error("web search found nothing")]
    NotFoundOnline,
    #[error("timed out")]
    TimedOut,
    #[error("listen needs a Groq key")]
    ListenNeedsGroqKey,
    #[error("no key available for {task}")]
    NoKeyForTask { task: String },
    #[error("model {model_id} lacks capability for {task}")]
    ModelLacksCapability { model_id: String, task: String },
    #[error("nothing to retry")]
    NothingToRetry,
    #[error("busy")]
    Busy,
    #[error("network down")]
    NetworkDown,
    #[error("model {model_id} retired")]
    ModelRetired { model_id: String },
    #[error("credential store error")]
    CredentialStore,
    #[error("hotkey {action} could not register")]
    HotkeyConflict { action: String },
    #[error("cancelled")]
    Cancelled,
}

impl TallyError {
    /// One-line plain-English message suitable for display on the overlay (spec section 10).
    pub fn user_message(&self) -> String {
        match self {
            Self::NoKeysConfigured => "Add an API key in Settings.".to_string(),
            Self::MeetingModeOff => "Turn on Meeting mode first (Ctrl+Alt+M).".to_string(),
            Self::NothingHeardRecently => "Nothing heard recently.".to_string(),
            Self::EmptyTranscript => "Didn't catch anything.".to_string(),
            Self::AudioDeviceLost => "Audio device changed. Reconnecting…".to_string(),
            Self::AllKeysExhausted { retry_after_secs } => {
                format!("All keys rate-limited. Retry in {retry_after_secs}s.")
            }
            Self::KeyInvalid { slot } => format!("Key in slot {slot} is invalid."),
            Self::NotFoundOnline => "Not found online.".to_string(),
            Self::TimedOut => "Timed out. Press Ctrl+Alt+R to retry.".to_string(),
            Self::ListenNeedsGroqKey => "Listen needs a Groq key. Add one in Settings.".to_string(),
            Self::NoKeyForTask { task } => {
                format!("No key available for {task}. Add one in Settings.")
            }
            Self::ModelLacksCapability { model_id, task } => {
                format!("{model_id} can't do {task}. Choose another in Settings > Models.")
            }
            Self::NothingToRetry => "Nothing to retry.".to_string(),
            Self::Busy => "Busy, Ctrl+Alt+X to cancel.".to_string(),
            Self::NetworkDown => "No connection.".to_string(),
            Self::ModelRetired { model_id } => {
                format!(
                    "Model {model_id} is no longer available. Choose another in Settings > Models."
                )
            }
            Self::CredentialStore => {
                "Can't access saved keys. Re-enter them in Settings.".to_string()
            }
            Self::HotkeyConflict { action } => {
                format!("Hotkey for {action} is taken by another app.")
            }
            Self::Cancelled => String::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_spec_section_10_messages() {
        assert_eq!(
            TallyError::MeetingModeOff.user_message(),
            "Turn on Meeting mode first (Ctrl+Alt+M)."
        );
        assert_eq!(
            TallyError::NothingToRetry.user_message(),
            "Nothing to retry."
        );
        assert_eq!(
            TallyError::Busy.user_message(),
            "Busy, Ctrl+Alt+X to cancel."
        );
        assert_eq!(
            TallyError::TimedOut.user_message(),
            "Timed out. Press Ctrl+Alt+R to retry."
        );
        assert_eq!(
            TallyError::AllKeysExhausted {
                retry_after_secs: 40
            }
            .user_message(),
            "All keys rate-limited. Retry in 40s."
        );
        assert_eq!(
            TallyError::KeyInvalid { slot: 2 }.user_message(),
            "Key in slot 2 is invalid."
        );
        assert_eq!(
            TallyError::ModelRetired {
                model_id: "old-model".to_string()
            }
            .user_message(),
            "Model old-model is no longer available. Choose another in Settings > Models."
        );
        assert_eq!(TallyError::Cancelled.user_message(), "");
    }
}
