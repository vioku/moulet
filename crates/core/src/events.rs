//! Normalized mouse-event vocabulary shared between the platform hook and
//! the filter. OS-specific details (message codes, injected flags, device
//! handles) are resolved by the platform crate and never leak into here.

use serde::{Deserialize, Serialize};

/// A physical mouse button.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    XButton1,
    XButton2,
}

impl MouseButton {
    /// Total number of physical mouse buttons tracked.
    pub const COUNT: usize = 5;

    /// Every button, in the order the UI presents them.
    pub const ALL: [Self; Self::COUNT] = [
        Self::Left,
        Self::Right,
        Self::Middle,
        Self::XButton1,
        Self::XButton2,
    ];

    /// Zero-based array index matching [`Self::ALL`].
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Left => 0,
            Self::Right => 1,
            Self::Middle => 2,
            Self::XButton1 => 3,
            Self::XButton2 => 4,
        }
    }

    /// Short human-readable label used by the UI and the log.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Left => "Left",
            Self::Right => "Right",
            Self::Middle => "Middle",
            Self::XButton1 => "X1",
            Self::XButton2 => "X2",
        }
    }
}

/// Screen coordinates of the cursor, in physical pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

/// Which scroll axis a wheel event belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Axis {
    Vertical,
    Horizontal,
}

impl Axis {
    /// Zero-based array index for fixed-size wheel state storage.
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Vertical => 0,
            Self::Horizontal => 1,
        }
    }

    /// Short human-readable label used by the log.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Vertical => "Wheel",
            Self::Horizontal => "H-Wheel",
        }
    }
}

/// A mouse event with all platform specifics already resolved.
///
/// `time_ms` is the millisecond tick provided by the OS hook structure
/// (`MSLLHOOKSTRUCT.time` on Windows). It is a `u32` that wraps around
/// roughly every 49 days; all comparisons must use wrapping subtraction.
#[derive(Debug, Clone, PartialEq)]
pub enum HookEvent {
    ButtonDown {
        button: MouseButton,
        time_ms: u32,
        position: Point,
    },
    ButtonUp {
        button: MouseButton,
        time_ms: u32,
        position: Point,
    },
    Wheel {
        axis: Axis,
        /// Signed wheel delta; the sign is the scroll direction.
        delta: i16,
        time_ms: u32,
    },
    Move {
        position: Point,
        time_ms: u32,
    },
}

impl HookEvent {
    /// The OS tick at which this event occurred.
    #[must_use]
    pub const fn time_ms(&self) -> u32 {
        match *self {
            Self::ButtonDown { time_ms, .. }
            | Self::ButtonUp { time_ms, .. }
            | Self::Wheel { time_ms, .. }
            | Self::Move { time_ms, .. } => time_ms,
        }
    }
}

/// What the filter decided for one event. The platform crate translates
/// `Suppress` into "do not forward this event to the system".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Forward the event untouched.
    Pass,
    /// Swallow the event: the system and other applications never see it.
    Suppress,
}

/// Which logical input produced a [`FilterReport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterInput {
    Button(MouseButton),
    Wheel(Axis),
}

impl FilterInput {
    /// Short human-readable label for UI display.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Button(b) => b.label(),
            Self::Wheel(a) => a.label(),
        }
    }
}

/// Why an event was suppressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuppressReason {
    /// Button pressed too soon after its previous release.
    DoubleClick,
    /// Release paired with a previously suppressed press.
    PairedUp,
    /// Wheel scroll reversed direction within the jitter threshold.
    WheelJitter,
    /// Spurious release or press while drag-lock is active.
    DragLock,
}

impl SuppressReason {
    /// Short human-readable description for the UI log.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::DoubleClick => "Double-click",
            Self::PairedUp => "Paired up",
            Self::WheelJitter => "Wheel jitter",
            Self::DragLock => "Drag lock",
        }
    }
}

/// Lightweight, allocation-free report emitted by the filter for button and
/// wheel events so the UI can update the test area and activity log without
/// allocating on the hook hot path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FilterReport {
    pub input: FilterInput,
    pub delta_ms: Option<u32>,
    pub decision: Decision,
    pub reason: Option<SuppressReason>,
    /// Scroll direction for wheel events (`+1` = Up/Right, `-1` = Down/Left,
    /// `0` for non-wheel button events).
    pub wheel_sign: i8,
    /// Whether the raw event *looks like* switch/encoder noise (a bounced
    /// press or a phantom wheel reversal), judged only from raw timing and
    /// direction. It is computed independently of the user's filter settings
    /// so the live test can honestly show jitter that was filtered, jitter
    /// that leaked through, and normal events.
    pub jitter: bool,
    /// Retroactive sandwich relabel (wheel only): when this tick closes an
    /// opposite excursion (A–B–A or A–B–B–A) that timing proves was encoder
    /// jitter, the value is how many immediately preceding ticks *on the
    /// same axis* the UI should reclassify as jitter (0, 1, or 2). The
    /// current tick itself is judged normally, and no pass/suppress
    /// decision is affected — this is reporting only.
    pub retro_jitter: u8,
}
