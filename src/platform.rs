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
/// While `f` runs, child processes are less likely to show blocking Win32
/// dialogs for missing DLL entry points (still prefer `php -n` for probes).
#[cfg(windows)]
pub fn suppress_windows_error_ui<R>(f: impl FnOnce() -> R) -> R {
    use windows_sys::Win32::System::Diagnostics::Debug::{GetErrorMode, SetErrorMode};
    const SEM_FAILCRITICALERRORS: u32 = 0x0001;
    const SEM_NOGPFAULTERRORBOX: u32 = 0x0002;
    const SEM_NOOPENFILEERRORBOX: u32 = 0x8000;
    // SAFETY: Win32 error-mode toggles; restored before return.
    unsafe {
        let prev = GetErrorMode();
        SetErrorMode(prev | SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX);
        let result = f();
        SetErrorMode(prev);
        result
    }
}

#[cfg(not(windows))]
pub fn suppress_windows_error_ui<R>(f: impl FnOnce() -> R) -> R {
    f()
}

pub fn command(program: impl AsRef<OsStr>) -> Command {
    let program = program.as_ref();
    #[cfg(windows)]
    let resolved = system_tool(program);
    #[cfg(not(windows))]
    let resolved: Option<std::path::PathBuf> = None;
    let mut cmd = match resolved {
        Some(path) => Command::new(path),
        None => Command::new(program),
    };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(if has_console() {
            CREATE_NEW_PROCESS_GROUP
        } else {
            CREATE_NO_WINDOW
        });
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
        &format!(
            "[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding $false; {script}"
        ),
    ]);
    cmd
}

/// Windows' own programs this tool runs by bare name, and where each sits
/// under the system folder. Windows looks in the running program's own
/// folder before System32, so a `powershell.exe` placed next to a CLI copy
/// in a folder anyone can write to would otherwise run in its place, with
/// this tool's (often elevated) rights.
const SYSTEM_TOOLS: [(&str, &str); 7] = [
    ("cmd.exe", "cmd.exe"),
    ("ipconfig.exe", "ipconfig.exe"),
    ("ping.exe", "PING.EXE"),
    ("powershell.exe", r"WindowsPowerShell\v1.0\powershell.exe"),
    ("robocopy.exe", "Robocopy.exe"),
    ("sc.exe", "sc.exe"),
    ("tasklist.exe", "tasklist.exe"),
];

/// The system-folder path for one of [`SYSTEM_TOOLS`] named bare; `None`
/// for anything else (a path, or a program such as php.exe).
#[cfg(windows)]
fn system_tool(program: &OsStr) -> Option<std::path::PathBuf> {
    let name = program.to_str()?;
    let (_, relative) = SYSTEM_TOOLS
        .iter()
        .find(|(bare, _)| bare.eq_ignore_ascii_case(name))?;
    Some(system_directory()?.join(relative))
}

/// Windows' system folder (System32), as Windows reports it rather than
/// from an environment variable.
#[cfg(windows)]
fn system_directory() -> Option<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let mut buf = [0u16; 260];
    // SAFETY: the buffer and its length in UTF-16 units are passed together.
    let len = unsafe {
        windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW(
            buf.as_mut_ptr(),
            buf.len() as u32,
        )
    } as usize;
    (len > 0 && len < buf.len()).then(|| std::ffi::OsString::from_wide(&buf[..len]).into())
}

#[cfg(windows)]
fn has_console() -> bool {
    static HAS_CONSOLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    // SAFETY: no arguments; returns the console window handle or null.
    *HAS_CONSOLE.get_or_init(|| {
        !unsafe { windows_sys::Win32::System::Console::GetConsoleWindow() }.is_null()
    })
}

#[cfg(test)]
mod tests {
    /// Audit 2026-11-07: Windows' tools named bare could be picked up from
    /// the running program's folder before System32.
    #[cfg(windows)]
    #[test]
    fn windows_tools_run_from_the_system_folder() {
        let system = super::system_directory().expect("system folder");
        for (bare, _) in super::SYSTEM_TOOLS {
            let program = std::path::PathBuf::from(super::command(bare).get_program());
            assert!(
                program.is_absolute() && program.starts_with(&system),
                "{bare}: {}",
                program.display()
            );
            assert!(program.is_file(), "{bare}: {} exists", program.display());
        }
        assert!(
            std::path::PathBuf::from(super::command("PowerShell.EXE").get_program()).is_absolute(),
            "any case"
        );
        assert_eq!(
            super::command("php.exe").get_program(),
            "php.exe",
            "other programs are left alone"
        );
        assert_eq!(
            super::command(r"D:\x\sc.exe").get_program(),
            r"D:\x\sc.exe",
            "paths are left alone"
        );
    }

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
