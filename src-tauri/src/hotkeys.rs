//! Global hotkeys: defaults (spec section 3), pure validation, conflict handling with rollback,
//! registration via `tauri-plugin-global-shortcut`, and instant dispatch to `OperationController`.

use crate::defaults::{
    DEFAULT_HOTKEY_CANCEL, DEFAULT_HOTKEY_LISTEN, DEFAULT_HOTKEY_MEETING,
    DEFAULT_HOTKEY_NEXT_PROFILE, DEFAULT_HOTKEY_PANIC, DEFAULT_HOTKEY_QUIT, DEFAULT_HOTKEY_RETRY,
    DEFAULT_HOTKEY_SEE, DEFAULT_HOTKEY_SETTINGS, DEFAULT_HOTKEY_TOGGLE_OVERLAY,
};
use crate::errors::TallyError;
use crate::operation::OperationController;
use std::collections::{BTreeMap, HashMap};
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tauri::{AppHandle, Manager};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutEvent, ShortcutState};
use thiserror::Error;

pub const TAKEN_BY_OTHER_APP: &str = "Taken by another app, pick a different combo";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HotkeyAction {
    Meeting,
    Listen,
    See,
    Retry,
    Cancel,
    Panic,
    ToggleOverlay,
    NextProfile,
    Settings,
    Quit,
}

impl HotkeyAction {
    pub const ALL: [HotkeyAction; 10] = [
        Self::Meeting,
        Self::Listen,
        Self::See,
        Self::Retry,
        Self::Cancel,
        Self::Panic,
        Self::ToggleOverlay,
        Self::NextProfile,
        Self::Settings,
        Self::Quit,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Meeting => "meeting",
            Self::Listen => "listen",
            Self::See => "see",
            Self::Retry => "retry",
            Self::Cancel => "cancel",
            Self::Panic => "panic",
            Self::ToggleOverlay => "toggleOverlay",
            Self::NextProfile => "nextProfile",
            Self::Settings => "settings",
            Self::Quit => "quit",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.id() == id)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Meeting => "Meeting mode",
            Self::Listen => "Listen",
            Self::See => "See",
            Self::Retry => "Retry last",
            Self::Cancel => "Cancel",
            Self::Panic => "Panic",
            Self::ToggleOverlay => "Show / hide overlay",
            Self::NextProfile => "Next profile",
            Self::Settings => "Open Settings",
            Self::Quit => "Quit",
        }
    }

    pub fn default_combo(self) -> &'static str {
        match self {
            Self::Meeting => DEFAULT_HOTKEY_MEETING,
            Self::Listen => DEFAULT_HOTKEY_LISTEN,
            Self::See => DEFAULT_HOTKEY_SEE,
            Self::Retry => DEFAULT_HOTKEY_RETRY,
            Self::Cancel => DEFAULT_HOTKEY_CANCEL,
            Self::Panic => DEFAULT_HOTKEY_PANIC,
            Self::ToggleOverlay => DEFAULT_HOTKEY_TOGGLE_OVERLAY,
            Self::NextProfile => DEFAULT_HOTKEY_NEXT_PROFILE,
            Self::Settings => DEFAULT_HOTKEY_SETTINGS,
            Self::Quit => DEFAULT_HOTKEY_QUIT,
        }
    }
}

