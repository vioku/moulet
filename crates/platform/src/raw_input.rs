//! Hidden message-only window (`HWND_MESSAGE`) receiving `WM_INPUT` and
//! `WM_INPUT_DEVICE_CHANGE` on the hook thread so `WH_MOUSE_LL` can identify
//! the active physical device (touchpad passthrough + per-device ignore list)
//! with zero locking on the hot path.

use std::cell::RefCell;

use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::{
    GetRawInputData, GetRawInputDeviceInfoW, HRAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RID_HEADER,
    RIDEV_DEVNOTIFY, RIDEV_INPUTSINK, RIDI_DEVICENAME, RIM_TYPEMOUSE, RegisterRawInputDevices,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GIDC_REMOVAL, HWND_MESSAGE, MSG, PM_NOYIELD,
    PM_REMOVE, PeekMessageW, RegisterClassW, UnregisterClassW, WINDOW_EX_STYLE, WINDOW_STYLE,
    WM_INPUT, WM_INPUT_DEVICE_CHANGE, WNDCLASSW,
};
use windows::core::{PCWSTR, w};

use crate::Error;

const CLASS_NAME: PCWSTR = w!("MouletRawInputWindow");
const HID_USAGE_PAGE_GENERIC: u16 = 0x01;
const HID_USAGE_GENERIC_MOUSE: u16 = 0x02;
const HID_USAGE_PAGE_DIGITIZER: u16 = 0x0D;
const HID_USAGE_DIGITIZER_TOUCH_PAD: u16 = 0x05;
const MAX_CACHED_DEVICES: usize = 32;
const MAX_DRAIN_PER_EVENT: usize = 8;

struct CachedDevice {
    handle: usize,
    is_mouse: bool,
    path: String,
}

type DeviceChangedCallback = Box<dyn FnMut(&str)>;

#[derive(Default)]
struct RawInputState {
    hwnd: Option<HWND>,
    devices: Vec<CachedDevice>,
    active_index: Option<usize>,
    /// Callback invoked only when the active physical mouse device changes, so
    /// the UI can display or ignore it without locking per-event.
    on_device_changed: Option<DeviceChangedCallback>,
}

impl RawInputState {
    fn record_device(&mut self, handle: HANDLE, is_mouse: bool) {
        let key = handle.0 as usize;
        if key == 0 {
            return;
        }

        let idx = if let Some(pos) = self.devices.iter().position(|d| d.handle == key) {
            self.devices[pos].is_mouse = is_mouse;
            pos
        } else {
            let path = query_device_name(handle).unwrap_or_default();
            if self.devices.len() >= MAX_CACHED_DEVICES {
                self.devices.remove(0);
                if let Some(active) = self.active_index {
                    self.active_index = active.checked_sub(1);
                }
            }
            self.devices.push(CachedDevice {
                handle: key,
                is_mouse,
                path,
            });
            self.devices.len() - 1
        };

        let changed = self.active_index != Some(idx);
        self.active_index = Some(idx);
        if changed
            && is_mouse
            && let Some(cb) = self.on_device_changed.as_mut()
            && let Some(dev) = self.devices.get(idx)
            && !dev.path.is_empty()
        {
            cb(&dev.path);
        }
    }

    fn remove_device(&mut self, handle: HANDLE) {
        let key = handle.0 as usize;
        if key == 0 {
            return;
        }
        if let Some(pos) = self.devices.iter().position(|d| d.handle == key) {
            self.devices.remove(pos);
            self.active_index = match self.active_index {
                Some(active) if active == pos => None,
                Some(active) if active > pos => Some(active - 1),
                other => other,
            };
        }
    }

    fn active(&self) -> Option<(bool, &str)> {
        self.active_index
            .and_then(|idx| self.devices.get(idx))
            .map(|d| (d.is_mouse, d.path.as_str()))
    }

    fn clear(&mut self) {
        self.hwnd = None;
        self.devices.clear();
        self.active_index = None;
        self.on_device_changed = None;
    }
}

