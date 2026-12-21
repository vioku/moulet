//! Low-level mouse hook (`WH_MOUSE_LL`) running on its own thread.
//!
//! Windows requires the installing thread to pump messages, so the hook and
//! its companion Raw Input message-only window live together on a dedicated
//! thread with a `GetMessageW` loop.
//!
//! # Hot-path performance & safety invariants
//!
//! - Settings are cached in thread-local storage and refreshed only when an
//!   atomic generation counter increments: zero mutex locks and zero heap
//!   allocations on the hot path.
//! - The callback is wrapped in `std::panic::catch_unwind` and always falls
//!   back to `CallNextHookEx` on any error.
//! - Injected events (`LLMHF_INJECTED`), non-mouse Raw Input devices
//!   (touchpads), ignored device paths, and Remote Desktop sessions (when
//!   bypass is enabled) are passed through untouched.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;

use moulet_core::{
    Axis, ClickFilter, Decision, FilterInput, FilterReport, HookEvent, MouseButton, Point, Settings,
};
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, HHOOK, HOOKPROC, LLMHF_INJECTED, MSG,
    MSLLHOOKSTRUCT, PEEK_MESSAGE_REMOVE_TYPE, PeekMessageW, PostThreadMessageW, SetWindowsHookExW,
    TranslateMessage, UnhookWindowsHookEx, WH_MOUSE_LL, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_QUIT,
    WM_RBUTTONDOWN, WM_RBUTTONUP, WM_XBUTTONDOWN, WM_XBUTTONUP,
};

use crate::raw_input::{self, RawInputWindow};
use crate::{Error, remote_session};

/// `PM_NOINPUT` from WinUser.h. The windows crate does not generate this
/// constant, so the value is spelled out here.
const PM_NOINPUT: PEEK_MESSAGE_REMOVE_TYPE = PEEK_MESSAGE_REMOVE_TYPE(0x0008);

const XBUTTON1_ID: u16 = 0x0001;
const XBUTTON2_ID: u16 = 0x0002;
const REPORT_CHANNEL_CAPACITY: usize = 128;

/// State shared between the UI thread and the hook callback.
struct HookShared {
    events_seen: AtomicU64,
    suppressed_count: AtomicU64,
    suppressed_per_channel: [AtomicU64; 6],
    alive: AtomicBool,
    paused: AtomicBool,
    ui_observing: AtomicBool,
    settings_gen: AtomicU64,
    settings: Mutex<Arc<Settings>>,
    last_device: Mutex<Option<String>>,
    report_tx: Mutex<Option<SyncSender<FilterReport>>>,
    failure: Mutex<Option<String>>,
}

impl HookShared {
    fn new() -> Self {
        Self {
            events_seen: AtomicU64::new(0),
            suppressed_count: AtomicU64::new(0),
            suppressed_per_channel: std::array::from_fn(|_| AtomicU64::new(0)),
            alive: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            ui_observing: AtomicBool::new(false),
            settings_gen: AtomicU64::new(1),
            settings: Mutex::new(Arc::new(Settings::default())),
            last_device: Mutex::new(None),
            report_tx: Mutex::new(None),
            failure: Mutex::new(None),
        }
    }
}

static SHARED: OnceLock<Arc<HookShared>> = OnceLock::new();
static HOOK_HANDLE_VALUE: AtomicUsize = AtomicUsize::new(0);

/// Thread-local state accessed exclusively inside `mouse_hook_proc`.
struct HookThreadLocal {
    filter: ClickFilter,
    settings: Arc<Settings>,
    settings_gen: u64,
    was_paused: bool,
    was_bypassed: bool,
    report_tx: Option<SyncSender<FilterReport>>,
}

impl Default for HookThreadLocal {
    fn default() -> Self {
        Self {
            filter: ClickFilter::new(),
            settings: Arc::new(Settings::default()),
            settings_gen: 0,
            was_paused: false,
            was_bypassed: false,
            report_tx: None,
        }
    }
}

