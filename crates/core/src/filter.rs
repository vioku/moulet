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
    /// Last release that was not itself part of a bounce, tracked from raw
    /// events regardless of whether the filter suppressed anything.
    raw_last_up_ms: Option<u32>,
    /// The most recent press was classified as a raw bounce, so its paired
    /// release must not move `raw_last_up_ms`.
    raw_bounce_pending: bool,
}

/// Number of consecutive ticks in the opposite direction (outside the
/// reverse-block window) required to confirm an intentional scroll reversal.
const WHEEL_CONFIRM_TICKS: u8 = 2;

#[derive(Debug, Clone, Copy, Default)]
struct WheelState {
    /// Confirmed active scroll direction: `-1`, `1`, or `0` if unseen.
    last_sign: i8,
    /// Direction of the last forwarded scroll tick.
    last_sent_sign: i8,
    /// Timestamp (`time_ms`) of the last forwarded scroll tick.
    last_sent_ms: u32,
    /// Candidate opposite direction awaiting confirmation (`-1`, `1`, or `0`).
    pending_sign: i8,
    /// Consecutive ticks observed in `pending_sign` after the reverse-block window.
    pending_count: u8,
    /// Raw (filter-independent) reference direction: last tick not judged noise.
    raw_ref_sign: i8,
    /// Timestamp of `raw_ref_sign`.
    raw_ref_ms: u32,
    /// Consecutive raw ticks opposite to `raw_ref_sign`.
    raw_opp_run: u8,
    /// Recent intervals (ms) between same-direction ticks of the current
    /// raw run, used to scale the jitter window to the user's scroll
    /// cadence. Ring buffer; only the first `raw_cadence_count` slots'
    /// worth of samples (max 3) are retained.
    raw_cadence_ms: [u32; 3],
    raw_cadence_count: u8,
    raw_cadence_next: usize,
    /// Retroactive sandwich candidate: an opposite excursion of 1–2 ticks
    /// that may turn out to be encoder jitter once a tick in
    /// `sandwich_sign` (the direction before the excursion) arrives.
    /// `sandwich_a0_ms` is that last pre-excursion tick, `sandwich_b1_ms`
    /// and `sandwich_b2_ms` the excursion ticks, and the cadence fields
    /// snapshot the pre-excursion run for the timing verdict.
    sandwich_sign: i8,
    sandwich_count: u8,
    sandwich_a0_ms: u32,
    sandwich_b1_ms: u32,
    sandwich_b2_ms: u32,
    sandwich_avg_ms: u32,
    sandwich_cadence_ms: [u32; 3],
    sandwich_cadence_count: u8,
    sandwich_cadence_next: usize,
}

/// A press arriving sooner than this after the previous release looks like
/// switch bounce rather than a deliberate double click (matches the default
/// left-button threshold).
const BUTTON_BOUNCE_DETECT_MS: u32 = 50;

/// Base window for judging a first opposite-direction wheel tick as encoder
/// jitter. With cadence history the window scales to
/// `WHEEL_CADENCE_MULTIPLIER` times the average same-direction tick
/// interval, clamped between this base and `WHEEL_JITTER_MAX_MS`, so slow
/// scrollers get a proportionally wider window than fast ones.
const WHEEL_JITTER_BASE_MS: u32 = 150;
const WHEEL_JITTER_MAX_MS: u32 = 500;
const WHEEL_CADENCE_MULTIPLIER: u32 = 3;
/// Only intervals below this gap count as cadence samples; a longer pause
/// says nothing about the ongoing scroll rhythm.
const WHEEL_CADENCE_MAX_GAP_MS: u32 = 500;

/// Average sampled cadence interval, or 0 when nothing was sampled.
fn raw_cadence_avg_ms(state: &WheelState) -> u32 {
    let count = usize::from(state.raw_cadence_count.min(3));
    if count == 0 {
        return 0;
    }
    state.raw_cadence_ms[..count].iter().sum::<u32>() / count as u32
}

/// Effective jitter window for the current raw run.
fn raw_jitter_window_ms(state: &WheelState) -> u32 {
    let avg = raw_cadence_avg_ms(state);
    if avg == 0 {
        return WHEEL_JITTER_BASE_MS;
    }
    (avg * WHEEL_CADENCE_MULTIPLIER).clamp(WHEEL_JITTER_BASE_MS, WHEEL_JITTER_MAX_MS)
}

