use std::path::Path;

/// Starts `exe` through the UAC "runas" verb. Err if the user declines the
/// prompt or the launch fails; the caller exits only on Ok.
#[cfg(windows)]
pub fn launch_elevated(exe: &Path) -> Result<(), String> {
    launch_elevated_with_parameters(exe, "--elevated-relaunch")
}

#[cfg(windows)]
pub fn launch_elevated_with_parameters(exe: &Path, parameters: &str) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let wide = |s: &std::ffi::OsStr| s.encode_wide().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let verb = wide(std::ffi::OsStr::new("runas"));
    let file = wide(exe.as_os_str());
    let params = wide(std::ffi::OsStr::new(parameters));
    // SAFETY: all strings are NUL-terminated UTF-16 buffers that outlive
    // the call; null hwnd/parameters/directory are documented as allowed.
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            params.as_ptr(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    // ShellExecuteW returns a value > 32 on success; anything else is an
    // error code (e.g. the user declined the UAC prompt).
    if result as isize > 32 {
        Ok(())
    } else {
        Err(format!(
            "could not restart as administrator (the prompt may have been declined; code {})",
            result as isize
        ))
    }
}

#[cfg(not(windows))]
pub fn launch_elevated(_exe: &Path) -> Result<(), String> {
    Err("restarting as administrator is only supported on Windows".into())
}
