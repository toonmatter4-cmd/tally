//! Non-secret application settings persisted to `settings.json` with atomic write and safe
//! fallback to defaults. API keys never live here (Phase 2 uses Windows Credential Manager).

use crate::defaults::{
    DEFAULT_BUFFER_SECS, DEFAULT_FONT_SIZE_PX, DEFAULT_OPACITY_PERCENT, MAX_BUFFER_SECS,
    MIN_BUFFER_SECS,
};
use crate::hotkeys::{default_bindings, HotkeyAction};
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
}

impl Default for DisplaySettings {
    fn default() -> Self {
        Self {
            font_size_px: DEFAULT_FONT_SIZE_PX,
            opacity_percent: DEFAULT_OPACITY_PERCENT,
            follow_cursor_screen: false,
        }
    }
}

impl DisplaySettings {
    pub fn clamp(&mut self) {
        self.font_size_px = self.font_size_px.clamp(MIN_FONT_SIZE_PX, MAX_FONT_SIZE_PX);
        self.opacity_percent = self
            .opacity_percent
            .clamp(MIN_OPACITY_PERCENT, MAX_OPACITY_PERCENT);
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

/// Non-secret metadata for one API key slot. The secret key itself lives ONLY in Windows
/// Credential Manager (`keystore.rs`) and NEVER in `settings.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct KeySlotMeta {
    pub slot: u8,
    pub provider: ProviderId,
    pub enabled: bool,
    pub base_url: Option<String>,
}

impl Default for KeySlotMeta {
    fn default() -> Self {
        Self {
            slot: 1,
            provider: ProviderId::Groq,
            enabled: true,
            base_url: None,
        }
    }
}

pub fn default_key_slots() -> Vec<KeySlotMeta> {
    vec![
        KeySlotMeta {
            slot: 1,
            provider: ProviderId::Groq,
            enabled: true,
            base_url: None,
        },
        KeySlotMeta {
            slot: 2,
            provider: ProviderId::Groq,
            enabled: true,
            base_url: None,
        },
        KeySlotMeta {
            slot: 3,
            provider: ProviderId::Gemini,
            enabled: true,
            base_url: None,
        },
    ]
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub hotkeys: BTreeMap<String, String>,
    pub display: DisplaySettings,
    pub audio: AudioSettings,
    pub key_slots: Vec<KeySlotMeta>,
}

impl Default for Settings {
    fn default() -> Self {
        let hotkeys = default_bindings()
            .into_iter()
            .map(|(a, c)| (a.id().to_string(), c))
            .collect();
        Self {
            hotkeys,
            display: DisplaySettings::default(),
            audio: AudioSettings::default(),
            key_slots: default_key_slots(),
        }
    }
}

impl Settings {
    /// Clamps numeric fields, restores any missing or blank hotkey to its default, and keeps
    /// key slot metadata normalized to slots 1..=3.
    pub fn sanitize(&mut self) {
        self.display.clamp();
        self.audio.clamp();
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
                let base_url = existing
                    .base_url
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
                normalized.push(KeySlotMeta {
                    slot: def.slot,
                    provider: existing.provider,
                    enabled: existing.enabled,
                    base_url,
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
}
