//! Diagnostics output and crash-log panic hook.
//!
//! Release builds run as a Windows GUI-subsystem app with no console
//! attached, so standard output handles may not exist. Every write here
//! ignores I/O errors instead of panicking, and unhandled panics are appended
//! to `%LOCALAPPDATA%\moulet\crashlog.txt`.

use std::fmt::Display;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

/// Write one `[moulet] ...` diagnostic line to stderr, if a stderr exists.
pub fn info(message: impl Display) {
    let mut stderr = std::io::stderr().lock();
    let _ = writeln!(stderr, "[moulet] {message}");
}

/// Resolve `%LOCALAPPDATA%\moulet\crashlog.txt`.
pub fn crash_log_path() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(|dir| PathBuf::from(dir).join("moulet").join("crashlog.txt"))
}

/// Install a panic hook that appends crash details to `crashlog.txt` so
/// GUI-subsystem builds never die silently.
pub fn install_panic_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic_info| {
        if let Some(path) = crash_log_path() {
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
                let secs = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                let _ = writeln!(
                    file,
                    "[{secs}] moulet v{} panic: {panic_info}",
                    env!("CARGO_PKG_VERSION")
                );
            }
        }
        prev(panic_info);
    }));
}
