//! Secure API key storage backed by Windows Credential Manager (`keyring` v4) behind a
//! `KeyStore` trait so unit tests use `FakeKeyStore` instead of the real credential store.
//!
//! Security rules (spec section 9):
//! - No plaintext fallback: if Windows Credential Manager fails, return a typed error.
//! - Saved keys are never returned to the frontend, never written to `settings.json`,
//!   and never appear in logs or error messages.
//! - Only `"set"` / `"not set"` and a masked tail (`••••abcd`) leave Rust.

use thiserror::Error;

pub const KEYRING_SERVICE: &str = "dev.tally.overlay";
pub const MAX_SLOTS: u8 = 3;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum KeyStoreError {
    #[error("Invalid key slot: {0}. Choose slot 1, 2, or 3.")]
    InvalidSlot(u8),
    #[error("API key cannot be empty.")]
    EmptyKey,
    #[error("Windows Credential Manager error: {0}")]
    Unavailable(String),
}

pub trait KeyStore: Send + Sync {
    fn get(&self, slot: u8) -> Result<Option<String>, KeyStoreError>;
    fn set(&self, slot: u8, secret: &str) -> Result<(), KeyStoreError>;
    fn delete(&self, slot: u8) -> Result<(), KeyStoreError>;
}

pub fn validate_slot(slot: u8) -> Result<(), KeyStoreError> {
    if (1..=MAX_SLOTS).contains(&slot) {
        Ok(())
    } else {
        Err(KeyStoreError::InvalidSlot(slot))
    }
}

fn slot_account(slot: u8) -> String {
    format!("api-key-slot-{slot}")
}

/// Returns a masked tail for display (`••••abcd`). Short keys (`<= 6` chars) return only `••••`
/// so a short test value is never exposed.
pub fn mask_key_tail(secret: &str) -> String {
    let trimmed = secret.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 6 {
        return "••••".to_string();
    }
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("••••{tail}")
}

/// Removes any accidental occurrence of `secret` from a message before returning or logging it.
pub fn scrub_secret(text: &str, secret: &str) -> String {
    let s = secret.trim();
    if s.is_empty() {
        return text.to_string();
    }
    text.replace(s, "[redacted]")
}

/// Production Windows Credential Manager store via `keyring` v4 (`windows-native-keyring-store`).
/// Has no plaintext fallback.
pub struct WinCredentialStore;

impl WinCredentialStore {
    pub fn new() -> Self {
        Self
    }

    fn entry(&self, slot: u8) -> Result<keyring::Entry, KeyStoreError> {
        validate_slot(slot)?;
        keyring::Entry::new(KEYRING_SERVICE, &slot_account(slot))
            .map_err(|e| KeyStoreError::Unavailable(e.to_string()))
    }
}

impl Default for WinCredentialStore {
    fn default() -> Self {
        Self::new()
    }
}

impl KeyStore for WinCredentialStore {
    fn get(&self, slot: u8) -> Result<Option<String>, KeyStoreError> {
        let entry = self.entry(slot)?;
        match entry.get_password() {
            Ok(secret) => {
                let trimmed = secret.trim().to_string();
                if trimmed.is_empty() {
                    Ok(None)
                } else {
                    Ok(Some(trimmed))
                }
            }
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(KeyStoreError::Unavailable(e.to_string())),
        }
    }

    fn set(&self, slot: u8, secret: &str) -> Result<(), KeyStoreError> {
        let trimmed = secret.trim();
        if trimmed.is_empty() {
            return Err(KeyStoreError::EmptyKey);
        }
        let entry = self.entry(slot)?;
        entry
            .set_password(trimmed)
            .map_err(|e| KeyStoreError::Unavailable(scrub_secret(&e.to_string(), trimmed)))
    }

    fn delete(&self, slot: u8) -> Result<(), KeyStoreError> {
        let entry = self.entry(slot)?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(KeyStoreError::Unavailable(e.to_string())),
        }
    }
}

#[cfg(test)]
pub struct FakeKeyStore {
    entries: std::sync::Mutex<std::collections::BTreeMap<u8, String>>,
    fail_with: std::sync::Mutex<Option<String>>,
}

#[cfg(test)]
impl FakeKeyStore {
    pub fn new() -> Self {
        Self {
            entries: std::sync::Mutex::new(std::collections::BTreeMap::new()),
            fail_with: std::sync::Mutex::new(None),
        }
    }

    pub fn set_failure(&self, msg: Option<&str>) {
        *crate::diag::lock(&self.fail_with) = msg.map(ToString::to_string);
    }

