//! Whether this process is running elevated (UAC "Run as administrator").
//! `sc.exe stop/start` on the XAMPP services and `/COPY:DATSO` both need it.

use crate::error::{MigrateError, Result};

#[cfg(windows)]
pub fn process_is_elevated() -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
    };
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

/// For changes to "your Windows account" (the CurrentUser certificate
/// store): the account must be the one signed in to this desktop. Elevated
/// with another administrator's password, this process runs as that other
/// account, and the change would land in its store instead. The supported
/// flow is ordinary UAC elevation of the same account; anything else, or an
/// account that can't be compared, refuses.
pub fn require_desktop_account(action: &str) -> Result<()> {
    if !process_is_elevated() {
        return Ok(()); // Not elevated: this is the account that started the app.
    }
    let mut cmd = crate::platform::powershell(
        "$me=[Security.Principal.WindowsIdentity]::GetCurrent().User.Value; \
         $s=[Diagnostics.Process]::GetCurrentProcess().SessionId; \
         $o=@(Get-CimInstance Win32_Process -Filter \"Name='explorer.exe' AND SessionId=$s\" | \
         ForEach-Object { (Invoke-CimMethod -InputObject $_ -MethodName GetOwnerSid).Sid }) -join ','; \
         Write-Output \"$me`t$o\"",
    );
    // A stalled WMI repository must not hang the HTTPS page, Trust or Remove
    // (pass 30 L8); a timeout is the same refusal as any other failure.
    let out = crate::platform::output_with_timeout(&mut cmd, crate::platform::PROBE_TIMEOUT)
        .map_err(|e| {
            crate::MigrateError::GateBlocked(format!(
                "{action}: couldn't check which account this is ({e}); nothing was changed"
            ))
        })?;
    let text = String::from_utf8_lossy(&out.stdout);
    let (me, desktop) = text.trim().split_once('\t').unwrap_or((text.trim(), ""));
    let desktop: Vec<String> = desktop
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    same_desktop_account(action, me.trim(), &desktop)
}

fn same_desktop_account(action: &str, me: &str, desktop: &[String]) -> Result<()> {
    if me.is_empty() || desktop.is_empty() {
        return Err(crate::MigrateError::GateBlocked(format!(
            "{action}: couldn't tell whether this app runs as the account signed in to this desktop; nothing was changed. \
             Choose \"every account\" instead, or run the app as that account"
        )));
    }
    if !desktop.iter().any(|d| d.eq_ignore_ascii_case(me)) {
        return Err(crate::MigrateError::GateBlocked(format!(
            "{action}: the app was elevated with a different account's password, so \"your Windows account\" would be \
             that account, not the one signed in. Nothing was changed. Trust it for every account, or start the app \
             as the signed-in account and approve the UAC prompt"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod desktop_account_tests {
    #[test]
    fn current_user_changes_need_the_signed_in_account() {
        let desktop = vec!["S-1-5-21-1-1001".to_string()];
        super::same_desktop_account("Trusting", "S-1-5-21-1-1001", &desktop).unwrap();
        let other = super::same_desktop_account("Trusting", "S-1-5-21-1-500", &desktop)
            .unwrap_err()
            .to_string();
        assert!(other.contains("different account"), "{other}");
        assert!(
            super::same_desktop_account("Trusting", "S-1-5-21-1-1001", &[]).is_err(),
            "unknown desktop owner"
        );
    }
}

pub fn require_elevated(action: &str) -> Result<()> {
    if process_is_elevated() {
        Ok(())
    } else {
        Err(MigrateError::GateBlocked(format!(
            "{action} needs administrator rights; run xampp-toolbox elevated \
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
