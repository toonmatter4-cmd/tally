//! Non-secret application settings persisted to `settings.json` with atomic write and safe
//! fallback to defaults. API keys never live here (Phase 2 uses Windows Credential Manager).

use crate::defaults::{
    DEFAULT_BUFFER_SECS, DEFAULT_FONT_SIZE_PX, DEFAULT_GROQ_CHAT_MODEL, DEFAULT_GROQ_STT_MODEL,
    DEFAULT_GROQ_VISION_MODEL, DEFAULT_GROQ_WEB_MODEL, DEFAULT_OPACITY_PERCENT, MAX_BUFFER_SECS,
    MIN_BUFFER_SECS,
};
use crate::hotkeys::{default_bindings, HotkeyAction};
use crate::profiles::{default_profiles, sanitize_profiles, Profile};
use crate::providers::ProviderId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const MIN_FONT_SIZE_PX: u32 = 10;
pub const MAX_FONT_SIZE_PX: u32 = 28;
pub const MIN_OPACITY_PERCENT: u32 = 25;
pub const MAX_OPACITY_PERCENT: u32 = 100;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DisplaySettings {
    pub font_size_px: u32,
    pub opacity_percent: u32,
    pub follow_cursor_screen: bool,
    pub scrollbar_side: String,
}

impl Default for DisplaySettings {
    fn default() -> Self {
        Self {
            font_size_px: DEFAULT_FONT_SIZE_PX,
            opacity_percent: DEFAULT_OPACITY_PERCENT,
            follow_cursor_screen: false,
            scrollbar_side: "right".to_string(),
        }
    }
}

impl DisplaySettings {
    pub fn clamp(&mut self) {
        self.font_size_px = self.font_size_px.clamp(MIN_FONT_SIZE_PX, MAX_FONT_SIZE_PX);
        self.opacity_percent = self
            .opacity_percent
            .clamp(MIN_OPACITY_PERCENT, MAX_OPACITY_PERCENT);
        self.scrollbar_side = if self.scrollbar_side.trim().eq_ignore_ascii_case("left") {
            "left".to_string()
        } else {
            "right".to_string()
        };
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AudioSettings {
    pub buffer_secs: u32,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            buffer_secs: DEFAULT_BUFFER_SECS,
        }
    }
}

impl AudioSettings {
    pub fn clamp(&mut self) {
        self.buffer_secs = self.buffer_secs.clamp(MIN_BUFFER_SECS, MAX_BUFFER_SECS);
    }
}

/// Normalizes an optional custom base URL by trimming whitespace and trailing slashes.
/// Returns `None` when unset or blank.
pub fn normalize_base_url(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .map(|s| s.trim_end_matches('/'))
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

/// Validates an optional custom base URL. Production calls MUST pass `allow_http = false`
/// so API keys can never be sent over plaintext HTTP. Tests may pass `allow_http = true`
/// for local `127.0.0.1` fake servers.
pub fn validate_base_url(raw: Option<&str>, allow_http: bool) -> Result<Option<String>, String> {
    let Some(url) = normalize_base_url(raw) else {
        return Ok(None);
    };
    if url.chars().any(char::is_whitespace) || url.contains('?') || url.contains('#') {
        return Err("Custom base URL must not contain spaces, query strings, or '#'.".to_string());
    }
    let lower = url.to_ascii_lowercase();
    let rest = if let Some(r) = lower.strip_prefix("https://") {
        r
    } else if allow_http {
        if let Some(r) = lower.strip_prefix("http://") {
            r
        } else {
            return Err("Custom base URL must start with https:// or http://.".to_string());
        }
    } else {
        return Err("Custom base URL must start with https:// (http is not allowed).".to_string());
    };
    let host = rest.split('/').next().unwrap_or("");
    if host.is_empty() {
        return Err("Custom base URL is missing a host name.".to_string());
    }
    Ok(Some(url))
}

/// Non-secret metadata for one API key slot. The secret key itself lives ONLY in Windows
/// Credential Manager (`keystore.rs`) and NEVER in `settings.json`.
///
/// `key_bound_provider` and `key_bound_base_url` record the exact destination the saved key was
/// entered for. If either `provider` or `base_url` changes, the saved key is NOT deleted, is NOT
/// loaded into `KeyPool`, and is NOT sent until the user re-enters it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct KeySlotMeta {
    pub slot: u8,
    pub provider: ProviderId,
    pub enabled: bool,
    pub base_url: Option<String>,
    pub key_bound_provider: Option<ProviderId>,
    pub key_bound_base_url: Option<String>,
}

