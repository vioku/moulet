//! Moulet binary entry point. The generated Slint types (`MainWindow`,
//! `MouletTray`) land at the crate root via `include_modules!`.
//!
//! Release builds use the Windows GUI subsystem so no console window
//! appears next to the tray icon; debug builds keep the console so the
//! `[moulet]` diagnostic lines stay visible while developing.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::process::ExitCode;

slint::include_modules!();

mod app;
mod cli;
mod config;
mod logging;
mod ui_bridge;

fn main() -> ExitCode {
    logging::install_panic_hook();

    match app::run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            use std::io::Write;
            let mut stderr = std::io::stderr().lock();
            let _ = writeln!(stderr, "moulet: {err}");
            ExitCode::FAILURE
        }
    }
}
