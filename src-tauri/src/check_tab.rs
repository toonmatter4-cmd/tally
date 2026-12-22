//! Pre-meeting Check backend (`Settings -> Check`, spec section 13).
//!
//! Safety rules:
//! - If Meeting mode was OFF before the check, it is turned OFF again afterwards (which stops
//!   capture and wipes the real ring buffer).
//! - The speech-to-text check sends a generated 1-second silent WAV only — never real audio.
//! - The screenshot check stays strictly in memory (never written to disk).
//! - Never logs API keys, screenshots, audio bytes, or answer text.

use crate::audio::loopback::AudioControl;
use crate::audio::wav::{encode_wav_pcm16_mono, TARGET_SAMPLE_RATE};
use crate::capabilities::TaskKind;
use crate::capture;
use crate::diag::{lock, Shared};
use crate::hotkeys::{validate_binding, HotkeyAction};
use crate::models_ui::ModelsRuntimeState;
use crate::providers::{CallContext, Capability, ChatRequest, ProviderId};
use crate::settings_store::SettingsState;
use crate::KeyRuntimeState;
use serde::Serialize;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::time::Instant as TokioInstant;
use tokio_util::sync::CancellationToken;

const CHECK_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckItem {
    pub id: String,
    pub label: String,
    /// `"pass"`, `"warn"`, `"fail"`, or `"skip"`.
    pub status: String,
    pub detail: String,
    pub fix_hint: String,
}

impl CheckItem {
    fn new(
        id: &str,
        label: &str,
        status: &str,
        detail: impl Into<String>,
        fix_hint: impl Into<String>,
    ) -> Self {
        Self {
            id: id.to_string(),
            label: label.to_string(),
            status: status.to_string(),
            detail: detail.into(),
            fix_hint: fix_hint.into(),
        }
    }
}

/// Pure helper: builds a 1-second silent 16 kHz mono WAV strictly in memory for the STT probe.
pub fn silent_wav_one_second() -> Vec<u8> {
    let silence = vec![0i16; TARGET_SAMPLE_RATE as usize];
    encode_wav_pcm16_mono(&silence, TARGET_SAMPLE_RATE)
}

/// Pure helper: evaluates overlay protection and non-focus state from diagnostics.
pub fn evaluate_overlay_diag(protected: bool, affinity: u32, no_activate: bool) -> CheckItem {
    if protected && affinity == 17 && no_activate {
        CheckItem::new(
            "overlay",
            "Overlay protection & non-focus mode",
            "pass",
            "Capture protection active (affinity 17) and non-focus mode enabled.",
            "",
        )
    } else {
        CheckItem::new(
            "overlay",
            "Overlay protection & non-focus mode",
            "fail",
            format!("protected={protected}, affinity={affinity}, no_activate={no_activate}."),
            "Restart tally and verify you are on Windows 11 with DWM enabled.",
        )
    }
}

/// Pure helper: evaluates the supervised click-through hit-test loop.
pub fn evaluate_hit_test_diag(running: bool, last_error: &str) -> CheckItem {
    if running && last_error.is_empty() {
        CheckItem::new(
            "hit_test",
            "Click-through hit-test loop",
            "pass",
            "Running normally.",
            "",
        )
    } else {
        let why = if !running {
            "Loop is not running.".to_string()
        } else {
            format!("Last error: {last_error}")
        };
        CheckItem::new(
            "hit_test",
            "Click-through hit-test loop",
            "fail",
            why,
            "Hide and show the overlay (Ctrl+Alt+H) or restart tally.",
        )
    }
}

