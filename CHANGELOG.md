# Changelog

All notable changes to Moulet are documented here.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.1] - 2026-12-20

### Fixed

- DWM rounded corners and border are no longer applied to tiny helper
  windows (0x0 windows created by winit/tray left a border dot at the
  top-left of the screen)

## [0.1.0] - 2026-12-20

### Added

- Per-button double-click debounce thresholds for Left, Right, Middle, X1, and X2 buttons
- Scroll-wheel reverse-jitter fix for vertical and horizontal wheels
- Experimental drag-and-drop lock for long left-button drags
- Minimum-delay passthrough for ultra-short click intervals
- Raw Input device awareness: non-mouse devices are bypassed and specific
  devices can be added to a persistent ignore list
- Optional Remote Desktop bypass and Start-with-Windows registration
- Single-instance guard so duplicate hooks can never be installed
- Frameless compact/expanded settings window with a live test pad and event log
- Native tray icon with Open, Pause/Resume Filtering, and Exit actions
- Crash log at `%LOCALAPPDATA%\moulet\crashlog.txt` for GUI builds

### Changed

- The settings window is created lazily and dropped on close (with a
  working-set trim) instead of staying resident while hidden in the tray

### Fixed

- Dragging a slider no longer rewrites the config file on every pointer
  event: changes are pushed to the hook live and persisted debounced

[Unreleased]: https://github.com/vioku/moulet/compare/v0.1.1...HEAD
[0.1.1]: https://github.com/vioku/moulet/releases/tag/v0.1.1
[0.1.0]: https://github.com/vioku/moulet/releases/tag/v0.1.0