thread_local! {
    static LOCAL: RefCell<HookThreadLocal> = RefCell::new(HookThreadLocal::default());
}

fn installed_hook_handle() -> Option<HHOOK> {
    let value = HOOK_HANDLE_VALUE.load(Ordering::Relaxed);
    (value != 0).then_some(HHOOK(value as *mut std::ffi::c_void))
}

/// Handle to the running hook thread. Dropping the handle (or calling
/// [`shutdown`](Self::shutdown)) uninstalls the hook and joins the thread.
pub struct HookHandle {
    shared: Arc<HookShared>,
    thread_id: Arc<AtomicU32>,
    report_rx: Receiver<FilterReport>,
    join_handle: Option<JoinHandle<()>>,
}

impl HookHandle {
    /// Start the hook thread, create the companion Raw Input window, and
    /// install `WH_MOUSE_LL` with the provided initial [`Settings`].
    pub fn spawn(initial_settings: Settings) -> Result<Self, Error> {
        let shared = SHARED.get_or_init(|| Arc::new(HookShared::new())).clone();
        let initial_arc = Arc::new(initial_settings);
        if let Ok(mut guard) = shared.settings.lock() {
            *guard = initial_arc;
        }
        shared.settings_gen.fetch_add(1, Ordering::Release);
        shared.alive.store(false, Ordering::Release);
        shared.paused.store(false, Ordering::Release);
        shared.ui_observing.store(false, Ordering::Release);
        if let Ok(mut failure) = shared.failure.lock() {
            *failure = None;
        }

        let (report_tx, report_rx) = sync_channel(REPORT_CHANNEL_CAPACITY);
        if let Ok(mut guard) = shared.report_tx.lock() {
            *guard = Some(report_tx);
        }

        let thread_id = Arc::new(AtomicU32::new(0));
        let (result_tx, result_rx) = sync_channel(1);

        let thread_shared = shared.clone();
        let thread_id_clone = thread_id.clone();
        let join_handle = std::thread::Builder::new()
            .name("moulet-hook".to_owned())
            .spawn(move || hook_thread_main(thread_shared, thread_id_clone, result_tx))
            .map_err(|e| Error::Thread(format!("failed to spawn: {e}")))?;

        let mut handle = Self {
            shared,
            thread_id,
            report_rx,
            join_handle: Some(join_handle),
        };
        match result_rx.recv() {
            Ok(Ok(())) => Ok(handle),
            Ok(Err(e)) => {
                handle.shutdown();
                Err(e)
            }
            Err(_) => {
                handle.shutdown();
                Err(Error::Thread(
                    "hook thread exited without reporting".to_owned(),
                ))
            }
        }
    }

    /// Publish updated settings to the hook thread.
    pub fn update_settings(&self, settings: Settings) {
        let snapshot = Arc::new(settings);
        if let Ok(mut guard) = self.shared.settings.lock() {
            *guard = snapshot;
        }
        self.shared.settings_gen.fetch_add(1, Ordering::Release);
    }

    /// Whether the hook thread and `WH_MOUSE_LL` loop are currently alive.
    #[must_use]
    pub fn is_alive(&self) -> bool {
        self.shared.alive.load(Ordering::Acquire)
    }

    /// Pause or resume click filtering without uninstalling the hook.
    pub fn set_paused(&self, paused: bool) {
        self.shared.paused.store(paused, Ordering::Release);
    }

    /// Whether filtering is currently paused.
    #[must_use]
    pub fn is_paused(&self) -> bool {
        self.shared.paused.load(Ordering::Acquire)
    }

    /// Tell the hook thread whether the UI window is open and observing live
    /// [`FilterReport`]s. When `false`, the callback skips channel sends
    /// completely.
    pub fn set_ui_observing(&self, observing: bool) {
        self.shared.ui_observing.store(observing, Ordering::Release);
        if !observing {
            // Drain any unread reports so old entries do not linger.
            while self.report_rx.try_recv().is_ok() {}
        }
    }

