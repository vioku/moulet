//! Mapping between `moulet_core::Settings`, `FilterReport`, and Slint UI
//! properties. Kept separate from `app.rs` so lifecycle management and UI
//! data-binding stay small and readable.

use std::collections::VecDeque;
use std::rc::Rc;

use moulet_core::{
    DEFAULT_DRAG_RELEASE_MS, DEFAULT_DRAG_START_MS, DEFAULT_LEFT_THRESHOLD_MS,
    DEFAULT_WHEEL_THRESHOLD_MS, Decision, FilterInput, FilterReport, MAX_DRAG_RELEASE_MS,
    MAX_DRAG_START_MS, MAX_THRESHOLD_MS, MouseButton, Settings,
};
use slint::{ModelRc, SharedString, VecModel};

use crate::{LiveTick, LogRow, MainWindow};

pub const MAX_LOG_ENTRIES: usize = 50;
/// Number of bars the live-test strip shows per channel. Must match
/// `capacity` in `live_test_pane.slint` so the bars fill the full width.
pub const MAX_LIVE_TICKS: usize = 40;

/// How one raw event is presented in the live test. The same four kinds
/// drive the strip bar colour, the verdict badge, and the event table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EventKind {
    /// Ordinary event that passed.
    Normal = 0,
    /// Looked like noise and the filter blocked it.
    Filtered = 1,
    /// Looked like noise but reached applications (not filtered).
    Leaked = 2,
    /// Blocked by the filter although it was not judged to be noise
    /// (e.g. the first tick of a possible direction reversal).
    Held = 3,
}

const fn classify(report: &FilterReport) -> EventKind {
    match (report.decision, report.jitter) {
        (Decision::Suppress, true) => EventKind::Filtered,
        (Decision::Pass, true) => EventKind::Leaked,
        (Decision::Suppress, false) => EventKind::Held,
        (Decision::Pass, false) => EventKind::Normal,
    }
}

/// Channel index `0..=5` (`Left..X2`, `Wheel`) a report belongs to.
const fn channel_index(input: FilterInput) -> usize {
    match input {
        FilterInput::Button(button) => button.index(),
        FilterInput::Wheel(_) => 5,
    }
}

/// Map a tick's kind when a retroactive sandwich verdict proves it was
/// jitter: a passed tick becomes Leaked, a held (suppressed) tick becomes
/// Filtered; ticks already judged jitter stay as they are.
const fn relabeled_kind(kind: i32) -> i32 {
    match kind {
        0 => EventKind::Leaked as i32,
        3 => EventKind::Filtered as i32,
        other => other,
    }
}

/// Reclassify the most recent `count` ticks of one wheel axis in the strip.
fn relabel_previous_ticks(ticks: &mut VecDeque<LiveTick>, axis: i8, count: u8) {
    let mut remaining = usize::from(count);
    for tick in ticks.iter_mut().rev() {
        if remaining == 0 {
            break;
        }
        if tick.axis == i32::from(axis) {
            tick.kind = relabeled_kind(tick.kind);
            remaining -= 1;
        }
    }
}

/// Reclassify the most recent `count` log rows belonging to one wheel axis.
fn relabel_previous_log_rows(
    rows: &mut VecDeque<LogRow>,
    axes: &VecDeque<i8>,
    axis: i8,
    count: u8,
) {
    let mut remaining = usize::from(count);
    for idx in (0..rows.len()).rev() {
        if remaining == 0 {
            break;
        }
        if axes.get(idx) == Some(&axis) {
            rows[idx].kind = relabeled_kind(rows[idx].kind);
            remaining -= 1;
        }
    }
}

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
    ui.set_wheel_active(settings.wheel_threshold_ms.is_some_and(|ms| ms > 0));

    let selected_val = threshold_for_index(settings, selected_idx);
    ui.set_selected_input(selected_idx as i32);
    ui.set_selected_channel_title(channel_title(selected_idx).into());
    // The wheel treats 0 ms as off (see ClickFilter), so mirror that here.
    ui.set_selected_enabled(if selected_idx == 5 {
        selected_val.is_some_and(|ms| ms > 0)
    } else {
        selected_val.is_some()
    });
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

/// Rebuild the strip model so it shows the ticks of the selected channel.
pub fn sync_live_ticks(
    model: &Rc<VecModel<LiveTick>>,
    ticks: &[VecDeque<LiveTick>; 6],
    selected: usize,
) {
    model.set_vec(ticks[selected.min(5)].iter().cloned().collect::<Vec<_>>());
}

/// Mutable UI state [`apply_report`] writes into, grouped into one value
/// so the call signature stays small.
pub struct ReportSink<'a> {
    pub log_rows: &'a mut VecDeque<LogRow>,
    pub log_axes: &'a mut VecDeque<i8>,
    pub log_model: &'a Rc<VecModel<LogRow>>,
    pub live_ticks: &'a mut [VecDeque<LiveTick>; 6],
    pub tick_model: &'a Rc<VecModel<LiveTick>>,
}

/// Format an inter-event delta for the fixed-width TIME/summary columns:
/// values above 9999 ms collapse to `9999+ms` so the text never outgrows
/// its slot when the user pauses between clicks.
fn format_delta(ms: u32) -> String {
    if ms > 9_999 {
        "9999+ms".to_owned()
    } else {
        format!("{ms}ms")
    }
}