/// Runs all 8 spec section 13 pre-meeting checks and returns their results.
pub async fn run_all_checks(
    shared: Arc<Shared>,
    audio_ctrl: Arc<AudioControl>,
    settings_state: Arc<SettingsState>,
    keys: Arc<KeyRuntimeState>,
    models_state: Arc<ModelsRuntimeState>,
) -> Vec<CheckItem> {
    let mut items = Vec::with_capacity(8);

    let (selected, hotkey_map) = {
        let s = lock(&settings_state.settings);
        (s.models.clone(), s.hotkey_map())
    };

    // 1. Key slots respond (via models list).
    let configured_slots: Vec<(u8, ProviderId, String, Option<String>)> = {
        let p = lock(&keys.pool);
        p.slots
            .values()
            .filter(|s| s.enabled && !s.api_key.trim().is_empty())
            .map(|s| (s.slot, s.provider, s.api_key.clone(), s.base_url.clone()))
            .collect()
    };
    let has_groq_key = configured_slots
        .iter()
        .any(|(_, p, _, _)| *p == ProviderId::Groq);
    let has_gemini_key = configured_slots
        .iter()
        .any(|(_, p, _, _)| *p == ProviderId::Gemini);
    let mut gemini_ok = false;
    let mut chat_slot: Option<(u8, ProviderId, String, Option<String>)> = None;
    let mut groq_stt_slot: Option<(u8, String, Option<String>)> = None;

    if configured_slots.is_empty() {
        items.push(CheckItem::new(
            "keys",
            "API key slots",
            "fail",
            "No enabled API keys configured.",
            "Open Settings → Keys and add a Groq key (or Gemini for See only).",
        ));
    } else {
        let mut details = Vec::new();
        let mut any_fail = false;
        let mut any_ok = false;
        for (slot, provider, api_key, base_url) in &configured_slots {
            let ctx = CallContext {
                api_key: api_key.clone(),
                base_url: base_url.clone(),
                timeout: CHECK_TIMEOUT,
                cancel: CancellationToken::new(),
            };
            let t0 = Instant::now();
            let res = match provider {
                ProviderId::Groq => keys.groq.list_models(&ctx).await,
                ProviderId::Gemini => keys.gemini.list_models(&ctx).await,
            };
            let ms = t0.elapsed().as_millis();
            match res {
                Ok(_) => {
                    any_ok = true;
                    if *provider == ProviderId::Gemini {
                        gemini_ok = true;
                    }
                    if *provider == ProviderId::Groq && groq_stt_slot.is_none() {
                        groq_stt_slot = Some((*slot, api_key.clone(), base_url.clone()));
                    }
                    if chat_slot.is_none() || *provider == ProviderId::Groq {
                        chat_slot = Some((*slot, *provider, api_key.clone(), base_url.clone()));
                    }
                    details.push(format!(
                        "Slot {slot} ({}): OK ({ms} ms)",
                        provider.display_name()
                    ));
                }
                Err(_) => {
                    any_fail = true;
                    details.push(format!(
                        "Slot {slot} ({}): failed ({ms} ms)",
                        provider.display_name()
                    ));
                }
            }
        }
        let (status, fix) = if !has_groq_key && any_ok {
            details.push("Listen unavailable: needs a Groq key.".to_string());
            (
                "warn",
                "Add a Groq key in Settings → Keys to enable Listen and web search.",
            )
        } else if any_fail && any_ok {
            ("warn", "Check the failing slot in Settings → Keys.")
        } else if any_ok {
            ("pass", "")
        } else {
            (
                "fail",
                "Check your API keys and network connection in Settings → Keys.",
            )
        };
        items.push(CheckItem::new(
            "keys",
            "API key slots",
            status,
            details.join(" · "),
            fix,
        ));
    }

    // 2. Hotkeys valid & present.
    let mut bad_hotkeys = 0usize;
    for action in HotkeyAction::ALL {
        match hotkey_map.get(&action) {
            Some(combo) if validate_binding(action, combo, &hotkey_map).is_ok() => {}
            _ => bad_hotkeys += 1,
        }
    }
    if bad_hotkeys == 0 {
        items.push(CheckItem::new(
            "hotkeys",
            "Global hotkeys",
            "pass",
            format!(
                "All {} hotkeys configured without conflicts.",
                HotkeyAction::ALL.len()
            ),
            "",
        ));
    } else {
        items.push(CheckItem::new(
            "hotkeys",
            "Global hotkeys",
            "fail",
            format!("{bad_hotkeys} missing or conflicting hotkey(s)."),
            "Open Settings → Hotkeys and reset or change any conflicting shortcut.",
        ));
    }

    // 3. Meeting mode & audio capture (restore original state if it was OFF).
    let was_enabled = audio_ctrl.is_enabled();
    if !was_enabled {
        audio_ctrl.set_enabled(true);
    }
    tokio::time::sleep(Duration::from_millis(450)).await;
    let audio_diag = lock(&shared.audio).clone();
    if !was_enabled {
        // Rule 2: turn Meeting mode back OFF and wipe the buffer.
        audio_ctrl.set_enabled(false);
    }
    if audio_diag.last_error.is_empty() && audio_diag.state != "error" {
        let note = if was_enabled {
            format!(
                "Capture active ({}, level {}%). Play any sound to confirm the meter moves.",
                audio_diag.device_name,
                (audio_diag.level.clamp(0.0, 1.0) * 100.0).round() as u32
            )
        } else {
            format!(
                "Capture started cleanly ({}) and was turned back OFF after the check.",
                if audio_diag.device_name.is_empty() {
                    "default output"
                } else {
                    audio_diag.device_name.as_str()
                }
            )
        };
        items.push(CheckItem::new(
            "audio",
            "Meeting mode & audio capture",
            "pass",
            note,
            "",
        ));
    } else {
        items.push(CheckItem::new(
            "audio",
            "Meeting mode & audio capture",
            "fail",
            format!(
                "Audio state: {} ({})",
                audio_diag.state, audio_diag.last_error
            ),
            "Check your Windows default playback device and restart tally.",
        ));
    }

    // 4. Test screenshot of cursor's monitor (in-memory only).
    match capture::capture_cursor_monitor() {
        Ok(shot) => {
            let kb = shot.jpeg_bytes.len().div_ceil(1024);
            items.push(CheckItem::new(
                "capture",
                "Screen capture (See)",
                "pass",
                format!(
                    "Captured {}×{} ({kb} KB in memory, not saved).",
                    shot.width, shot.height
                ),
                "",
            ));
        }
        Err(err) => {
            items.push(CheckItem::new(
                "capture",
                "Screen capture (See)",
                "fail",
                format!("{err:?}"),
                "Ensure your cursor is on an active display and try again.",
            ));
        }
    }

    // 5. Overlay protection & non-focus mode.
    let ov = lock(&shared.overlay).clone();
    items.push(evaluate_overlay_diag(
        ov.protected,
        ov.affinity,
        ov.no_activate,
    ));

    // 6. Click-through hit-test loop.
    let ht = lock(&shared.hit).clone();
    items.push(evaluate_hit_test_diag(ht.running, &ht.last_error));

    // 7. Chat & STT round trip (STT uses generated 1s silent WAV, Groq only).
    let mut rt_parts = Vec::new();
    let mut rt_status = "pass";
    let mut rt_fix = "";
    if let Some((slot, provider, api_key, base_url)) = chat_slot {
        let model = match provider {
            ProviderId::Groq => selected.chat_groq.clone(),
            ProviderId::Gemini => selected.gemini_fallback.clone().unwrap_or_default(),
        };
        if !model.is_empty() {
            let ctx = CallContext {
                api_key,
                base_url,
                timeout: CHECK_TIMEOUT,
                cancel: CancellationToken::new(),
            };
            let req = ChatRequest {
                model: model.clone(),
                system_prompt: None,
                user_text: "Reply with OK.".to_string(),
                image: None,
                stream: false,
                enable_browser_search: false,
            };
            let t0 = Instant::now();
            let res = match provider {
                ProviderId::Groq => keys.groq.chat(&ctx, &req).await,
                ProviderId::Gemini => keys.gemini.chat(&ctx, &req).await,
            };
            let ms = t0.elapsed().as_millis();
            match res {
                Ok(_) => rt_parts.push(format!(
                    "Chat (slot {slot}, {}): OK ({ms} ms)",
                    provider.display_name()
                )),
                Err(_) => {
                    rt_status = "fail";
                    rt_fix = "Check your key, model selection, and network connection.";
                    rt_parts.push(format!(
                        "Chat (slot {slot}, {}): failed ({ms} ms)",
                        provider.display_name()
                    ));
                }
            }
        } else {
            rt_status = "warn";
            rt_fix = "Pick a Gemini model in Settings → Models.";
            rt_parts.push("Chat: no model selected for Gemini fallback.".to_string());
        }
    } else {
        rt_status = "skip";
        rt_fix = "Add a working API key in Settings → Keys.";
        rt_parts.push("Chat not tested: no working key.".to_string());
    }

    if let Some((slot, api_key, base_url)) = groq_stt_slot {
        let ctx = CallContext {
            api_key,
            base_url,
            timeout: CHECK_TIMEOUT,
            cancel: CancellationToken::new(),
        };
        let wav = silent_wav_one_second();
        let t0 = Instant::now();
        let res = keys.groq.transcribe(&ctx, &selected.stt_groq, wav).await;
        let ms = t0.elapsed().as_millis();
        match res {
            Ok(_) => rt_parts.push(format!(
                "Transcription (slot {slot}, silent clip): OK ({ms} ms)"
            )),
            Err(_) => {
                if rt_status == "pass" {
                    rt_status = "warn";
                    rt_fix = "Check your Groq STT model in Settings → Models.";
                }
                rt_parts.push(format!("Transcription (slot {slot}): failed ({ms} ms)"));
            }
        }
    } else {
        rt_parts.push("Transcription not tested: no Groq key.".to_string());
        if rt_status == "pass" {
            rt_status = "warn";
            rt_fix = "Add a Groq key in Settings → Keys to enable Listen.";
        }
    }
    items.push(CheckItem::new(
        "round_trip",
        "Chat & transcription round trip",
        rt_status,
        rt_parts.join(" · "),
        rt_fix,
    ));

    // 8. Selected models & capabilities.
    let mut model_notes = Vec::new();
    let mut model_status = "pass";
    {
        let reg = lock(&models_state.registry);
        let check_one =
            |label: &str, provider: ProviderId, model: &str, task: TaskKind| -> String {
                let cap = match task {
                    TaskKind::Chat => Capability::Chat,
                    TaskKind::Vision => Capability::Vision,
                    TaskKind::Stt => Capability::Stt,
                    TaskKind::WebSearch => Capability::BrowserSearch,
                };
                let state = reg.get(provider, model, cap);
                format!("{label} ({model}): {state:?}")
            };
        model_notes.push(check_one(
            "Chat",
            ProviderId::Groq,
            &selected.chat_groq,
            TaskKind::Chat,
        ));
        if let Some(ref v) = selected.vision_groq {
            model_notes.push(check_one("Vision", ProviderId::Groq, v, TaskKind::Vision));
        } else {
            model_status = "warn";
            model_notes.push("Vision: not selected".to_string());
        }
        model_notes.push(check_one(
            "STT",
            ProviderId::Groq,
            &selected.stt_groq,
            TaskKind::Stt,
        ));
        model_notes.push(check_one(
            "Web",
            ProviderId::Groq,
            &selected.web_groq,
            TaskKind::WebSearch,
        ));
        if has_gemini_key {
            model_notes.push(if gemini_ok {
                "Gemini key: OK".to_string()
            } else {
                model_status = "warn";
                "Gemini key: failed".to_string()
            });
        }
    }
    let _ = (BTreeMap::<ProviderId, String>::new(), TokioInstant::now());
    items.push(CheckItem::new(
        "models",
        "Selected models & capabilities",
        model_status,
        model_notes.join(" · "),
        if model_status == "pass" {
            ""
        } else {
            "Open Settings → Models and click Test on any untested model."
        },
    ));

    tracing::info!(
        action = "pre_meeting_check",
        count = items.len(),
        "pre-meeting check completed"
    );
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silent_wav_is_valid_one_second_16khz_mono() {
        let wav = silent_wav_one_second();
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        // 44-byte header + 16,000 samples * 2 bytes = 32,044 bytes.
        assert_eq!(wav.len(), 44 + 16_000 * 2);
    }

    #[test]
    fn overlay_and_hit_test_evaluators_pass_and_fail_cleanly() {
        assert_eq!(evaluate_overlay_diag(true, 17, true).status, "pass");
        assert_eq!(evaluate_overlay_diag(false, 0, true).status, "fail");
        assert_eq!(evaluate_hit_test_diag(true, "").status, "pass");
        assert_eq!(evaluate_hit_test_diag(false, "").status, "fail");
        assert_eq!(evaluate_hit_test_diag(true, "panic").status, "fail");
    }
}
