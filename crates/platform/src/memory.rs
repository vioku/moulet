//! Process memory trimming helpers.
//!
//! When Moulet's settings window is closed and dropped, Windows may keep
//! freed heap pages in the process working set until memory pressure occurs.
//! Calling [`trim_working_set`] asks the OS memory manager to immediately
//! release unused pages from the working set, keeping idle tray RAM minimal.

use windows::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};

/// Ask Windows to trim unused pages from this process's working set.
///
/// Failures are non-fatal and silently ignored.
pub fn trim_working_set() {
    // SAFETY: `GetCurrentProcess` returns a pseudo-handle that does not need
    // closing. Passing `usize::MAX` (`(SIZE_T)-1`) for both min and max is
    // documented by MSDN to temporarily trim the working set of the process.
    unsafe {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}