/// Apply one [`FilterReport`] to the live test strip, summary, and event table.
///
/// The strip and summary follow the *selected* channel; the table logs every
/// channel. Colours come from [`classify`], which is derived from the raw
/// event, so a leaked jitter is never drawn as filtered. A report whose
/// `retro_jitter` is non-zero first reclassifies that many preceding ticks
/// of the same wheel axis in both the strip and the table.
pub fn apply_report(ui: &MainWindow, report: FilterReport, sink: &mut ReportSink, selected: usize) {
    let kind = classify(&report);
    let is_wheel = matches!(report.input, FilterInput::Wheel(_));
    let channel = channel_index(report.input);
    let time_str = report
        .delta_ms
        .map_or_else(|| "--".to_owned(), format_delta);
    let reason = report.reason.map_or("Filtered", |r| r.label());
    let event_label: &str = match kind {
        EventKind::Normal => "Pass",
        EventKind::Filtered => reason,
        EventKind::Leaked if is_wheel => "Jitter leaked",
        EventKind::Leaked => "Bounce leaked",
        EventKind::Held if is_wheel => "Reversal held",
        EventKind::Held => reason,
    };

    let axis_idx: i8 = match report.input {
        FilterInput::Wheel(axis) => axis.index() as i8,
        FilterInput::Button(_) => -1,
    };
    if report.retro_jitter > 0 && is_wheel {
        relabel_previous_ticks(&mut sink.live_ticks[channel], axis_idx, report.retro_jitter);
        relabel_previous_log_rows(sink.log_rows, sink.log_axes, axis_idx, report.retro_jitter);
    }

    let ticks = &mut sink.live_ticks[channel];
    if ticks.len() >= MAX_LIVE_TICKS {
        ticks.pop_front();
    }
    ticks.push_back(LiveTick {
        lane: i32::from(is_wheel && report.wheel_sign < 0),
        kind: kind as i32,
        axis: i32::from(axis_idx),
    });

    if channel == selected {
        sync_live_ticks(sink.tick_model, sink.live_ticks, selected);
        ui.set_last_test_delta(time_str.as_str().into());
        ui.set_last_test_kind(kind as i32);
        ui.set_last_test_verdict(
            match kind {
                EventKind::Normal => "[ PASSED ]",
                EventKind::Filtered => "[ FILTERED ]",
                EventKind::Leaked => "[ LEAKED ]",
                EventKind::Held => "[ HELD ]",
            }
            .into(),
        );
        ui.set_last_test_detail(
            match kind {
                EventKind::Normal => format!("{} passed", report.input.label()),
                EventKind::Filtered => format!("{event_label} blocked"),
                EventKind::Leaked => "Suspected noise reached applications".to_owned(),
                EventKind::Held if is_wheel => "Blocked until direction is confirmed".to_owned(),
                EventKind::Held => format!("{event_label} blocked by threshold"),
            }
            .into(),
        );
    }

    let row = LogRow {
        time: time_str.into(),
        channel: short_channel(report.input).into(),
        event: event_label.into(),
        kind: kind as i32,
    };

    // Newest goes last: the Slint table appends at the bottom and pins the
    // follow-scroll position there.
    if sink.log_rows.len() >= MAX_LOG_ENTRIES {
        sink.log_rows.pop_front();
        sink.log_axes.pop_front();
    }
    sink.log_rows.push_back(row);
    sink.log_axes.push_back(axis_idx);
    sink.log_model
        .set_vec(sink.log_rows.iter().cloned().collect::<Vec<_>>());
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
            .unwrap_or(DEFAULT_WHEEL_THRESHOLD_MS),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relabelled_kind_maps_pass_and_held_to_jitter_kinds() {
        assert_eq!(relabeled_kind(0), EventKind::Leaked as i32);
        assert_eq!(relabeled_kind(3), EventKind::Filtered as i32);
        // Already jitter kinds stay untouched.
        assert_eq!(relabeled_kind(1), 1);
        assert_eq!(relabeled_kind(2), 2);
    }

    #[test]
    fn relabel_previous_ticks_only_touches_matching_axis() {
        let mut ticks: VecDeque<LiveTick> = [
            LiveTick {
                lane: 0,
                kind: 0,
                axis: 0,
            },
            LiveTick {
                lane: 0,
                kind: 0,
                axis: 1,
            },
            LiveTick {
                lane: 0,
                kind: 3,
                axis: 0,
            },
        ]
        .into_iter()
        .collect();

        relabel_previous_ticks(&mut ticks, 0, 1);

        let kinds: Vec<i32> = ticks.iter().map(|t| t.kind).collect();
        // Only the most recent vertical tick (Held) becomes Filtered; the
        // horizontal tick and the older vertical tick are untouched.
        assert_eq!(kinds, [0, 0, 1]);
    }

    #[test]
    fn relabel_previous_log_rows_only_touches_matching_axis() {
        let row = |kind: i32| LogRow {
            time: "31ms".into(),
            channel: "W".into(),
            event: "Pass".into(),
            kind,
        };
        let mut rows: VecDeque<LogRow> = [row(0), row(0), row(3)].into_iter().collect();
        let axes: VecDeque<i8> = [0, 1, 0].into_iter().collect();

        relabel_previous_log_rows(&mut rows, &axes, 0, 2);

        let kinds: Vec<i32> = rows.iter().map(|r| r.kind).collect();
        // Most recent vertical Held -> Filtered, older vertical Pass ->
        // Leaked; the horizontal row in between is untouched.
        assert_eq!(kinds, [2, 0, 1]);
    }

    #[test]
    fn format_delta_caps_at_9999_plus() {
        assert_eq!(format_delta(0), "0ms");
        assert_eq!(format_delta(94), "94ms");
        assert_eq!(format_delta(9_999), "9999ms");
        assert_eq!(format_delta(10_000), "9999+ms");
        assert_eq!(format_delta(3_600_000), "9999+ms");
    }
}