    /// Drain all pending [`FilterReport`]s without blocking.
    pub fn drain_reports(&self, mut f: impl FnMut(FilterReport)) {
        while let Ok(report) = self.report_rx.try_recv() {
            f(report);
        }
    }

    /// Most recently observed Raw Input mouse device path, if any.
    #[must_use]
    pub fn last_active_device(&self) -> Option<String> {
        self.shared.last_device.lock().ok().and_then(|d| d.clone())
    }

    /// Total mouse events the callback has seen since process start.
    #[must_use]
    pub fn events_seen(&self) -> u64 {
        self.shared.events_seen.load(Ordering::Relaxed)
    }

    /// Total events suppressed since process start.
    #[must_use]
    pub fn suppressed_count(&self) -> u64 {
        self.shared.suppressed_count.load(Ordering::Relaxed)
    }

    /// Suppressed counts per channel: `[Left, Right, Middle, X1, X2, Wheel]`.
    #[must_use]
    pub fn suppressed_per_channel(&self) -> [u64; 6] {
        std::array::from_fn(|i| self.shared.suppressed_per_channel[i].load(Ordering::Relaxed))
    }

    /// Reset total and per-channel suppressed counters back to zero.
    pub fn reset_counts(&self) {
        self.shared.suppressed_count.store(0, Ordering::Relaxed);
        for counter in &self.shared.suppressed_per_channel {
            counter.store(0, Ordering::Relaxed);
        }
    }

    /// Failure recorded by the hook thread after a successful install,
    /// if the message loop exited abnormally.
    #[must_use]
    pub fn failure_message(&self) -> Option<String> {
        self.shared.failure.lock().ok().and_then(|f| f.clone())
    }

