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

/// `powershell.exe -NoProfile -NonInteractive -Command <script>` with its
/// output in UTF-8 (no BOM). Piped output is otherwise in the OEM code page,
/// which turns a non-ASCII folder name into replacement characters, so a
/// path read back never matches the install it belongs to.
pub fn powershell(script: &str) -> Command {
    let mut cmd = command("powershell.exe");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        &format!("[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding $false; {script}"),
    ]);
    cmd
}

#[cfg(windows)]
fn has_console() -> bool {
    static HAS_CONSOLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    // SAFETY: no arguments; returns the console window handle or null.
    *HAS_CONSOLE.get_or_init(|| !unsafe { windows_sys::Win32::System::Console::GetConsoleWindow() }.is_null())
}

#[cfg(test)]
mod tests {
    #[cfg(windows)]
    #[test]
    fn powershell_output_keeps_non_ascii_folder_names() {
        let out = super::powershell(r"Write-Output 'D:\Développement\xampp\mysql\bin\mysqld.exe'")
            .output()
            .expect("powershell.exe runs");
        assert!(out.status.success());
        assert_eq!(
            String::from_utf8(out.stdout).expect("UTF-8 output").trim(),
            r"D:\Développement\xampp\mysql\bin\mysqld.exe"
        );
    }
}