fn clear_sandwich(state: &mut WheelState) {
    state.sandwich_sign = 0;
    state.sandwich_count = 0;
    state.sandwich_a0_ms = 0;
    state.sandwich_b1_ms = 0;
    state.sandwich_b2_ms = 0;
    state.sandwich_avg_ms = 0;
    state.sandwich_cadence_ms = [0; 3];
    state.sandwich_cadence_count = 0;
    state.sandwich_cadence_next = 0;
}

/// Timing verdict for a completed sandwich: was the opposite excursion
/// encoder jitter rather than a genuine double reversal? Mirrors the
/// pattern timing used by online mouse testers: tight absolute spans, or a
/// total span within a cadence-scaled bound (3× average interval for a
/// single tick, 4× for a pair), always under 500 ms in the cadence case.
fn sandwich_is_phantom(state: &WheelState, closing_ms: u32) -> bool {
    let total = closing_ms.wrapping_sub(state.sandwich_a0_ms);
    let first_span = state.sandwich_b1_ms.wrapping_sub(state.sandwich_a0_ms);
    let last_span = closing_ms.wrapping_sub(if state.sandwich_count >= 2 {
        state.sandwich_b2_ms
    } else {
        state.sandwich_b1_ms
    });
    let multiplier = if state.sandwich_count >= 2 { 4 } else { 3 };
    let cadence_ok =
        state.sandwich_avg_ms > 0 && total < 500 && total <= state.sandwich_avg_ms * multiplier;
    total < 200 || first_span < 100 || last_span < 100 || cadence_ok
}

