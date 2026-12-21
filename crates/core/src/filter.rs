//! Pure, zero-allocation click/wheel/drag filter state machine, with no
//! Win32 or UI dependencies. All state lives in fixed-size arrays on the
//! stack (~100 bytes total) so the hook callback never allocates.

use crate::{
    Decision, FilterInput, FilterReport, HookEvent, MouseButton, Point, Settings, SuppressReason,
};

/// Minimum cursor travel (in physical pixels) before a held left-click can
/// enter drag-lock mode (5 px).
const DRAG_MOVE_THRESHOLD_PX: i64 = 5;
const DRAG_MOVE_THRESHOLD_SQ: i64 = DRAG_MOVE_THRESHOLD_PX * DRAG_MOVE_THRESHOLD_PX;

#[derive(Debug, Clone, Copy, Default)]
struct ButtonState {
    last_up_ms: Option<u32>,
    suppress_next_up: bool,
}

#[derive(Debug, Clone, Copy, Default)]
struct WheelState {
    /// `-1` for negative delta, `1` for positive delta, `0` if unseen.
    last_sign: i8,
    last_time_ms: u32,
}

#[derive(Debug, Clone, Copy, Default)]
struct DragState {
    holding: bool,
    active: bool,
    down_time_ms: u32,
    down_pos: Point,
    last_move_ms: u32,
}

impl DragState {
    fn begin_hold(&mut self, time_ms: u32, pos: Point) {
        self.holding = true;
        self.active = false;
        self.down_time_ms = time_ms;
        self.down_pos = pos;
        self.last_move_ms = time_ms;
    }

    fn end_hold(&mut self) {
        self.holding = false;
        self.active = false;
    }

    fn reset(&mut self) {
        *self = Self::default();
    }

    fn moved_far_enough(&self, pos: Point) -> bool {
        let dx = i64::from(pos.x) - i64::from(self.down_pos.x);
        let dy = i64::from(pos.y) - i64::from(self.down_pos.y);
        dx * dx + dy * dy > DRAG_MOVE_THRESHOLD_SQ
    }
}

/// Stateful mouse event filter.
///
/// One instance lives on the hook thread. Calling [`process`](Self::process)
/// performs no heap allocation and no I/O.
#[derive(Debug, Clone, Default)]
pub struct ClickFilter {
    buttons: [ButtonState; MouseButton::COUNT],
    wheels: [WheelState; 2],
    drag: DragState,
}

impl ClickFilter {
    /// Create a fresh filter with no prior click history.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Clear all transient suppression, timestamp history, wheel direction,
    /// and drag-lock state.
    ///
    /// Call this when pausing filtering or switching away from an active
    /// session so stale timestamps can never trigger false suppressions on
    /// resume and no button or drag state can ever stay stuck.
    pub fn reset_transient(&mut self) {
        for button in &mut self.buttons {
            button.last_up_ms = None;
            button.suppress_next_up = false;
        }
        self.wheels = [WheelState::default(); 2];
        self.drag.reset();
    }

    /// Evaluate one normalized [`HookEvent`] against the current [`Settings`].
    ///
    /// Returns the hook [`Decision`] and an optional [`FilterReport`] for the
    /// UI test area and activity log.
    pub fn process(
        &mut self,
        event: &HookEvent,
        settings: &Settings,
    ) -> (Decision, Option<FilterReport>) {
        // If drag correction was turned off mid-drag, clear drag state immediately.
        if !settings.is_drag_correction_enabled() && (self.drag.holding || self.drag.active) {
            self.drag.reset();
        }

        match *event {
            HookEvent::ButtonDown {
                button,
                time_ms,
                position,
            } => self.on_button_down(button, time_ms, position, settings),
            HookEvent::ButtonUp {
                button, time_ms, ..
            } => self.on_button_up(button, time_ms, settings),
            HookEvent::Wheel {
                axis,
                delta,
                time_ms,
            } => self.on_wheel(axis, delta, time_ms, settings),
            HookEvent::Move { position, time_ms } => {
                self.on_move(position, time_ms, settings);
                (Decision::Pass, None)
            }
        }
    }

