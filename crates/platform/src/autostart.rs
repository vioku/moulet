//! Start-with-Windows registration via `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ, REG_VALUE_TYPE, RegCloseKey,
    RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows::core::{PCWSTR, w};

use crate::Error;

const RUN_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const VALUE_NAME: PCWSTR = w!("Moulet");

/// Build the command line stored in the Run registry key: `"<exe>" --hidden`.
fn command_for_current_exe() -> Result<String, Error> {
    let exe = std::env::current_exe()
        .map_err(|e| Error::Thread(format!("failed to locate current exe: {e}")))?;
    Ok(format_run_command(&exe))
}

fn format_run_command(exe: &Path) -> String {
    format!("\"{}\" --hidden", exe.display())
}

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Enable or disable launching Moulet automatically on user login.
pub fn set_enabled(enabled: bool) -> Result<(), Error> {
    let mut key = HKEY::default();
    // SAFETY: Opening HKCU\...\Run with KEY_SET_VALUE using static wide string.
    let status =
        unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY, Some(0), KEY_SET_VALUE, &mut key) };
    status.ok().map_err(|e| Error::os("RegOpenKeyExW", &e))?;

    let result = if enabled {
        let cmd = command_for_current_exe()?;
        let wide = to_wide_null(&cmd);
        let bytes = unsafe {
            std::slice::from_raw_parts(
                wide.as_ptr().cast::<u8>(),
                std::mem::size_of_val(wide.as_slice()),
            )
        };
        // SAFETY: `key` is a valid open HKEY and `bytes` is a valid null-terminated UTF-16 buffer.
        unsafe { RegSetValueExW(key, VALUE_NAME, Some(0), REG_SZ, Some(bytes)) }
            .ok()
            .map_err(|e| Error::os("RegSetValueExW", &e))
    } else {
        // SAFETY: `key` is a valid open HKEY.
        let del = unsafe { RegDeleteValueW(key, VALUE_NAME) };
        if del == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            del.ok().map_err(|e| Error::os("RegDeleteValueW", &e))
        }
    };

    // SAFETY: `key` was opened by `RegOpenKeyExW` above.
    let _ = unsafe { RegCloseKey(key) };
    result
}

/// If the Run entry exists (or `should_be_enabled` is true), ensure it matches
/// the current executable path (handles portable exe moves).
pub fn sync_with_setting(should_be_enabled: bool) -> Result<(), Error> {
    if !should_be_enabled {
        return Ok(());
    }
    let expected = command_for_current_exe()?;
    if current_value()?.as_deref() != Some(expected.as_str()) {
        set_enabled(true)?;
    }
    Ok(())
}

/// Read the current `Moulet` Run entry, if present.
pub fn current_value() -> Result<Option<String>, Error> {
    let mut key = HKEY::default();
    // SAFETY: Opening HKCU\...\Run for read-only query.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            Some(0),
            KEY_QUERY_VALUE,
            &mut key,
        )
    };
    status.ok().map_err(|e| Error::os("RegOpenKeyExW", &e))?;

    let mut value_type = REG_VALUE_TYPE(0);
    let mut byte_len: u32 = 0;
    // SAFETY: First call queries required buffer size in bytes.
    let query = unsafe {
        RegQueryValueExW(
            key,
            VALUE_NAME,
            None,
            Some(&mut value_type),
            None,
            Some(&mut byte_len),
        )
    };
    if query == ERROR_FILE_NOT_FOUND {
        let _ = unsafe { RegCloseKey(key) };
        return Ok(None);
    }
    if let Err(e) = query.ok() {
        let _ = unsafe { RegCloseKey(key) };
        return Err(Error::os("RegQueryValueExW", &e));
    }
    if value_type != REG_SZ || byte_len < 2 {
        let _ = unsafe { RegCloseKey(key) };
        return Ok(None);
    }

    let u16_len = (byte_len as usize).div_ceil(2);
    let mut buf = vec![0u16; u16_len];
    let mut out_len = byte_len;
    // SAFETY: `buf` is sized to hold at least `byte_len` bytes.
    let read = unsafe {
        RegQueryValueExW(
            key,
            VALUE_NAME,
            None,
            Some(&mut value_type),
            Some(buf.as_mut_ptr().cast::<u8>()),
            Some(&mut out_len),
        )
    };
    let _ = unsafe { RegCloseKey(key) };
    read.ok().map_err(|e| Error::os("RegQueryValueExW", &e))?;

    let trimmed = buf
        .iter()
        .position(|&c| c == 0)
        .map_or(&buf[..], |pos| &buf[..pos]);
    Ok(Some(String::from_utf16_lossy(trimmed)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_quoted_hidden_command() {
        let cmd = format_run_command(Path::new(r"C:\Program Files\Moulet\moulet.exe"));
        assert_eq!(cmd, r#""C:\Program Files\Moulet\moulet.exe" --hidden"#);
    }
}