    fn check_failure(&self) -> Result<(), KeyStoreError> {
        if let Some(msg) = crate::diag::lock(&self.fail_with).clone() {
            return Err(KeyStoreError::Unavailable(msg));
        }
        Ok(())
    }
}

#[cfg(test)]
impl KeyStore for FakeKeyStore {
    fn get(&self, slot: u8) -> Result<Option<String>, KeyStoreError> {
        validate_slot(slot)?;
        self.check_failure()?;
        Ok(crate::diag::lock(&self.entries).get(&slot).cloned())
    }

    fn set(&self, slot: u8, secret: &str) -> Result<(), KeyStoreError> {
        validate_slot(slot)?;
        let trimmed = secret.trim();
        if trimmed.is_empty() {
            return Err(KeyStoreError::EmptyKey);
        }
        self.check_failure()?;
        crate::diag::lock(&self.entries).insert(slot, trimmed.to_string());
        Ok(())
    }

    fn delete(&self, slot: u8) -> Result<(), KeyStoreError> {
        validate_slot(slot)?;
        self.check_failure()?;
        crate::diag::lock(&self.entries).remove(&slot);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log::{LogRing, RingLayer};
    use crate::settings_store::Settings;
    use std::sync::Arc;
    use tracing_subscriber::prelude::*;

    #[test]
    fn fake_keystore_round_trip_and_validation() {
        let store = FakeKeyStore::new();
        assert_eq!(store.get(1).unwrap(), None);
        assert_eq!(store.set(1, "   "), Err(KeyStoreError::EmptyKey));
        assert_eq!(store.get(0), Err(KeyStoreError::InvalidSlot(0)));
        assert_eq!(store.set(4, "abc12345"), Err(KeyStoreError::InvalidSlot(4)));

        store.set(1, "  gsk_TEST_FAKE_KEY_9876  ").unwrap();
        assert_eq!(
            store.get(1).unwrap().as_deref(),
            Some("gsk_TEST_FAKE_KEY_9876")
        );

        // Delete removes the key; deleting an empty slot is harmless.
        store.delete(1).unwrap();
        assert_eq!(store.get(1).unwrap(), None);
        store.delete(2).unwrap();

        // Unavailable error propagates cleanly (no plaintext fallback).
        store.set_failure(Some("store locked"));
        assert!(matches!(
            store.set(1, "gsk_TEST_FAKE_KEY_9876"),
            Err(KeyStoreError::Unavailable(_))
        ));
    }

    #[test]
    fn mask_tail_and_scrub_never_expose_keys() {
        assert_eq!(mask_key_tail(""), "");
        assert_eq!(mask_key_tail("short"), "••••");
        assert_eq!(mask_key_tail("123456"), "••••");
        assert_eq!(mask_key_tail("gsk_SECRET_VALUE_9999"), "••••9999");

        let secret = "gsk_SUPER_SECRET_MARKER_4421";
        let scrubbed = scrub_secret(&format!("auth failed for {secret}"), secret);
        assert!(!scrubbed.contains(secret));
        assert!(scrubbed.contains("[redacted]"));
    }

    #[test]
    fn api_key_marker_never_appears_in_settings_json_logs_or_errors() {
        let marker = "gsk_UNIQUE_KEY_LEAK_MARKER_88317";
        let store = FakeKeyStore::new();
        store.set(1, marker).unwrap();

        // 1) settings.json holds only non-secret slot metadata.
        let s = Settings::default();
        let json = serde_json::to_string_pretty(&s).unwrap();
        assert!(!json.contains(marker));
        assert!(!json.contains("apiKey"));
        assert!(!json.contains("api_key"));

        // 2) Masked tail does not contain the secret.
        let masked = mask_key_tail(&store.get(1).unwrap().unwrap());
        assert!(!masked.contains(marker));
        assert_eq!(masked, "••••8317");

        // 3) Logs drop any field named api_key / key / secret.
        let ring = Arc::new(LogRing::new(20));
        let sub = tracing_subscriber::registry().with(RingLayer::new(Arc::clone(&ring)));
        tracing::subscriber::with_default(sub, || {
            tracing::info!(
                action = "save_api_key",
                slot = 1,
                provider = "groq",
                api_key = marker,
                key = marker,
                secret = marker,
                "saved api key"
            );
        });
        let logged = ring.entries("ALL")[0].format_line();
        assert!(logged.contains("slot=1"));
        assert!(logged.contains("provider=groq"));
        assert!(!logged.contains(marker));

        // 4) Error scrubbing removes accidental secret echo.
        let err = scrub_secret(&format!("provider rejected {marker}"), marker);
        assert!(!err.contains(marker));
    }
}
