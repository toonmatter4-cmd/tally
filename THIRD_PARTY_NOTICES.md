# Third-Party Notices

## Reference Projects (Design Study Only — No Code Copied)

During Phase 0, two existing open-source projects were inspected read-only to understand Windows API behavior and common pitfalls (documented in `docs/phase0-repo-maps.md`). **No source code was copied verbatim from either repository.**

### OpenCluely (MIT License)
- **What was studied:** Tauri 2 + `wasapi` + `windows` crate selection, `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)`, `WS_EX_NOACTIVATE` / `WS_EX_TOOLWINDOW`, GDI `BitBlt` monitor-under-cursor capture, `tauri-plugin-global-shortcut`, and Windows Credential Manager usage.
- **Was anything adapted?** Only the standard Windows API sequence/approach and crate choices (`tauri 2`, `wasapi`, `windows`). tally's implementation was written from scratch, with a different architecture for click-through (automatic cursor-vs-rect hit-testing instead of a global lock-out toggle), device-change polling with silence time alignment, atomic operation cancellation/deadlines, capability registry probing, and multi-slot failover.

### cue (GPL-3.0)
- **What was studied:** High-level loopback audio and content-protection concepts on Electron.
- **Was anything adapted?** **Nothing.** Zero code or structure was copied or adapted from cue.

## Key Runtime Dependencies (Rust / Cargo)

- `tauri` / `tauri-plugin-global-shortcut` (Apache-2.0 / MIT)
- `windows` (MIT / Apache-2.0)
- `wasapi` (MIT)
- `tokio` / `tokio-util` (MIT)
- `reqwest` with `rustls-tls` / `ring` (MIT / Apache-2.0)
- `keyring` / `windows-native-keyring-store` (MIT / Apache-2.0)
- `image` (JPEG feature only) (MIT / Apache-2.0)
- `serde` / `serde_json` (MIT / Apache-2.0)
- `thiserror` (MIT / Apache-2.0)
- `tracing` / `tracing-subscriber` / `tracing-appender` (MIT)
- `base64` (MIT / Apache-2.0)
