//! Mapping between `moulet_core::Settings`, `FilterReport`, and Slint UI
//! properties. Kept separate from `app.rs` so lifecycle management and UI
//! data-binding stay small and readable.

use std::collections::VecDeque;
use std::rc::Rc;

use moulet_core::{
    DEFAULT_DRAG_RELEASE_MS, DEFAULT_DRAG_START_MS, DEFAULT_LEFT_THRESHOLD_MS, Decision,
    FilterInput, FilterReport, MAX_DRAG_RELEASE_MS, MAX_DRAG_START_MS, MAX_THRESHOLD_MS,
    MouseButton, Settings,
};
use slint::{ModelRc, SharedString, VecModel};

use crate::{LogRow, MainWindow};

pub const MAX_LOG_ENTRIES: usize = 50;

/// Full channel header title shown in Expanded Mode.
pub const fn channel_title(idx: usize) -> &'static str {
    match idx {
        0 => "LEFT BUTTON",
        1 => "RIGHT BUTTON",
        2 => "MIDDLE BUTTON",
        3 => "X1 BUTTON",
        4 => "X2 BUTTON",
        5 => "SCROLL WHEEL",
        _ => "CHANNEL",
    }
}

/// Short channel code shown in the Event Log table (`L`, `R`, `M`, `X1`, `X2`, `W`).
pub const fn short_channel(input: FilterInput) -> &'static str {
    match input {
        FilterInput::Button(MouseButton::Left) => "L",
        FilterInput::Button(MouseButton::Right) => "R",
        FilterInput::Button(MouseButton::Middle) => "M",
        FilterInput::Button(MouseButton::XButton1) => "X1",
        FilterInput::Button(MouseButton::XButton2) => "X2",
        FilterInput::Wheel(_) => "W",
    }
}

/// Get the optional threshold for segmented index `0..=5`.
pub fn threshold_for_index(settings: &Settings, idx: usize) -> Option<u16> {
    match idx {
        0 => settings.left_threshold_ms,
        1 => settings.right_threshold_ms,
        2 => settings.middle_threshold_ms,
        3 => settings.x1_threshold_ms,
        4 => settings.x2_threshold_ms,
        5 => settings.wheel_threshold_ms,
        _ => None,
    }
}

/// Mutate the optional threshold for segmented index `0..=5`.
pub fn set_threshold_for_index(settings: &mut Settings, idx: usize, value: Option<u16>) {
    let clamped = value.map(|v| v.min(MAX_THRESHOLD_MS));
    match idx {
        0 => settings.left_threshold_ms = clamped,
        1 => settings.right_threshold_ms = clamped,
        2 => settings.middle_threshold_ms = clamped,
        3 => settings.x1_threshold_ms = clamped,
        4 => settings.x2_threshold_ms = clamped,
        5 => settings.wheel_threshold_ms = clamped,
        _ => {}
    }
}

/// Push per-channel blocked counters onto the UI.
pub fn sync_channel_counts(ui: &MainWindow, counts: [u64; 6]) {
    ui.set_left_count(counts[0].min(i32::MAX as u64) as i32);
    ui.set_right_count(counts[1].min(i32::MAX as u64) as i32);
    ui.set_middle_count(counts[2].min(i32::MAX as u64) as i32);
    ui.set_x1_count(counts[3].min(i32::MAX as u64) as i32);
    ui.set_x2_count(counts[4].min(i32::MAX as u64) as i32);
    ui.set_wheel_count(counts[5].min(i32::MAX as u64) as i32);
}

