//! User settings: per-button click thresholds and compatibility options.
//!
//! Thresholds are `Option<u16>`: `None` disables filtering for that input.
//! Values are milliseconds and are clamped to the ranges the UI slider can
//! produce.

use crate::MouseButton;
use serde::{Deserialize, Serialize};

/// Default double-click threshold for the left button.
pub const DEFAULT_LEFT_THRESHOLD_MS: u16 = 50;
/// Default reverse-scroll block window when the wheel jitter fix is enabled.
pub const DEFAULT_WHEEL_THRESHOLD_MS: u16 = 110;
/// Maximum threshold any slider can produce.
pub const MAX_THRESHOLD_MS: u16 = 200;
/// Default drag start delay, used when the user enables drag correction.
pub const DEFAULT_DRAG_START_MS: u16 = 1000;
/// Maximum drag start delay.
pub const MAX_DRAG_START_MS: u16 = 2000;
/// Default drag release delay, used when the user enables drag correction.
pub const DEFAULT_DRAG_RELEASE_MS: u16 = 150;
/// Maximum drag release delay.
pub const MAX_DRAG_RELEASE_MS: u16 = 500;

/// Every user-facing setting Moulet persists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Minimum ms between an `Up` and the next `Down` for the left button.
    pub left_threshold_ms: Option<u16>,
    pub right_threshold_ms: Option<u16>,
    pub middle_threshold_ms: Option<u16>,
    pub x1_threshold_ms: Option<u16>,
    pub x2_threshold_ms: Option<u16>,
    /// Wheel jitter threshold; `None` disables the wheel fix.
    pub wheel_threshold_ms: Option<u16>,
    /// Clicks arriving within this gap are always allowed (touch workaround).
    pub min_delay_ms: Option<u16>,
    /// Drag correction is enabled only when both drag delays are set.
    pub drag_start_ms: Option<u16>,
    pub drag_release_ms: Option<u16>,
    /// Skip filtering entirely during Remote Desktop sessions.
    pub bypass_remote_desktop: bool,
    /// Launch Moulet automatically when the user logs in.
    pub start_with_windows: bool,
    /// Raw-input device paths excluded from filtering (case-insensitive).
    pub ignored_devices: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            left_threshold_ms: Some(DEFAULT_LEFT_THRESHOLD_MS),
            right_threshold_ms: None,
            middle_threshold_ms: None,
            x1_threshold_ms: None,
            x2_threshold_ms: None,
            wheel_threshold_ms: None,
            min_delay_ms: None,
            drag_start_ms: None,
            drag_release_ms: None,
            bypass_remote_desktop: false,
            start_with_windows: false,
            ignored_devices: Vec::new(),
        }
    }
}

impl Settings {
    /// Threshold configured for one button, if filtering is enabled for it.
    #[must_use]
    pub fn threshold_for(&self, button: MouseButton) -> Option<u16> {
        match button {
            MouseButton::Left => self.left_threshold_ms,
            MouseButton::Right => self.right_threshold_ms,
            MouseButton::Middle => self.middle_threshold_ms,
            MouseButton::XButton1 => self.x1_threshold_ms,
            MouseButton::XButton2 => self.x2_threshold_ms,
        }
    }

    /// Whether the experimental drag-and-drop correction is active.
    /// Both delays must be set; a single delay alone leaves drag correction off.
    #[must_use]
    pub fn is_drag_correction_enabled(&self) -> bool {
        self.drag_start_ms.is_some() && self.drag_release_ms.is_some()
    }

    /// Whether `device_path` is on the ignore list (case-insensitive,
    /// because Windows device paths are case-insensitive).
    #[must_use]
    pub fn is_device_ignored(&self, device_path: &str) -> bool {
        self.ignored_devices
            .iter()
            .any(|path| path.eq_ignore_ascii_case(device_path))
    }