impl Default for KeySlotMeta {
    fn default() -> Self {
        Self {
            slot: 1,
            provider: ProviderId::Groq,
            enabled: true,
            base_url: None,
            key_bound_provider: None,
            key_bound_base_url: None,
        }
    }
}

impl KeySlotMeta {
    /// True only when a saved key's recorded `(provider, base_url)` exactly matches this slot's
    /// current `(provider, base_url)`. Missing binding fails closed (`false`).
    pub fn key_matches_binding(&self) -> bool {
        let Some(bound_provider) = self.key_bound_provider else {
            return false;
        };
        bound_provider == self.provider
            && normalize_base_url(self.key_bound_base_url.as_deref())
                == normalize_base_url(self.base_url.as_deref())
    }

    /// Binds the slot's saved key to its current `(provider, base_url)`.
    pub fn bind_key(&mut self) {
        self.key_bound_provider = Some(self.provider);
        self.key_bound_base_url = normalize_base_url(self.base_url.as_deref());
    }

    /// Clears the saved-key binding (called only when the user removes the key).
    pub fn clear_key_binding(&mut self) {
        self.key_bound_provider = None;
        self.key_bound_base_url = None;
    }
}

pub fn default_key_slots() -> Vec<KeySlotMeta> {
    vec![
        KeySlotMeta {
            slot: 1,
            provider: ProviderId::Groq,
            enabled: true,
            base_url: None,
            key_bound_provider: None,
            key_bound_base_url: None,
        },
        KeySlotMeta {
            slot: 2,
            provider: ProviderId::Groq,
            enabled: true,
            base_url: None,
            key_bound_provider: None,
            key_bound_base_url: None,
        },
        KeySlotMeta {
            slot: 3,
            provider: ProviderId::Gemini,
            enabled: true,
            base_url: None,
            key_bound_provider: None,
            key_bound_base_url: None,
        },
    ]
}

/// Resets slot provider, enabled flag, and base URL to defaults while preserving each slot's
/// saved-key binding (`key_bound_provider`, `key_bound_base_url`) so an old key is never sent
/// to a different provider or host after Reset defaults.
pub fn reset_key_slot_defaults_keeping_bindings(existing: &[KeySlotMeta]) -> Vec<KeySlotMeta> {
    let mut out = default_key_slots();
    for slot in &mut out {
        if let Some(old) = existing.iter().find(|k| k.slot == slot.slot) {
            slot.key_bound_provider = old.key_bound_provider;
            slot.key_bound_base_url = normalize_base_url(old.key_bound_base_url.as_deref());
        }
    }
    out
}

/// Per-task model selections persisted in `settings.json`.
/// `vision_groq` and `gemini_fallback` intentionally start as `None` until live list + probes +
/// explicit user approval.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ModelSettings {
    pub chat_groq: String,
    pub vision_groq: Option<String>,
    pub stt_groq: String,
    pub web_groq: String,
    pub gemini_fallback: Option<String>,
    pub first_run_probed: bool,
}

impl Default for ModelSettings {
    fn default() -> Self {
        Self {
            chat_groq: DEFAULT_GROQ_CHAT_MODEL.to_string(),
            vision_groq: Some(DEFAULT_GROQ_VISION_MODEL.to_string()),
            stt_groq: DEFAULT_GROQ_STT_MODEL.to_string(),
            web_groq: DEFAULT_GROQ_WEB_MODEL.to_string(),
            gemini_fallback: None,
            first_run_probed: false,
        }
    }
}

impl ModelSettings {
    pub fn sanitize(&mut self) {
        if self.chat_groq.trim().is_empty() {
            self.chat_groq = DEFAULT_GROQ_CHAT_MODEL.to_string();
        } else {
            self.chat_groq = self.chat_groq.trim().to_string();
        }
        if self.stt_groq.trim().is_empty() {
            self.stt_groq = DEFAULT_GROQ_STT_MODEL.to_string();
        } else {
            self.stt_groq = self.stt_groq.trim().to_string();
        }
        if self.web_groq.trim().is_empty() {
            self.web_groq = DEFAULT_GROQ_WEB_MODEL.to_string();
        } else {
            self.web_groq = self.web_groq.trim().to_string();
        }
        self.vision_groq = self
            .vision_groq
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        self.gemini_fallback = self
            .gemini_fallback
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub hotkeys: BTreeMap<String, String>,
    pub display: DisplaySettings,
    pub audio: AudioSettings,
    pub key_slots: Vec<KeySlotMeta>,
    pub models: ModelSettings,
    pub profiles: Vec<Profile>,
    pub active_profile: String,
    pub wizard_completed: bool,
}

impl Default for Settings {
    fn default() -> Self {
        let hotkeys = default_bindings()
            .into_iter()
            .map(|(a, c)| (a.id().to_string(), c))
            .collect();
        let profiles = default_profiles();
        let active_profile = profiles
            .first()
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "Default".to_string());
        Self {
            hotkeys,
            display: DisplaySettings::default(),
            audio: AudioSettings::default(),
            key_slots: default_key_slots(),
            models: ModelSettings::default(),
            profiles,
            active_profile,
            wizard_completed: false,
        }
    }
}