/// Synchronize all settings-driven properties onto an open `MainWindow`.
pub fn sync_settings_to_ui(
    ui: &MainWindow,
    settings: &Settings,
    selected_idx: usize,
    cached_thresholds: &[u16; 6],
    ignored_model: &Rc<VecModel<SharedString>>,
) {
    ui.set_left_active(settings.left_threshold_ms.is_some());
    ui.set_right_active(settings.right_threshold_ms.is_some());
    ui.set_middle_active(settings.middle_threshold_ms.is_some());
    ui.set_x1_active(settings.x1_threshold_ms.is_some());
    ui.set_x2_active(settings.x2_threshold_ms.is_some());
    ui.set_wheel_active(settings.wheel_threshold_ms.is_some());

    let selected_val = threshold_for_index(settings, selected_idx);
    ui.set_selected_input(selected_idx as i32);
    ui.set_selected_channel_title(channel_title(selected_idx).into());
    ui.set_selected_enabled(selected_val.is_some());
    ui.set_selected_threshold(i32::from(
        selected_val.unwrap_or_else(|| cached_thresholds[selected_idx.min(5)]),
    ));

    let drag_on = settings.is_drag_correction_enabled();
    ui.set_drag_fix_enabled(drag_on);
    ui.set_drag_start_ms(i32::from(
        settings
            .drag_start_ms
            .unwrap_or(DEFAULT_DRAG_START_MS)
            .min(MAX_DRAG_START_MS),
    ));
    ui.set_drag_release_ms(i32::from(
        settings
            .drag_release_ms
            .unwrap_or(DEFAULT_DRAG_RELEASE_MS)
            .min(MAX_DRAG_RELEASE_MS),
    ));

    ui.set_min_delay_enabled(settings.min_delay_ms.is_some());
    ui.set_min_delay_ms(i32::from(
        settings.min_delay_ms.unwrap_or(0).min(MAX_THRESHOLD_MS),
    ));

    ui.set_bypass_rdp(settings.bypass_remote_desktop);
    ui.set_start_with_windows(settings.start_with_windows);

    let devices: Vec<SharedString> = settings
        .ignored_devices
        .iter()
        .map(SharedString::from)
        .collect();
    ignored_model.set_vec(devices);
    ui.set_ignored_devices(ModelRc::from(ignored_model.clone()));
}

/// Apply one [`FilterReport`] to the Live Test Pad and bounded Event Log table.
pub fn apply_report(
    ui: &MainWindow,
    report: FilterReport,
    log_rows: &mut VecDeque<LogRow>,
    log_model: &Rc<VecModel<LogRow>>,
) {
    let suppressed = report.decision == Decision::Suppress;
    let time_str = report
        .delta_ms
        .map_or_else(|| "--".to_owned(), |ms| format!("{ms}ms"));
    let event_label = if suppressed {
        report.reason.map_or("Filtered", |r| r.label())
    } else {
        "Pass"
    };

    ui.set_last_test_delta(time_str.as_str().into());
    ui.set_last_test_suppressed(suppressed);
    ui.set_last_test_verdict(
        if suppressed {
            "[ BLOCKED ]"
        } else {
            "[ PASSED ]"
        }
        .into(),
    );
    ui.set_last_test_detail(
        if suppressed {
            format!("{event_label} filtered")
        } else {
            format!("{} passed", report.input.label())
        }
        .into(),
    );

    let row = LogRow {
        time: time_str.into(),
        channel: short_channel(report.input).into(),
        event: event_label.into(),
        suppressed,
    };

    if log_rows.len() >= MAX_LOG_ENTRIES {
        log_rows.pop_back();
    }
    log_rows.push_front(row);
    log_model.set_vec(log_rows.iter().cloned().collect::<Vec<_>>());
}

/// Build the initial cached slider values (used when toggling an input on).
pub fn initial_threshold_cache(settings: &Settings) -> [u16; 6] {
    [
        settings
            .left_threshold_ms
            .unwrap_or(DEFAULT_LEFT_THRESHOLD_MS),
        settings
            .right_threshold_ms
            .unwrap_or(DEFAULT_LEFT_THRESHOLD_MS),
        settings
            .middle_threshold_ms
            .unwrap_or(DEFAULT_LEFT_THRESHOLD_MS),
        settings
            .x1_threshold_ms
            .unwrap_or(DEFAULT_LEFT_THRESHOLD_MS),
        settings
            .x2_threshold_ms
            .unwrap_or(DEFAULT_LEFT_THRESHOLD_MS),
        settings
            .wheel_threshold_ms
            .unwrap_or(DEFAULT_LEFT_THRESHOLD_MS),
    ]
}
