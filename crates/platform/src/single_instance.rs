//! Single-instance guard backed by a named Windows mutex.
//!
//! Prevents launching two copies of Moulet in the same user session, which
//! would otherwise install duplicate `WH_MOUSE_LL` hooks.

use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows::Win32::System::Threading::CreateMutexW;
use windows::core::w;

use crate::Error;

/// Holds the named mutex open for the lifetime of the process.
pub struct SingleInstanceGuard {
    handle: HANDLE,
}

impl SingleInstanceGuard {
    /// Attempt to claim the single-instance mutex for the current session.
    ///
    /// Returns `Ok(Some(guard))` if this is the first instance, or `Ok(None)`
    /// if another instance of Moulet is already running.
    pub fn acquire() -> Result<Option<Self>, Error> {
        // SAFETY: `CreateMutexW` with a static null-terminated UTF-16 name and
        // default security attributes is always safe to call.
        let handle = unsafe { CreateMutexW(None, false, w!("Local\\Moulet_SingleInstance_Mutex")) }
            .map_err(|e| Error::os("CreateMutexW", &e))?;

        // SAFETY: `GetLastError` reads the calling thread's last-error code
        // immediately after `CreateMutexW`.
        let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        if already_exists {
            // SAFETY: `handle` is a valid handle returned by `CreateMutexW`.
            let _ = unsafe { CloseHandle(handle) };
            return Ok(None);
        }

        Ok(Some(Self { handle }))
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            // SAFETY: `self.handle` was created by `CreateMutexW` and is owned
            // exclusively by this guard.
            let _ = unsafe { CloseHandle(self.handle) };
        }
    }
}
