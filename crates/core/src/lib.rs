//! Pure filtering logic for Moulet.
//!
//! This crate deliberately knows nothing about Win32 or Slint: it receives
//! normalized mouse [`HookEvent`]s and answers with a [`Decision`]. The
//! platform crate translates OS events into this vocabulary, and the app
//! crate maps settings and UI state onto it. Keeping the rules here makes
//! them unit-testable on any platform.

#![forbid(unsafe_code)]

mod events;
mod filter;
mod settings;

pub use events::{
    Axis, Decision, FilterInput, FilterReport, HookEvent, MouseButton, Point, SuppressReason,
};
pub use filter::ClickFilter;
pub use settings::{
    DEFAULT_DRAG_RELEASE_MS, DEFAULT_DRAG_START_MS, DEFAULT_LEFT_THRESHOLD_MS,
    DEFAULT_WHEEL_THRESHOLD_MS, MAX_DRAG_RELEASE_MS, MAX_DRAG_START_MS, MAX_THRESHOLD_MS, Settings,
};
