# Phase 0: reference repository maps

Both repositories were cloned read-only and their code was read. Nothing was copied. File paths are relative to each repo.

## OpenCluely (main reference)

Tauri 2 + Svelte 5 + Rust, Windows. The `LICENSE` file in the repository is **MIT**. Dependencies of interest: `tauri 2`, `wasapi 0.27`, `windows 0.62`. Same stack as tally.

| Topic | Where | What it does |
|---|---|---|
| Hidden from capture | `src-tauri/src/platform/windows/stealth.rs` | `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)`. It re-applies the flag on `WM_DISPLAYCHANGE`, `WM_DWMCOMPOSITIONCHANGED` and `WM_SETTINGCHANGE` through a window subclass, because Windows can drop it after display changes. |
| Never takes focus | same file | Adds `WS_EX_NOACTIVATE` and `WS_EX_TOOLWINDOW`, answers `WM_MOUSEACTIVATE` with `MA_NOACTIVATE`, and uses Tauri's `set_focusable`. |
| Window titles | `tauri.conf.json` | The windows are given neutral titles ("Terminal", "Output"). |
| Click-through | `stealth.rs`, `src-tauri/src/window_coordinator.rs`, hotkey in `src-tauri/src/lib.rs` | A **global mode**: `WS_EX_TRANSPARENT` + `WS_EX_LAYERED`, switched by a hotkey (Alt+A). While it is on, the window ignores the mouse, so no on-screen button can switch it off. **This is the lock-out bug.** A code comment also warns against leaving `WS_EX_LAYERED` on a transparent WebView2 window. |
| Loopback audio | `src-tauri/src/platform/windows/audio.rs` | `wasapi` crate: `DeviceEnumerator` -> default **Render** device -> `initialize_client(Direction::Capture, StreamMode::EventsShared)` -> event handle -> `read_from_device_to_deque`. It asks for 16 kHz mono float with `autoconvert` and falls back to the native mix format. It reacts to errors but does **not** watch for a changed default device. |
| Screenshots | `src-tauri/src/platform/windows/capture.rs` | GDI `BitBlt` of the monitor under the cursor (`MonitorFromPoint`); no screenshot crate. |
| Hotkeys | `src-tauri/src/lib.rs` | `tauri-plugin-global-shortcut`. |
| Key storage | `src-tauri/src/config/secrets.rs` | Windows Credential Manager through `CredWriteW` directly. |

**Taken for tally:** the same crate versions (`wasapi`, `windows`), the same loopback call sequence, `WDA_EXCLUDEFROMCAPTURE`, `WS_EX_NOACTIVATE` + `WS_EX_TOOLWINDOW`, the GDI capture idea for Phase 3, Credential Manager for keys.
**Done differently:** click-through is automatic (cursor position tested against the page's interactive rectangles, about 40 times a second) instead of a mode; the default output device is polled so a device change is noticed; silence is turned into aligned silence in the buffer.
**Not taken:** its other providers, offline Whisper and VAD, mic capture, auto-typing, chat history.
**Ideas for later (not in the spec, need your approval):** re-applying the capture exclusion when Windows changes the display setup; neutral window titles.

## cue (secondary reference)

Electron, plain JavaScript, **GPL-3.0** (the `LICENSE` file is the GNU GPL v3). No code was copied, and none may be.

| Topic | Where | What it does |
|---|---|---|
| Loopback audio | `renderer/renderer.js` | `getDisplayMedia` with audio, then an `AudioWorklet` keeps the raw samples. It guards against opening a second loopback stream by accident, and it needs a fresh user gesture to start. |
| Content protection | `main.js` | `setContentProtection` on Windows and macOS (a comment notes Linux cannot keep a window out of a share). |
| Settings | `src/store.js` | Local settings store. |

Only the loopback idea is relevant to the Tauri build, and OpenCluely's Rust implementation is the better guide for it. The hotkey and window code of cue was not studied in detail.