impl Settings {
    /// Clamps numeric fields, restores any missing or blank hotkey to its default, and keeps
    /// key slot metadata normalized to slots 1..=3.
    pub fn sanitize(&mut self) {
        self.display.clamp();
        self.audio.clamp();
        self.models.sanitize();
        sanitize_profiles(&mut self.profiles, &mut self.active_profile);
        for action in HotkeyAction::ALL {
            let key = action.id().to_string();
            let needs_default = self
                .hotkeys
                .get(&key)
                .map(|v| v.trim().is_empty())
                .unwrap_or(true);
            if needs_default {
                self.hotkeys.insert(key, action.default_combo().to_string());
            }
        }
        let defaults = default_key_slots();
        let mut normalized = Vec::with_capacity(3);
        for def in defaults {
            if let Some(existing) = self.key_slots.iter().find(|s| s.slot == def.slot) {
                normalized.push(KeySlotMeta {
                    slot: def.slot,
                    provider: existing.provider,
                    enabled: existing.enabled,
                    base_url: normalize_base_url(existing.base_url.as_deref()),
                    key_bound_provider: existing.key_bound_provider,
                    key_bound_base_url: normalize_base_url(existing.key_bound_base_url.as_deref()),
                });
            } else {
                normalized.push(def);
            }
        }
        self.key_slots = normalized;
    }

    pub fn hotkey_map(&self) -> BTreeMap<HotkeyAction, String> {
        let mut out = default_bindings();
        for (k, v) in &self.hotkeys {
            if let Some(action) = HotkeyAction::from_id(k) {
                if !v.trim().is_empty() {
                    out.insert(action, v.trim().to_string());
                }
            }
        }
        out
    }

    pub fn set_hotkey(&mut self, action: HotkeyAction, combo: String) {
        self.hotkeys.insert(action.id().to_string(), combo);
    }
}

pub struct SettingsState {
    pub path: PathBuf,
    pub settings: Mutex<Settings>,
}

impl SettingsState {
    pub fn load(path: PathBuf) -> Self {
        let settings = load_from(&path);
        Self {
            path,
            settings: Mutex::new(settings),
        }
    }
}

/// Loads settings from `path`, falling back safely to defaults on missing or invalid JSON.
pub fn load_from(path: &Path) -> Settings {
    let raw = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(_) => return Settings::default(),
    };
    match serde_json::from_str::<Settings>(&raw) {
        Ok(mut s) => {
            s.sanitize();
            s
        }
        Err(e) => {
            tracing::warn!(error = %e, "settings.json invalid; using defaults");
            Settings::default()
        }
    }
}

