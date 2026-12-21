<div align="center">
  <img src="crates/app/assets/tray-icon.png" alt="Moulet logo" width="96">
  <h1 align="center">Moulet</h1>
  <p align="center">
    <b>Stop accidental double-clicks from a worn-out mouse.</b>
  </p>
  <p align="center">
    A lightweight Windows tray utility written in Rust + Slint.<br>
    Windows 10/11 · MIT License · Single portable executable — no runtime to install
  </p>
</div>

<div align="center">
  <img src="docs/screenshots/main-window.png" alt="Moulet settings window" width="720">
</div>

<!--
  Screenshot: save the main window capture as docs/screenshots/main-window.png.
  Optional second shot: docs/screenshots/compact-window.png (compact mode).
-->

## Contents

- [What is Moulet](#what-is-moulet)
- [Features](#features)
- [Requirements](#requirements)
- [Download and Run](#download-and-run)
- [Quick Start](#quick-start)
- [How It Works](#how-it-works)
- [Configuration](#configuration)
- [Uninstall](#uninstall)
- [FAQ and Troubleshooting](#faq-and-troubleshooting)
- [For Developers](#for-developers)

## What is Moulet

If your mouse sometimes double-clicks when you click only once, drops files
in the middle of a drag, or your scroll wheel occasionally jumps in the
wrong direction, the mechanical switches inside the mouse are probably worn
out. Moulet sits between your mouse and Windows and removes those accidental
events before any application can see them.

Moulet runs quietly in the system tray. Open its settings window whenever
you want to tune the filtering or watch live click timings — otherwise it
stays out of your way.

## Features

- **Per-button debounce filtering** — independent 0–200 ms thresholds for
  Left, Right, Middle, X1, and X2 buttons (default: Left 50 ms, others off).
- **Paired-release suppression** — when a bounced press is blocked, its
  matching release is swallowed too, so applications never receive orphaned
  events.
- **Scroll-wheel jitter fix** — blocks momentary reverse-direction scroll
  ticks, vertical and horizontal independently, and holds the first tick of
  a reversal until a second consecutive tick confirms it. Off by default.
- **Drag-and-drop lock (experimental)** — keeps long left-button drags
  steady against micro-releases from a faulty switch. Off by default.
- **Minimum-delay passthrough** — optionally let ultra-short click intervals
  through untouched for specialized input hardware.
- **Device-aware filtering** — devices identified via Raw Input as non-mouse
  are bypassed, and specific mice can be added to a persistent ignore list.
- **Pause anytime** — from the status pill in the titlebar or the tray menu.
- **Remote Desktop bypass** — optionally disable filtering inside RDP
  sessions.
- **Start with Windows** — launches silently in the tray at login, and the
  registered path is repaired automatically if you move the executable.
- **Portable and self-contained** — one `moulet.exe`, settings in a plain
  TOML file. No installer, no runtime, no administrator rights required.

## Requirements

- Windows 10 or Windows 11 (64-bit)
- Nothing else — no .NET runtime, drivers, or services to install

## Download and Run

1. Download the latest `moulet.exe` from the
   [Releases page](https://github.com/vioku/moulet/releases/latest), or
   build it yourself ([Building and Development](#building-and-development)).
2. Run it. The settings window opens and a Moulet icon appears in the
   system tray.
3. Close the window whenever you like — Moulet keeps running in the tray.
   Click the tray icon to open it again, or right-click it for the menu
   (Open, Pause/Resume Filtering, Exit).
4. Optionally enable **Start with Windows** in Advanced settings so Moulet
   starts by itself at the next login.

## Quick Start

1. **Pick a channel** — Left, Right, Middle, X1, X2, or Wheel in the sidebar
   (Expanded mode, 740 px) or the tab strip (Compact mode, 380 px; switch
   with the expand button in the titlebar).
2. **Enable the channel** with its toggle, then set the threshold slider.
   The slider is the *minimum interval between clicks*: a press arriving
   faster than this after the previous release is treated as switch bounce
   and dropped. The default 50 ms catches typical bounce while leaving
   normal double-clicks (usually well over 100 ms apart) untouched.
3. **Test it live** — the live-test strip bars each recent event by
   outcome (passed, filtered, leaked, or held), the summary line shows
   the last interval and verdict, and the event log lists recent
   decisions. Click and scroll anywhere to verify your setting.
4. **Tune gradually** — still seeing false double-clicks? Raise the
   threshold in small steps (for example 70 ms, then 90 ms). If your own
   intentional double-clicks start disappearing, you went too far — lower
   it again until both behave.
5. **Advanced options** (only if you need them):
   - *Drag-and-drop fix* — enable only when files keep dropping mid-drag.
   - *Ignore last active* — move the cursor with a second mouse or tablet
     you want excluded, then add it to the ignore list.
   - *Bypass in Remote Desktop sessions* — enable if double-clicks stop
     working when you control this PC over RDP.
6. **Pause filtering** with the status pill in the titlebar or the tray
   menu.

Slider changes apply immediately; the settings file is written afterwards
(debounced), and toggles are saved right away.

## How It Works

A mechanical mouse switch does not close cleanly when worn: one physical
press can electrically flap open and closed several times within a few
milliseconds — *switch bounce*. Windows faithfully reports each flap as a
real click.

Moulet measures the time between events using a low-level Windows mouse
hook (`WH_MOUSE_LL`) and drops presses that arrive implausibly soon:

```text
release ── 20 ms ──⌁ bounced press      → dropped (and its release too)
release ── 180 ms ──✓ intentional click  → passed through
```

The same idea covers the other failure modes:

- **Wheel jitter** — a worn encoder briefly reports the opposite scroll
  direction. Reversed ticks inside the wheel window are dropped outright,
  and the first tick of a later reversal is held until a second consecutive
  tick confirms the new direction; same-direction scrolling is never touched.
- **Drag-and-drop lock** — after you press, hold, and move far enough, short
  accidental releases are ignored. The drag only ends when you actually
  release after the mouse has been quiet for the release delay.

Moulet compensates in software; it cannot repair the physical switch. A
severely worn mouse will eventually need replacement, but Moulet typically
buys it a long, well-behaved second life.

## Configuration

Settings are stored in plain TOML at:

```text
%APPDATA%\moulet\config.toml
```

The file is created with defaults on first run and written by the UI.
Manual edits are picked up at the next start. Omitted keys fall back to
these defaults:

| Key | Default | Meaning |
| --- | --- | --- |
| `left_threshold_ms` | `50` | Left-button debounce threshold (0–200) |
| `right_threshold_ms`, `middle_threshold_ms`, `x1_threshold_ms`, `x2_threshold_ms` | off | Same, per button |
| `wheel_threshold_ms` | off | Reverse-scroll jitter window (0–200) |
| `min_delay_ms` | off | Intervals at or below this always pass (0–200) |
| `drag_start_ms` + `drag_release_ms` | off | Drag lock; both keys required (0–2000 / 0–500) |
| `bypass_remote_desktop` | `false` | Skip filtering in RDP sessions |
| `start_with_windows` | `false` | Launch hidden in the tray at login |
| `ignored_devices` | `[]` | Raw Input device paths excluded from filtering |

Diagnostics and crash logs: panics in release builds are appended to
`%LOCALAPPDATA%\moulet\crashlog.txt` — include that file when reporting a
crash.

## Uninstall

1. If enabled, turn off **Start with Windows** in Advanced settings (or
   delete the `Moulet` value under
   `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`).
2. Right-click the tray icon → **Exit**, then delete `moulet.exe`.
3. Optionally remove `%APPDATA%\moulet\` and `%LOCALAPPDATA%\moulet\`.

## FAQ and Troubleshooting

**My intentional double-clicks stopped working.**
Your threshold is too high for your clicking speed. Lower it in small steps
and watch the intervals in the live test.

**It still double-clicks sometimes.**
Raise the threshold gradually. All thresholds cap at 200 ms by design — if
a switch bounces longer than that, it is beyond what software timing can
reasonably separate from real clicks.

**Files drop in the middle of a drag.**
Enable the experimental drag-and-drop fix in Advanced settings. Keep the
mouse still for the release delay (default 150 ms) before letting go.

**Double-clicks don't work over Remote Desktop.**
Enable **Bypass in Remote Desktop sessions** in Advanced settings.

**Another mouse or a graphics tablet clicks strangely.**
Move the cursor with that device, open Advanced settings, and choose
**Ignore last active** to exclude it permanently.

**I closed the window and thought Moulet quit.**
It did not — closing hides Moulet to the tray to save memory. Check the
notification area (including the overflow chevron `^`).

**I moved `moulet.exe` to another folder.**
If **Start with Windows** is enabled, Moulet repairs the registered path
automatically the next time it starts.

**Is Moulet safe with anti-cheat software (VAC, EAC, BattlEye)?**
Moulet uses the standard Windows accessibility hook (`WH_MOUSE_LL`) only to
observe and swallow rapid bounce events. It does not inject code into other
processes, read or write their memory, modify game files, or synthesize
clicks. No third-party tool can be guaranteed compatible with every future
anti-cheat version, so use alongside protected games is at your discretion.

---

## For Developers

Moulet is a Windows tray utility written from scratch in Rust + Slint.
Its filtering combines per-button thresholds with paired-release handling,
wheel direction awareness, drag lock, and Raw Input device handling.

### Architecture

Three crates, split by what depends on the operating system:

| Crate | Responsibility |
| --- | --- |
| `moulet-core` | Pure, allocation-free filter state machine (`ClickFilter`), settings schema with clamping, normalized event vocabulary. No Win32, no UI — fully unit-tested. |
| `moulet-platform` | All Win32: `WH_MOUSE_LL` hook thread, Raw Input message-only window and device cache, autostart registry entry, single-instance mutex, RDP detection, DWM corner styling. |
| `moulet-app` | The `moulet.exe` binary: lazy Slint window, native tray icon, TOML config persistence, CLI parsing, crash-log panic hook. |

Two threads cooperate:

- **Hook thread** — owns the hook and a hidden Raw Input window. It pumps
  its own message loop, translates each event, asks `ClickFilter` for a
  `Pass`/`Suppress` decision, and forwards or swallows accordingly.
  Settings reach it as a thread-local snapshot refreshed only when a
  generation counter changes; the callback is wrapped in `catch_unwind` and
  always falls back to `CallNextHookEx` on error. Reports for the UI travel
  over a bounded channel (`try_send`, dropped when full) and are only
  produced while the settings window is actually open.
- **UI thread** — Slint event loop with the tray icon always alive. The
  settings window is created lazily on open and dropped on close.

```mermaid
flowchart LR
    M["Mouse / touchpad"] --> LL["WH_MOUSE_LL"]
    M --> RI["WM_INPUT"]
    subgraph HT["Hook thread"]
        DEV["Device cache (≤32)"] -.-> CB["Hook callback"]
        LL --> CB --> F["ClickFilter (core)"]
        F -- Pass --> NEXT["CallNextHookEx"]
        F -- Suppress --> DROP["Return 1"]
    end
    RI --> DEV
    CB -.->|FilterReport, window open only| WIN["Slint window"]
    WIN -->|settings snapshot + generation| CB
    WIN --> CFG["config.toml"]
```

Filtering semantics, in short:

- A `ButtonDown` arriving `< threshold` after the same button's previous
  release is suppressed and arms suppression of its paired `ButtonUp`
  (which does not update the release timestamp, so chained bounces are
  measured from the last legitimate release).
- Tick arithmetic is wrapping `u32` subtraction, matching Windows' 49.7-day
  millisecond counter.
- Wheel filtering is two-layered per axis: reversed ticks inside the
  threshold window are suppressed outright, and after the window a reversal
  must be confirmed by two consecutive ticks in the new direction (the
  first is held). Same-direction events always pass. A 0 ms threshold
  disables the wheel fix entirely.
- Drag lock (left button, experimental) engages after the button is held
  for at least `drag_start_ms` and moved more than 5 px; while engaged,
  spurious presses and premature releases are suppressed until the mouse
  has been quiet for `drag_release_ms`. Disabling the feature mid-drag
  resets the state immediately.
- Injected events, a paused filter, an active RDP bypass, and devices
  identified as non-mouse or ignored are passed through untouched.

### Performance Notes

- **Lazy window** — `MainWindow` is constructed on open and dropped on
  close, freeing the software-renderer's framebuffer, font caches, and UI
  models. The working set is explicitly trimmed after closing; idle memory
  in the tray therefore stays low. Judge footprint by Private Bytes, not
  only by the trimmed working set shown in Task Manager.
- **Software renderer** — Slint's software backend with fully custom
  controls: no GPU context, no OpenGL/Direct3D allocations.
- **Debounced persistence** — dragging a slider pushes settings to the hook
  live but writes the config file at most once after 350 ms of quiet;
  toggles persist immediately.
- **Size-optimized release** — `opt-level = "s"`, LTO, single codegen unit,
  stripped symbols; the result is one self-contained executable of roughly
  10 MB with no runtime to install.

### Project Structure

```text
moulet/
├── Cargo.toml                  # Workspace, shared deps/lints, release profile
├── crates/
│   ├── core/                   # moulet-core (pure filter logic)
│   │   └── src/                # lib.rs, events.rs, settings.rs, filter.rs
│   ├── platform/               # moulet-platform (Win32 layer)
│   │   └── src/                # hook.rs, raw_input.rs, autostart.rs,
│   │                           # remote_session.rs, single_instance.rs,
│   │                           # memory.rs, window.rs
│   └── app/                    # moulet-app -> moulet.exe
│       ├── assets/             # tray-icon.png, titlebar-icon.png, moulet.ico
│       ├── src/                # main.rs, app.rs, ui_bridge.rs, config.rs,
│       │                       # cli.rs, logging.rs
│       └── ui/                 # main.slint, tray.slint, theme.slint,
│                               # components/ (title_bar, toggle_switch,
│                               # slider_row, live_test_pane, advanced_pane)
└── docs/
    └── screenshots/            # README screenshots
```

### Building and Development

Requirements: Windows 10/11 and stable Rust 1.95 or later.

```powershell
cargo build --release            # -> target\release\moulet.exe
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Debug builds keep a console for `[moulet]` diagnostic lines; release
builds use the Windows GUI subsystem (no console window) and append panics
to the crash log instead.

### Command-Line Reference

```text
Usage: moulet [--no-hook] [--hidden] [--interactive]

Options:
      --no-hook, -nohook         Run without installing the mouse hook
      --hidden                   Start in the system tray, window hidden
      --interactive, -i          Show the settings window on startup (default)
  -h, --help                     Show usage
```

### License

Released under the MIT License. See the [Changelog](CHANGELOG.md) for
notable changes by version.
