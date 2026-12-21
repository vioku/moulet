//! Application wiring: tray-first lifecycle, lazy settings window, and hook
//! synchronization.
//!
//! # Memory optimization strategy
//!
//! Moulet spends almost its entire lifetime in the system tray. Instead of
//! keeping a hidden `MainWindow` (and its software-renderer framebuffer,
//! font caches, and UI models) resident in RAM, `MainWindow` is constructed
//! lazily when opened and dropped as soon as the user closes it, followed by
//! `trim_working_set()`. While hidden, zero UI timers fire and the hook thread
//! skips channel sends completely.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::error::Error;
use std::rc::Rc;
use std::time::Duration;

use moulet_core::{
    DEFAULT_DRAG_RELEASE_MS, DEFAULT_DRAG_START_MS, MAX_DRAG_RELEASE_MS, MAX_DRAG_START_MS,
    MAX_THRESHOLD_MS, Settings,
};
use moulet_platform::{
    HookHandle, SingleInstanceGuard, apply_rounded_corners, autostart, trim_working_set,
};
use slint::{
    CloseRequestResponse, ComponentHandle, LogicalSize, ModelRc, SharedString, Timer, TimerMode,
    VecModel,
};

use crate::{LiveTick, LogRow, MainWindow, MouletTray, cli, config, logging, ui_bridge};

const COMPACT_WIDTH: f32 = 380.0;
const EXPANDED_WIDTH: f32 = 740.0;
const DEFAULT_HEIGHT: f32 = 452.0;
const CONFIG_SAVE_DEBOUNCE: Duration = Duration::from_millis(350);

struct ActiveWindow {
    window: MainWindow,
    timer: Timer,
    ignored_model: Rc<VecModel<SharedString>>,
    log_model: Rc<VecModel<LogRow>>,
    tick_model: Rc<VecModel<LiveTick>>,
}

struct AppState {
    settings: Settings,
    selected_input: usize,
    cached_thresholds: [u16; 6],
    expanded_mode: bool,
    no_hook: bool,
    paused: bool,
    config_dirty: bool,
    save_timer: Timer,
    hook: Option<HookHandle>,
    log_rows: VecDeque<LogRow>,
    /// Wheel axis (0/1, -1 for buttons) parallel to `log_rows`, so a
    /// retroactive sandwich verdict can find the exact rows to relabel.
    log_axes: VecDeque<i8>,
    live_ticks: [VecDeque<LiveTick>; 6],
    active_window: Option<ActiveWindow>,
}

impl AppState {
    fn hook_is_healthy(&self) -> bool {
        self.hook
            .as_ref()
            .is_some_and(|h| h.is_alive() && h.failure_message().is_none())
    }

    fn status_text(&self) -> String {
        if self.no_hook {
            return "Disabled".to_owned();
        }
        let Some(handle) = self.hook.as_ref() else {
            return "Unavailable".to_owned();
        };
        if handle.failure_message().is_some() {
            return "Error".to_owned();
        }
        if !handle.is_alive() {
            return "Stopped".to_owned();
        }
        if self.paused {
            "Paused".to_owned()
        } else {
            "Active".to_owned()
        }
    }

    fn footer_status_text(&self) -> String {
        if self.no_hook {
            return "Hook disabled (--no-hook)".to_owned();
        }
        let Some(handle) = self.hook.as_ref() else {
            return "Hook unavailable".to_owned();
        };
        if let Some(failure) = handle.failure_message() {
            return format!("Hook failed: {failure}");
        }
        if !handle.is_alive() {
            return "Hook stopped unexpectedly".to_owned();
        }
        if self.paused {
            "Filtering paused".to_owned()
        } else {
            "Low-level hook active".to_owned()
        }
    }