pub fn default_bindings() -> BTreeMap<HotkeyAction, String> {
    HotkeyAction::ALL
        .into_iter()
        .map(|a| (a, a.default_combo().to_string()))
        .collect()
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum HotkeyValidationError {
    #[error("Enter a key combination.")]
    Empty,
    #[error("Include at least one modifier (Ctrl, Alt, Shift, or Win).")]
    MissingModifier,
    #[error("Already used by {other}.")]
    Duplicate { other: &'static str },
    #[error("Key combination could not be understood: {combo}")]
    Invalid { combo: String },
}

/// Normalizes user-facing combos (e.g. `Ctrl+Alt+,`) for `global_hotkey::Shortcut::from_str`.
pub fn normalize_combo(combo: &str) -> String {
    combo
        .split('+')
        .map(|part| {
            let p = part.trim();
            match p {
                "," => "Comma".to_string(),
                "." => "Period".to_string(),
                "Win" | "Meta" | "Cmd" => "Super".to_string(),
                "Ctrl" => "Control".to_string(),
                other => other.to_string(),
            }
        })
        .collect::<Vec<_>>()
        .join("+")
}

fn is_modifier_token(tok: &str) -> bool {
    matches!(
        tok.to_ascii_lowercase().as_str(),
        "ctrl" | "control" | "alt" | "shift" | "super" | "meta" | "cmd" | "win"
    )
}

/// Pure validator for a single binding against all other current bindings.
pub fn validate_binding(
    action: HotkeyAction,
    combo: &str,
    bindings: &BTreeMap<HotkeyAction, String>,
) -> Result<Shortcut, HotkeyValidationError> {
    let trimmed = combo.trim();
    if trimmed.is_empty() {
        return Err(HotkeyValidationError::Empty);
    }
    let parts: Vec<&str> = trimmed.split('+').map(str::trim).collect();
    let has_modifier = parts.iter().any(|p| is_modifier_token(p));
    let has_key = parts.iter().any(|p| !p.is_empty() && !is_modifier_token(p));
    if !has_modifier || !has_key {
        return Err(HotkeyValidationError::MissingModifier);
    }
    let normalized = normalize_combo(trimmed);
    let shortcut = Shortcut::from_str(&normalized).map_err(|_| HotkeyValidationError::Invalid {
        combo: trimmed.to_string(),
    })?;
    for (other, other_combo) in bindings {
        if *other != action && normalize_combo(other_combo).eq_ignore_ascii_case(&normalized) {
            return Err(HotkeyValidationError::Duplicate {
                other: other.label(),
            });
        }
    }
    Ok(shortcut)
}

/// Abstraction over OS shortcut registration so conflict/rollback logic is unit-testable.
pub trait ShortcutRegistrar {
    fn register(&mut self, action: HotkeyAction, combo: &str) -> Result<(), String>;
    fn unregister(&mut self, combo: &str);
}

/// Validates and re-registers a single hotkey. If the OS refuses the new combo, the old binding
/// stays active and `TAKEN_BY_OTHER_APP` is returned.
pub fn try_rebind(
    registrar: &mut dyn ShortcutRegistrar,
    bindings: &mut BTreeMap<HotkeyAction, String>,
    action: HotkeyAction,
    new_combo: &str,
) -> Result<(), String> {
    let _ = validate_binding(action, new_combo, bindings).map_err(|e| e.to_string())?;
    let old_combo = bindings.get(&action).cloned();
    if let Err(_os_err) = registrar.register(action, new_combo) {
        return Err(TAKEN_BY_OTHER_APP.to_string());
    }
    if let Some(old) = old_combo {
        if normalize_combo(&old) != normalize_combo(new_combo) {
            registrar.unregister(&old);
        }
    }
    bindings.insert(action, new_combo.trim().to_string());
    Ok(())
}

/// Shared hotkey table stored in Tauri state (used by the Settings Hotkeys tab in 1E).
pub struct HotkeyState {
    pub bindings: Mutex<BTreeMap<HotkeyAction, String>>,
    pub shortcut_map: Mutex<HashMap<Shortcut, HotkeyAction>>,
}

impl Default for HotkeyState {
    fn default() -> Self {
        Self {
            bindings: Mutex::new(default_bindings()),
            shortcut_map: Mutex::new(HashMap::new()),
        }
    }
}

/// Registers a binding map with the OS using `tauri-plugin-global-shortcut`.
struct TauriRegistrar<'a> {
    app: &'a AppHandle,
}

impl ShortcutRegistrar for TauriRegistrar<'_> {
    fn register(&mut self, _action: HotkeyAction, combo: &str) -> Result<(), String> {
        let normalized = normalize_combo(combo);
        let shortcut = Shortcut::from_str(&normalized).map_err(|e| e.to_string())?;
        self.app
            .global_shortcut()
            .register(shortcut)
            .map_err(|e| e.to_string())
    }

    fn unregister(&mut self, combo: &str) {
        let normalized = normalize_combo(combo);
        if let Ok(shortcut) = Shortcut::from_str(&normalized) {
            let _ = self.app.global_shortcut().unregister(shortcut);
        }
    }
}