thread_local! {
    static STATE: RefCell<RawInputState> = RefCell::new(RawInputState::default());
}

/// Process any already-queued `WM_INPUT` messages for our private
/// `HWND_MESSAGE` window before evaluating a `WH_MOUSE_LL` event.
///
/// Windows delivers `WH_MOUSE_LL` synchronously ahead of posted `WM_INPUT`
/// messages; draining them with `PM_REMOVE | PM_NOYIELD` keeps device
/// attribution accurate when switching rapidly between mice or a touchpad.
pub fn drain_pending_raw_input() {
    let hwnd = STATE.with(|cell| cell.try_borrow().ok().and_then(|s| s.hwnd));
    let Some(hwnd) = hwnd else {
        return;
    };

    let mut msg = MSG::default();
    for _ in 0..MAX_DRAIN_PER_EVENT {
        // SAFETY: Peeks only `WM_INPUT` for our own message-only window with
        // `PM_NOYIELD` so no other messages or hooks are re-entered.
        let has_msg = unsafe {
            PeekMessageW(
                &mut msg,
                Some(hwnd),
                WM_INPUT,
                WM_INPUT,
                PM_REMOVE | PM_NOYIELD,
            )
            .as_bool()
        };
        if !has_msg {
            break;
        }
        process_wm_input(msg.lParam);
    }
}

/// Query the currently active Raw Input device on the hook thread without
/// allocating or locking.
///
/// Returns `None` if no `WM_INPUT` event has been observed yet.
pub fn with_active_device<R>(f: impl FnOnce(Option<(bool, &str)>) -> R) -> R {
    STATE.with(|cell| {
        let state = cell.borrow();
        f(state.active())
    })
}

/// RAII guard for the hidden `HWND_MESSAGE` Raw Input receiver on the hook thread.
pub struct RawInputWindow {
    hwnd: HWND,
}

impl RawInputWindow {
    /// Create the message-only window and register for background mouse &
    /// precision touchpad Raw Input plus device arrival/removal notifications.
    pub fn create(on_device_changed: impl FnMut(&str) + 'static) -> Result<Self, Error> {
        STATE.with(|cell| {
            let mut state = cell.borrow_mut();
            state.clear();
            state.on_device_changed = Some(Box::new(on_device_changed));
        });

        // SAFETY: Querying our own module handle with null name.
        let module =
            unsafe { GetModuleHandleW(None) }.map_err(|e| Error::os("GetModuleHandleW", &e))?;

        let wc = WNDCLASSW {
            lpfnWndProc: Some(raw_input_wnd_proc),
            hInstance: module.into(),
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };

        // SAFETY: Registering a window class with a static name and valid wndproc.
        let _ = unsafe { RegisterClassW(&wc) };

        // SAFETY: Creating a message-only window owned by this thread.
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                CLASS_NAME,
                PCWSTR::null(),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(module.into()),
                None,
            )
        }
        .map_err(|e| Error::os("CreateWindowExW", &e))?;

        let flags = RIDEV_INPUTSINK | RIDEV_DEVNOTIFY;
        let mouse_and_touchpad = [
            RAWINPUTDEVICE {
                usUsagePage: HID_USAGE_PAGE_GENERIC,
                usUsage: HID_USAGE_GENERIC_MOUSE,
                dwFlags: flags,
                hwndTarget: hwnd,
            },
            RAWINPUTDEVICE {
                usUsagePage: HID_USAGE_PAGE_DIGITIZER,
                usUsage: HID_USAGE_DIGITIZER_TOUCH_PAD,
                dwFlags: flags,
                hwndTarget: hwnd,
            },
        ];

        // Register both Mouse and Precision Touchpad; fall back to Mouse-only
        // if the system rejects digitizer registration.
        let registered = unsafe {
            RegisterRawInputDevices(
                &mouse_and_touchpad,
                std::mem::size_of::<RAWINPUTDEVICE>() as u32,
            )
        };
        if registered.is_err()
            && let Err(e) = unsafe {
                RegisterRawInputDevices(
                    &mouse_and_touchpad[..1],
                    std::mem::size_of::<RAWINPUTDEVICE>() as u32,
                )
            }
        {
            let _ = unsafe { DestroyWindow(hwnd) };
            return Err(Error::os("RegisterRawInputDevices", &e));
        }

        STATE.with(|cell| {
            cell.borrow_mut().hwnd = Some(hwnd);
        });

        Ok(Self { hwnd })
    }
}