    /// Push updated settings to the hook thread and persist immediately (used
    /// for discrete toggles/device edits).
    fn persist_and_push_settings(&mut self) {
        if let Some(handle) = self.hook.as_ref() {
            handle.update_settings(self.settings.clone());
        }
        self.save_timer.stop();
        self.config_dirty = false;
        if let Err(err) = config::save(&self.settings) {
            logging::info(format_args!("failed to save config: {err}"));
        }
        if let Some(active) = self.active_window.as_ref() {
            ui_bridge::sync_settings_to_ui(
                &active.window,
                &self.settings,
                self.selected_input,
                &self.cached_thresholds,
                &active.ignored_model,
            );
        }
    }

    /// Lightweight update for continuous slider drags: updates the hook thread
    /// live and marks config dirty for debounced disk write without rebuilding
    /// unrelated UI models on every drag tick.
    fn push_slider_setting(&mut self) {
        if let Some(handle) = self.hook.as_ref() {
            handle.update_settings(self.settings.clone());
        }
        self.config_dirty = true;
    }

    /// Write pending debounced config changes to disk immediately if dirty.
    fn flush_pending_save(&mut self) {
        self.save_timer.stop();
        if self.config_dirty {
            self.config_dirty = false;
            if let Err(err) = config::save(&self.settings) {
                logging::info(format_args!("failed to save config: {err}"));
            }
        }
    }

    fn toggle_pause(&mut self, tray: &MouletTray) {
        if self.hook.is_none() {
            return;
        }
        self.paused = !self.paused;
        if let Some(handle) = self.hook.as_ref() {
            handle.set_paused(self.paused);
        }
        tray.set_paused(self.paused);
        if let Some(active) = self.active_window.as_ref() {
            active.window.set_paused(self.paused);
            active.window.set_hook_status(self.status_text().into());
            active
                .window
                .set_footer_status(self.footer_status_text().into());
        }
    }

    fn close_window(&mut self) {
        self.flush_pending_save();
        if let Some(active) = self.active_window.take() {
            active.timer.stop();
            drop(active);
            self.log_rows.clear();
            self.log_rows.shrink_to_fit();
            self.log_axes.clear();
            self.log_axes.shrink_to_fit();
            for ticks in &mut self.live_ticks {
                ticks.clear();
                ticks.shrink_to_fit();
            }
            if let Some(handle) = self.hook.as_ref() {
                handle.set_ui_observing(false);
            }
            trim_working_set();
            logging::info("settings window closed, log cleared, and memory trimmed");
        }
    }
}

/// Entry point called from `main`.
pub fn run() -> Result<(), Box<dyn Error>> {
    let args = cli::parse(std::env::args())?;
    if args.help {
        use std::io::Write;
        let mut stdout = std::io::stdout().lock();
        let _ = writeln!(stdout, "{}", cli::USAGE);
        return Ok(());
    }

    let _instance_guard = match SingleInstanceGuard::acquire() {
        Ok(Some(guard)) => guard,
        Ok(None) => {
            logging::info("another instance of Moulet is already running; exiting");
            return Ok(());
        }
        Err(err) => {
            logging::info(format_args!(
                "single-instance mutex failed: {err}; continuing"
            ));
            return run_inner(args);
        }
    };

    run_inner(args)
}