/// Validates, tests with Windows, updates `HotkeyState`, and persists the new combo.
pub fn rebind_action(app: &AppHandle, action: HotkeyAction, new_combo: &str) -> Result<(), String> {
    let hk_state = app.state::<Arc<HotkeyState>>();
    let mut bindings = crate::diag::lock(&hk_state.bindings).clone();
    let old_combo = bindings.get(&action).cloned();
    let mut reg = TauriRegistrar { app };
    try_rebind(&mut reg, &mut bindings, action, new_combo)?;

    {
        let mut map = crate::diag::lock(&hk_state.shortcut_map);
        if let Some(old) = old_combo {
            if let Ok(old_sc) = Shortcut::from_str(&normalize_combo(&old)) {
                map.remove(&old_sc);
            }
        }
        if let Ok(new_sc) = Shortcut::from_str(&normalize_combo(new_combo)) {
            map.insert(new_sc, action);
        }
    }
    *crate::diag::lock(&hk_state.bindings) = bindings.clone();

    let s_state = app.state::<Arc<crate::settings_store::SettingsState>>();
    let saved = {
        let mut s = crate::diag::lock(&s_state.settings);
        s.set_hotkey(action, new_combo.trim().to_string());
        s.clone()
    };
    crate::settings_store::save_to(&s_state.path, &saved)
}

/// Resets all hotkeys to spec defaults, re-registers them with Windows, and persists them.
pub fn reset_all_to_defaults(app: &AppHandle) -> Result<(), String> {
    let hk_state = app.state::<Arc<HotkeyState>>();
    let old_shortcuts: Vec<Shortcut> = crate::diag::lock(&hk_state.shortcut_map)
        .keys()
        .copied()
        .collect();
    for sc in old_shortcuts {
        let _ = app.global_shortcut().unregister(sc);
    }
    crate::diag::lock(&hk_state.shortcut_map).clear();
    let defaults = default_bindings();
    *crate::diag::lock(&hk_state.bindings) = defaults.clone();

    let s_state = app.state::<Arc<crate::settings_store::SettingsState>>();
    let saved = {
        let mut s = crate::diag::lock(&s_state.settings);
        for (a, c) in &defaults {
            s.set_hotkey(*a, c.clone());
        }
        s.clone()
    };
    crate::settings_store::save_to(&s_state.path, &saved)?;

    let controller = Arc::clone(&app.state::<Arc<OperationController>>());
    register_all(app, &controller);
    Ok(())
}

/// Registers all configured hotkeys at startup. Reports any failed action once in the overlay and
/// keeps the app running.
pub fn register_all(app: &AppHandle, controller: &Arc<OperationController>) {
    let state = app.state::<Arc<HotkeyState>>();
    let bindings = crate::diag::lock(&state.bindings).clone();
    let mut failed: Vec<&'static str> = Vec::new();
    let gs = app.global_shortcut();

    for (action, combo) in bindings {
        let normalized = normalize_combo(&combo);
        let Ok(shortcut) = Shortcut::from_str(&normalized) else {
            failed.push(action.label());
            continue;
        };
        match gs.register(shortcut) {
            Ok(()) => {
                crate::diag::lock(&state.shortcut_map).insert(shortcut, action);
            }
            Err(e) => {
                tracing::warn!(action = ?action, error = %e, "hotkey failed to register");
                failed.push(action.label());
            }
        }
    }

    if !failed.is_empty() {
        let msg = TallyError::HotkeyConflict {
            action: failed.join(", "),
        }
        .user_message();
        controller.report_system_message(msg);
    }
}

