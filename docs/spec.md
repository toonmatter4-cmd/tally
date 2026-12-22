# tally: Build Spec (Tauri + Rust)

A private on-screen copilot for online meetings (Windows). I turn on **Meeting mode**, which keeps the last 45 seconds of the audio playing on my computer (normally the meeting) in memory. When someone asks me something, I press **Listen** and it answers from what was just said or played. Or I press **See** and it answers from my screen. Answers appear as short bullets on a small transparent overlay that is hidden from screen shares and never gets in the way of what I'm presenting. Groq is the primary AI provider (transcription, web search, and the default text and vision models); Gemini and other supported providers are optional fallbacks.

Name: **tally** (final). Use it for `productName`, the bundle identifier, window titles, `Cargo.toml`, `package.json`, the installer file name and the process name in Task Manager.

Public, free-to-use project. **Fresh rewrite**, licensed **MIT**.

---

## 0. How the agent should work

1. **Study the references first, read-only** (section 1). Write me a short map (max one page per repo) before any application code.
2. **Code reuse rules.**
   - **cue (GPL-3.0): never copy code.** It would force this project to become GPL.
   - **OpenCluely (permissive; its README says MIT, GitHub's sidebar says Apache-2.0):** you may adapt small pieces (for example Windows window flags or loopback setup) **only after reading its `LICENSE` file**, keeping any required copyright notice, and listing what you adapted in `THIRD_PARTY_NOTICES.md`. Prefer re-implementing from understanding. Never drag in its extra features (section 1).
3. **Do not add features that are not in this spec.** If you think something is missing, ask me.
4. **Propose a plan and wait for my OK** before writing application code.
5. Build in the phases in section 14. Finish and test each phase before the next. Small commits with clear messages.
6. **Stack rules:**
   - Tauri v2, Rust core, **frontend in plain HTML/CSS/JS with no framework and no bundler** (point `build.frontendDist` at the static folder; use `app.withGlobalTauri: true` so the JS uses `window.__TAURI__`).
   - **Groq is the primary AI provider; Gemini (and other supported providers) are optional fallbacks**, each behind its own provider adapter (section 9). All network calls happen in Rust; the webview makes no network requests.
   - No whisper.cpp, so LLVM and CMake are **not** needed.
   - Ask me before adding any heavy dependency or native library.
7. **Toolchain:** a Windows machine needs Node 22+, Rust stable (`x86_64-pc-windows-msvc`) and Visual Studio 2022 Build Tools (Desktop development with C++, Windows 10/11 SDK). Phase 0 starts with a `scripts/check-env.ps1` that reports what is missing. **Ask me before installing anything large** (the Visual Studio Build Tools are several GB). I do not know whether Rust is installed, so run the check first. **If the toolchain cannot be made to work with reasonable effort, or a Phase 0 spike (section 14) proves impossible on Tauri, stop, report the exact failure, and wait for my decision.** The Electron fallback spec (`docs/spec-electron-fallback.md`) describes the same behavior on Electron, but never switch to it, or change architecture in any other way, without my approval. Do not spend hours fighting the toolchain.
8. **Rust quality rules:** `cargo fmt` and `cargo clippy -D warnings` clean; no `unwrap()`/`expect()` outside tests and startup; errors are typed (`thiserror`) and converted into the one-line messages in section 10. **A panic or error in a background task must never fail silently**: supervise the audio task and the hit-test loop, surface the failure in the status object, and restart them.
9. **Write tests as you go** (section 12). A feature is not done until its tests pass.
10. If something in this spec is wrong or impossible, say so and propose an alternative instead of silently working around it.
11. **Model IDs go stale.** Before using, hardcoding or proposing any model ID (including the ones in this spec), check it against the provider's current documentation and live models list. The IDs here were last verified on 2026-12-16 and are starting points, not guarantees. Never use a model ID from memory.

---

## 1. References: what to take from each

### Main reference: OpenCluely V2 (https://github.com/TechyCSR/OpenCluely)
Same stack as ours (Tauri v2, Rust core, Svelte UI), Windows. Read `src-tauri/` (windowing, stealth flags, capture, audio, hotkeys, settings) and `src/` (UI). Take its **product behavior and its working Windows techniques**; build only our features.

| Take this idea from OpenCluely | Notes for our build |
|---|---|
| Hidden from capture (`WDA_EXCLUDEFROMCAPTURE`) | Tauri `contentProtected` / `set_content_protected(true)` on **every** window |
| Non-focus mode (`WS_EX_NOACTIVATE`): never steals keyboard focus, so browsers do not fire tab-switch/blur alerts | `focusable: false` if available in the Tauri version used, otherwise set `WS_EX_NOACTIVATE` (and `WS_EX_TOOLWINDOW`, to stay out of Alt+Tab) with the `windows` crate |
| Floating toolbar + answer box with a draggable pill | Single overlay window: pill, status area, answer area |
| Panic Clear hotkey | **Panic** hotkey (section 3) |
| Onboarding that verifies invisibility and tests the provider | First-run wizard (section 13) |
| Live filtered logs (ALL / ERROR / WARN / INFO) in Preferences | **Logs** tab (section 13) |
| Plain-English (i) tooltips + one-click Reset Defaults | Same, every Settings tab |
| Multiple AI providers with failover | Provider adapters, capability registry and key pool (section 9). We ship Groq and Gemini adapters only |
| API keys in Windows Credential Manager | `keyring` crate (no plaintext fallback) |
| Act on the monitor under the cursor | See captures the cursor's screen (section 6) |
| `SHA256SUMS.txt` with releases, NSIS installer, SmartScreen note | Our release workflow (section 14) |
| Frontend + Rust tests and linters in CI | Section 12 |
| Dual capture mic + speaker, offline Whisper, Silero VAD, region snip, OCR, code sidebar, auto-typing, saved chats, file drop, its other AI providers | **Out of scope.** Do not build or import them |

### Secondary reference: cue (https://github.com/Blueturboguy07/cue)
Electron, GPL-3.0. Read for ideas only (how it hides the window, hotkeys, loopback). Do not copy code. Do not take its publik gateway, local whisper.cpp, meeting memory, résumé or multi-provider matrix.

### What I do not like in either (do better)
- It is unclear whether the app is listening, seeing or answering.
- The click-through mode can lock me out: see section 3, "Click-through rule".
- Things silently not answering during a meeting: see sections 3, 5 and 10.

---

## 2. Decisions already made

| Topic | Decision |
|---|---|
| Platform | Windows 11 x64 only (every user is on Windows 11) |
| Usage | About two 1-hour meetings per month. Groq free-tier limits are not a concern, so keep rate-limit handling simple and do not over-engineer it |
| Fallback | If the Rust/Tauri toolchain or a Phase 0 spike fails, report it to me; the Electron fallback spec (`docs/spec-electron-fallback.md`) is used only if I approve |
| Framework | Tauri v2, Rust core, plain HTML/CSS/JS frontend |
| Approach | Fresh rewrite. OpenCluely is the main reference |
| License | MIT. Public GitHub repo, free for everyone |
| Language | English only. Whisper `language` is fixed to `en`; answers are in English |
| Meeting apps | Zoom and Google Meet, on laptop speakers (no Bluetooth) |
| Listening source | **All system playback audio** via WASAPI loopback of the default output device: meeting voices, notification sounds, music, browser audio and any other output. All of it is accepted. The microphone is never directly captured |
| Listen behavior | **Rolling buffer, 45 s** (setting). One press answers from the buffer. No silence auto-stop |
| Seeing | Screenshot of the **screen the mouse cursor is on**, only when See is pressed |
| Key behavior | Separate keys. Listen answers alone; See answers alone |
| Request reliability | Every operation has an ID, a cancellation token and a 90 s overall deadline; results from cancelled or older operations are dropped; Retry cancels the running operation and starts a new one (section 4) |
| Model choice | Defaults per task. The Models tab lets me override a task's model (only models with the needed capabilities are offered). No Fast/Smart quality setting in v1 |
| AI providers | **Groq is primary** (transcription, web search, default text and vision). **Gemini and other supported providers are optional fallbacks** (v1: Gemini for chat and vision only). Provider-specific adapters, capability-based routing, key pool with failover. Each user brings their own key(s) |
| Data source | Public web only, via Groq's built-in `browser_search` tool on GPT-OSS (`openai/gpt-oss-20b` / `openai/gpt-oss-120b`). No RAG, no offline data |
| Output | Short bullets, controlled by editable instruction profiles |
| Overlay | Transparent, small, never steals focus, automatic click-through (no toggle), hidden from screen share |
| Hotkeys | All customizable in Settings with a "press the keys" capture box |
| Distribution | GitHub Releases: unsigned NSIS installer built by GitHub Actions, plus `SHA256SUMS.txt` |
| Updates | Notify only (checks the latest GitHub release, shows a one-line "Update available" link). No silent auto-update in v1 |

---

## 3. User-facing behavior

### Hotkeys (defaults; all editable in Settings)

| Action | Default | Behavior |
|---|---|---|
| **Meeting mode** on/off | `Ctrl+Alt+M` | On: starts capturing system playback audio into the in-memory rolling buffer. Off: stops capture and wipes the buffer |
| **Listen** | `Ctrl+Alt+L` | Takes a snapshot of the buffer (up to the last 45 s), transcribes, answers. If Meeting mode is off: "Turn on Meeting mode first (Ctrl+Alt+M)" |
| **See** | `Ctrl+Alt+S` | Screenshot of the cursor's screen, vision model, streams the answer |
| **Retry last** | `Ctrl+Alt+R` | **Cancels any running operation** and starts a **new** one (new operation ID) from the last input (audio snapshot, transcript or screenshot). "Nothing to retry." if nothing is stored (for example after Panic) |
| Cancel | `Ctrl+Alt+X` | Aborts the in-flight request. Does not stop Meeting mode |
| **Panic** | `Ctrl+Alt+Z` | Instantly clears the displayed answer, hides the overlay, cancels any active operation, stops Meeting mode, and wipes the audio buffer and everything stored from the last operation (answer, transcript, screenshot). The app keeps running |
| Show / hide overlay | `Ctrl+Alt+H` | Toggles the panel. Meeting mode keeps running while hidden |
| Next profile | `Ctrl+Alt+P` | Cycles instruction profiles |
| Open Settings | `Ctrl+Alt+,` | Opens/closes the Settings window |
| Quit | `Ctrl+Alt+Q` | Exits the app |

Use `tauri-plugin-global-shortcut`. **Hotkey settings UI:** each action has a box. Click it, press the combo, it records it. It must:
- reject duplicates inside the app,
- require at least one modifier,
- try to register immediately and, if Windows refuses (another app owns it), show "Taken by another app, pick a different combo" and keep the old one,
- have a "Reset to default" button.

No hold-to-talk is needed. Ctrl+Alt combos act as AltGr on some keyboard layouts; the capture UI lets me pick another combo.

### Overlay: show exactly what the app is doing

My biggest complaint about existing tools is that I cannot tell whether the app is listening, seeing or answering. Treat this as a core feature.

Two **status layers**:

**Meeting mode (always visible while the app runs):**
- `OFF` grey dot.
- `BUFFERING 31s` green dot, plus a thin live audio level bar and the seconds currently in the buffer. If the bar never moves while audio is playing, I know loopback is not hearing anything.
- `DEVICE LOST` amber dot. Audio device changed or stream ended; the app is trying to reconnect (section 5).

**Current operation (replaces the answer area while active):**
`Heard your hotkey` (instant) -> `Capturing audio` / `Looking at screen` -> `Transcribing` -> `Searching the web` (only when used) -> `Thinking` -> answer streams in -> done. Each state has its own text and colour.

Hard rules:
- **Every hotkey gives visible feedback within 100 ms**, before any network or slow work starts (emit the status first, then do the work).
- Every operation has step timeouts and a 90 s overall deadline (section 10). Nothing hangs silently. It ends in an answer or a one-line error.
- A **Heard** line shows what Whisper transcribed (muted, collapsible), so I can catch mishearings before I repeat an answer aloud.
- A small status line shows `Key 2/3 · Groq · OK` and the last latency (for example `1.8s`).
- The last answer stays visible until the next action, until I hide the panel, or until Panic.
- An answer, error or status from a cancelled or older operation is never shown (operation IDs, section 4).
- Errors are one plain line plus what to do. Never stack traces.
- **The overlay is only a view.** Rust owns all state (`status.rs`) and emits it to the frontend as events. The UI cannot disagree with reality.

### Overlay look and behavior ("must not disturb the screen I share")

- Frameless (`decorations: false`), transparent, no shadow, always-on-top, `skipTaskbar`, content protected.
- **Never steals focus** (non-focus mode, section 1). If it grabbed focus, a slideshow, Zoom or Meet could lose keyboard focus, and browsers could fire blur/tab-switch events. Tested in section 15.
- Fixed-size transparent window (about 420 x 600 px) so content never resizes the window and flickers; the empty area is click-through (see below). Anchored near the top-right by default, draggable by the pill (`data-tauri-drag-region`). Position is remembered. Optional setting "Follow the cursor's screen" (default off).
- Default look: dark glass, adjustable opacity (default 70 %), text with a subtle shadow so it stays readable over any background. Settings for font size (default 16 px; I read while talking) and opacity.
- No sounds, no notifications, no taskbar entry, no Alt+Tab entry. **System tray icon is not enabled** (it would be visible if I share my whole desktop). Quit with the hotkey; the process name in Task Manager is the app name.
- **The Settings window and the first-run wizard are also content protected**, so opening them during a share does not expose them.

### Click-through rule (fixes a known bug in other tools)

There is **no user-facing click-through toggle or hotkey.** It is automatic.

- Interactive elements are **only** the pill/drag handle (always, including its buttons) and a narrow vertical scrollbar strip on the answer card when the answer overflows the card height. The rest of the answer card, including its text, and everything else are click-through so you can click, drag and scroll whatever is behind the overlay.
- The frontend reports the on-screen rectangles of interactive elements to Rust (`set_interactive_rects`), on load and whenever layout changes (`ResizeObserver`), in physical pixels (apply the window scale factor).
- Rust runs a lightweight **hit-test loop** (about every 16 to 33 ms, only while the overlay is visible): read the cursor position, test it against the rectangles, and call `set_ignore_cursor_events(true)` when outside and `false` when inside. Keep the geometry check as a **pure function** so it is unit-testable.
- *Why this design:* as far as I know, Tauri's `set_ignore_cursor_events` has no equivalent of Electron's "forward mouse-move events", so the page cannot detect hover while the window ignores the mouse. Check how OpenCluely handles this and use the best working approach; if you find a cleaner one (for example handling `WM_NCHITTEST` so non-interactive areas return transparent), propose it.
- **The pill is always interactive**, so I can never get locked out.
- While the mouse button is held down after starting on an interactive element (dragging the pill or dragging the scrollbar thumb), do not flip back to click-through until release.
- **Fail-safe:** if the loop errors, stops, or the rectangle list is empty, set `ignore_cursor_events(false)` (the overlay becomes clickable). Never fail into a stuck click-through state. The loop is supervised and restarted if it dies.
- Nothing about this is persisted. On every show/hide, wake from sleep, and app start, the overlay resets to this default behavior.
- Why there is no toggle: when a window ignores the mouse, any on-screen button to undo that cannot be clicked. That is how a manual toggle locks the user out.

---

## 4. Architecture

```
tally/
  package.json              // only @tauri-apps/cli + scripts
  frontend/                 // plain HTML/CSS/JS (frontendDist), no bundler
    overlay.html / overlay.js / overlay.css
    settings.html / settings.js / settings.css
    wizard.html / wizard.js / wizard.css
    shared/                 // tauri-bridge.js, tooltips, status rendering
  src-tauri/
    tauri.conf.json         // strict CSP, windows, withGlobalTauri
    capabilities/           // least-privilege permissions per window
    Cargo.toml
    src/
      main.rs / lib.rs      // bootstrap only
      defaults.rs           // model IDs per task, timeouts and the 90 s deadline, buffer length, default hotkeys
      overlay.rs            // window creation, flags, content protection, non-focus
      hit_test.rs           // click-through loop + pure geometry function
      hotkeys.rs            // registration, validation, conflicts, re-register on resume
      capture_screen.rs     // cursor monitor, capture, downscale, JPEG
      audio/
        loopback.rs         // WASAPI loopback capture task + device watching
        ring_buffer.rs      // 16 kHz mono i16 ring buffer
        resample.rs         // downmix + resample to 16 kHz
        trim.rs             // energy-based silence trim
        wav.rs              // in-memory WAV encoder
        level.rs            // smoothed RMS for the level bar
      operation.rs          // operation controller: IDs, epoch, cancellation tokens, 90 s deadline
      pipeline.rs           // listen flow + see flow, run as operations
      panic.rs              // wipe-everything routine
      status.rs             // single source of truth, emitted to the UI
      providers/
        mod.rs              // ProviderAdapter trait + shared request/response types
        groq.rs             // stt, chat, vision, browser_search, streaming, models list
        gemini.rs           // chat + vision, streaming, models list
        sse.rs              // stream parsing helpers
      capabilities.rs       // capability registry + probes (chat, vision, stt, browser_search, streaming)
      key_pool.rs           // slots, provider priority, health, failover (uses capabilities.rs)
      prompt_builder.rs     // profile -> system prompt
      settings_store.rs     // settings.json + keyring for keys
      sources.rs            // parse web sources from browser-search responses
      diagnostics.rs        // pre-meeting check
      update_check.rs       // latest GitHub release check (notify only)
      log.rs                // tracing, rolling file, in-memory ring for Logs tab
    tests/                  // integration tests + fake Groq-style and Gemini-style servers
  scripts/check-env.ps1
  .github/workflows/ci.yml, release.yml
  docs/spec.md  LICENSE  README.md  THIRD_PARTY_NOTICES.md
```

**Suggested crates** (agent verifies current versions and licences, and may substitute): `tauri` v2, `tauri-plugin-global-shortcut`, `tokio`, `tokio-util`, `reqwest` (rustls, stream, multipart, json), `futures-util`, `serde`/`serde_json`, `thiserror`, `wasapi` (first choice for loopback capture; `cpal` only if `wasapi` proves unsuitable in Phase 0), `rubato` (or a simple resampler), `image`, `base64`, `xcap` (monitor capture), `keyring`, `tracing` + `tracing-subscriber` + `tracing-appender`, `windows` (window styles). Use rustls so there is no OpenSSL dependency.

**Security:** `tauri.conf.json` sets a strict CSP (`default-src 'self'`, no remote hosts) because the webview never makes network calls; each window gets only the permissions it needs in `capabilities/`. API keys are never sent to the frontend after being saved (the UI only sees "set / not set" and a masked tail).

### State model

Two independent machines, owned by Rust, emitted through `status.rs`:

- **Meeting mode:** `off -> starting -> buffering -> device_lost -> buffering` (or `off`).
- **Operation:** `idle -> capturing -> transcribing -> searching? -> thinking -> streaming -> idle` (or `error` / `cancelled`).

Only one operation at a time, managed by the operation controller (see "Operations, IDs and cancellation" below).

Status object emitted to the overlay (one shape, one event channel):

```json
{
  "meeting": "buffering",
  "bufferSec": 31,
  "level": 0.42,
  "opId": 17,
  "op": "thinking",
  "opSince": 1730000000000,
  "profile": "Default",
  "key": { "slot": 2, "total": 3, "provider": "groq", "health": "ok" },
  "lastLatencyMs": 1800,
  "message": null
}
```

The audio level may be sent as a separate, lighter event (about 10 per second) to avoid flooding the main status channel.

### Operations, IDs and cancellation (request reliability)

Every Listen, See and Retry creates an **operation**. One **operation controller** owns all operation state and serializes every command (start, cancel, retry, panic), so two hotkeys can never change state at the same time.

- **Operation ID and epoch:** each operation gets a new, increasing `opId`. The controller keeps `currentOp`. A global **epoch** counter is bumped by Panic.
- **Everything is tagged.** Every status update, text delta, source list, error and "answer complete" event carries its `opId`. Before **every** emit, and after **every** await (capture, transcription, each provider call, each stream chunk, retry, failover, web escalation), the code checks that the operation is still current (`opId == currentOp` and the epoch matches). If not, the result is dropped silently (logged as "dropped stale result", IDs only, never content) and its buffers are released. The overlay also ignores any event whose `opId` is not the current one.
- **Cancellation:** each operation owns a cancellation token (tokio `CancellationToken`) that is passed to every HTTP request, stream read and backoff sleep. Cancel, Panic, the 90 s deadline (section 10) and Quit all fire it. Cancel returns the state to `idle` immediately; any late result from the cancelled operation is dropped by the checks above, so it can never overwrite a newer answer.
- **One operation at a time.** A Listen or See press while an operation is active is ignored with "Busy, Ctrl+Alt+X to cancel". **Retry is different: it cancels the running operation and starts a fresh one.**
- **Last input.** The controller owns the newest input in memory (operations only borrow it): `LastInput { inputId, kind, data }`, where the kind is the audio snapshot (taken when a Listen starts, upgraded to the transcript as soon as transcription finishes) or the screenshot bytes (taken when a See starts). **A new Listen or See operation replaces the stored last input** with its own (new `inputId`). **Retry never replaces or erases it:** a Retry operation gets a new `opId` but keeps using the same stored input (same `inputId`), so retrying twice, or retrying after an error, always starts from the same snapshot. Cancelling or finishing an operation never frees the input, because it belongs to the controller, not to the operation. Only a newer Listen or See, and Panic, remove it. Writes to it (for example the audio-to-transcript upgrade) are allowed only from the current operation, and only if its `inputId` still matches the stored one.
- **Retry Last** runs as one atomic step in the controller: (1) if an operation is running, fire its cancellation token and mark it cancelled; (2) create a new operation with a new `opId`, a new token and a new 90 s deadline, referencing the stored last input (same `inputId`; Retry never creates, replaces or clears the stored input); (3) make it `currentOp`; (4) emit the new status. The new operation starts from the last input (Listen: from the transcript if there is one, otherwise it re-transcribes the audio snapshot; See: it re-sends the screenshot). If nothing is stored (first run, or after Panic): "Nothing to retry." A cancellation caused by Retry, Cancel or Panic never shows an error message.
- **A cancelled or replaced operation can never change anything the user sees or that later operations use.** Every write to the displayed answer, Heard line, sources, status and last input is guarded by the same current-operation check as every emit. (Provider health facts such as "this key is cooling down" may still be recorded from a stale operation, because they are not user-visible and stay true.)
- **Panic** runs as one atomic step in the controller, in this order: (1) bump the epoch; (2) fire the current operation's token and clear `currentOp`; (3) **clear the displayed answer, Heard line, sources and any partly streamed text immediately** (the overlay receives a clear command and drops anything still in flight); (4) wipe the last input and last answer; (5) stop Meeting mode and wipe the audio buffer; (6) hide the overlay; (7) emit the new status. Operations started before Panic carry the old epoch, so nothing from them can ever be shown. A Listen, See or Retry pressed while Panic is running waits its turn and then behaves normally (for example "Turn on Meeting mode first", or "Nothing to retry.").
- **Snapshots:** Listen copies the audio buffer once, when the operation starts. Later changes to Meeting mode do not alter an operation already running (and Panic discards it).
- **Retries and failover inside an operation** (another key, another provider, escalation to web search) keep the same `opId` and share its deadline.

---

## 5. Audio capture and the 45-second rolling buffer (Windows loopback)

Audio never touches the disk and never leaves memory except the WAV sent to Groq for transcription when I press Listen. The buffer lives in **Rust**, so it keeps running when the overlay is hidden and does not depend on the webview being alive.

### Capturing
- A dedicated capture task opens a **WASAPI loopback** stream on the default **output** device. It captures **everything the system plays** through that device: Zoom or Google Meet audio, but equally notification sounds, music, browser audio and any other app. There is no per-application filtering. The app never opens an input device, so the **microphone is never directly captured** (my own voice is only present if some app plays it back through the speakers).
- **Crate choice:** evaluate the Rust `wasapi` crate first (event-driven shared-mode loopback on the default render device). Use `cpal` only if Phase 0 proves `wasapi` unsuitable, and tell me why before switching.
- Downmix to mono, resample to **16 kHz**, convert to i16, push into the **ring buffer** sized for the configured length (45 s x 16000 x 2 bytes is about 1.4 MB). Compute a smoothed RMS level about 10 times per second for the level bar.
- Because everything that plays is captured, unrelated audio (notification sounds, music, other tabs) can end up in the buffer and in a transcript. This is accepted and not filtered out; the answer step is told to ignore anything that is not a question or request (section 7).

### Listen snapshot
- On Listen, copy the ring buffer (oldest to newest), **trim leading and trailing silence** with a simple energy threshold (RMS per ~20 ms frame), encode a **16 kHz mono WAV in memory** (the 44-byte header is trivial; a crate is optional), and send it to Groq.
- If the trimmed audio has under about 0.7 s of speech: "Nothing heard recently." and no API call.
- Setting: buffer length (default 45 s, range 15 to 120 s). Listen uses everything in the buffer.

### Robustness (where the old tools failed me)
- Watch for stream errors and **default output device changes** (poll the default render device ID every ~2 s, or use device notifications if easy). On loss, set Meeting mode to `device_lost`, show it, and rebuild the stream with backoff (1 s, 2 s, 4 s, then every 5 s).
- **Sleep/wake:** detect a time jump (the wall clock advanced much more than the monotonic clock, for example over 10 s between two ticks of a 1 s timer) and treat it as a resume: rebuild the audio stream, re-register hotkeys, reset the overlay's click-through state.
- **Watchdog:** if Meeting mode is `buffering` but no samples arrived for 3 s, treat it as `device_lost`. (Loopback on some devices delivers no packets during pure silence; handle this correctly, for example by checking the stream is alive rather than requiring non-zero samples, and test it.)
- The level bar shows flat when nothing plays and moves whenever any audio plays. Long silence is normal, not an error.
- The capture task is supervised: if it dies for any reason, surface it as `device_lost` and restart it.

### Transcription
`POST https://api.groq.com/openai/v1/audio/transcriptions` (multipart, `file` as `audio/wav`), model `whisper-large-v3-turbo` by default, `whisper-large-v3` selectable, `language=en`, `response_format=json`, `temperature=0`. If the transcript is empty or only filler, show "Didn't catch anything." and do not call the chat model. Whisper can hallucinate phrases such as "Thanks for watching" on near-silence: filter transcripts matching a short known-hallucination list and treat them as empty. Music, effects and other non-speech audio can also produce junk text; the same filtering applies.

Transcription is served by Groq only in v1 (no speech-to-text fallback). Without a usable Groq key, Listen shows "Listen needs a Groq key. Add one in Settings." (section 10).

---

## 6. Screen capture

- Find the monitor under the cursor (cursor position -> monitor from point) and capture **that monitor only**, at full physical resolution, only when See is pressed.
- Resize **adaptively**; do not use a fixed width. Start by testing about **1920 to 2048 px on the longest edge** (never upscale: a 1080p screen stays 1920 x 1080) and encode as **JPEG, quality about 80**, then base64. Pick the size and quality so that chart labels and small UI text stay readable. If the encoded request is too large (stay well under the provider's limit, and under 4 MB to be safe), step down (2048, 1920, 1600, 1280) and re-encode. In Phase 3, test on a **1080p** display and a **4K** display (including 125 to 150 % scaling) with a dense chart and small text, and report the chosen defaults, image sizes in KB and first-token latency to me.
- Send the image in the format the selected provider's adapter expects (Groq: a base64 `image_url` content part; Gemini: its inline image data part). Check the provider's current docs for max image size and count. If rejected for size, re-encode smaller and retry once (inside the operation's deadline).
- Content-protected windows (overlay, Settings, wizard) are excluded from capture, so they do not appear in the screenshot. Test it.
- No screenshot is ever written to disk.

---

## 7. Answer pipelines

### Listen flow
1. Snapshot buffer, WAV, transcribe. Show the Heard line.
2. Build the system prompt from the active profile (section 11). User message: `This is audio that was just playing on my computer (usually a meeting): "<transcript>". If it contains a question or request, answer the most recent one. Ignore anything that is not a question or request.` (The transcript has no speaker labels and may include unrelated sound such as music or notification sounds.)
3. Route by the profile's `web.mode`:
   - `never`: the **normal text model** (the text task's selected model, see "Models and tasks") answers with no web tool.
   - `always`: **GPT-OSS with Groq's built-in `browser_search` tool** answers (the request requires the tool, as in Groq's examples).
   - `auto` (**default**): the **normal text model answers first**. Its prompt carries a **PRIORITY RULE** (section 11): if a correct answer needs current or real-time information it cannot reliably know (prices, news, "latest", "today", recent dates, scores, who currently holds a role), it must reply with exactly `NEEDS_WEB` and nothing else. This rule **overrides the normal "Not found." rule** in this first pass, so the model escalates instead of answering "Not found." to a current-information question. **Marker detection must be exact:**
     - Work on the **accumulated text**, never on single chunks, so a marker split across chunks (`NEEDS_` then `WEB`, or even `N` then `EEDS_WEB`) is recognized. Ignore leading whitespace and one leading bullet character (`-`, `*` or `•`) plus its space, because the profile format is bullets. Hidden reasoning text is never part of the check.
     - **Hold everything back; show nothing yet.** After each chunk, compare the accumulated text with `NEEDS_WEB`: (a) it starts with `NEEDS_WEB` followed by a character that is not a letter, digit or underscore, or the stream ends exactly after the marker: **recognized**, so discard it all and escalate; (b) it is a prefix of `NEEDS_WEB` (including the full marker with nothing after it yet): **keep holding**; (c) it differs from the marker at any character: **conclusively ruled out**, so release all buffered text at once and stream normally. Only (a) and (c) end the hold. There is no timer-based release, so a partial marker can never reach the overlay.
     - If the stream ends while the text is still only a prefix of the marker (for example the whole answer is `NEED`), it is ruled out and shown as a normal answer. A non-streamed response is checked the same way on its full text.
     - On recognition, switch the status to "Searching the web" and run the `always` path **in the same operation** (same `opId`, same deadline). The marker is never shown to the user. `auto` remains the default mode, but it is **unverified** until the Phase 5 evaluation (section 14) is approved by me.
   - If escalation to web search is needed but no browser-search-capable Groq key is usable (or the web path fails), re-ask the normal model **without** the `NEEDS_WEB` rule so it answers as well as it can, and tag the answer "no web". The first pass returned only the marker, so this second text pass is required, and it stays inside the same operation and deadline.
4. Stream the answer to the overlay (parse the stream in Rust and emit text deltas) when the registry says streaming works for the chosen model and mode; otherwise request it non-streamed and show it when it arrives. Extract sources (section 8).

### See flow
1. Screenshot of the cursor's monitor, then the vision model with the profile's system prompt plus: `This is my screen. Answer what is being asked or shown, following the rules.`
2. v1: vision only, no web. Tag the answer "from screen".
3. Optional (profile `see.webFollowUp: true`): the vision model first extracts the question or topic as plain text, then that text goes through the Listen routing above (the profile's `web.mode` applies). Show both "from screen" and "from web" tags.
4. If the Groq vision request fails after the key-pool rules (section 9), the same screenshot may go to a configured Gemini vision model, inside the same operation and deadline.

### Models and tasks (verified against Groq's docs on 2026-12-16; they change often)

Each **task** has its own model setting. Defaults:

| Task | Default model | Provider | Notes |
|---|---|---|---|
| Speech-to-text | `whisper-large-v3-turbo` (accuracy option: `whisper-large-v3`) | Groq | Groq downsamples audio to 16 kHz mono itself. Response formats: `json`, `verbose_json`, `text` only |
| Vision (See) | `qwen/qwen3.8-27b` | Groq | Docs: 20 MB max per image, each image counts as 2048 input tokens (older docs listed a lower limit for base64 images, so keep requests well under 4 MB; our resized JPEG, section 6, is far smaller). Send `reasoning_effort: "none"` on every request, for fast instruct-mode responses with no thinking. **Qwen3.8 is currently Preview** on Groq, and Preview models can be removed at short notice: in Phase 2, verify its status and availability on Groq's models page and in the live `/models` list, and **report this to me before selecting it as the default** |
| Text (answers) | `openai/gpt-oss-20b` | Groq | Send `reasoning_effort: "low"` and `include_reasoning: false` (never `reasoning_format`, which GPT-OSS does not support), and **never show any reasoning field in the overlay** (show only the final `content`) |
| Web search | GPT-OSS (the text task's selected model if the registry says it supports `browser_search`; default `openai/gpt-oss-20b`) with the built-in `browser_search` tool | Groq | See section 8 |
| Chat and vision fallback | Chosen from the live Gemini models list | Gemini (optional) | Not named here on purpose; see section 9 |

`openai/gpt-oss-120b` is a known larger alternative with the same tool support; it can be picked for a task in the Models tab if it passes the capability registry. **There is no user-facing Fast/Smart quality setting in v1.** Model selection and routing are handled internally by the provider and capability logic (defaults plus registry); a quality setting may be reconsidered later.

**Before using any model ID, including the ones in this table, check it against the provider's current documentation and live models list. Model IDs not in this table must pass the capability registry (section 9). Never use a model ID from memory.**

**Model-drift protection (model IDs go stale; this has already bitten us once):**
- Keep all model IDs in settings, with defaults in one defaults file and a comment `last verified: 2026-12-16`.
- The Models tab fills each task's dropdown from the provider's live models endpoint, **filtered by the capability registry** (section 9), using the user's key.
- At startup, and in the Check tab, compare the configured model IDs with the live lists. If one is missing, show "Model <id> is no longer available. Choose another in Settings > Models." instead of a cryptic API error.
- Map "model not found" and deprecation errors from the API to that same message.
- Add a small script (`scripts/check-models`, PowerShell or Node) that reads `GROQ_API_KEY` (and `GEMINI_API_KEY` if set) from the environment and lists any default model ID missing from the live models lists. Run it before each release.

---

## 8. Web search and sources

- **Provider and tool:** web search is **Groq only** in v1: GPT-OSS models (`openai/gpt-oss-20b` / `openai/gpt-oss-120b`) with Groq's built-in `browser_search` tool, added to `tools` in a normal chat-completions request. The search runs server-side; we write no search code. It is not compatible with structured outputs (JSON mode/schema), so never combine them.
- **Modes** (section 7): `never` = normal text model, no tool; `always` = GPT-OSS with `browser_search`; `auto` = the normal text model first, escalating to the `always` path only when it replies `NEEDS_WEB`.
- **There is no domain filtering**: no allow list, no block list, no domain hints in the prompt.
- **Do not assume what the response looks like. Capture it first.** In Phase 5, before writing the source parser, call browser search against the real API in **both** modes (`stream: false` and `stream: true`) with several questions (one that needs a search, one that does not, one that finds nothing). Save every full raw response (all message fields, any `reasoning`, `executed_tools`, annotations or citations; for streams, every chunk) as test fixtures, and tell me what you found.
- **Source extraction** is implemented only from those fixtures: take up to 3 source URLs or site names from wherever they really appear. If no usable sources exist in some mode, show a plain "from web" tag with no site names and tell me. Never invent or guess sources.
- **Streaming vs non-streaming** is decided by the probes, not assumed: the capability registry (section 9) records per model whether streaming works with `browser_search` (`streaming_with_browser_search`: yes / no / unknown). If `yes`, stream. If `no` or `unknown`, show "Searching the web", request the answer non-streamed, and show it when it arrives. If a stream fails before the first answer token, retry once non-streamed, inside the same operation and deadline.
- The origin tag on an answer is "from screen", "from web", or "no web" (shown only when a web search was wanted but could not be done).
- If web search finds nothing: "Not found online." No guessing.
- Browser search adds seconds of latency. Use `reasoning_effort: "low"` and `include_reasoning: false` (never `reasoning_format`; section 7) and measure.

---

## 9. Providers, capabilities and key pool

### Provider adapters
- Each provider has its **own adapter** (`providers/groq`, `providers/gemini`) behind one interface: list models, chat (streaming and non-streaming), image input, transcribe, probe, and a declared capability set. An adapter builds requests and parses responses in **its provider's own format**. Do not assume two providers are wire-compatible.
- **v1 adapters:**
  - **Groq (primary):** speech-to-text, chat, vision, `browser_search`, streaming.
  - **Gemini (optional fallback):** chat and vision, with streaming where the registry says it works. No transcription and no web search in v1.
- **v1 scope is exactly these two adapters.** The adapter interface and the capability registry must be designed so that adding a provider later means writing one new adapter, its registry entries and tests, without changing the pipeline, the key-pool routing logic or the overlay. Do not implement, stub or add settings for any other provider in v1.
- Each adapter accepts an optional `baseUrl` (tests use it to point at the fake servers).
- **The Gemini model is intentionally undecided until Phase 2.** Gemini model IDs change quickly, so none is named here. In Phase 2, read Google's current documentation and the live Gemini models list, propose a currently supported chat+vision model to me (with the evidence: where it is documented, that it appears in the live list, and its probe results), and **wait for my explicit approval before hardcoding or implementing it**. Until then, build and test the Gemini adapter only against the fake server and set no Gemini default.

### Capability registry
Do not assume that a model listed by a provider's models endpoint supports every capability. A **capability registry** (pure logic, unit-tested) records, per `(provider, model id)`, these capabilities, each **yes / no / unknown**:

| Capability | Meaning |
|---|---|
| `chat` | text in, text out |
| `vision` | accepts image input |
| `stt` | speech-to-text through the transcription endpoint |
| `browser_search` | Groq's built-in `browser_search` tool works with this model |
| `streaming` | streaming responses work; tracked separately for plain chat and for `browser_search` (`streaming_with_browser_search`) |

- **Sources of truth, in order:** (1) results of **live probes** run with the user's own key; (2) a built-in seed table for the default models that records only what the provider's docs state (dated 2026-12-16) and never marks `streaming_with_browser_search` as `yes` before it has been probed; (3) everything else is `unknown`.
- **A model appearing in a models list proves only that it exists.** It is `unknown` for every capability until probed or seeded. Use any metadata a provider's list exposes (for example supported generation methods) only to narrow the options, never to grant a capability.
- **Probes** (small and cheap; run from the Models tab "Test" button, from the Check tab, and automatically for the selected models at first run; results are cached with a timestamp and can be re-run):
  - `chat`: a tiny prompt, expect non-empty text.
  - `vision`: a tiny generated test image with an obvious property (for example a solid red square) and a question about it.
  - `stt`: a one-second generated silent WAV. Success means the endpoint accepts the model (an empty transcript is fine); a "model not supported / not found" error means `no`.
  - `browser_search`: a request that requires the tool, on a question that needs current data. Success means the tool actually ran (judged from the real response format captured in Phase 5).
  - `streaming`: the same request with streaming on; success means well-formed chunks that end normally. Run it for plain chat and, separately, for `browser_search`.
  - Distinguish "model doesn't support this" (a 400/404-style error) from transient failures (429, 5xx, timeout): only the former sets `no`. Transient failures keep the old value and report "couldn't test".
- **Selection rule:** each task's dropdown lists **only models whose required capabilities are `yes`**. Models with `unknown` values appear only under "Untested models" with a Test button; if the probes pass, they move into the main list.
- **Routing rule:** a request goes only to a (slot, model) whose registry value for the needed capability is `yes`. If the registry says `no`, or the provider returns a "not supported" error, update the registry and move to the next candidate. Streaming is used only when the registry says `streaming` is `yes` for that mode; otherwise the request is non-streamed.
- **Task requirements:** transcription needs `stt`; See needs `chat` + `vision`; text answers need `chat`; the `always` web path needs `chat` + `browser_search`.
- The Models tab shows small capability badges next to each model.

### Key pool
- Settings has 3 slots. Each slot: `provider` (Groq or Gemini), `apiKey`, optional `baseUrl`, optional per-task model overrides (which must pass the registry), enabled toggle.
- **Show this note in the Settings UI:** Groq rate limits apply per organization, not per key. Several keys from the same Groq account share one quota, so rotating between them does not help. Failover helps only with keys from different Groq organizations, or with a key from another provider (Gemini).
- **Routing:** for each request, take the slots whose provider declares the needed capability and whose model passes the registry, order them by **provider priority (Groq first, then Gemini)** and then by slot number, and skip slots that are cooling down.
  - Speech-to-text and browser search are **Groq only**. Without a usable Groq key, Listen shows "Listen needs a Groq key. Add one in Settings.", and web escalation degrades to an answer from the normal model labelled **"no web"** (or an error, per a setting; default: answer, labelled "no web").
  - Chat and vision: Groq first, Gemini as the fallback.
- **Failover:** on 429, 5xx, timeout or network error, mark that slot+model as cooling down (use `retry-after` when present; default 30 s) and retry the same request on the next candidate. On 401/403, mark the slot invalid and say which slot. Every retry and failover happens **inside the operation** and counts towards its 90 s deadline (section 10).
- Track health per slot per model, in memory.
- If everything is exhausted: "All keys rate-limited. Retry in ~40s."
- Storage: settings (non-secret) in `settings.json` in the app config folder. **API keys go in Windows Credential Manager via the `keyring` crate. No plaintext fallback**: if the credential store fails, show an error. Never log keys. Never send a key to any host except that slot's own provider base URL.
- A **Test** button per slot makes a tiny request and shows OK or the exact error.

---

## 10. Timeouts and errors

Defaults (in `defaults.rs`, tune in Phase 7):

| Step | Timeout |
|---|---|
| Transcription | 15 s |
| Chat / vision first token | 12 s |
| Browser-search request first token | 25 s |
| Streaming stall (no data received) | 15 s |
| **Whole operation (overall deadline)** | **90 s** |

- **Step timeouts stay** and apply to each individual attempt.
- **The overall deadline covers everything in one operation:** capture, transcription, the first model pass, escalation to web search, every retry, every failover to another key or provider, backoff waits and image re-encoding. The clock starts when the hotkey is accepted.
- A step's effective timeout is `min(its own timeout, time left before the deadline)`. Do not start a new retry or failover attempt if less than about 3 s remain.
- When the deadline passes, fire the operation's cancellation token, abort all requests, and show "Timed out. Press Ctrl+Alt+R to retry." Cancel, Panic and the deadline all end an operation the same way.
- A step timeout counts as a failover trigger. If it happens on the last healthy candidate, show the error. **No operation may hang indefinitely:** every await, stream read and backoff sleep is bound to the operation's cancellation token and deadline.

One-line overlay messages (never stack traces):

| Situation | Message |
|---|---|
| No keys configured | "Add an API key in Settings." |
| Meeting mode off when pressing Listen | "Turn on Meeting mode first (Ctrl+Alt+M)." |
| Buffer has no speech | "Nothing heard recently." |
| Empty transcript | "Didn't catch anything." |
| Audio device lost | "Audio device changed. Reconnecting…" |
| Rate limited, failover available | Silent retry; status line updates |
| All keys exhausted | "All keys rate-limited. Retry in Ns." |
| Key invalid | "Key in slot N is invalid." |
| Web search found nothing | "Not found online." |
| Image too large | Auto-downscale and retry once |
| Request timed out, or the 90 s deadline passed | "Timed out. Press Ctrl+Alt+R to retry." |
| Listen without a usable Groq key | "Listen needs a Groq key. Add one in Settings." |
| No key can do the task | "No key available for <task>. Add one in Settings." |
| Model lacks the needed capability | "<id> can't do <task>. Choose another in Settings > Models." |
| Retry with nothing stored | "Nothing to retry." |
| Listen or See pressed while an operation is running | "Busy, Ctrl+Alt+X to cancel." |
| Network down | "No connection." |
| Configured model retired | "Model <id> is no longer available. Choose another in Settings > Models." |
| Credential store error | "Can't access saved keys. Re-enter them in Settings." |
| Hotkey could not register | Shown in Settings and once at startup, naming the action |

### Safety rail on content
Never let the model invent figures. The system prompt tells it to say "Not found." rather than guess. This is a hard rule because I read these answers aloud.

---

## 11. Instruction profiles

Stored as JSON, edited in Settings (form fields plus a free-text box). Several can exist (for example "Sales demo", "Client review"). `Ctrl+Alt+P` cycles them and the overlay briefly shows the active name.

### Schema

```json
{
  "name": "Default",
  "output": {
    "format": "bullets",
    "maxBullets": 4,
    "maxWordsPerBullet": 18,
    "leadWithAnswer": true,
    "noIntro": true,
    "extraInstructions": "Put any number or date first in its bullet."
  },
  "web": {
    "mode": "auto",
    "preferRecent": true,
    "showSources": true
  },
  "see": {
    "webFollowUp": false,
    "preferScreenOverWeb": true
  },
  "context": "I am presenting <topic> to <audience>. Company: <name>. Key facts I always want considered: ..."
}
```

### System prompt template (built by `prompt_builder.rs`)

```
{needsWebRule}
You are a silent, real-time assistant helping the user during a live online meeting.
Your answers appear on the user's private screen and will be read aloud, so be fast and exact.

OUTPUT RULES
- Format: {format}. Maximum {maxBullets} bullets. Maximum {maxWordsPerBullet} words per bullet.
- {leadWithAnswer ? "The first bullet must be the direct answer." : ""}
- {noIntro ? "No introduction, no closing line, no filler." : ""}
- Language: English.
- {extraInstructions}

ACCURACY RULES
- Never invent numbers, dates, names, or sources.
- If the information cannot be found or verified, reply with a single bullet: "Not found."{priorityNote}
- If the question is ambiguous, give the most likely reading in one bullet and name the assumption.
- When you used web results, prefer recent, reputable sources.

CONTEXT FROM THE USER
{context}
```

`web.mode` (`auto` / `always` / `never`) chooses the answer route (section 7) and does not go into the prompt, except in the **first (normal text model) pass of `auto`**, where two things are added: `{needsWebRule}` at the very top as a PRIORITY RULE ('PRIORITY RULE, overriding every other rule below including "Not found.": if answering correctly needs current or real-time information you cannot reliably know, reply with exactly NEEDS_WEB and nothing else.') and `{priorityNote}` (' (the PRIORITY RULE above always wins)') after the "Not found." rule. In every other pass both are empty. Empty lines from false conditions are dropped.

---

## 12. Testing

Because the old tools failed silently, test the failure paths, not only the happy path.

**Fake provider servers** (in `src-tauri/tests/`, for example with `axum` or `wiremock`): a Groq-style fake mimics `/chat/completions` (streaming and not), `/audio/transcriptions` and `/models`; a Gemini-style fake mimics its generate-content, streaming and models-list calls. Selectable scenarios: OK, slow, slow-per-stage (to test the deadline), 429 with `retry-after`, 401, 500, malformed stream, mid-stream disconnect, stream stall, empty transcript, retired or unknown model, a model that lacks a capability (rejects an image or a tool), `NEEDS_WEB` reply, browser-search response with sources, browser-search response without sources, browser-search streaming works, browser-search works only non-streamed, stream fails before the first token. Browser-search responses are replayed from the real fixtures captured in Phase 5. Each adapter's `baseUrl` setting lets tests point the app at the fakes.

**Rust unit/integration tests** (`cargo test`):
- Ring buffer: wraps correctly, returns the last N seconds in order, handles an under-full buffer.
- Downmix/resample, silence trim, WAV encoder (valid header, expected length).
- Key pool: failover order, provider priority (Groq before Gemini), cooldown from `retry-after`, 401 marks invalid, capability routing, all-exhausted message.
- Operation controller (race conditions): IDs increase; a slow old operation completing after a newer one never overwrites its answer; Cancel then an immediate new operation; Panic fired during each stage (capturing, transcribing, thinking, searching, streaming) drops every later result and leaves the overlay hidden; Retry while busy cancels the running operation and starts a new one with a new `opId` (tested during capturing, transcribing, searching and streaming), and the old operation's late result is dropped; two Retry presses in a row; Retry after Cancel; Retry then Panic; Panic then Retry says "Nothing to retry."; Panic clears the displayed answer, Heard line and partial stream immediately; a cancelled operation cannot write to the last input or the displayed answer; double hotkey presses; a Listen pressed while Panic runs.
- Retry and stored input: Retry keeps the same `inputId` across repeated retries and after errors; a new Listen or See replaces it; Panic wipes it; a cancelled operation cannot upgrade or clear it; Retry during transcription leaves the audio snapshot intact.
- Deadline: retries, failover and web escalation all share the 90 s deadline; effective timeout is `min(step, time left)`; no new attempt starts with under about 3 s left; the deadline fires the cancellation token; stream stall timeout; backoff sleeps are cancellable.
- Capability registry: yes/no/unknown handling; models only listed for tasks where required capabilities are `yes`; unknown models stay under "Untested models" until probed; probe results map correctly (400/404 means `no`, 429/5xx/timeout keep the old value); an image is never routed to a non-vision model; the streaming flag selects the streaming or non-streaming path, separately for plain chat and `browser_search`.
- Provider adapters: request building and response parsing for Groq and Gemini, tested against golden files.
- `auto` routing and `NEEDS_WEB` parsing: marker split across chunks (`NEEDS_` + `WEB`, and `N` + `EEDS_WEB`); whitespace or a leading bullet character before the marker; the marker followed by more text; a prefix that diverges (`NEED` then `ED more`) is released intact and shown as a normal answer; a stream that ends on a prefix; the marker immediately followed by a letter is not the marker; a partial marker is never emitted to the overlay at any point (assert on every emitted delta); the same checks on a non-streamed response; the PRIORITY RULE wins over "Not found." (fake-model scenario); escalation stays inside the same operation; degradation to "no web" when no browser-search-capable key exists.
- Pipeline state machine: every transition, cancel mid-request, busy press ignored, timeout paths, Panic from every state.
- **Hit-test geometry (pure function):** point inside/outside rects, pill always interactive, empty rect list means interactive, held-button rule, state reset on show/hide.
- SSE stream parser: normal, split chunks, malformed, early disconnect.
- Prompt builder: each profile flag on/off; the `NEEDS_WEB` rule appears only in the first `auto` pass.
- Sources parser using the saved real browser-search fixture.
- Hotkey validation (duplicates, no modifier).
- Settings store round trip; keyring wrapper behind a trait so tests use an in-memory fake.
- Logger never writes keys, transcript text or answer text.

**Frontend:** keep logic thin. Any non-trivial pure JS (for example turning a key event into an accelerator string, or rendering status) lives in a small module tested with `node --test`.

**CI** (`ci.yml`, `windows-latest`): `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, `node --test`, with cargo caching. Must pass on every push. The manual checklist is section 15.

---

## 13. Settings, first run, logs

### Tabs
**Keys** (3 slots, Test button each, with a permanent note under the slots: "Listen (speech-to-text) and web search need a Groq key. With only a Gemini key you can use See, but not Listen."), **Hotkeys** (capture boxes), **Profiles**, **Models** (per-task dropdowns filtered by capability, capability badges, Test button for untested models), **Display** (font size, opacity, position reset, follow-cursor-screen), **Audio** (buffer length, level meter), **Check** (pre-meeting check), **Logs**, **About** (version, update notice, license). Every setting has a short plain-English (i) tooltip. A **Reset defaults** button per tab.

### Logs tab
Live view of the app log with filters ALL / ERROR / WARN / INFO, a Copy button and a Clear button. Logs include events and timings (hotkey pressed, state changes, request started/finished, latency, failover, device lost/recovered, task restarted). Logs **never** include API keys, transcript text, answer text or screenshots. A rolling file in the app data folder keeps the last few days.

### Pre-meeting check (the "Check" tab, also run by the wizard)
One button runs and reports pass/fail with a fix hint for each:
1. Each key slot responds. If no Groq key is configured, report "Listen unavailable: needs a Groq key" as a warning (not an error) and still run the See checks.
2. Each hotkey is registered.
3. Meeting mode starts, and the level meter moves while I play any sound (the check asks me to play one and confirms "heard it").
4. A test screenshot of the cursor's monitor works and its size is reported.
5. Overlay content protection and non-focus mode are active.
6. Click-through hit-test loop is running.
7. Round trip to the chat endpoint, with measured latency. The transcription round trip runs **only if a Groq key is configured**; otherwise skip it and report "Transcription not tested: no Groq key".
8. The selected models pass the capability probes for their tasks (chat, vision, speech-to-text, browser search, streaming), and a configured Gemini key responds.

### First-run wizard (for coworkers)
1. Welcome, with a privacy note in plain words: while Meeting mode is on, audio is buffered **locally in memory** (the last 45 seconds, never saved to disk). Audio is sent to Groq **only when you press Listen**. A screenshot is sent **only when you press See**: to Groq, and **to Gemini if Gemini is used as the vision fallback**. tally never saves audio or screenshots to disk. tally cannot control what Groq or Gemini do with data they receive; see their own privacy terms. Meeting mode listens to **everything your computer plays**, not only the meeting, and never to the microphone.
2. Paste a Groq key (link to console.groq.com), press Test. **Say clearly that Listen (speech-to-text) and web search need a Groq key.** A Gemini key is optional and works only as a chat and vision fallback. If the user enters only a Gemini key, accept it but state plainly: "With only a Gemini key you can use See, but Listen will not work until you add a Groq key."
3. Review hotkeys.
4. Show the **Zoom setting**: Settings -> Share Screen -> Advanced -> Screen capture mode -> **"Advanced capture with window filtering"**. Google Meet needs nothing. Ask the user to confirm invisibility by checking their own share (start a share and view it on a second device or ask a colleague).
5. Run the pre-meeting check. Done.

---

## 14. Build phases (each ends with a working app and passing tests)

**Phase 0: Environment, study, and risk spikes.** Run `scripts/check-env.ps1` and report what is missing **before installing anything**; ask me before installing Visual Studio Build Tools or any other large dependency. Read OpenCluely (main) and cue (secondary), read-only, and write the short maps. Create the skeleton: MIT license, README stub, Tauri project with plain-JS frontend, CI. Build two spikes to prove the risky parts early, and test both on my Windows machine: (a) a transparent, content-protected, non-focus overlay with the hit-test click-through loop; (b) **WASAPI loopback capture using the Rust `wasapi` crate** (evaluate it first; use `cpal` only if `wasapi` proves unsuitable, and tell me why before switching) with a live level on the overlay. The audio spike must **prove all four of these** before Phase 1: (1) real system playback is captured (the level follows a YouTube video); (2) samples are converted to 16 kHz mono i16 and pushed into the ring buffer (a buffer-seconds counter plus unit tests for the conversion); (3) silent periods, when WASAPI delivers no packets, keep the buffer time-aligned and do not look like a failure; (4) changing the default output device is detected and capture recovers on its own. *Done when:* the blank overlay launches, I can click windows behind it, I can drag its pill, the overlay does not appear in a Windows screenshot or share, it does not steal focus, the audio spike passes the four proofs above, and `cargo test` passes in CI. If either spike cannot be made to work after reasonable effort, **stop and report the exact failure**, and wait for my decision (see the rule in section 0). Do not start Phase 1 until I approve Phase 0.

**Phase 1: Overlay, status, hotkeys, settings.** Production overlay, `status.rs`, hotkeys module with capture UI and conflict handling, Panic, settings store, Settings window (content protected), logging + Logs tab, operation controller (operation IDs, cancellation tokens, 90 s deadline), pipeline state machine driven by **fake responses**, fake provider servers (Groq-style first). *Done when:* every hotkey gives instant visible feedback and moves the overlay through the right states, there is no way to get locked out of the overlay, and the state-machine, operation-race and hit-test tests pass.

**Phase 2: Providers, capabilities and key pool.** Provider adapters (Groq in full, Gemini for chat and vision), capability registry with probes, chat and streaming, step timeouts and deadline accounting, failover with provider priority, status line, per-slot Test buttons, per-task Models tab filtered by capability, startup model check, `scripts/check-models`, keys in Credential Manager. Propose the Gemini default model to me and wait for my approval (section 9). Verify that Groq accepts `reasoning_effort` and `include_reasoning` (never `reasoning_format` on GPT-OSS) for the models above (a probe) and tell me if a model rejects them, instead of dropping them silently. Verify Qwen3.8's Preview status and availability and report it to me before making it the default (section 7). *Done when:* the Gemini model proposal has been approved by me, a typed test prompt streams a response, a deliberately invalid first key fails over to the second, an invalid Groq key falls back to a Gemini key for chat, a deliberately wrong model ID produces the 'model no longer available' message, and a model that lacks a capability never appears in that task's dropdown.

**Phase 3: See flow.** Cursor-monitor capture, adaptive resize (section 6), vision model (Groq, with Gemini vision fallback if configured), bullets streamed. *Done when:* pressing See on a chart or slide returns correct bullets, first token as fast as the model allows (aim for about 3 s on a normal connection; measure it, Qwen3.8 runs with `reasoning_effort: "none"`, see section 7), small text and chart labels stay readable on both a 1080p and a 4K display, and the overlay is absent from the screenshot.

**Phase 4: Meeting mode and Listen flow.** Production loopback capture, ring buffer, level bar, device-lost and sleep/wake recovery, silence trim, WAV snapshot, transcription, Heard line, answer through the selected text model. *Done when:* with a YouTube video of someone asking a question on the laptop speakers, pressing Listen returns a correct answer from the last 45 s, unplugging headphones or sleeping the laptop recovers Meeting mode, and speaking into the microphone while nothing is playing adds nothing to the buffer.

**Phase 5: Web path.** First the capture task from section 8: record real browser-search responses (streaming and non-streaming, with and without a needed search), save them as fixtures, and report what you found. Then build `auto` routing (normal text model first, `NEEDS_WEB` escalation), `always` and `never`, source extraction based on the fixtures, the streaming/non-streaming decision from the capability probes, the "Searching the web" state, "no web" degradation and "Not found" handling. Optional: See web follow-up. Then **evaluate `auto` escalation properly**: keep a fixed prompt set in `test/fixtures/auto-routing-prompts.json` (at least 20 prompts: 10 that genuinely need current information and 10 that do not) and an opt-in script `scripts/eval-auto-routing` (needs a real key; not run in CI) that runs them against the real API and reports, per prompt, whether it escalated, whether sources were found, and the added latency. Report the results to me. **`auto` stays the default mode but is treated as unverified until I approve those results.** Proposed bar (for me to confirm): at least 9 of the 10 current-information prompts escalate, and at most 1 of the 10 timeless prompts escalates unnecessarily. If it falls short, propose fixes (a stronger `NEEDS_WEB` rule, keyword pre-routing) instead of shipping it. *Done when:* a current-data question returns an answer with sources taken from the real response format (or a plain "from web" tag with a written explanation to me if sources cannot be extracted), a common-knowledge question in `auto` mode answers without searching, the streaming behavior in use matches what the probes measured, and I have reviewed and approved the `auto` evaluation results.

**Phase 6: Profiles.** Profile editor, system prompt builder, profile cycling hotkey. *Done when:* switching profiles visibly changes answer format.

**Phase 7: Hardening and release.** All error states in section 10, latency and deadline tuning (step timeouts and the 90 s overall deadline), pre-meeting check, first-run wizard, update notice, README, release workflow. *Done when:* the manual checklist passes and a tagged release produces a downloadable installer.

### Release
- Windows NSIS x64 installer (`tauri build --bundles nsis`); WebView2 is handled by Tauri's installer (bootstrapper) when missing.
- `.github/workflows/release.yml`: on a tag like `v0.1.0`, run on `windows-latest`, run tests, build, generate `SHA256SUMS.txt`, and attach the installer and checksums to the GitHub Release.
- The installer is unsigned: the README explains the SmartScreen "Windows protected your PC -> More info -> Run anyway" warning and how to verify the checksum.
- README sections: what it is, install (from Releases), first run, Zoom setting, which features need which key (Listen and web search need a Groq key; See also works with a Gemini key alone), hotkeys, troubleshooting, build from source (toolchain list from section 0), credits to both reference projects as inspiration.

---

## 15. Manual test checklist (run on a real call)

- [ ] Overlay is invisible in a Zoom share (mode "Advanced capture with window filtering") and in Google Meet, for both "entire screen" and "window" shares
- [ ] Settings window and wizard are also invisible while open during a share
- [ ] Overlay never takes focus: during a PowerPoint/Google Slides slideshow, pressing every hotkey does not advance or exit the slideshow or move the typing cursor
- [ ] Focus test page: with a browser test page open that logs `blur`/`visibilitychange`/`document.hasFocus()`, using every hotkey and clicking the overlay's pill causes no blur and no tab-switch event
- [ ] Click-through: I can click and type in the window behind the overlay's empty areas, I can still drag the pill and scroll the answer, dragging never drops mid-way, and there is no toggle that can leave me stuck; killing the hit-test loop (debug switch) leaves the overlay clickable
- [ ] The overlay shows Meeting mode state at all times, and the level bar moves whenever any audio plays (meeting voices, music, a browser video, a notification sound)
- [ ] Hiding the overlay (Ctrl+Alt+H) does not interrupt Meeting mode: after showing it again, the level bar is live and Listen still answers from the buffer
- [ ] Listen after a question returns an answer based on that question (45 s buffer)
- [ ] Listen transcribes whatever the computer is playing (meeting voices, but also a browser video); speaking into the microphone while nothing plays produces no transcript, and Windows' microphone-in-use indicator never lights up
- [ ] The Heard line matches what was said
- [ ] See reads numbers from a chart without mistakes, on the monitor where the cursor is (test with 2 monitors, a 1080p display, a 4K display, and a display scaled above 100 %)
- [ ] Answers obey bullet count and word limits
- [ ] A not-findable question returns "Not found." and not a guess
- [ ] Key failover works when slot 1 is invalid or rate-limited
- [ ] With an invalid Groq key and a valid Gemini key, See and text answers still work through Gemini, and Listen says it needs a Groq key
- [ ] In `auto` mode a current-data question switches to "Searching the web" and returns sources (or a plain "from web" tag if sources cannot be extracted), and a common-knowledge question answers without searching
- [ ] The Phase 5 `auto` evaluation results (20-prompt set) were reviewed and approved by me
- [ ] Stale-answer test: start a slow Listen, press Cancel, start See; the old Listen's late result never replaces the See answer
- [ ] Panic during each stage (capturing, transcribing, searching, streaming) clears the displayed answer immediately and leaves no buffer and a hidden overlay; Retry afterwards says "Nothing to retry."
- [ ] Retry Last while an answer is still streaming cancels it and starts a fresh operation: only the new answer appears and the old one never comes back; after an error it re-runs from the stored input and produces a new answer
- [ ] Retry Last pressed twice in a row (or after an error) answers from the same input both times; a new Listen or See then replaces that input
- [ ] With a deliberately slow network (or a slow fake server), a whole operation including retries and failover ends within 90 s with a clear message
- [ ] Models tab: a model that lacks a task's capability is not offered for that task; testing an untested model updates its badges
- [ ] Cancel works mid-request and does not stop Meeting mode
- [ ] Panic hides the overlay, stops Meeting mode, and the buffer and last answer are gone
- [ ] Every hotkey press shows feedback within 100 ms
- [ ] No request hangs: with the network off, the app shows an error within the overall deadline (90 s at most)
- [ ] Meeting mode recovers after unplugging/plugging headphones and after laptop sleep/wake; hotkeys and click-through still work afterwards
- [ ] If the audio task is deliberately crashed (debug switch), the overlay shows DEVICE LOST and it recovers on its own
- [ ] Hotkeys do not conflict with Zoom or the browser
- [ ] App runs 30+ minutes with Meeting mode on without noticeable memory growth or CPU use
- [ ] A fresh Windows user can install from the GitHub Release, verify the checksum, and finish the wizard without help