fn run_inner(args: cli::Args) -> Result<(), Box<dyn Error>> {
    let settings = config::load_or_create();
    if let Err(err) = autostart::sync_with_setting(settings.start_with_windows) {
        logging::info(format_args!("autostart sync skipped: {err}"));
    }

    let hook = if args.no_hook {
        None
    } else {
        match HookHandle::spawn(settings.clone()) {
            Ok(handle) => {
                logging::info("mouse hook installed");
                Some(handle)
            }
            Err(err) => {
                logging::info(format_args!("mouse hook unavailable: {err}"));
                None
            }
        }
    };

    let tray = Rc::new(MouletTray::new()?);
    let state = Rc::new(RefCell::new(AppState {
        cached_thresholds: ui_bridge::initial_threshold_cache(&settings),
        settings,
        selected_input: 0,
        expanded_mode: true,
        no_hook: args.no_hook,
        paused: false,
        config_dirty: false,
        save_timer: Timer::default(),
        hook,
        log_rows: VecDeque::with_capacity(ui_bridge::MAX_LOG_ENTRIES),
        log_axes: VecDeque::with_capacity(ui_bridge::MAX_LOG_ENTRIES),
        live_ticks: std::array::from_fn(|_| VecDeque::with_capacity(ui_bridge::MAX_LIVE_TICKS)),
        active_window: None,
    }));

    tray.on_open_requested({
        let state = state.clone();
        let tray = tray.clone();
        move || {
            if let Err(err) = open_or_focus_window(&state, &tray) {
                logging::info(format_args!("failed to open window: {err}"));
            }
        }
    });

    tray.on_toggle_pause_requested({
        let state = state.clone();
        let tray = tray.clone();
        move || {
            state.borrow_mut().toggle_pause(&tray);
        }
    });

    tray.on_exit_requested(|| {
        logging::info("exit requested from tray");
        let _ = slint::quit_event_loop();
    });

    tray.show()?;
    if args.hidden {
        trim_working_set();
        logging::info("running hidden in system tray");
    } else {
        open_or_focus_window(&state, &tray)?;
        logging::info("running (tray active, close drops window to save RAM)");
    }

    let result = slint::run_event_loop_until_quit();

    {
        let mut st = state.borrow_mut();
        st.flush_pending_save();
        st.close_window();
        if let Some(mut handle) = st.hook.take() {
            handle.shutdown();
        }
    }
    logging::info("stopped, mouse hook uninstalled");

    result.map_err(Box::<dyn Error>::from)
}

fn open_or_focus_window(
    state: &Rc<RefCell<AppState>>,
    tray: &Rc<MouletTray>,
) -> Result<(), slint::PlatformError> {
    if let Some(active) = state.borrow().active_window.as_ref() {
        active.window.show()?;
        return Ok(());
    }

    let ui = MainWindow::new()?;
    let ignored_model = Rc::new(VecModel::<SharedString>::default());
    let log_model = Rc::new(VecModel::<LogRow>::default());
    let tick_model = Rc::new(VecModel::<LiveTick>::default());

    {
        let st = state.borrow();
        let width = if st.expanded_mode {
            EXPANDED_WIDTH
        } else {
            COMPACT_WIDTH
        };
        ui.set_is_expanded(st.expanded_mode);
        ui.window()
            .set_size(LogicalSize::new(width, DEFAULT_HEIGHT));

        ui.set_app_version(env!("CARGO_PKG_VERSION").into());
        let healthy = st.hook_is_healthy();
        ui.set_hook_available(healthy);
        tray.set_hook_failed(!st.no_hook && !healthy);
        ui.set_paused(st.paused);
        ui.set_hook_status(st.status_text().into());
        ui.set_footer_status(st.footer_status_text().into());

        if let Some(handle) = st.hook.as_ref() {
            ui_bridge::sync_channel_counts(&ui, handle.suppressed_per_channel());
            if let Some(dev) = handle.last_active_device() {
                ui.set_last_active_device(dev.into());
            }
            handle.set_ui_observing(true);
        }

        log_model.set_vec(st.log_rows.iter().cloned().collect::<Vec<_>>());
        ui.set_log_entries(ModelRc::from(log_model.clone()));
        ui_bridge::sync_live_ticks(&tick_model, &st.live_ticks, st.selected_input);
        ui.set_live_ticks(ModelRc::from(tick_model.clone()));

        ui_bridge::sync_settings_to_ui(
            &ui,
            &st.settings,
            st.selected_input,
            &st.cached_thresholds,
            &ignored_model,
        );
    }

    wire_window_callbacks(&ui, state, tray);

    ui.window().on_close_requested({
        let state = state.clone();
        move || {
            schedule_window_drop(&state);
            CloseRequestResponse::HideWindow
        }
    });

    // Live refresh timer: ONLY exists while MainWindow is open.
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_millis(120), {
        let state = state.clone();
        let tray = tray.clone();
        move || {
            let mut st = state.borrow_mut();
            let AppState {
                hook,
                log_rows,
                log_axes,
                live_ticks,
                selected_input,
                active_window,
                paused,
                no_hook,
                ..
            } = &mut *st;

            let Some(active) = active_window.as_ref() else {
                return;
            };
            let Some(handle) = hook.as_ref() else {
                return;
            };

            ui_bridge::sync_channel_counts(&active.window, handle.suppressed_per_channel());
            if let Some(dev) = handle.last_active_device() {
                active.window.set_last_active_device(dev.into());
            }
            if let Some(failure) = handle.failure_message() {
                active.window.set_hook_available(false);
                active.window.set_hook_status("Error".into());
                active
                    .window
                    .set_footer_status(format!("Hook failed: {failure}").into());
                tray.set_hook_failed(true);
            } else if !handle.is_alive() {
                active.window.set_hook_available(false);
                active.window.set_hook_status("Stopped".into());
                active
                    .window
                    .set_footer_status("Hook stopped unexpectedly".into());
                tray.set_hook_failed(true);
            } else if !*no_hook {
                active.window.set_hook_available(true);
                active
                    .window
                    .set_hook_status(if *paused { "Paused" } else { "Active" }.into());
                active.window.set_footer_status(
                    if *paused {
                        "Filtering paused"
                    } else {
                        "Low-level hook active"
                    }
                    .into(),
                );
                tray.set_hook_failed(false);
            }

            handle.drain_reports(|report| {
                let mut sink = ui_bridge::ReportSink {
                    log_rows: &mut *log_rows,
                    log_axes: &mut *log_axes,
                    log_model: &active.log_model,
                    live_ticks: &mut *live_ticks,
                    tick_model: &active.tick_model,
                };
                ui_bridge::apply_report(&active.window, report, &mut sink, *selected_input);
            });
        }
    });

    ui.show()?;
    let rounded = apply_rounded_corners();
    ui.set_dwm_rounded(rounded);
    state.borrow_mut().active_window = Some(ActiveWindow {
        window: ui,
        timer,
        ignored_model,
        log_model,
        tick_model,
    });
    Ok(())
}