    fn on_button_down(
        &mut self,
        button: MouseButton,
        time_ms: u32,
        position: Point,
        settings: &Settings,
    ) -> (Decision, Option<FilterReport>) {
        // Spurious Down while drag-lock is active on the left button.
        if button == MouseButton::Left && self.drag.active {
            return (
                Decision::Suppress,
                Some(FilterReport {
                    input: FilterInput::Button(button),
                    delta_ms: Some(time_ms.wrapping_sub(self.drag.last_move_ms)),
                    decision: Decision::Suppress,
                    reason: Some(SuppressReason::DragLock),
                }),
            );
        }

        let state = &mut self.buttons[button.index()];
        let delta_ms = state
            .last_up_ms
            .map(|last_up| time_ms.wrapping_sub(last_up));

        if let Some(threshold) = settings.threshold_for(button)
            && let Some(elapsed) = delta_ms
        {
            let allowed_by_min_delay = settings
                .min_delay_ms
                .is_some_and(|min_delay| elapsed <= u32::from(min_delay));

            if !allowed_by_min_delay && elapsed < u32::from(threshold) {
                state.suppress_next_up = true;
                return (
                    Decision::Suppress,
                    Some(FilterReport {
                        input: FilterInput::Button(button),
                        delta_ms: Some(elapsed),
                        decision: Decision::Suppress,
                        reason: Some(SuppressReason::DoubleClick),
                    }),
                );
            }
        }

        // A passing ButtonDown must never inherit an orphaned suppress_next_up
        // flag from a previous bounce whose Up was lost, or the real release
        // would be swallowed and leave the button stuck down.
        state.suppress_next_up = false;

        if button == MouseButton::Left && settings.is_drag_correction_enabled() {
            self.drag.begin_hold(time_ms, position);
        }

        (
            Decision::Pass,
            Some(FilterReport {
                input: FilterInput::Button(button),
                delta_ms,
                decision: Decision::Pass,
                reason: None,
            }),
        )
    }

    fn on_button_up(
        &mut self,
        button: MouseButton,
        time_ms: u32,
        settings: &Settings,
    ) -> (Decision, Option<FilterReport>) {
        if button == MouseButton::Left {
            if self.drag.active {
                if let Some(release_ms) = settings.drag_release_ms {
                    let idle_ms = time_ms.wrapping_sub(self.drag.last_move_ms);
                    if idle_ms < u32::from(release_ms) {
                        return (
                            Decision::Suppress,
                            Some(FilterReport {
                                input: FilterInput::Button(button),
                                delta_ms: Some(idle_ms),
                                decision: Decision::Suppress,
                                reason: Some(SuppressReason::DragLock),
                            }),
                        );
                    }
                }
                self.drag.reset();
                self.buttons[button.index()].last_up_ms = Some(time_ms);
                return (Decision::Pass, None);
            }
            self.drag.end_hold();
        }

        let state = &mut self.buttons[button.index()];
        if state.suppress_next_up {
            state.suppress_next_up = false;
            return (
                Decision::Suppress,
                Some(FilterReport {
                    input: FilterInput::Button(button),
                    delta_ms: None,
                    decision: Decision::Suppress,
                    reason: Some(SuppressReason::PairedUp),
                }),
            );
        }

        state.last_up_ms = Some(time_ms);
        (Decision::Pass, None)
    }

    fn on_wheel(
        &mut self,
        axis: crate::Axis,
        delta: i16,
        time_ms: u32,
        settings: &Settings,
    ) -> (Decision, Option<FilterReport>) {
        if delta == 0 {
            return (Decision::Pass, None);
        }
        let sign: i8 = if delta > 0 { 1 } else { -1 };
        let state = &mut self.wheels[axis.index()];

        if let Some(threshold) = settings.wheel_threshold_ms
            && state.last_sign != 0
            && state.last_sign != sign
        {
            let elapsed = time_ms.wrapping_sub(state.last_time_ms);
            if elapsed < u32::from(threshold) {
                return (
                    Decision::Suppress,
                    Some(FilterReport {
                        input: FilterInput::Wheel(axis),
                        delta_ms: Some(elapsed),
                        decision: Decision::Suppress,
                        reason: Some(SuppressReason::WheelJitter),
                    }),
                );
            }
        }

        state.last_sign = sign;
        state.last_time_ms = time_ms;
        (Decision::Pass, None)
    }

