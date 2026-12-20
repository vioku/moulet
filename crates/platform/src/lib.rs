//! Windows platform layer for Moulet.
//!
//! Everything that touches Win32 lives here so the rest of the workspace
//! stays portable and testable.

#![deny(unsafe_op_in_unsafe_fn)]

pub mod autostart;
mod hook;
mod memory;
mod raw_input;
mod remote_session;
mod single_instance;
mod window;

pub use hook::HookHandle;
pub use memory::trim_working_set;
pub use remote_session::is_remote_session;
pub use single_instance::SingleInstanceGuard;
pub use window::apply_rounded_corners;

use std::fmt;

/// Errors reported by the platform layer. Messages are pre-rendered strings
/// (rather than `windows::core::Error` values) so the error type is `Clone`
/// and can travel across the hook thread handshake channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// A Win32 call failed; `message` contains the OS error text and code.
    Os {
        function: &'static str,
        message: String,
    },
    /// The hook thread itself could not be started or reported back.
    Thread(String),
}

impl Error {
    fn os(function: &'static str, source: &windows::core::Error) -> Self {
        Self::Os {
            function,
            message: source.to_string(),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Os { function, message } => write!(f, "{function} failed: {message}"),
            Self::Thread(message) => write!(f, "hook thread: {message}"),
        }
    }
}

impl std::error::Error for Error {}
