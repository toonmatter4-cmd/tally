# Phase 0: test guide for Windows 11

This guide is written for someone who has never built a Rust program. Follow it in order. If anything looks different from what is described, stop and send me a screenshot or the text of the error.

**What Phase 0 proves:** two risky things work on your PC before we build anything else.
**Spike A:** a see-through window that is hidden from screen capture, never steals keyboard focus, and lets clicks pass through.
**Spike B:** capturing the sound your PC plays (not the microphone), with a live level bar.

No AI, no API keys and no internet are used in Phase 0.

---

## Part 1. Put the project on your PC

1. Download `tally-phase0.zip` from the chat.
2. Open File Explorer, go to drive `C:`, create a folder named `dev`.
3. Right-click the zip, choose **Extract All...**, and extract into `C:\dev`. You should now have `C:\dev\tally` with folders such as `docs`, `frontend`, `scripts` and `src-tauri` inside. (If you get `C:\dev\tally\tally`, move the inner one up.)
4. Open PowerShell: press the **Windows key**, type `PowerShell`, press **Enter**. A normal window is fine. Do **not** choose "Run as administrator".
5. Go to the project folder by typing this and pressing Enter:

```powershell
cd C:\dev\tally
```

## Part 2. Check your PC (this installs nothing)

Type this and press Enter:

```powershell
powershell -ExecutionPolicy Bypass -File scripts\check-env.ps1
```

The script only looks. It lists each tool as `OK`, `MISSING` or `WARN`, and saves the same text to `check-env-report.txt` in the project folder.

**Copy the whole output and paste it into the chat, then stop here.** Do not install anything yet. Some tools are big (the Visual Studio Build Tools are several gigabytes), so I will tell you exactly what is needed and you decide.

## Part 3. Install what is missing (only after we have talked)

I will give you the exact steps for each missing tool, based on your report. Do not do this part before then.

## Part 4. Build and start the spikes

Only when the check shows nothing `MISSING`. In the same PowerShell window (opened **after** the installs, so it sees the new tools):

```powershell
cd C:\dev\tally
npm install
npm run dev
```

- The **first** build takes **10 to 20 minutes** and prints a lot of text. That is normal. Later starts take seconds.
- If a Windows Defender Firewall box appears, choose **Cancel**. tally does not need the network.
- When it is ready, a dark panel appears near the **top-right** of your main screen.
- To stop tally: click the **x** in the panel's top bar, or click the PowerShell window and press **Ctrl+C**.

Every 5 seconds the PowerShell window prints a line starting with `diag {`. These lines are useful to me, see Part 7.

## Part 5. Test A: the overlay

Open **Notepad** for these tests (Windows key, type `Notepad`).

| # | What to do | What should happen |
|---|---|---|
| A1 | Look at the screen. | A dark glass panel near the top-right. A top bar with a coloured dot, the title and an **x**. Below the panel the window is see-through. |
| A2 | Put Notepad so part of it is **below** the panel, then click on the Notepad area under the see-through part. | The click goes to Notepad (it becomes active and you can type). The overlay did not block it. |
| A3 | Move the mouse across the panel. | Next to "Click-through now" the text changes: **no** while over the panel or top bar, **yes** when outside them. |
| A4 | Press and hold on the top bar (not the **x**), then move the mouse around quickly, then release. | The overlay follows the mouse smoothly and does not drop mid-way. |
| A5 | Click in Notepad and type a few letters. Now click on the overlay's top bar and on the panel, then keep typing. | Your typing **still appears in Notepad**. Notepad's title bar stays active (not greyed). "Has keyboard focus" stays **no**. |
| A6 | Press **Win+Shift+S**, drag a box around the overlay and the area behind it, then open Paint and press **Ctrl+V**. | The picture shows what is **behind** the overlay. The overlay itself is **not** in the picture. (If you see a **black rectangle**, tell me.) |
| A7 | Press **Alt+Tab**, and look at the taskbar. | tally is not in the Alt+Tab list and has no taskbar button. |
| A8 | Move the mouse in and out of the panel about 20 times, quickly. | No flashing or flicker. "Loop time avg / max" stays small (a few milliseconds). |
| A9 | Read the "Overlay checks" list. | "Hidden from capture", "Never takes focus" and "Not in Alt+Tab" are green and say **yes**. |

## Part 6. Test B: the audio

Use your normal speakers or headphones. Start a **YouTube video with sound** in your browser and keep the volume at a normal level.

| # | What to do | What should happen |
|---|---|---|
| B1 | Watch the "Audio spike" section. | State **capturing** (green). Device shows your speakers. Format looks like `48000 Hz, 2 ch, f32 -> 16000 Hz mono i16`. The level bar **moves with the sound**. "Packets" keeps increasing. |
| B2 | Wait 60 seconds. | "Buffer" grows by about 1 second per second up to **45 s of 45 s**, then stays at **45.0**. |
| B3 | **Pause** the video for 30 seconds. | The level bar drops to 0. "Since last audio" counts up. "silence added" grows by about 1 second per second. The buffer keeps filling in real time. State stays **capturing**. Press play again: the bar moves again. |
| B4 | Windows Settings, **System, Sound, Output**, choose a **different** output device while the video plays (or plug in headphones). | Within 2 to 3 seconds "Device changes / recoveries" becomes `1 / 1`, the device name changes, and the level bar works again on the new device. Switch back and check again. (If you only have one output device, tell me. We will skip this and it stays unproven.) |
| B5 | **Pause** the video. Clap or speak loudly near your microphone. | The level bar **stays at 0**. tally never listens to the microphone. No microphone-in-use icon should appear because of tally. |
| B6 | Mute your PC (not the video) for 10 seconds, then unmute. | Just tell me what you saw (does the bar still move while muted?). There is no right answer here. We want to know. |
| B7 | Leave the video playing for 5 minutes. | State stays **capturing**. "Last audio error" says **none**. |

## Part 7. What to send me

1. The pass or fail result of each test (A1 to A9, B1 to B7) in one list. Short notes are fine.
2. Two or three of the `diag {` lines from the PowerShell window, ideally from during B3 and B4. To copy text in PowerShell: select it with the mouse, then press **Enter** (or **Ctrl+Shift+C** in Windows Terminal).
3. Anything odd: flicker, a black box in screenshots, a freeze, a number that looks wrong.
4. If the build fails, the last 40 lines of the PowerShell window.

## If something goes wrong

- **"running scripts is disabled on this system":** use the exact command in Part 2, with `-ExecutionPolicy Bypass`.
- **`npm` or `cargo` is "not recognized":** close PowerShell and open a new one. It only sees new tools after a restart.
- **The window does not appear:** look at the PowerShell window for red text and send it to me.
- **An antivirus warns about tally:** it is an unsigned development program. Tell me what the warning says before you decide anything.