    /// Clamp every numeric field to its UI range and normalize the ignore
    /// list. Call this after loading persisted settings, so hand-edited
    /// values can never reach the filter or the sliders out of range.
    pub fn clamp_loaded(&mut self) {
        fn clamp(value: &mut Option<u16>, max: u16) {
            *value = value.map(|v| v.min(max));
        }
        clamp(&mut self.left_threshold_ms, MAX_THRESHOLD_MS);
        clamp(&mut self.right_threshold_ms, MAX_THRESHOLD_MS);
        clamp(&mut self.middle_threshold_ms, MAX_THRESHOLD_MS);
        clamp(&mut self.x1_threshold_ms, MAX_THRESHOLD_MS);
        clamp(&mut self.x2_threshold_ms, MAX_THRESHOLD_MS);
        clamp(&mut self.wheel_threshold_ms, MAX_THRESHOLD_MS);
        clamp(&mut self.min_delay_ms, MAX_THRESHOLD_MS);
        clamp(&mut self.drag_start_ms, MAX_DRAG_START_MS);
        clamp(&mut self.drag_release_ms, MAX_DRAG_RELEASE_MS);

        // Trim blanks and drop duplicates differing only by case.
        let mut seen: Vec<String> = Vec::with_capacity(self.ignored_devices.len());
        self.ignored_devices.retain(|path| {
            let path = path.trim();
            if path.is_empty() || seen.iter().any(|p| p.eq_ignore_ascii_case(path)) {
                false
            } else {
                seen.push(path.to_owned());
                true
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_expected_values() {
        let settings = Settings::default();
        assert_eq!(settings.left_threshold_ms, Some(50));
        assert_eq!(settings.right_threshold_ms, None);
        assert_eq!(settings.middle_threshold_ms, None);
        assert_eq!(settings.x1_threshold_ms, None);
        assert_eq!(settings.x2_threshold_ms, None);
        assert_eq!(settings.wheel_threshold_ms, None);
        assert_eq!(settings.min_delay_ms, None);
        assert!(!settings.is_drag_correction_enabled());
        assert!(!settings.bypass_remote_desktop);
        assert!(!settings.start_with_windows);
        assert!(settings.ignored_devices.is_empty());
    }

    #[test]
    fn threshold_for_maps_each_button() {
        let settings = Settings {
            right_threshold_ms: Some(80),
            x2_threshold_ms: Some(0),
            ..Settings::default()
        };
        assert_eq!(settings.threshold_for(MouseButton::Left), Some(50));
        assert_eq!(settings.threshold_for(MouseButton::Right), Some(80));
        assert_eq!(settings.threshold_for(MouseButton::Middle), None);
        assert_eq!(settings.threshold_for(MouseButton::XButton1), None);
        assert_eq!(settings.threshold_for(MouseButton::XButton2), Some(0));
    }

    #[test]
    fn drag_correction_requires_both_delays() {
        let mut settings = Settings {
            drag_start_ms: Some(DEFAULT_DRAG_START_MS),
            ..Settings::default()
        };
        assert!(!settings.is_drag_correction_enabled());
        settings.drag_release_ms = Some(DEFAULT_DRAG_RELEASE_MS);
        assert!(settings.is_drag_correction_enabled());
    }

    #[test]
    fn clamp_loaded_limits_values_and_dedupes_devices() {
        let mut settings = Settings {
            left_threshold_ms: Some(999),
            drag_start_ms: Some(9999),
            drag_release_ms: Some(9999),
            ignored_devices: vec![
                r"\\?\HID#VID_1234".to_owned(),
                r"\\?\hid#vid_1234".to_owned(),
                "  ".to_owned(),
            ],
            ..Settings::default()
        };
        settings.clamp_loaded();
        assert_eq!(settings.left_threshold_ms, Some(MAX_THRESHOLD_MS));
        assert_eq!(settings.drag_start_ms, Some(MAX_DRAG_START_MS));
        assert_eq!(settings.drag_release_ms, Some(MAX_DRAG_RELEASE_MS));
        assert_eq!(settings.ignored_devices, [r"\\?\HID#VID_1234"]);
        assert!(settings.is_device_ignored(r"\\?\hid#VID_1234"));
    }
}
