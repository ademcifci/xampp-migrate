use std::ffi::OsStr;
use std::process::{exit, Command};

/// Exits the process when not on Windows (this tool targets XAMPP on Windows only).
pub fn ensure_windows() {
    if cfg!(windows) {
        return;
    }
    eprintln!("xampp-toolbox requires Windows.");
    exit(1);
}

/// `Command::new` for every program this tool runs (php.exe, sc.exe,
/// PowerShell, httpd, robocopy…). The desktop app has no console, so
/// Windows would otherwise open a console window for each one. With a
/// console (the CLI, `tauri dev`), children share it as before, so their
/// inherited output still shows, but in their own process group: Ctrl+C
/// goes to this tool's handler (`jobs::console_job`), which stops them at a
/// safe point, instead of killing robocopy or `mariadb-upgrade` mid-swap.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(if has_console() { CREATE_NEW_PROCESS_GROUP } else { CREATE_NO_WINDOW });
    }
    cmd
}

#[cfg(windows)]
fn has_console() -> bool {
    static HAS_CONSOLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    // SAFETY: no arguments; returns the console window handle or null.
    *HAS_CONSOLE.get_or_init(|| !unsafe { windows_sys::Win32::System::Console::GetConsoleWindow() }.is_null())
}
