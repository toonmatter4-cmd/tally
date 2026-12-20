# tally

A private on-screen copilot for online meetings (Windows 11). **This is Phase 0: two risk spikes, no AI yet.**

- **Spike A:** a transparent overlay that is hidden from screen capture, never takes keyboard focus, and lets clicks pass through everywhere except its own panel and drag handle (automatic, no toggle).
- **Spike B:** WASAPI loopback capture of whatever your PC is playing, converted to 16 kHz mono and kept in a 45-second in-memory buffer, with a live level meter. The microphone is never opened. Nothing is written to disk.

The full plan is in [`docs/spec.md`](docs/spec.md). How to test Phase 0 on your PC: [`docs/phase0-test-guide.md`](docs/phase0-test-guide.md). What was learned from the two reference projects: [`docs/phase0-repo-maps.md`](docs/phase0-repo-maps.md).

## Quick start (after the tools are installed)

```powershell
powershell -ExecutionPolicy Bypass -File scripts\check-env.ps1   # read-only check, installs nothing
npm install
npm run dev
```

The first build takes 10 to 20 minutes. Needs Node 22+, Rust 1.92+ (MSVC toolchain), Visual Studio Build Tools with the C++ workload, and the WebView2 runtime (included with Windows 11).

## Checks

```powershell
npm test                                  # frontend tests
cd src-tauri
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

## License

MIT. See [`LICENSE`](LICENSE).
