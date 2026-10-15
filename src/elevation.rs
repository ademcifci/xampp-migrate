//! Whether this process is running elevated (UAC "Run as administrator").
//! `sc.exe stop/start` on the XAMPP services and `/COPY:DATSO` both need it.

use crate::error::{MigrateError, Result};

#[cfg(windows)]
pub fn process_is_elevated() -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    // SAFETY: plain Win32 token query on our own process; the handle is
    // closed on every path and the output buffer is sized for TOKEN_ELEVATION.
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut returned = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            &mut elevation as *mut TOKEN_ELEVATION as *mut core::ffi::c_void,
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        );
        CloseHandle(token);
        ok != 0 && elevation.TokenIsElevated != 0
    }
}

#[cfg(not(windows))]
pub fn process_is_elevated() -> bool {
    false
}

pub fn require_elevated(action: &str) -> Result<()> {
    if process_is_elevated() {
        Ok(())
    } else {
        Err(MigrateError::GateBlocked(format!(
            "{action} needs administrator rights; run xampp-migrate elevated \
             (Run as administrator) and try again"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elevation_query_succeeds_either_way() {
        // Can't control how the test runner was launched; just prove the
        // query runs and the gate agrees with it.
        let elevated = process_is_elevated();
        assert_eq!(require_elevated("test").is_ok(), elevated);
    }
}
