# tally

A lightweight, private **Windows 11 x64** meeting copilot overlay (Tauri v2 + Rust core + plain HTML/CSS/JS, MIT license).

- **Hidden from screen capture** (`WDA_EXCLUDEFROMCAPTURE`, affinity `17`)
- **Never steals keyboard focus** (`WS_EX_NOACTIVATE`, `WS_EX_TOOLWINDOW`)
- **Automatic click-through** around interactive areas (pill, `x`, and visible card)
- **Strict RAM-only privacy** — audio and screenshots are never saved to disk and the microphone is never opened

---

## Install (from GitHub Releases)

1. Download `tally_*_x64-setup.exe` and `SHA256SUMS.txt` from the Releases page.
2. Verify the checksum in PowerShell:
   ```powershell
   Get-FileHash .\tally_*_x64-setup.exe -Algorithm SHA256
   ```
   Compare the hash against `SHA256SUMS.txt`.
3. Run the installer. Because the installer is currently **unsigned**, Windows SmartScreen may show *"Windows protected your PC"*: click **More info → Run anyway** (only after verifying the checksum).
4. Tauri's NSIS installer automatically installs WebView2 if it is missing.

---

## First run

On first launch, **tally** opens its content-protected Settings window to a 5-step setup wizard:
1. Review the privacy note.
2. Add your **Groq API key** (and optional **Gemini API key**) and click **Save & Test**.
3. Review hotkeys.
4. Configure Zoom (below).
5. Run the **Pre-meeting check**.

You can re-run the wizard anytime from **Settings → About → Re-run first-run wizard**.

---

## Zoom & Google Meet settings

- **Zoom:** `Settings → Share Screen → Advanced → Screen capture mode →` **"Advanced capture with window filtering"**.
- **Google Meet:** no special setting required.
- Always confirm invisibility before a real call by checking your share on a second device or asking a colleague.

---

## Which features need which API key

| Feature | Groq | Gemini (optional fallback) |
|---|---|---|
| **Listen** (speech-to-text, Whisper) | **Required** | Not supported |
| **Web search** (`browser_search`) | **Required** | Not supported |
| **Text answers** (chat) | Primary | Fallback |
| **See** (screen vision) | Primary (`qwen/qwen3.8-27b`) | Fallback (when selected) |

> **Important API & privacy notes:**
> - **Groq free tier limit:** `on_demand` tier is limited to **8,000 tokens per minute (TPM)** shared per organization. Rotating multiple keys from the *same* Groq account does not increase quota. Web search requests use ~2,200–2,700 prompt tokens each, so rapid back-to-back searches can trigger a temporary `429` (tally falls back to answering without web search tagged `"no web"`).
> - **Gemini free tier data warning:** Free-tier Gemini API requests (including screenshots sent when Gemini is used as the vision fallback) may be used by Google to improve its products under Google's terms. Check your provider's privacy terms before using sensitive meeting content.
> - **API key storage:** Keys are stored exclusively in **Windows Credential Manager** (never in `settings.json`, logs, or plaintext files).

---

## Default hotkeys

| Action | Default |
|---|---|
| Toggle Meeting mode (audio buffer ON/OFF) | `Ctrl+Alt+M` |
| Listen (answer from last 45 s) | `Ctrl+Alt+L` |
| See (capture cursor monitor & answer) | `Ctrl+Alt+S` |
| Retry last input | `Ctrl+Alt+R` |
| Cancel current request | `Ctrl+Alt+X` |
| **Panic** (clear, wipe buffer, stop Meeting, hide) | `Ctrl+Alt+Z` |
| Show / hide overlay | `Ctrl+Alt+H` |
| Cycle instruction profile | `Ctrl+Alt+P` |
| Open Settings (takes focus!) | `Ctrl+Alt+,` |
| Quit tally | `Ctrl+Alt+Q` |

*Note: Opening Settings takes keyboard focus — do not open it during a slideshow.*

---

## Known limitations

- **B4 (output device switching):** Switching Windows' default output device to a *different* physical audio device during capture is **deferred (untested)** because development happened on a single-device machine. Verify on a two-device machine before relying on hot-swapping mid-call.
- **Display scaling checks:** Visual readability of **See** on `1080p`, `4K`, and high-DPI scaled displays (`125–150%`) has **not** yet been tested (verified on `1366×768 @ 100%`).
- **Update checker placeholder:** `UPDATE_REPO_API_URL` in `src-tauri/src/defaults.rs` defaults to `https://api.github.com/repos/OWNER/tally/releases/latest` and fails silently until replaced with the real repository path.

---

## Troubleshooting

- **Overlay shows "Listen needs a Groq key":** Speech-to-text requires a Groq key in Settings → Keys.
- **Model no longer available:** Open Settings → Models → **Refresh live models**, test any untested models, and select a replacement.
- **Diagnostics mode:** To inspect real Win32 flags (`affinity`, `ex_transparent`, `no_activate`, hit-test rects), launch from PowerShell with:
  ```powershell
  $env:TALLY_DEBUG_DIAG=1; npm run dev
  ```
- **Logs:** Open **Settings → Logs** for live timestamped events (keys, transcripts, answers, screenshots, and profile instructions are never logged).

---

## Build from source

Requirements (Windows 11 x64):
- Visual Studio 2022 Build Tools (`VC.Tools.x86.x64` + Windows 11 SDK)
- Rust stable (`msvc` target, 1.92+)
- Node.js 22+ (for `node --test` and Tauri CLI)

```powershell
npm ci
npm test
cd src-tauri
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cd ..
npm run dev
```

To build the NSIS installer locally:
```powershell
npx tauri build --bundles nsis
```

---

## Credits & notices

Inspired conceptually by [OpenCluely](https://github.com/OpenCluely) (MIT) and cue (GPL-3.0, design concepts only — zero code copied). See [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) for details.

Licensed under the [MIT License](LICENSE).
