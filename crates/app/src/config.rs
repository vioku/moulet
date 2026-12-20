//! Atomic TOML configuration persistence in `%APPDATA%\moulet\config.toml`.
//!
//! Uses `APPDATA` directly instead of pulling in an extra directory crate to
//! keep the dependency graph and binary footprint minimal.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use moulet_core::Settings;

/// Resolve `%APPDATA%\moulet\config.toml`.
pub fn config_path() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|dir| PathBuf::from(dir).join("moulet").join("config.toml"))
}

/// Load settings from disk, clamping out-of-range values.
///
/// If the file does not exist yet, writes defaults atomically and returns them.
/// If the file is corrupted, logs a diagnostic and falls back to defaults.
pub fn load_or_create() -> Settings {
    let Some(path) = config_path() else {
        return Settings::default();
    };
    load_from_path(&path)
}

/// Save settings atomically to `%APPDATA%\moulet\config.toml`.
pub fn save(settings: &Settings) -> io::Result<()> {
    let Some(path) = config_path() else {
        return Ok(());
    };
    save_to_path(&path, settings)
}

fn load_from_path(path: &Path) -> Settings {
    match fs::read_to_string(path) {
        Ok(content) => match toml::from_str::<Settings>(&content) {
            Ok(mut settings) => {
                settings.clamp_loaded();
                settings
            }
            Err(err) => {
                crate::logging::info(format_args!(
                    "invalid config at {}: {err}; using defaults",
                    path.display()
                ));
                Settings::default()
            }
        },
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            let defaults = Settings::default();
            if let Err(save_err) = save_to_path(path, &defaults) {
                crate::logging::info(format_args!(
                    "could not write default config to {}: {save_err}",
                    path.display()
                ));
            }
            defaults
        }
        Err(err) => {
            crate::logging::info(format_args!(
                "could not read config at {}: {err}; using defaults",
                path.display()
            ));
            Settings::default()
        }
    }
}

fn save_to_path(path: &Path, settings: &Settings) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let body = toml::to_string_pretty(settings)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

    let tmp_path = path.with_extension("toml.tmp");
    fs::write(&tmp_path, body)?;

    // On Windows, `fs::rename` fails if the destination already exists on older
    // filesystems/configurations unless removed first or replaced; try rename
    // first and fall back to remove+rename.
    if fs::rename(&tmp_path, path).is_err() {
        let _ = fs::remove_file(path);
        fs::rename(&tmp_path, path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_save_and_load_clamps_values() {
        let dir = std::env::temp_dir().join(format!("moulet-cfg-test-{}", std::process::id()));
        let path = dir.join("config.toml");
        let _ = fs::remove_dir_all(&dir);

        let settings = Settings {
            left_threshold_ms: Some(75),
            right_threshold_ms: Some(40),
            wheel_threshold_ms: Some(120),
            drag_start_ms: Some(800),
            drag_release_ms: Some(200),
            bypass_remote_desktop: true,
            ignored_devices: vec![r"\\?\HID#VID_046D".to_owned()],
            ..Settings::default()
        };

        save_to_path(&path, &settings).unwrap();
        let loaded = load_from_path(&path);
        assert_eq!(loaded, settings);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_file_creates_defaults() {
        let dir = std::env::temp_dir().join(format!("moulet-cfg-def-{}", std::process::id()));
        let path = dir.join("config.toml");
        let _ = fs::remove_dir_all(&dir);

        let loaded = load_from_path(&path);
        assert_eq!(loaded, Settings::default());
        assert!(path.exists());

        let _ = fs::remove_dir_all(&dir);
    }
}