impl Drop for RawInputWindow {
    fn drop(&mut self) {
        // SAFETY: `self.hwnd` was created on this thread and has not been destroyed yet.
        let _ = unsafe { DestroyWindow(self.hwnd) };
        if let Ok(module) = unsafe { GetModuleHandleW(None) } {
            let _ = unsafe { UnregisterClassW(CLASS_NAME, Some(module.into())) };
        }
        STATE.with(|cell| cell.borrow_mut().clear());
    }
}

fn process_wm_input(l_param: LPARAM) {
    let mut header = RAWINPUTHEADER::default();
    let mut size = std::mem::size_of::<RAWINPUTHEADER>() as u32;
    // SAFETY: `header` is properly sized and aligned for `RID_HEADER`.
    let bytes = unsafe {
        GetRawInputData(
            HRAWINPUT(l_param.0 as *mut std::ffi::c_void),
            RID_HEADER,
            Some((&mut header as *mut RAWINPUTHEADER).cast()),
            &mut size,
            std::mem::size_of::<RAWINPUTHEADER>() as u32,
        )
    };
    if bytes != u32::MAX && !header.hDevice.is_invalid() {
        let is_mouse = header.dwType == RIM_TYPEMOUSE.0;
        STATE.with(|cell| {
            if let Ok(mut state) = cell.try_borrow_mut() {
                state.record_device(header.hDevice, is_mouse);
            }
        });
    }
}

fn query_device_name(device: HANDLE) -> Option<String> {
    let mut char_count: u32 = 0;
    // SAFETY: First call with null buffer queries the required UTF-16 character count.
    let res =
        unsafe { GetRawInputDeviceInfoW(Some(device), RIDI_DEVICENAME, None, &mut char_count) };
    if res == u32::MAX || char_count == 0 {
        return None;
    }

    let mut buf = vec![0u16; char_count as usize];
    // SAFETY: `buf` has capacity for `char_count` UTF-16 code units.
    let res = unsafe {
        GetRawInputDeviceInfoW(
            Some(device),
            RIDI_DEVICENAME,
            Some(buf.as_mut_ptr().cast()),
            &mut char_count,
        )
    };
    if res == u32::MAX {
        return None;
    }

    let trimmed = buf
        .iter()
        .position(|&c| c == 0)
        .map_or(&buf[..], |pos| &buf[..pos]);
    Some(String::from_utf16_lossy(trimmed))
}

unsafe extern "system" fn raw_input_wnd_proc(
    hwnd: HWND,
    msg: u32,
    w_param: WPARAM,
    l_param: LPARAM,
) -> LRESULT {
    if msg == WM_INPUT {
        let _ = std::panic::catch_unwind(|| process_wm_input(l_param));
        return LRESULT(0);
    }
    if msg == WM_INPUT_DEVICE_CHANGE && w_param.0 as u32 == GIDC_REMOVAL {
        let _ = std::panic::catch_unwind(|| {
            let handle = HANDLE(l_param.0 as *mut std::ffi::c_void);
            STATE.with(|cell| {
                if let Ok(mut state) = cell.try_borrow_mut() {
                    state.remove_device(handle);
                }
            });
        });
        return LRESULT(0);
    }
    // SAFETY: Standard fallback window procedure.
    unsafe { DefWindowProcW(hwnd, msg, w_param, l_param) }
}