/// Debounce TOML disk writes while dragging sliders so a continuous drag
/// produces a single atomic file write after the user pauses or closes the app.
fn schedule_debounced_save(state: &Rc<RefCell<AppState>>) {
    let state_for_save = state.clone();
    state
        .borrow()
        .save_timer
        .start(TimerMode::SingleShot, CONFIG_SAVE_DEBOUNCE, move || {
            state_for_save.borrow_mut().flush_pending_save();
        });
}

/// Drop the Slint window on the next event-loop tick, then perform a second
/// working-set trim 250 ms later after winit finishes processing `WM_DESTROY`.
fn schedule_window_drop(state: &Rc<RefCell<AppState>>) {
    let state_for_drop = state.clone();
    Timer::single_shot(Duration::ZERO, move || {
        state_for_drop.borrow_mut().close_window();
        let state_for_trim = state_for_drop.clone();
        Timer::single_shot(Duration::from_millis(250), move || {
            if state_for_trim.borrow().active_window.is_none() {
                trim_working_set();
            }
        });
    });
}

fn wire_window_callbacks(ui: &MainWindow, state: &Rc<RefCell<AppState>>, tray: &Rc<MouletTray>) {
    let ui_weak = ui.as_weak();
    ui.on_drag_window({
        let ui_weak = ui_weak.clone();
        move |dx, dy| {
            if let Some(ui) = ui_weak.upgrade() {
                let scale = ui.window().scale_factor();
                let pos = ui.window().position();
                ui.window().set_position(slint::PhysicalPosition::new(
                    pos.x + (dx * scale).round() as i32,
                    pos.y + (dy * scale).round() as i32,
                ));
            }
        }
    });

    ui.on_toggle_expand_mode({
        let ui_weak = ui_weak.clone();
        let state = state.clone();
        move |expand| {
            state.borrow_mut().expanded_mode = expand;
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_is_expanded(expand);
                let target_w = if expand {
                    EXPANDED_WIDTH
                } else {
                    COMPACT_WIDTH
                };
                ui.window()
                    .set_size(LogicalSize::new(target_w, DEFAULT_HEIGHT));
            }
        }
    });

    ui.on_minimize_window({
        let ui_weak = ui_weak.clone();
        move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.window().set_minimized(true);
            }
        }
    });

    ui.on_close_window({
        let state = state.clone();
        let ui_weak = ui_weak.clone();
        move || {
            if let Some(ui) = ui_weak.upgrade() {
                let _ = ui.hide();
            }
            schedule_window_drop(&state);
        }
    });

    ui.on_toggle_pause({
        let state = state.clone();
        let tray = tray.clone();
        move || state.borrow_mut().toggle_pause(&tray)
    });

    ui.on_select_input({
        let state = state.clone();
        move |idx| {
            let mut st = state.borrow_mut();
            st.selected_input = (idx.clamp(0, 5)) as usize;
            if let Some(active) = st.active_window.as_ref() {
                ui_bridge::sync_live_ticks(&active.tick_model, &st.live_ticks, st.selected_input);
                ui_bridge::sync_settings_to_ui(
                    &active.window,
                    &st.settings,
                    st.selected_input,
                    &st.cached_thresholds,
                    &active.ignored_model,
                );
            }
        }
    });

    ui.on_set_selected_enabled({
        let state = state.clone();
        move |enabled| {
            let mut st = state.borrow_mut();
            let idx = st.selected_input;
            let val = enabled.then_some(st.cached_thresholds[idx]);
            ui_bridge::set_threshold_for_index(&mut st.settings, idx, val);
            st.persist_and_push_settings();
        }
    });

    ui.on_set_selected_threshold({
        let state = state.clone();
        move |val| {
            let mut st = state.borrow_mut();
            let idx = st.selected_input;
            let clamped = (val.clamp(0, i32::from(MAX_THRESHOLD_MS))) as u16;
            if st.cached_thresholds[idx] == clamped
                && ui_bridge::threshold_for_index(&st.settings, idx) == Some(clamped)
            {
                return;
            }
            st.cached_thresholds[idx] = clamped;
            if ui_bridge::threshold_for_index(&st.settings, idx).is_some() {
                ui_bridge::set_threshold_for_index(&mut st.settings, idx, Some(clamped));
                st.push_slider_setting();
                drop(st);
                schedule_debounced_save(&state);
            }
        }
    });

    ui.on_set_drag_fix_enabled({
        let state = state.clone();
        move |enabled| {
            let mut st = state.borrow_mut();
            if enabled {
                let start = st.settings.drag_start_ms.unwrap_or(DEFAULT_DRAG_START_MS);
                let release = st
                    .settings
                    .drag_release_ms
                    .unwrap_or(DEFAULT_DRAG_RELEASE_MS);
                st.settings.drag_start_ms = Some(start);
                st.settings.drag_release_ms = Some(release);
            } else {
                st.settings.drag_start_ms = None;
                st.settings.drag_release_ms = None;
            }
            st.persist_and_push_settings();
        }
    });

    ui.on_set_drag_start({
        let state = state.clone();
        move |val| {
            let mut st = state.borrow_mut();
            let clamped = (val.clamp(0, i32::from(MAX_DRAG_START_MS))) as u16;
            if st.settings.drag_start_ms == Some(clamped) {
                return;
            }
            st.settings.drag_start_ms = Some(clamped);
            st.push_slider_setting();
            drop(st);
            schedule_debounced_save(&state);
        }
    });

    ui.on_set_drag_release({
        let state = state.clone();
        move |val| {
            let mut st = state.borrow_mut();
            let clamped = (val.clamp(0, i32::from(MAX_DRAG_RELEASE_MS))) as u16;
            if st.settings.drag_release_ms == Some(clamped) {
                return;
            }
            st.settings.drag_release_ms = Some(clamped);
            st.push_slider_setting();
            drop(st);
            schedule_debounced_save(&state);
        }
    });

    ui.on_set_min_delay_enabled({
        let state = state.clone();
        move |enabled| {
            let mut st = state.borrow_mut();
            st.settings.min_delay_ms = enabled.then_some(st.settings.min_delay_ms.unwrap_or(0));
            st.persist_and_push_settings();
        }
    });

    ui.on_set_min_delay({
        let state = state.clone();
        move |val| {
            let mut st = state.borrow_mut();
            let clamped = (val.clamp(0, i32::from(MAX_THRESHOLD_MS))) as u16;
            if st.settings.min_delay_ms == Some(clamped) {
                return;
            }
            st.settings.min_delay_ms = Some(clamped);
            st.push_slider_setting();
            drop(st);
            schedule_debounced_save(&state);
        }
    });

    ui.on_set_bypass_rdp({
        let state = state.clone();
        move |enabled| {
            let mut st = state.borrow_mut();
            st.settings.bypass_remote_desktop = enabled;
            st.persist_and_push_settings();
        }
    });

    ui.on_set_start_with_windows({
        let state = state.clone();
        move |enabled| {
            let mut st = state.borrow_mut();
            match autostart::set_enabled(enabled) {
                Ok(()) => {
                    st.settings.start_with_windows = enabled;
                    st.persist_and_push_settings();
                }
                Err(err) => {
                    logging::info(format_args!("failed to update autostart: {err}"));
                    st.persist_and_push_settings();
                }
            }
        }
    });

    ui.on_ignore_last_device({
        let state = state.clone();
        move || {
            let mut st = state.borrow_mut();
            let Some(device) = st.hook.as_ref().and_then(HookHandle::last_active_device) else {
                return;
            };
            if !st.settings.is_device_ignored(&device) {
                st.settings.ignored_devices.push(device);
                st.persist_and_push_settings();
            }
        }
    });

    ui.on_remove_ignored_device({
        let state = state.clone();
        move |idx| {
            let mut st = state.borrow_mut();
            if idx >= 0 && (idx as usize) < st.settings.ignored_devices.len() {
                st.settings.ignored_devices.remove(idx as usize);
                st.persist_and_push_settings();
            }
        }
    });

    ui.on_clear_log({
        let state = state.clone();
        move || {
            let mut st = state.borrow_mut();
            st.log_rows.clear();
            st.log_axes.clear();
            for ticks in &mut st.live_ticks {
                ticks.clear();
            }
            if let Some(active) = st.active_window.as_ref() {
                active.log_model.set_vec(Vec::new());
                active.tick_model.set_vec(Vec::new());
            }
        }
    });

    ui.on_reset_counts({
        let state = state.clone();
        move || {
            let st = state.borrow();
            if let Some(handle) = st.hook.as_ref() {
                handle.reset_counts();
            }
            if let Some(active) = st.active_window.as_ref() {
                ui_bridge::sync_channel_counts(&active.window, [0; 6]);
            }
        }
    });

    ui.on_reset_to_defaults({
        let state = state.clone();
        move || {
            let mut st = state.borrow_mut();
            let mut autostart_clear_failed = false;
            if st.settings.start_with_windows
                && let Err(err) = autostart::set_enabled(false)
            {
                autostart_clear_failed = true;
                logging::info(format_args!(
                    "failed to clear autostart during reset: {err}"
                ));
            }
            st.settings = Settings::default();
            // Keep the setting truthful when the registry entry could not
            // be removed: it is still launching Moulet at login.
            if autostart_clear_failed {
                st.settings.start_with_windows = true;
            }
            st.cached_thresholds = ui_bridge::initial_threshold_cache(&st.settings);
            st.persist_and_push_settings();
        }
    });
}