/// Judge a wheel tick from raw direction/timing only, independent of any
/// filter setting. A first opposite tick shortly after the last accepted tick
/// is suspected jitter; a second consecutive opposite tick is a confirmed
/// reversal and becomes the new reference. Additionally, when a tick closes
/// an A–B–A / A–B–B–A sandwich whose timing proves the excursion was
/// jitter, the returned count tells the caller how many preceding ticks to
/// reclassify (see [`FilterReport::retro_jitter`](crate::FilterReport)).
/// This only affects reported labels — pass/suppress decisions are separate.
fn classify_wheel_jitter(state: &mut WheelState, sign: i8, time_ms: u32) -> (bool, u8) {
    // Closing tick of a pending sandwich candidate?
    if state.sandwich_count > 0 && sign == state.sandwich_sign {
        let last_excursion_ms = if state.sandwich_count >= 2 {
            state.sandwich_b2_ms
        } else {
            state.sandwich_b1_ms
        };
        if time_ms.wrapping_sub(last_excursion_ms) > WHEEL_CADENCE_MAX_GAP_MS {
            // Stale candidate from a previous scroll session: discard it
            // without relabeling and fall through to normal classification.
            clear_sandwich(state);
        } else {
            let phantom = sandwich_is_phantom(state, time_ms);
            let count = state.sandwich_count;
            let saved_cadence = (
                state.sandwich_cadence_ms,
                state.sandwich_cadence_count,
                state.sandwich_cadence_next,
            );
            clear_sandwich(state);
            if phantom {
                // The excursion was jitter: this tick is a normal return to
                // the original direction. For a pair, restore the
                // pre-excursion cadence snapshot that confirming the
                // reversal had cleared.
                state.raw_ref_sign = sign;
                state.raw_ref_ms = time_ms;
                state.raw_opp_run = 0;
                if count >= 2 {
                    (
                        state.raw_cadence_ms,
                        state.raw_cadence_count,
                        state.raw_cadence_next,
                    ) = saved_cadence;
                }
                return (false, count);
            }
            // Genuine reversal back: fall through with the candidate cleared.
        }
    }

    if state.raw_ref_sign == 0 || state.raw_ref_sign == sign {
        if state.sandwich_count > 0 && sign != state.sandwich_sign {
            // The excursion direction continues (third tick): the reversal
            // was genuine, so the candidate can never relabel anything.
            clear_sandwich(state);
        }
        // Sample cadence only from clean same-direction runs; an interval
        // spanning an opposite excursion would skew the average.
        if state.raw_ref_sign == sign && state.raw_opp_run == 0 {
            let interval = time_ms.wrapping_sub(state.raw_ref_ms);
            if interval < WHEEL_CADENCE_MAX_GAP_MS {
                state.raw_cadence_ms[state.raw_cadence_next] = interval;
                state.raw_cadence_next = (state.raw_cadence_next + 1) % state.raw_cadence_ms.len();
                state.raw_cadence_count = state.raw_cadence_count.saturating_add(1).min(3);
            }
        }
        state.raw_ref_sign = sign;
        state.raw_ref_ms = time_ms;
        state.raw_opp_run = 0;
        return (false, 0);
    }

    state.raw_opp_run = state.raw_opp_run.saturating_add(1);
    if state.raw_opp_run == 1 {
        // First opposite tick: open a sandwich candidate.
        state.sandwich_sign = state.raw_ref_sign;
        state.sandwich_a0_ms = state.raw_ref_ms;
        state.sandwich_b1_ms = time_ms;
        state.sandwich_b2_ms = 0;
        state.sandwich_count = 1;
        state.sandwich_avg_ms = raw_cadence_avg_ms(state);
        state.sandwich_cadence_ms = state.raw_cadence_ms;
        state.sandwich_cadence_count = state.raw_cadence_count;
        state.sandwich_cadence_next = state.raw_cadence_next;
        return (
            time_ms.wrapping_sub(state.raw_ref_ms) < raw_jitter_window_ms(state),
            0,
        );
    }

    // Second consecutive opposite tick: provisionally a confirmed reversal.
    // Keep the candidate alive — a closing tick in the original direction
    // may still prove the pair was jitter.
    if state.raw_opp_run >= WHEEL_CONFIRM_TICKS {
        state.sandwich_count = 2;
        state.sandwich_b2_ms = time_ms;
        state.raw_ref_sign = sign;
        state.raw_ref_ms = time_ms;
        state.raw_opp_run = 0;
        // Cadence belonged to the old direction's run; restart sampling.
        state.raw_cadence_ms = [0; 3];
        state.raw_cadence_count = 0;
        state.raw_cadence_next = 0;
        return (false, 0);
    }
    (false, 0)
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
            button.raw_last_up_ms = None;
            button.raw_bounce_pending = false;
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
                    wheel_sign: 0,
                    retro_jitter: 0,
                    jitter: true,
                }),
            );
        }

        let state = &mut self.buttons[button.index()];
        let delta_ms = state
            .last_up_ms
            .map(|last_up| time_ms.wrapping_sub(last_up));

        // Raw bounce judgement, independent of the configured threshold.
        let bounce_raw = state
            .raw_last_up_ms
            .is_some_and(|up| time_ms.wrapping_sub(up) < BUTTON_BOUNCE_DETECT_MS);
        state.raw_bounce_pending = bounce_raw;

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
                        wheel_sign: 0,
                        retro_jitter: 0,
                        jitter: bounce_raw,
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
                wheel_sign: 0,
                retro_jitter: 0,
                jitter: bounce_raw,
            }),
        )
    }

    fn on_button_up(
        &mut self,
        button: MouseButton,
        time_ms: u32,
        settings: &Settings,
    ) -> (Decision, Option<FilterReport>) {
        // Raw bookkeeping first so it also runs on the early-return paths.
        {
            let raw = &mut self.buttons[button.index()];
            if raw.raw_bounce_pending {
                raw.raw_bounce_pending = false;
            } else {
                raw.raw_last_up_ms = Some(time_ms);
            }
        }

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
                                wheel_sign: 0,
                                retro_jitter: 0,
                                jitter: true,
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
                    wheel_sign: 0,
                    retro_jitter: 0,
                    jitter: true,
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
        let delta_ms =
            (state.last_sent_sign != 0).then(|| time_ms.wrapping_sub(state.last_sent_ms));

        // Raw jitter judgement, independent of whether/how the filter is set.
        let (jitter, retro_jitter) = classify_wheel_jitter(state, sign, time_ms);

        // `None` and `0 ms` both mean "wheel filter off": every tick passes.
        let Some(threshold) = settings.wheel_threshold_ms.filter(|&t| t > 0) else {
            state.last_sign = sign;
            state.last_sent_sign = sign;
            state.last_sent_ms = time_ms;
            state.pending_sign = 0;
            state.pending_count = 0;
            return (
                Decision::Pass,
                Some(FilterReport {
                    input: FilterInput::Wheel(axis),
                    delta_ms,
                    decision: Decision::Pass,
                    reason: None,
                    wheel_sign: sign,
                    retro_jitter,
                    jitter,
                }),
            );
        };

        // Layer 1: Hard reverse-block window right after a forwarded tick.
        // Phantom opposite ticks here are dropped immediately and do NOT count
        // toward confirming a direction reversal.
        if state.last_sent_sign != 0
            && state.last_sent_sign != sign
            && let Some(elapsed) = delta_ms
            && elapsed < u32::from(threshold)
        {
            return (
                Decision::Suppress,
                Some(FilterReport {
                    input: FilterInput::Wheel(axis),
                    delta_ms: Some(elapsed),
                    decision: Decision::Suppress,
                    reason: Some(SuppressReason::WheelJitter),
                    wheel_sign: sign,
                    retro_jitter,
                    jitter,
                }),
            );
        }

        // Same direction (or first tick ever): pass immediately and clear any
        // pending reversal candidate.
        if state.last_sign == 0 || state.last_sign == sign {
            state.last_sign = sign;
            state.last_sent_sign = sign;
            state.last_sent_ms = time_ms;
            state.pending_sign = 0;
            state.pending_count = 0;
            return (
                Decision::Pass,
                Some(FilterReport {
                    input: FilterInput::Wheel(axis),
                    delta_ms,
                    decision: Decision::Pass,
                    reason: None,
                    wheel_sign: sign,
                    retro_jitter,
                    jitter,
                }),
            );
        }

        // Layer 2: Direction reversal confirmation — require consecutive ticks
        // in the new direction so isolated stray encoder reversals outside the
        // time window are still caught.
        if state.pending_sign != sign {
            state.pending_sign = sign;
            state.pending_count = 1;
        } else {
            state.pending_count = state.pending_count.saturating_add(1);
        }

        if state.pending_count >= WHEEL_CONFIRM_TICKS {
            state.last_sign = sign;
            state.last_sent_sign = sign;
            state.last_sent_ms = time_ms;
            state.pending_sign = 0;
            state.pending_count = 0;
            (
                Decision::Pass,
                Some(FilterReport {
                    input: FilterInput::Wheel(axis),
                    delta_ms,
                    decision: Decision::Pass,
                    reason: None,
                    wheel_sign: sign,
                    retro_jitter,
                    jitter,
                }),
            )
        } else {
            (
                Decision::Suppress,
                Some(FilterReport {
                    input: FilterInput::Wheel(axis),
                    delta_ms,
                    decision: Decision::Suppress,
                    reason: Some(SuppressReason::WheelJitter),
                    wheel_sign: sign,
                    retro_jitter,
                    jitter,
                }),
            )
        }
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
    fn wheel_fix_suppresses_reverse_jitter_and_requires_two_ticks_to_reverse() {
        let settings = Settings {
            wheel_threshold_ms: Some(110),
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

        // Layer 1: opposite tick within reverse-block window (30ms < 110ms) -> suppressed
        // and does NOT advance reversal confirmation count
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

        // Layer 2: isolated phantom opposite tick AFTER threshold (120ms >= 110ms)
        // is still suppressed on the 1st tick
        assert_eq!(
            filter
                .process(
                    &HookEvent::Wheel {
                        axis: Axis::Vertical,
                        delta: -120,
                        time_ms: 1130
                    },
                    &settings
                )
                .0,
            Decision::Suppress
        );

        // Continuing in original direction resets pending reversal and passes immediately
        assert_eq!(
            filter
                .process(
                    &HookEvent::Wheel {
                        axis: Axis::Vertical,
                        delta: 120,
                        time_ms: 1150
                    },
                    &settings
                )
                .0,
            Decision::Pass
        );

        // Intentional reversal: 2 consecutive opposite ticks after threshold confirm & pass
        assert_eq!(
            filter
                .process(
                    &HookEvent::Wheel {
                        axis: Axis::Vertical,
                        delta: -120,
                        time_ms: 1300
                    },
                    &settings
                )
                .0,
            Decision::Suppress
        );
        assert_eq!(
            filter
                .process(
                    &HookEvent::Wheel {
                        axis: Axis::Vertical,
                        delta: -120,
                        time_ms: 1330
                    },
                    &settings
                )
                .0,
            Decision::Pass
        );
        // Subsequent ticks in new direction pass immediately
        assert_eq!(
            filter
                .process(
                    &HookEvent::Wheel {
                        axis: Axis::Vertical,
                        delta: -120,
                        time_ms: 1350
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

    fn wheel(delta: i16, time_ms: u32) -> HookEvent {
        HookEvent::Wheel {
            axis: Axis::Vertical,
            delta,
            time_ms,
        }
    }

    fn wheel_jitter_flag(
        filter: &mut ClickFilter,
        settings: &Settings,
        delta: i16,
        t: u32,
    ) -> (Decision, bool) {
        let (decision, report) = filter.process(&wheel(delta, t), settings);
        (decision, report.expect("wheel events always report").jitter)
    }

    fn wheel_report(
        filter: &mut ClickFilter,
        settings: &Settings,
        delta: i16,
        t: u32,
    ) -> FilterReport {
        filter
            .process(&wheel(delta, t), settings)
            .1
            .expect("wheel events always report")
    }

    #[test]
    fn wheel_filter_off_passes_everything_but_still_flags_leaked_jitter() {
        for threshold in [None, Some(0)] {
            let settings = Settings {
                wheel_threshold_ms: threshold,
                ..Settings::default()
            };
            let mut filter = ClickFilter::new();

            assert_eq!(
                wheel_jitter_flag(&mut filter, &settings, -120, 1000),
                (Decision::Pass, false)
            );
            assert_eq!(
                wheel_jitter_flag(&mut filter, &settings, -120, 1010),
                (Decision::Pass, false)
            );
            // Phantom reversal 20 ms later: must PASS (filter off) and be flagged.
            assert_eq!(
                wheel_jitter_flag(&mut filter, &settings, 120, 1030),
                (Decision::Pass, true)
            );
            // Back to the real direction: normal tick, not jitter.
            assert_eq!(
                wheel_jitter_flag(&mut filter, &settings, -120, 1050),
                (Decision::Pass, false)
            );
        }
    }

    #[test]
    fn wheel_jitter_flag_does_not_depend_on_threshold() {
        let off = Settings::default();
        let on = Settings {
            wheel_threshold_ms: Some(110),
            ..Settings::default()
        };
        let mut a = ClickFilter::new();
        let mut b = ClickFilter::new();
        for (delta, t) in [(-120, 1000), (-120, 1010), (120, 1030), (-120, 1050)] {
            let (_, flag_off) = wheel_jitter_flag(&mut a, &off, delta, t);
            let (_, flag_on) = wheel_jitter_flag(&mut b, &on, delta, t);
            assert_eq!(flag_off, flag_on, "flag differs at t={t}");
        }
    }

    #[test]
    fn wheel_second_consecutive_opposite_tick_is_a_real_reversal_not_jitter() {
        let settings = Settings::default();
        let mut filter = ClickFilter::new();
        assert!(!wheel_jitter_flag(&mut filter, &settings, -120, 1000).1);
        assert!(wheel_jitter_flag(&mut filter, &settings, 120, 1030).1);
        // Second opposite tick confirms the reversal.
        assert!(!wheel_jitter_flag(&mut filter, &settings, 120, 1050).1);
        assert!(!wheel_jitter_flag(&mut filter, &settings, 120, 1070).1);
    }

    #[test]
    fn wheel_jitter_window_scales_with_slow_cadence() {
        let settings = Settings::default();
        let mut filter = ClickFilter::new();

        // Slow same-direction cadence: 300 ms between ticks.
        assert_eq!(
            wheel_jitter_flag(&mut filter, &settings, -120, 1000),
            (Decision::Pass, false)
        );
        assert_eq!(
            wheel_jitter_flag(&mut filter, &settings, -120, 1300),
            (Decision::Pass, false)
        );
        assert_eq!(
            wheel_jitter_flag(&mut filter, &settings, -120, 1600),
            (Decision::Pass, false)
        );
        // Opposite tick 250 ms later: outside the old fixed 150 ms window,
        // inside the cadence-scaled one (300 ms cadence, clamped to 500 ms).
        assert_eq!(
            wheel_jitter_flag(&mut filter, &settings, 120, 1850),
            (Decision::Pass, true)
        );
    }

    #[test]
    fn wheel_jitter_window_keeps_base_for_fast_cadence() {
        let settings = Settings::default();
        let mut filter = ClickFilter::new();

        assert_eq!(
            wheel_jitter_flag(&mut filter, &settings, -120, 1000),
            (Decision::Pass, false)
        );
        assert_eq!(
            wheel_jitter_flag(&mut filter, &settings, -120, 1010),
            (Decision::Pass, false)
        );
        assert_eq!(
            wheel_jitter_flag(&mut filter, &settings, -120, 1020),
            (Decision::Pass, false)
        );
        // 180 ms after the last tick is outside the base window (fast
        // cadence does not widen it).
        assert_eq!(
            wheel_jitter_flag(&mut filter, &settings, 120, 1200),
            (Decision::Pass, false)
        );
    }

    #[test]
    fn wheel_jitter_window_without_cadence_history_uses_base() {
        let settings = Settings::default();
        let mut filter = ClickFilter::new();

        assert_eq!(
            wheel_jitter_flag(&mut filter, &settings, -120, 1000),
            (Decision::Pass, false)
        );
        // No same-direction interval sampled yet: base 150 ms window.
        assert_eq!(
            wheel_jitter_flag(&mut filter, &settings, 120, 1120),
            (Decision::Pass, true)
        );
    }

    #[test]
    fn leaked_phantom_pair_is_retroactively_relabelled() {
        let settings = Settings::default();
        let mut filter = ClickFilter::new();

        // Established direction (-), cadence 10 ms.
        assert!(!wheel_report(&mut filter, &settings, -120, 1000).jitter);
        assert!(!wheel_report(&mut filter, &settings, -120, 1010).jitter);
        // Phantom pair: first tick flagged on arrival, second provisionally
        // treated as a confirmed reversal (not jitter) — both pass (no filter).
        let b1 = wheel_report(&mut filter, &settings, 120, 1030);
        assert!(b1.jitter && b1.retro_jitter == 0);
        let b2 = wheel_report(&mut filter, &settings, 120, 1050);
        assert!(!b2.jitter && b2.retro_jitter == 0);
        // Closing tick back in the original direction within the sandwich
        // timing proves the pair was jitter: the report asks for a relabel
        // of the two preceding ticks, and is itself judged normal.
        let closing = wheel_report(&mut filter, &settings, -120, 1070);
        assert!(!closing.jitter);
        assert_eq!(closing.retro_jitter, 2);
    }

    #[test]
    fn genuine_reversal_pair_is_not_relabelled() {
        let settings = Settings::default();
        let mut filter = ClickFilter::new();

        assert!(!wheel_report(&mut filter, &settings, -120, 1000).jitter);
        assert!(!wheel_report(&mut filter, &settings, -120, 1010).jitter);
        // Slow pair (190 ms gap): not judged jitter on arrival.
        assert!(!wheel_report(&mut filter, &settings, 120, 1200).jitter);
        assert!(!wheel_report(&mut filter, &settings, 120, 1220).jitter);
        // Third tick in the new direction establishes the reversal for
        // good and discards the sandwich candidate.
        assert_eq!(
            wheel_report(&mut filter, &settings, 120, 1240).retro_jitter,
            0
        );
        // A later tick back in the original direction relabels nothing.
        assert_eq!(
            wheel_report(&mut filter, &settings, -120, 1500).retro_jitter,
            0
        );
    }

    #[test]
    fn single_phantom_after_window_relabels_previous_tick() {
        let settings = Settings::default();
        let mut filter = ClickFilter::new();

        // Cadence 100 ms -> jitter window 300 ms.
        assert!(!wheel_report(&mut filter, &settings, -120, 1000).jitter);
        assert!(!wheel_report(&mut filter, &settings, -120, 1100).jitter);
        assert!(!wheel_report(&mut filter, &settings, -120, 1200).jitter);
        // Opposite tick 350 ms later: outside the cadence window, so it is
        // not flagged on arrival and passes (filter off).
        let b1 = wheel_report(&mut filter, &settings, 120, 1550);
        assert!(!b1.jitter && b1.retro_jitter == 0);
        // Closing tick 50 ms later completes the sandwich (close span
        // < 100 ms): the previous tick is relabelled as jitter.
        let closing = wheel_report(&mut filter, &settings, -120, 1600);
        assert!(!closing.jitter);
        assert_eq!(closing.retro_jitter, 1);
    }

    #[test]
    fn phantom_pair_with_filter_on_relabels_held_and_leaked_ticks() {
        let settings = Settings {
            wheel_threshold_ms: Some(110),
            ..Settings::default()
        };
        let mut filter = ClickFilter::new();

        assert_eq!(
            wheel_jitter_flag(&mut filter, &settings, -120, 1000),
            (Decision::Pass, false)
        );
        assert_eq!(
            wheel_jitter_flag(&mut filter, &settings, -120, 1010),
            (Decision::Pass, false)
        );
        // Both phantom ticks fall inside the 110 ms block window.
        let b1 = wheel_report(&mut filter, &settings, 120, 1030);
        assert_eq!(b1.decision, Decision::Suppress);
        assert!(b1.jitter);
        let b2 = wheel_report(&mut filter, &settings, 120, 1050);
        assert_eq!(b2.decision, Decision::Suppress);
        assert!(!b2.jitter && b2.retro_jitter == 0);
        // Closing tick passes (same direction as last forwarded) and asks
        // for both preceding ticks to be relabelled as jitter.
        let closing = wheel_report(&mut filter, &settings, -120, 1070);
        assert_eq!(closing.decision, Decision::Pass);
        assert!(!closing.jitter);
        assert_eq!(closing.retro_jitter, 2);
    }

    #[test]
    fn stale_sandwich_candidate_expires_after_long_gap() {
        let settings = Settings::default();
        let mut filter = ClickFilter::new();

        assert!(!wheel_report(&mut filter, &settings, -120, 1000).jitter);
        assert!(!wheel_report(&mut filter, &settings, -120, 1010).jitter);
        assert!(wheel_report(&mut filter, &settings, 120, 1030).jitter);
        assert!(!wheel_report(&mut filter, &settings, 120, 1050).jitter);
        // Closing tick almost a second later belongs to a new scroll
        // session: the expired candidate must not relabel the old pair.
        let closing = wheel_report(&mut filter, &settings, -120, 2000);
        assert_eq!(closing.retro_jitter, 0);
    }

    #[test]
    fn button_bounce_is_flagged_even_when_it_leaks_through() {
        let settings = Settings {
            left_threshold_ms: None,
            ..Settings::default()
        };
        let mut filter = ClickFilter::new();
        filter.process(&down(MouseButton::Left, 1000), &settings);
        filter.process(&up(MouseButton::Left, 1100), &settings);

        // Bounce 20 ms after release, filter off: passes but is flagged.
        let (decision, report) = filter.process(&down(MouseButton::Left, 1120), &settings);
        assert_eq!(decision, Decision::Pass);
        assert!(report.expect("down reports").jitter);
        filter.process(&up(MouseButton::Left, 1130), &settings);

        // A deliberate click 300 ms later is not a bounce.
        let (decision, report) = filter.process(&down(MouseButton::Left, 1430), &settings);
        assert_eq!(decision, Decision::Pass);
        assert!(!report.expect("down reports").jitter);
    }

    #[test]
    fn suppressed_bounce_is_flagged_as_filtered_jitter() {
        let settings = Settings::default();
        let mut filter = ClickFilter::new();
        filter.process(&down(MouseButton::Left, 1000), &settings);
        filter.process(&up(MouseButton::Left, 1100), &settings);
        let (decision, report) = filter.process(&down(MouseButton::Left, 1120), &settings);
        assert_eq!(decision, Decision::Suppress);
        assert!(report.expect("down reports").jitter);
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
