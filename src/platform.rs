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

/// Sets the process error mode once, at start. Child processes inherit it, so
/// loader "Entry Point Not Found" and similar boxes from php.exe, httpd.exe or
/// mysqld.exe children can't block a job; a per-call toggle would race across
/// worker threads (the error mode is process-wide).
#[cfg(windows)]
pub fn set_process_error_mode() {
    use windows_sys::Win32::System::Diagnostics::Debug::{GetErrorMode, SetErrorMode};
    const SEM_FAILCRITICALERRORS: u32 = 0x0001;
    const SEM_NOGPFAULTERRORBOX: u32 = 0x0002;
    const SEM_NOOPENFILEERRORBOX: u32 = 0x8000;
    // SAFETY: Win32 error-mode setter, no pointers involved.
    unsafe {
        let prev = GetErrorMode();
        SetErrorMode(
            prev | SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX,
        );
    }
}

#[cfg(not(windows))]
pub fn set_process_error_mode() {}

/// `Command::new` for every program this tool runs (php.exe, sc.exe,
/// PowerShell, httpd, robocopy…). The desktop app has no console, so
/// Windows would otherwise open a console window for each one. With a
/// console (the CLI, `tauri dev`), children share it as before, so their
/// inherited output still shows, but in their own process group: Ctrl+C
/// goes to this tool's handler (`jobs::console_job`), which stops them at a
/// safe point, instead of killing robocopy or `mariadb-upgrade` mid-swap.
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

/// Hard limit for quick Windows tools (`sc`, `tasklist`, `httpd -t`, `php -v`).
pub const SHORT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Default hard limit for WMI/PowerShell and client probes.
pub const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// Reads a child's pipe to the end on its own thread.
pub(crate) fn drain_pipe<R: std::io::Read + Send + 'static>(
    pipe: Option<R>,
) -> std::sync::mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut p) = pipe {
            let _ = p.read_to_end(&mut buf);
        }
        let _ = tx.send(buf);
    });
    rx
}

/// What [`drain_pipe`] read. After the child has exited the pipe normally
/// closes at once; a grandchild that inherited it must not hold the caller
/// up, so the wait is bounded and whatever arrived later is dropped.
pub(crate) fn collect_pipe(rx: std::sync::mpsc::Receiver<Vec<u8>>) -> Vec<u8> {
    rx.recv_timeout(std::time::Duration::from_secs(5))
        .unwrap_or_default()
}

/// `Command::output` with a hard timeout. Output is drained on threads so a
/// chatty child can't block on a full pipe; on timeout, or when the current
/// job is cancelled, the child is killed. Timeout is `ErrorKind::TimedOut`,
/// cancellation `ErrorKind::Interrupted`. stdin is closed.
pub fn output_with_timeout(
    cmd: &mut Command,
    timeout: std::time::Duration,
) -> std::io::Result<std::process::Output> {
    use std::process::Stdio;
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn()?;
    let out = drain_pipe(child.stdout.take());
    let err = drain_pipe(child.stderr.take());
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        let failure = if crate::jobs::cancel_requested() {
            Some(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "cancelled",
            ))
        } else if std::time::Instant::now() >= deadline {
            Some(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!("timed out after {}s", timeout.as_secs()),
            ))
        } else {
            None
        };
        if let Some(e) = failure {
            let _ = child.kill();
            let _ = child.wait();
            // Pipes close with the child; a grandchild holding them open must
            // not block the caller, so the readers are left to finish alone.
            return Err(e);
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    Ok(std::process::Output {
        status,
        stdout: collect_pipe(out),
        stderr: collect_pipe(err),
    })
}

/// Windows' own programs this tool runs by bare name, and where each sits
/// under the system folder. Windows looks in the running program's own
/// folder before System32, so a `powershell.exe` placed next to a CLI copy
/// in a folder anyone can write to would otherwise run in its place, with
/// this tool's (often elevated) rights.
const SYSTEM_TOOLS: [(&str, &str); 10] = [
    ("cmd.exe", "cmd.exe"),
    ("icacls.exe", "icacls.exe"),
    ("ipconfig.exe", "ipconfig.exe"),
    ("netsh.exe", "netsh.exe"),
    ("ping.exe", "PING.EXE"),
    ("powershell.exe", r"WindowsPowerShell\v1.0\powershell.exe"),
    ("robocopy.exe", "Robocopy.exe"),
    ("sc.exe", "sc.exe"),
    ("schtasks.exe", "schtasks.exe"),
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

/// Whether `text` survives the ANSI code page unchanged (no best-fit or
/// default characters), as a console program's arguments must.
#[cfg(windows)]
pub fn fits_ansi_code_page(text: &str) -> bool {
    use windows_sys::Win32::Globalization::{WideCharToMultiByte, CP_ACP, WC_NO_BEST_FIT_CHARS};
    if text.is_ascii() {
        return true;
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    let Ok(len) = i32::try_from(wide.len()) else {
        return false;
    };
    let convert = |out: *mut u8, out_len: i32, used_default: *mut i32| unsafe {
        WideCharToMultiByte(
            CP_ACP,
            WC_NO_BEST_FIT_CHARS,
            wide.as_ptr(),
            len,
            out,
            out_len,
            std::ptr::null(),
            used_default,
        )
    };
    let mut used_default = 0i32;
    let needed = convert(std::ptr::null_mut(), 0, &mut used_default);
    if needed <= 0 {
        return false;
    }
    let mut buf = vec![0u8; needed as usize];
    used_default = 0;
    let written = convert(buf.as_mut_ptr(), needed, &mut used_default);
    written > 0 && used_default == 0
}

/// Whether `text` survives the ANSI code page unchanged (no best-fit or
/// default characters), as a console program's arguments must.
#[cfg(not(windows))]
pub fn fits_ansi_code_page(_text: &str) -> bool {
    true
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
    fn output_with_timeout_kills_a_hung_child_and_returns_output() {
        use std::time::{Duration, Instant};
        let start = Instant::now();
        let err = super::output_with_timeout(
            super::command("ping.exe").args(["-n", "30", "127.0.0.1"]),
            Duration::from_millis(500),
        )
        .expect_err("must time out");
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(10));

        let out = super::output_with_timeout(
            super::command("cmd.exe").args(["/C", "echo hi"]),
            Duration::from_secs(30),
        )
        .unwrap();
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "hi");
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

    #[test]
    fn ascii_fits_the_ansi_code_page() {
        assert!(super::fits_ansi_code_page("abc"));
    }

    #[cfg(windows)]
    #[test]
    fn text_no_ansi_code_page_holds_does_not_fit() {
        assert!(!super::fits_ansi_code_page("a\u{1F600}"));
    }
}