    fn on_move(&mut self, position: Point, time_ms: u32, settings: &Settings) {
        if !self.drag.holding || !settings.is_drag_correction_enabled() {
            return;
        }
        if self.drag.active {
            self.drag.last_move_ms = time_ms;
            return;
        }
        if let Some(start_ms) = settings.drag_start_ms
            && self.drag.moved_far_enough(position)
            && time_ms.wrapping_sub(self.drag.down_time_ms) >= u32::from(start_ms)
        {
            self.drag.active = true;
            self.drag.last_move_ms = time_ms;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Axis;

    const ORIGIN: Point = Point { x: 0, y: 0 };

    fn down(button: MouseButton, time_ms: u32) -> HookEvent {
        HookEvent::ButtonDown {
            button,
            time_ms,
            position: ORIGIN,
        }
    }

    fn up(button: MouseButton, time_ms: u32) -> HookEvent {
        HookEvent::ButtonUp {
            button,
            time_ms,
            position: ORIGIN,
        }
    }

    #[test]
    fn suppresses_bounce_below_threshold_and_its_paired_up() {
        let settings = Settings::default(); // Left = 50 ms
        let mut filter = ClickFilter::new();

        // First real click
        assert_eq!(
            filter.process(&down(MouseButton::Left, 1000), &settings).0,
            Decision::Pass
        );
        assert_eq!(
            filter.process(&up(MouseButton::Left, 1050), &settings).0,
            Decision::Pass
        );

        // Bounce 20 ms after Up -> suppressed, along with its paired Up
        let (dec, report) = filter.process(&down(MouseButton::Left, 1070), &settings);
        assert_eq!(dec, Decision::Suppress);
        assert_eq!(
            report.and_then(|r| r.reason),
            Some(SuppressReason::DoubleClick)
        );
        let (dec, report) = filter.process(&up(MouseButton::Left, 1080), &settings);
        assert_eq!(dec, Decision::Suppress);
        assert_eq!(
            report.and_then(|r| r.reason),
            Some(SuppressReason::PairedUp)
        );

        // Legitimate second click at 1100 (50 ms after original Up at 1050) -> passes
        assert_eq!(
            filter.process(&down(MouseButton::Left, 1100), &settings).0,
            Decision::Pass
        );
    }

    #[test]
    fn threshold_boundary_is_strictly_less_than() {
        let settings = Settings {
            left_threshold_ms: Some(50),
            ..Settings::default()
        };
        let mut filter = ClickFilter::new();

        assert_eq!(
            filter.process(&down(MouseButton::Left, 100), &settings).0,
            Decision::Pass
        );
        assert_eq!(
            filter.process(&up(MouseButton::Left, 200), &settings).0,
            Decision::Pass
        );

        // Exactly 49 ms -> suppress
        assert_eq!(
            filter.process(&down(MouseButton::Left, 249), &settings).0,
            Decision::Suppress
        );
        assert_eq!(
            filter.process(&up(MouseButton::Left, 249), &settings).0,
            Decision::Suppress
        );

        // Exactly 50 ms -> pass
        assert_eq!(
            filter.process(&down(MouseButton::Left, 250), &settings).0,
            Decision::Pass
        );
    }

    #[test]
    fn handles_32bit_tick_wraparound() {
        let settings = Settings {
            left_threshold_ms: Some(50),
            ..Settings::default()
        };
        let mut filter = ClickFilter::new();

        let near_max = u32::MAX - 10;
        assert_eq!(
            filter
                .process(&down(MouseButton::Left, near_max - 20), &settings)
                .0,
            Decision::Pass
        );
        assert_eq!(
            filter
                .process(&up(MouseButton::Left, near_max), &settings)
                .0,
            Decision::Pass
        );

        // 20 ms later wraps past u32::MAX -> elapsed = 20 < 50 -> suppress
        let wrapped_bounce = near_max.wrapping_add(20);
        assert_eq!(
            filter
                .process(&down(MouseButton::Left, wrapped_bounce), &settings)
                .0,
            Decision::Suppress
        );
        assert_eq!(
            filter
                .process(
                    &up(MouseButton::Left, wrapped_bounce.wrapping_add(5)),
                    &settings
                )
                .0,
            Decision::Suppress
        );

        // 60 ms after original Up -> pass
        let wrapped_ok = near_max.wrapping_add(60);
        assert_eq!(
            filter
                .process(&down(MouseButton::Left, wrapped_ok), &settings)
                .0,
            Decision::Pass
        );
    }

    #[test]
    fn min_delay_allows_ultra_short_gaps() {
        let settings = Settings {
            left_threshold_ms: Some(50),
            min_delay_ms: Some(5),
            ..Settings::default()
        };
        let mut filter = ClickFilter::new();

        filter.process(&down(MouseButton::Left, 100), &settings);
        filter.process(&up(MouseButton::Left, 200), &settings);

        // 5 ms <= min_delay (5) -> passes
        assert_eq!(
            filter.process(&down(MouseButton::Left, 205), &settings).0,
            Decision::Pass
        );
        filter.process(&up(MouseButton::Left, 210), &settings);

        // 6 ms > min_delay (5) and < threshold (50) -> suppressed
        assert_eq!(
            filter.process(&down(MouseButton::Left, 216), &settings).0,
            Decision::Suppress
        );
    }

    #[test]
    fn buttons_are_tracked_independently() {
        let settings = Settings {
            left_threshold_ms: Some(50),
            right_threshold_ms: None,
            ..Settings::default()
        };
        let mut filter = ClickFilter::new();

        filter.process(&down(MouseButton::Left, 100), &settings);
        filter.process(&up(MouseButton::Left, 110), &settings);

        // Right button is unaffected by Left's Up timestamp
        assert_eq!(
            filter.process(&down(MouseButton::Right, 115), &settings).0,
            Decision::Pass
        );
        assert_eq!(
            filter.process(&up(MouseButton::Right, 120), &settings).0,
            Decision::Pass
        );
        assert_eq!(
            filter.process(&down(MouseButton::Right, 125), &settings).0,
            Decision::Pass
        );
    }

    #[test]
    fn wheel_fix_suppresses_reverse_jitter_only() {
        let settings = Settings {
            wheel_threshold_ms: Some(100),
            ..Settings::default()
        };
        let mut filter = ClickFilter::new();

        // Fast same-direction scrolling always passes
        assert_eq!(
            filter
                .process(
                    &HookEvent::Wheel {
                        axis: Axis::Vertical,
                        delta: 120,
                        time_ms: 1000
                    },
                    &settings
                )
                .0,
            Decision::Pass
        );
        assert_eq!(
            filter
                .process(
                    &HookEvent::Wheel {
                        axis: Axis::Vertical,
                        delta: 120,
                        time_ms: 1010
                    },
                    &settings
                )
                .0,
            Decision::Pass
        );

        // Immediate opposite tick within 100 ms -> suppressed
        let (dec, report) = filter.process(
            &HookEvent::Wheel {
                axis: Axis::Vertical,
                delta: -120,
                time_ms: 1040,
            },
            &settings,
        );
        assert_eq!(dec, Decision::Suppress);
        assert_eq!(
            report.and_then(|r| r.reason),
            Some(SuppressReason::WheelJitter)
        );

        // Horizontal axis is independent
        assert_eq!(
            filter
                .process(
                    &HookEvent::Wheel {
                        axis: Axis::Horizontal,
                        delta: -120,
                        time_ms: 1045
                    },
                    &settings
                )
                .0,
            Decision::Pass
        );

        // Opposite tick after threshold passes
        assert_eq!(
            filter
                .process(
                    &HookEvent::Wheel {
                        axis: Axis::Vertical,
                        delta: -120,
                        time_ms: 1110
                    },
                    &settings
                )
                .0,
            Decision::Pass
        );
    }

    #[test]
    fn drag_lock_suppresses_mid_drag_drops_and_releases_when_stationary() {
        let settings = Settings {
            drag_start_ms: Some(500),
            drag_release_ms: Some(150),
            ..Settings::default()
        };
        let mut filter = ClickFilter::new();

        // Press and hold at origin
        assert_eq!(
            filter.process(&down(MouseButton::Left, 1000), &settings).0,
            Decision::Pass
        );

        // Move > 5 px after 600 ms -> enters drag-lock
        filter.process(
            &HookEvent::Move {
                position: Point { x: 20, y: 0 },
                time_ms: 1600,
            },
            &settings,
        );

        // Spurious Up 30 ms after move -> suppressed
        let (dec, report) = filter.process(&up(MouseButton::Left, 1630), &settings);
        assert_eq!(dec, Decision::Suppress);
        assert_eq!(
            report.and_then(|r| r.reason),
            Some(SuppressReason::DragLock)
        );

        // Spurious re-Down while drag-locked -> suppressed
        assert_eq!(
            filter.process(&down(MouseButton::Left, 1640), &settings).0,
            Decision::Suppress
        );

        // Keep moving
        filter.process(
            &HookEvent::Move {
                position: Point { x: 40, y: 0 },
                time_ms: 1700,
            },
            &settings,
        );

        // Real Up after being stationary >= 150 ms -> passes
        assert_eq!(
            filter.process(&up(MouseButton::Left, 1850), &settings).0,
            Decision::Pass
        );
    }

    #[test]
    fn disabling_drag_fix_mid_drag_resets_state() {
        let mut settings = Settings {
            drag_start_ms: Some(100),
            drag_release_ms: Some(150),
            ..Settings::default()
        };
        let mut filter = ClickFilter::new();

        filter.process(&down(MouseButton::Left, 1000), &settings);
        filter.process(
            &HookEvent::Move {
                position: Point { x: 50, y: 0 },
                time_ms: 1200,
            },
            &settings,
        );

        // User turns off drag fix mid-drag
        settings.drag_start_ms = None;
        settings.drag_release_ms = None;

        // Immediate Up must pass, not get stuck
        assert_eq!(
            filter.process(&up(MouseButton::Left, 1210), &settings).0,
            Decision::Pass
        );
    }

    #[test]
    fn passing_down_clears_orphaned_suppress_next_up_preventing_stuck_button() {
        let settings = Settings {
            left_threshold_ms: Some(50),
            ..Settings::default()
        };
        let mut filter = ClickFilter::new();

        // Real click
        assert_eq!(
            filter.process(&down(MouseButton::Left, 1000), &settings).0,
            Decision::Pass
        );
        assert_eq!(
            filter.process(&up(MouseButton::Left, 1020), &settings).0,
            Decision::Pass
        );

        // Bounced Down gets suppressed (arms suppress_next_up), but its Up is lost
        assert_eq!(
            filter.process(&down(MouseButton::Left, 1030), &settings).0,
            Decision::Suppress
        );

        // Next legitimate click arrives after threshold -> passes
        assert_eq!(
            filter.process(&down(MouseButton::Left, 1100), &settings).0,
            Decision::Pass
        );

        // Its real Up MUST pass (not be swallowed by the orphaned suppress_next_up)
        assert_eq!(
            filter.process(&up(MouseButton::Left, 1150), &settings).0,
            Decision::Pass
        );
    }

    #[test]
    fn reset_transient_clears_timestamps_wheels_and_drag_on_pause_resume() {
        let settings = Settings {
            left_threshold_ms: Some(50),
            wheel_threshold_ms: Some(100),
            drag_start_ms: Some(100),
            drag_release_ms: Some(150),
            ..Settings::default()
        };
        let mut filter = ClickFilter::new();

        // Click, scroll, and enter drag-lock
        filter.process(&down(MouseButton::Left, 1000), &settings);
        filter.process(
            &HookEvent::Move {
                position: Point { x: 40, y: 0 },
                time_ms: 1150,
            },
            &settings,
        );
        filter.process(
            &HookEvent::Wheel {
                axis: Axis::Vertical,
                delta: 120,
                time_ms: 1160,
            },
            &settings,
        );

        // Pause -> reset_transient
        filter.reset_transient();

        // After resume: immediate Up passes (drag-lock cleared), immediate Down
        // passes (stale last_up_ms cleared), immediate opposite wheel passes.
        assert_eq!(
            filter.process(&up(MouseButton::Left, 1170), &settings).0,
            Decision::Pass
        );
        filter.reset_transient();
        assert_eq!(
            filter.process(&down(MouseButton::Left, 1180), &settings).0,
            Decision::Pass
        );
        assert_eq!(
            filter
                .process(
                    &HookEvent::Wheel {
                        axis: Axis::Vertical,
                        delta: -120,
                        time_ms: 1185,
                    },
                    &settings,
                )
                .0,
            Decision::Pass
        );
    }
}