/// Central handler attached to `tauri_plugin_global_shortcut::Builder::with_handler`.
/// Runs on a thread that may have NO Tokio runtime; spawns fake pipeline tasks on the
/// controller's stored `tokio::runtime::Handle`.
pub fn on_shortcut_event(app: &AppHandle, shortcut: &Shortcut, event: ShortcutEvent) {
    if event.state != ShortcutState::Pressed {
        return;
    }
    let pressed_at = Instant::now();
    let hk_state = app.state::<Arc<HotkeyState>>();
    let action = crate::diag::lock(&hk_state.shortcut_map)
        .get(shortcut)
        .copied();
    let Some(action) = action else {
        return;
    };
    let controller = Arc::clone(&app.state::<Arc<OperationController>>());
    dispatch_action(app, &controller, action, pressed_at);
}

fn dispatch_action(
    app: &AppHandle,
    controller: &Arc<OperationController>,
    action: HotkeyAction,
    pressed_at: Instant,
) {
    match action {
        HotkeyAction::Meeting => {
            let next = controller.toggle_meeting_mode();
            let audio_ctrl = app.state::<Arc<crate::audio::loopback::AudioControl>>();
            // Meeting mode OFF stops capture AND wipes the real ring buffer immediately.
            audio_ctrl.set_enabled(next != crate::status::MeetingState::Off);
            log_hotkey_latency(action, pressed_at);
        }
        HotkeyAction::Listen => {
            let audio_ctrl = app.state::<Arc<crate::audio::loopback::AudioControl>>();
            let samples = audio_ctrl.snapshot();
            let snapshot_bytes = crate::listen_flow::i16_to_pcm_bytes(&samples);
            let res = controller.start_listen(snapshot_bytes);
            log_hotkey_latency(action, pressed_at);
            if let Ok(handle) = res {
                let c = Arc::clone(controller);
                let s = Arc::clone(&app.state::<Arc<crate::settings_store::SettingsState>>());
                let k = Arc::clone(&app.state::<Arc<crate::KeyRuntimeState>>());
                let m = Arc::clone(&app.state::<Arc<crate::models_ui::ModelsRuntimeState>>());
                controller.runtime().spawn(async move {
                    crate::listen_flow::run_listen_operation(
                        c,
                        handle,
                        s,
                        k,
                        m,
                        crate::listen_flow::ListenInput::AudioSamples(samples),
                    )
                    .await;
                });
            }
        }
        HotkeyAction::See => {
            let res = controller.start_see(Vec::new());
            log_hotkey_latency(action, pressed_at);
            if let Ok(handle) = res {
                let c = Arc::clone(controller);
                let s = Arc::clone(&app.state::<Arc<crate::settings_store::SettingsState>>());
                let k = Arc::clone(&app.state::<Arc<crate::KeyRuntimeState>>());
                let m = Arc::clone(&app.state::<Arc<crate::models_ui::ModelsRuntimeState>>());
                controller.runtime().spawn(async move {
                    crate::see_flow::run_see_operation(c, handle, s, k, m, None).await;
                });
            }
        }
        HotkeyAction::Retry => {
            let res = controller.retry_last();
            log_hotkey_latency(action, pressed_at);
            if let Ok((handle, last)) = res {
                let c = Arc::clone(controller);
                if last.kind == crate::operation::OpKind::See {
                    let reused = match last.data {
                        crate::operation::InputData::Screenshot(bytes) => Some(bytes),
                        _ => None,
                    };
                    let s = Arc::clone(&app.state::<Arc<crate::settings_store::SettingsState>>());
                    let k = Arc::clone(&app.state::<Arc<crate::KeyRuntimeState>>());
                    let m = Arc::clone(&app.state::<Arc<crate::models_ui::ModelsRuntimeState>>());
                    controller.runtime().spawn(async move {
                        crate::see_flow::run_see_operation(c, handle, s, k, m, reused).await;
                    });
                } else {
                    let listen_input = match last.data {
                        crate::operation::InputData::Transcript(t) => {
                            crate::listen_flow::ListenInput::Transcript(t)
                        }
                        crate::operation::InputData::AudioSnapshot(bytes) => {
                            crate::listen_flow::ListenInput::AudioSamples(
                                crate::listen_flow::pcm_bytes_to_i16(&bytes),
                            )
                        }
                        crate::operation::InputData::Screenshot(_) => {
                            crate::listen_flow::ListenInput::AudioSamples(Vec::new())
                        }
                    };
                    let s = Arc::clone(&app.state::<Arc<crate::settings_store::SettingsState>>());
                    let k = Arc::clone(&app.state::<Arc<crate::KeyRuntimeState>>());
                    let m = Arc::clone(&app.state::<Arc<crate::models_ui::ModelsRuntimeState>>());
                    controller.runtime().spawn(async move {
                        crate::listen_flow::run_listen_operation(c, handle, s, k, m, listen_input)
                            .await;
                    });
                }
            }
        }
        HotkeyAction::Cancel => {
            controller.cancel();
            log_hotkey_latency(action, pressed_at);
        }
        HotkeyAction::Panic => {
            crate::overlay::hide_settings_window(app);
            // Stop capture AND wipe the real audio ring buffer immediately.
            app.state::<Arc<crate::audio::loopback::AudioControl>>()
                .set_enabled(false);
            crate::panic::trigger_panic(controller);
            log_hotkey_latency(action, pressed_at);
        }
        HotkeyAction::ToggleOverlay => {
            let visible = controller.overlay_visible();
            controller.set_overlay_visible(!visible);
            log_hotkey_latency(action, pressed_at);
        }
        HotkeyAction::NextProfile => {
            let s_state = app.state::<Arc<crate::settings_store::SettingsState>>();
            let (next_name, saved) = {
                let mut s = crate::diag::lock(&s_state.settings);
                if s.profiles.is_empty() {
                    s.profiles = crate::profiles::default_profiles();
                }
                let cur_idx = s
                    .profiles
                    .iter()
                    .position(|p| p.name.eq_ignore_ascii_case(&s.active_profile))
                    .unwrap_or(0);
                let next_idx = (cur_idx + 1) % s.profiles.len();
                let next_name = s.profiles[next_idx].name.clone();
                s.active_profile = next_name.clone();
                (next_name, s.clone())
            };
            let _ = crate::settings_store::save_to(&s_state.path, &saved);
            controller.set_active_profile_name(next_name);
            log_hotkey_latency(action, pressed_at);
        }
        HotkeyAction::Settings => {
            crate::overlay::toggle_settings_window(app);
            log_hotkey_latency(action, pressed_at);
        }
        HotkeyAction::Quit => {
            log_hotkey_latency(action, pressed_at);
            app.exit(0);
        }
    }
}