    /// Uninstall the hook and join the thread. Idempotent.
    pub fn shutdown(&mut self) {
        let Some(join_handle) = self.join_handle.take() else {
            return;
        };
        self.shared.ui_observing.store(false, Ordering::Release);
        let thread_id = self.thread_id.load(Ordering::Relaxed);
        if thread_id != 0 {
            // SAFETY: `thread_id` is the id of our own hook thread, which
            // is blocked in GetMessageW; WM_QUIT asks it to exit its loop,
            // after which it uninstalls the hook itself.
            let _ = unsafe { PostThreadMessageW(thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        }
        let _ = join_handle.join();
    }
}

impl Drop for HookHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn hook_thread_main(
    shared: Arc<HookShared>,
    thread_id: Arc<AtomicU32>,
    result_tx: SyncSender<Result<(), Error>>,
) {
    thread_id.store(unsafe { GetCurrentThreadId() }, Ordering::Relaxed);

    // Initialize thread-local sender & filter before the hook can fire.
    let report_tx = shared.report_tx.lock().ok().and_then(|mut g| g.take());
    LOCAL.with(|cell| {
        let mut local = cell.borrow_mut();
        *local = HookThreadLocal {
            report_tx,
            ..HookThreadLocal::default()
        };
    });

    // Companion Raw Input window on the same thread (best-effort: if Raw Input
    // registration fails, the hook still works without per-device filtering).
    let shared_for_dev = shared.clone();
    let _raw_input = RawInputWindow::create(move |path| {
        if let Ok(mut guard) = shared_for_dev.last_device.lock() {
            *guard = Some(path.to_owned());
        }
    })
    .ok();

    let hook = match install_mouse_hook() {
        Ok(hook) => hook,
        Err(e) => {
            let _ = result_tx.send(Err(e));
            return;
        }
    };
    HOOK_HANDLE_VALUE.store(hook.0 as usize, Ordering::Release);

    // Force creation of this thread's message queue before reporting
    // success; otherwise a shutdown PostThreadMessageW could race ahead of
    // the first GetMessageW and be lost.
    let mut priming = MSG::default();
    unsafe {
        let _ = PeekMessageW(&mut priming, None, 0, 0, PM_NOINPUT);
    }

    shared.alive.store(true, Ordering::Release);
    if result_tx.send(Ok(())).is_err() {
        shared.alive.store(false, Ordering::Release);
        HOOK_HANDLE_VALUE.store(0, Ordering::Release);
        let _ = unsafe { UnhookWindowsHookEx(hook) };
        return;
    }

    if let Err(e) = run_message_loop(hook)
        && let Ok(mut failure) = shared.failure.lock()
    {
        *failure = Some(e.to_string());
    }
    shared.alive.store(false, Ordering::Release);
    HOOK_HANDLE_VALUE.store(0, Ordering::Release);
}

fn install_mouse_hook() -> Result<HHOOK, Error> {
    let module =
        unsafe { GetModuleHandleW(None) }.map_err(|e| Error::os("GetModuleHandleW", &e))?;
    let hook_proc: HOOKPROC = Some(mouse_hook_proc);
    unsafe { SetWindowsHookExW(WH_MOUSE_LL, hook_proc, Some(module.into()), 0) }
        .map_err(|e| Error::os("SetWindowsHookExW", &e))
}

fn run_message_loop(hook: HHOOK) -> Result<(), Error> {
    let mut msg = MSG::default();
    loop {
        let result = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if result.0 == 0 {
            break; // WM_QUIT
        }
        if result.0 == -1 {
            let _ = unsafe { UnhookWindowsHookEx(hook) };
            return Err(Error::Thread("GetMessageW returned -1".to_owned()));
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    unsafe { UnhookWindowsHookEx(hook) }.map_err(|e| Error::os("UnhookWindowsHookEx", &e))
}

fn translate_message(msg: u32, info: &MSLLHOOKSTRUCT) -> Option<HookEvent> {
    let position = Point {
        x: info.pt.x,
        y: info.pt.y,
    };
    let time_ms = info.time;
    let hiword = ((info.mouseData >> 16) & 0xFFFF) as u16;

    match msg {
        WM_LBUTTONDOWN => Some(HookEvent::ButtonDown {
            button: MouseButton::Left,
            time_ms,
            position,
        }),
        WM_LBUTTONUP => Some(HookEvent::ButtonUp {
            button: MouseButton::Left,
            time_ms,
            position,
        }),
        WM_RBUTTONDOWN => Some(HookEvent::ButtonDown {
            button: MouseButton::Right,
            time_ms,
            position,
        }),
        WM_RBUTTONUP => Some(HookEvent::ButtonUp {
            button: MouseButton::Right,
            time_ms,
            position,
        }),
        WM_MBUTTONDOWN => Some(HookEvent::ButtonDown {
            button: MouseButton::Middle,
            time_ms,
            position,
        }),
        WM_MBUTTONUP => Some(HookEvent::ButtonUp {
            button: MouseButton::Middle,
            time_ms,
            position,
        }),
        WM_XBUTTONDOWN => match hiword {
            XBUTTON1_ID => Some(HookEvent::ButtonDown {
                button: MouseButton::XButton1,
                time_ms,
                position,
            }),
            XBUTTON2_ID => Some(HookEvent::ButtonDown {
                button: MouseButton::XButton2,
                time_ms,
                position,
            }),
            _ => None,
        },
        WM_XBUTTONUP => match hiword {
            XBUTTON1_ID => Some(HookEvent::ButtonUp {
                button: MouseButton::XButton1,
                time_ms,
                position,
            }),
            XBUTTON2_ID => Some(HookEvent::ButtonUp {
                button: MouseButton::XButton2,
                time_ms,
                position,
            }),
            _ => None,
        },
        WM_MOUSEWHEEL => Some(HookEvent::Wheel {
            axis: Axis::Vertical,
            delta: hiword as i16,
            time_ms,
        }),
        WM_MOUSEHWHEEL => Some(HookEvent::Wheel {
            axis: Axis::Horizontal,
            delta: hiword as i16,
            time_ms,
        }),
        WM_MOUSEMOVE => Some(HookEvent::Move { position, time_ms }),
        _ => None,
    }
}

fn evaluate_hook_event(shared: &HookShared, w_param: WPARAM, l_param: LPARAM) -> Decision {
    if l_param.0 == 0 {
        return Decision::Pass;
    }
    // SAFETY: For `WH_MOUSE_LL` with `code >= 0`, Windows guarantees `l_param`
    // points to a valid `MSLLHOOKSTRUCT` for the duration of the callback.
    let info = unsafe { &*(l_param.0 as *const MSLLHOOKSTRUCT) };

    // Always forward injected/synthetic events.
    if (info.flags & LLMHF_INJECTED) != 0 {
        return Decision::Pass;
    }

    let Some(event) = translate_message(w_param.0 as u32, info) else {
        return Decision::Pass;
    };

    let paused = shared.paused.load(Ordering::Acquire);
    let current_gen = shared.settings_gen.load(Ordering::Acquire);

    LOCAL.with(|cell| {
        let Ok(mut local) = cell.try_borrow_mut() else {
            return Decision::Pass;
        };

        if paused {
            if !local.was_paused {
                local.filter.reset_transient();
                local.was_paused = true;
            }
            return Decision::Pass;
        }
        local.was_paused = false;

        // Refresh thread-local Arc<Settings> snapshot only when changed (zero
        // heap allocation inside the mutex).
        if local.settings_gen != current_gen
            && let Ok(guard) = shared.settings.try_lock()
        {
            local.settings = Arc::clone(&*guard);
            local.settings_gen = current_gen;
        }

        // Pull any queued WM_INPUT messages for our hidden window before
        // checking device attribution so rapid mouse/touchpad switches stay accurate.
        raw_input::drain_pending_raw_input();

        let rdp_bypassed =
            local.settings.bypass_remote_desktop && remote_session::is_remote_session();
        let device_bypassed = raw_input::with_active_device(|active| match active {
            Some((false, _)) => true,
            Some((true, path)) if !path.is_empty() => local.settings.is_device_ignored(path),
            _ => false,
        });

        if rdp_bypassed || device_bypassed {
            if !local.was_bypassed {
                local.filter.reset_transient();
                local.was_bypassed = true;
            }
            return Decision::Pass;
        }
        local.was_bypassed = false;

        let HookThreadLocal {
            filter,
            settings,
            report_tx,
            ..
        } = &mut *local;

        let (decision, report) = filter.process(&event, settings);
        if decision == Decision::Suppress {
            shared.suppressed_count.fetch_add(1, Ordering::Relaxed);
            if let Some(rep) = report {
                let channel_idx = match rep.input {
                    FilterInput::Button(b) => b.index(),
                    FilterInput::Wheel(_) => 5,
                };
                shared.suppressed_per_channel[channel_idx].fetch_add(1, Ordering::Relaxed);
            }
        }
        if let Some(report) = report
            && shared.ui_observing.load(Ordering::Relaxed)
            && let Some(tx) = report_tx.as_ref()
        {
            let _ = tx.try_send(report);
        }
        decision
    })
}

/// The `WH_MOUSE_LL` callback.
unsafe extern "system" fn mouse_hook_proc(code: i32, w_param: WPARAM, l_param: LPARAM) -> LRESULT {
    if code >= 0
        && let Some(shared) = SHARED.get()
    {
        shared.events_seen.fetch_add(1, Ordering::Relaxed);
        let decision = std::panic::catch_unwind(|| evaluate_hook_event(shared, w_param, l_param))
            .unwrap_or(Decision::Pass);
        if decision == Decision::Suppress {
            return LRESULT(1);
        }
    }
    // SAFETY: Forwarding the system's own arguments to `CallNextHookEx` is
    // always valid.
    unsafe { CallNextHookEx(installed_hook_handle(), code, w_param, l_param) }
}
