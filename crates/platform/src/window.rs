//! Windows DWM styling helpers (Windows 11 native rounded corners & border).
//!
//! Safely no-ops on Windows 10, where `DWMWA_WINDOW_CORNER_PREFERENCE` is not
//! supported and returns an error code.

use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, IsWindowVisible,
};
use windows::core::BOOL;

/// BGR color matching `Theme.border-strong` (`#2e394a`).
const BORDER_COLOR_BGR: u32 = 0x004a_392e;

static ROUNDED_APPLIED: AtomicBool = AtomicBool::new(false);

/// Apply native Windows 11 rounded corners (`DWMWCP_ROUND`) and a matching
/// dark DWM border color to every visible top-level window owned by this
/// process.
///
/// Returns `true` if Windows 11 DWM rounded corners were applied, or `false`
/// on Windows 10 (where the attribute is unsupported).
pub fn apply_rounded_corners() -> bool {
    ROUNDED_APPLIED.store(false, Ordering::Relaxed);
    let pid = unsafe { GetCurrentProcessId() };
    // SAFETY: `enum_proc` only inspects HWND metadata and calls DWM attributes
    // on visible windows belonging to our own process.
    let _ = unsafe { EnumWindows(Some(enum_proc), LPARAM(pid as isize)) };
    ROUNDED_APPLIED.load(Ordering::Relaxed)
}

unsafe extern "system" fn enum_proc(hwnd: HWND, l_param: LPARAM) -> BOOL {
    let target_pid = l_param.0 as u32;
    let mut window_pid: u32 = 0;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut window_pid));
    }
    if window_pid == target_pid && unsafe { IsWindowVisible(hwnd).as_bool() } {
        let preference = DWMWCP_ROUND;
        // SAFETY: Passing a valid `DWM_WINDOW_CORNER_PREFERENCE` with exact size.
        let ok = unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                std::ptr::from_ref(&preference).cast(),
                std::mem::size_of_val(&preference) as u32,
            )
        }
        .is_ok();

        if ok {
            ROUNDED_APPLIED.store(true, Ordering::Relaxed);
            let border = BORDER_COLOR_BGR;
            // SAFETY: Passing a valid `COLORREF` (`u32`) with exact size.
            let _ = unsafe {
                DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_BORDER_COLOR,
                    std::ptr::from_ref(&border).cast(),
                    std::mem::size_of::<u32>() as u32,
                )
            };
        }
    }
    BOOL(1)
}