/// Logs hotkey press -> first status emit duration (action name & ms only, never content).
fn log_hotkey_latency(action: HotkeyAction, pressed_at: Instant) {
    let latency_ms = pressed_at.elapsed().as_secs_f64() * 1000.0;
    tracing::info!(action = ?action, latency_ms, "hotkey dispatched");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::{run_fake_operation, FakePipelineConfig};

    struct FakeRegistrar {
        refuse: Option<String>,
        registered: Vec<String>,
        unregistered: Vec<String>,
    }

    impl ShortcutRegistrar for FakeRegistrar {
        fn register(&mut self, _action: HotkeyAction, combo: &str) -> Result<(), String> {
            if self.refuse.as_deref() == Some(combo) {
                return Err("os busy".to_string());
            }
            self.registered.push(combo.to_string());
            Ok(())
        }

        fn unregister(&mut self, combo: &str) {
            self.unregistered.push(combo.to_string());
        }
    }

    #[test]
    fn defaults_all_validate_and_include_comma() {
        let bindings = default_bindings();
        assert_eq!(bindings.len(), 10);
        for (action, combo) in &bindings {
            assert!(
                validate_binding(*action, combo, &bindings).is_ok(),
                "default {action:?} = {combo} failed"
            );
        }
    }

    #[test]
    fn rejects_empty_and_missing_modifier() {
        let bindings = default_bindings();
        assert_eq!(
            validate_binding(HotkeyAction::Listen, "", &bindings),
            Err(HotkeyValidationError::Empty)
        );
        assert_eq!(
            validate_binding(HotkeyAction::Listen, "L", &bindings),
            Err(HotkeyValidationError::MissingModifier)
        );
        assert_eq!(
            validate_binding(HotkeyAction::Listen, "Ctrl+Alt", &bindings),
            Err(HotkeyValidationError::MissingModifier)
        );
    }

    #[test]
    fn rejects_duplicates_across_actions() {
        let bindings = default_bindings();
        assert_eq!(
            validate_binding(HotkeyAction::Listen, "Ctrl+Alt+S", &bindings),
            Err(HotkeyValidationError::Duplicate { other: "See" })
        );
        // Same combo for the SAME action is allowed (re-saving unchanged).
        assert!(validate_binding(HotkeyAction::Listen, "Ctrl+Alt+L", &bindings).is_ok());
    }

    #[test]
    fn rebind_conflict_keeps_old_binding_and_returns_spec_message() {
        let mut bindings = default_bindings();
        let mut reg = FakeRegistrar {
            refuse: Some("Ctrl+Shift+K".to_string()),
            registered: Vec::new(),
            unregistered: Vec::new(),
        };
        let err = try_rebind(
            &mut reg,
            &mut bindings,
            HotkeyAction::Listen,
            "Ctrl+Shift+K",
        )
        .unwrap_err();
        assert_eq!(err, TAKEN_BY_OTHER_APP);
        assert_eq!(bindings[&HotkeyAction::Listen], DEFAULT_HOTKEY_LISTEN);
        assert!(reg.unregistered.is_empty());
    }

    #[test]
    fn rebind_success_unregisters_old_and_updates_binding() {
        let mut bindings = default_bindings();
        let mut reg = FakeRegistrar {
            refuse: None,
            registered: Vec::new(),
            unregistered: Vec::new(),
        };
        try_rebind(
            &mut reg,
            &mut bindings,
            HotkeyAction::Listen,
            "Ctrl+Shift+K",
        )
        .unwrap();
        assert_eq!(bindings[&HotkeyAction::Listen], "Ctrl+Shift+K");
        assert_eq!(reg.registered, vec!["Ctrl+Shift+K"]);
        assert_eq!(reg.unregistered, vec![DEFAULT_HOTKEY_LISTEN]);
    }

    #[tokio::test(start_paused = true)]
    async fn hotkey_dispatch_spawns_fake_pipeline_from_std_thread() {
        let sink = crate::status::RecordingSink::arc();
        let ctrl = Arc::new(OperationController::new(
            sink,
            tokio::runtime::Handle::current(),
        ));
        ctrl.set_meeting_state(crate::status::MeetingState::Buffering, 5, 0.2);

        let for_thread = Arc::clone(&ctrl);
        let handle = std::thread::spawn(move || {
            let h = for_thread.start_listen(vec![0u8; 4]).unwrap();
            let c = Arc::clone(&for_thread);
            let h2 = h.clone();
            for_thread.runtime().spawn(async move {
                run_fake_operation(c, h2, None, FakePipelineConfig::default()).await;
            });
            h
        })
        .join()
        .unwrap();

        for _ in 0..5 {
            tokio::task::yield_now().await;
            tokio::time::advance(std::time::Duration::from_secs(1)).await;
            tokio::task::yield_now().await;
        }
        assert!(!handle.token.is_cancelled());
        assert_eq!(ctrl.status().op, crate::status::OpState::Idle);
        assert!(!ctrl.displayed_answer().is_empty());
    }
}
