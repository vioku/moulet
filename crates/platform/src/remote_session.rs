//! Remote Desktop session detection (`SM_REMOTESESSION`).

use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_REMOTESESSION};

/// Returns `true` when the current process is running inside a Remote Desktop
/// (Terminal Services) session.
#[must_use]
pub fn is_remote_session() -> bool {
    // SAFETY: `GetSystemMetrics` is a pure query taking an integer metric ID.
    unsafe { GetSystemMetrics(SM_REMOTESESSION) != 0 }
}