/// Atomically writes `settings` to `path` via a sibling `.tmp` file and rename.
pub fn save_to(path: &Path, settings: &Settings) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create settings dir: {e}"))?;
    }
    let json =
        serde_json::to_string_pretty(settings).map_err(|e| format!("serialize settings: {e}"))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, json).map_err(|e| format!("write temp settings: {e}"))?;
    if let Err(e) = fs::rename(&tmp, path) {
        // On Windows, rename can fail if the target exists on older filesystems; remove and retry.
        let _ = fs::remove_file(path);
        if let Err(e2) = fs::rename(&tmp, path) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("replace settings file: {e} / {e2}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_path(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir()
            .join(format!("tally-settings-test-{nanos}"))
            .join(name)
    }

    #[test]
    fn round_trip_save_and_load() {
        let path = temp_path("settings.json");
        let mut s = Settings::default();
        s.display.font_size_px = 20;
        s.display.opacity_percent = 85;
        s.display.follow_cursor_screen = true;
        s.audio.buffer_secs = 60;
        s.set_hotkey(HotkeyAction::Listen, "Ctrl+Shift+L".to_string());

        save_to(&path, &s).unwrap();
        let loaded = load_from(&path);
        assert_eq!(loaded, s);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn missing_and_corrupt_files_fall_back_to_defaults() {
        let missing = temp_path("missing.json");
        assert_eq!(load_from(&missing), Settings::default());

        let corrupt = temp_path("corrupt.json");
        fs::create_dir_all(corrupt.parent().unwrap()).unwrap();
        fs::write(&corrupt, "{ not valid json").unwrap();
        assert_eq!(load_from(&corrupt), Settings::default());
        let _ = fs::remove_dir_all(corrupt.parent().unwrap());
    }

    #[test]
    fn sanitize_clamps_ranges_and_fills_missing_hotkeys() {
        let mut s = Settings::default();
        s.display.font_size_px = 999;
        s.display.opacity_percent = 1;
        s.audio.buffer_secs = 5;
        s.hotkeys.remove("listen");
        s.hotkeys.insert("see".to_string(), "   ".to_string());
        s.sanitize();

        assert_eq!(s.display.font_size_px, MAX_FONT_SIZE_PX);
        assert_eq!(s.display.opacity_percent, MIN_OPACITY_PERCENT);
        assert_eq!(s.audio.buffer_secs, MIN_BUFFER_SECS);
        assert_eq!(s.hotkeys["listen"], HotkeyAction::Listen.default_combo());
        assert_eq!(s.hotkeys["see"], HotkeyAction::See.default_combo());
    }

    #[test]
    fn atomic_save_overwrites_existing_file_without_leaving_tmp() {
        let path = temp_path("settings.json");
        let mut s1 = Settings::default();
        s1.audio.buffer_secs = 30;
        save_to(&path, &s1).unwrap();

        let mut s2 = s1;
        s2.audio.buffer_secs = 90;
        save_to(&path, &s2).unwrap();

        assert_eq!(load_from(&path).audio.buffer_secs, 90);
        assert!(!path.with_extension("json.tmp").exists());
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn legacy_settings_without_key_slots_loads_three_defaults_and_no_secret_fields() {
        let path = temp_path("legacy.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            r#"{"display":{"fontSizePx":18},"audio":{"bufferSecs":30}}"#,
        )
        .unwrap();
        let loaded = load_from(&path);
        assert_eq!(loaded.key_slots.len(), 3);
        assert_eq!(loaded.key_slots[0].provider, ProviderId::Groq);
        assert_eq!(loaded.key_slots[1].provider, ProviderId::Groq);
        assert_eq!(loaded.key_slots[2].provider, ProviderId::Gemini);
        let serialized = serde_json::to_string(&loaded).unwrap();
        assert!(!serialized.contains("apiKey"));
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn validate_base_url_requires_https_unless_test_flag_enabled() {
        assert_eq!(validate_base_url(None, false), Ok(None));
        assert_eq!(validate_base_url(Some("   "), false), Ok(None));
        assert_eq!(
            validate_base_url(Some("https://api.example.com/"), false),
            Ok(Some("https://api.example.com".to_string()))
        );
        assert!(validate_base_url(Some("http://api.example.com"), false).is_err());
        assert!(validate_base_url(Some("HTTP://127.0.0.1:8080"), false).is_err());
        assert!(validate_base_url(Some("https://"), false).is_err());
        assert!(validate_base_url(Some("https://example.com?key=1"), false).is_err());
        assert!(validate_base_url(Some("https://example.com/a b"), false).is_err());
        assert_eq!(
            validate_base_url(Some("http://127.0.0.1:8080/"), true),
            Ok(Some("http://127.0.0.1:8080".to_string()))
        );
    }

    #[test]
    fn key_binding_detects_provider_and_url_changes_across_save_reset_and_restart() {
        let path = temp_path("binding.json");
        let mut s = Settings::default();
        s.key_slots[0].provider = ProviderId::Groq;
        s.key_slots[0].base_url = Some("https://proxy-a.example.com/".to_string());
        s.key_slots[0].bind_key();
        assert!(s.key_slots[0].key_matches_binding());

        // Save slot changes provider -> mismatch.
        s.key_slots[0].provider = ProviderId::Gemini;
        assert!(!s.key_slots[0].key_matches_binding());
        save_to(&path, &s).unwrap();
        let reloaded = load_from(&path);
        assert!(!reloaded.key_slots[0].key_matches_binding());
        assert_eq!(
            reloaded.key_slots[0].key_bound_provider,
            Some(ProviderId::Groq)
        );

        // Reset defaults changes base_url back to None while binding is still proxy-a -> mismatch.
        let reset = reset_key_slot_defaults_keeping_bindings(&reloaded.key_slots);
        assert_eq!(reset[0].provider, ProviderId::Groq);
        assert_eq!(reset[0].base_url, None);
        assert!(!reset[0].key_matches_binding());

        // Save slot changes only base_url -> mismatch persists after restart.
        let mut s2 = Settings::default();
        s2.key_slots[0].bind_key();
        s2.key_slots[0].base_url = Some("https://proxy-b.example.com".to_string());
        save_to(&path, &s2).unwrap();
        let reloaded2 = load_from(&path);
        assert!(!reloaded2.key_slots[0].key_matches_binding());

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn model_settings_default_vision_approved_and_gemini_unset() {
        let mut s = Settings::default();
        assert_eq!(s.models.chat_groq, DEFAULT_GROQ_CHAT_MODEL);
        assert_eq!(s.models.stt_groq, DEFAULT_GROQ_STT_MODEL);
        assert_eq!(
            s.models.vision_groq.as_deref(),
            Some(DEFAULT_GROQ_VISION_MODEL)
        );
        assert_eq!(s.models.gemini_fallback, None);
        assert!(!s.models.first_run_probed);

        s.models.chat_groq = "   ".to_string();
        s.models.vision_groq = Some("  ".to_string());
        s.models.gemini_fallback = Some("  cand-gem  ".to_string());
        s.sanitize();
        assert_eq!(s.models.chat_groq, DEFAULT_GROQ_CHAT_MODEL);
        assert_eq!(s.models.vision_groq, None);
        assert_eq!(s.models.gemini_fallback.as_deref(), Some("cand-gem"));
    }

    #[test]
    fn legacy_settings_without_scrollbar_side_defaults_to_right_and_normalizes() {
        let legacy_json =
            r#"{"display":{"fontSizePx":18,"opacityPercent":80,"followCursorScreen":false}}"#;
        let mut s: Settings = serde_json::from_str(legacy_json).unwrap();
        s.sanitize();
        assert_eq!(s.display.scrollbar_side, "right");

        let left_json = r#"{"display":{"scrollbarSide":"LEFT"}}"#;
        let mut s2: Settings = serde_json::from_str(left_json).unwrap();
        s2.sanitize();
        assert_eq!(s2.display.scrollbar_side, "left");

        let bad_json = r#"{"display":{"scrollbarSide":"middle"}}"#;
        let mut s3: Settings = serde_json::from_str(bad_json).unwrap();
        s3.sanitize();
        assert_eq!(s3.display.scrollbar_side, "right");
    }

    #[test]
    fn legacy_settings_without_profiles_loads_defaults_and_saving_profiles_preserves_other_settings(
    ) {
        let path = temp_path("profiles_compat.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        // Legacy settings.json with NO profiles or activeProfile fields.
        fs::write(
            &path,
            r#"{
                "display": {"fontSizePx": 22, "opacityPercent": 80, "followCursorScreen": true},
                "audio": {"bufferSecs": 60},
                "keySlots": [{"slot": 1, "provider": "groq", "enabled": true, "keyBoundProvider": "groq"}]
            }"#,
        )
        .unwrap();

        let mut loaded = load_from(&path);
        assert_eq!(loaded.profiles.len(), 3);
        assert_eq!(loaded.active_profile, "Default");
        assert_eq!(loaded.display.font_size_px, 22);
        assert_eq!(loaded.audio.buffer_secs, 60);
        assert_eq!(
            loaded.key_slots[0].key_bound_provider,
            Some(ProviderId::Groq)
        );

        // Update profiles and save -> display, audio, and key slots remain intact.
        loaded.profiles.push(Profile {
            name: "Custom Brief".to_string(),
            ..Default::default()
        });
        loaded.active_profile = "Custom Brief".to_string();
        loaded.sanitize();
        save_to(&path, &loaded).unwrap();

        let reloaded = load_from(&path);
        assert_eq!(reloaded.active_profile, "Custom Brief");
        assert_eq!(reloaded.profiles.len(), 4);
        assert_eq!(reloaded.display.font_size_px, 22);
        assert_eq!(reloaded.audio.buffer_secs, 60);
        assert_eq!(
            reloaded.key_slots[0].key_bound_provider,
            Some(ProviderId::Groq)
        );
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }
}
