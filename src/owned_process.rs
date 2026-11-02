use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Own the actual child handle until startup is committed. Errors from
/// identity capture, persistence, or readiness all pass through this guard.
pub(crate) struct StartupChild {
    pub child: std::process::Child,
    tracking: Option<PathBuf>,
    committed: bool,
}

impl StartupChild {
    pub fn new(child: std::process::Child, tracking: PathBuf) -> Self {
        Self { child, tracking: Some(tracking), committed: false }
    }

    pub fn commit(mut self) { self.committed = true; }
}

impl Drop for StartupChild {
    fn drop(&mut self) {
        if !self.committed {
            // Use the original child handle, never an unverified PID. Retain
            // tracking when termination/wait cannot confirm shutdown.
            let stopped = self.child.kill().is_ok()
                || self.child.try_wait().is_ok_and(|s| s.is_some());
            if stopped && self.child.wait().is_ok() {
                if let Some(path) = &self.tracking { let _ = std::fs::remove_file(path); }
            }
        }
    }
}

#[cfg(test)]
mod startup_tests {
    use super::*;

    #[test]
    fn child_helper() {
        if let Some(ready) = std::env::var_os("XAMPP_STARTUP_GUARD_CHILD") {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            std::fs::write(ready, listener.local_addr().unwrap().port().to_string()).unwrap();
            std::thread::sleep(std::time::Duration::from_secs(30));
        }
    }

    #[test]
    fn capture_save_and_readiness_errors_kill_the_actual_child() {
        for phase in ["capture", "save", "readiness"] {
            let root = std::env::temp_dir().join(format!("startup-cleanup-{:016x}", rand::random::<u64>()));
            std::fs::create_dir_all(&root).unwrap();
            let ready = root.join("ready");
            let exe = std::env::current_exe().unwrap();
            let child = std::process::Command::new(&exe)
                .args(["--exact", "owned_process::startup_tests::child_helper", "--nocapture"])
                .env("XAMPP_STARTUP_GUARD_CHILD", &ready)
                .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null())
                .spawn().unwrap();
            let tracking = root.join("process.json");
            let guard = StartupChild::new(child, tracking.clone());
            let owned = OwnedProcess::capture(guard.child.id(), &exe, &ready).unwrap();
            for _ in 0..250 {
                if ready.exists() { break; }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            let port: u16 = std::fs::read_to_string(&ready).unwrap().parse().unwrap();
            assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_ok());
            match phase {
                "capture" => assert!(OwnedProcess::capture(guard.child.id(), &root.join("wrong.exe"), &ready).is_err()),
                "save" => { std::fs::create_dir(&tracking).unwrap(); assert!(owned.save(&tracking).is_err()); }
                _ => { owned.save(&tracking).unwrap(); }
            }
            drop(guard); // The same unwind path used by each startup failure.
            assert!(!owned.matches(), "{phase} left the child running");
            assert!(std::net::TcpListener::bind(("127.0.0.1", port)).is_ok());
            let _ = std::fs::remove_dir_all(root);
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct OwnedProcess {
    pub pid: u32,
    pub executable: PathBuf,
    pub created: u64,
    pub config: PathBuf,
}

/// Executable path for a live Windows process, when queryable.
pub fn executable_path_for_pid(pid: u32) -> Option<PathBuf> {
    identity(pid).ok().map(|(exe, _)| exe)
}

impl OwnedProcess {
    pub fn belongs_to(&self, work: &Path, config: &Path, executable_name: &str) -> bool {
        let valid = || -> std::io::Result<bool> {
            Ok(self
                .executable
                .starts_with(crate::safety_io::normalized(work)?)
                && self.config == crate::safety_io::normalized(config)?
                && self.config.starts_with(crate::safety_io::normalized(work)?)
                && self
                    .executable
                    .file_name()
                    .is_some_and(|s| s.to_string_lossy().eq_ignore_ascii_case(executable_name)))
        };
        valid().unwrap_or(false)
    }
    pub fn capture(pid: u32, executable: &Path, config: &Path) -> crate::Result<Self> {
        let (actual, created) = identity(pid)?;
        if actual != crate::safety_io::normalized(executable)? {
            return Err(crate::MigrateError::GateBlocked(
                "child executable does not match the launched test server".into(),
            ));
        }
        Ok(Self {
            pid,
            executable: actual,
            created,
            config: crate::safety_io::normalized(config)?,
        })
    }
    pub fn matches(&self) -> bool {
        identity(self.pid)
            .is_ok_and(|(exe, created)| exe == self.executable && created == self.created)
    }
    pub fn load(path: &Path) -> Option<Self> {
        serde_json::from_slice(&std::fs::read(path).ok()?).ok()
    }
    pub fn save(&self, path: &Path) -> crate::Result<()> {
        crate::safety_io::atomic_write(path, &serde_json::to_vec(self)?)?;
        Ok(())
    }
    pub fn owns_port(&self, port: u16) -> bool {
        if !self.matches() {
            return false;
        }
        // All interpolation is numeric; no executable/config text enters
        // the PowerShell program. Check the listener before protocol shutdown.
        crate::platform::command("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", &format!("@(Get-NetTCPConnection -State Listen -LocalPort {port} -ErrorAction SilentlyContinue | Select-Object -ExpandProperty OwningProcess -Unique) -join ','")])
            .output().is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == self.pid.to_string())
    }
    pub fn stop(&self) -> crate::Result<()> {
        if !self.matches() {
            return Ok(());
        }
        #[cfg(windows)]
        {
            use windows_sys::Win32::{
                Foundation::CloseHandle,
                System::Threading::{
                    OpenProcess, TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION,
                    PROCESS_TERMINATE,
                },
            };
            // Hold the process object while rechecking identity: a reused PID
            // cannot redirect TerminateProcess to a new process object.
            let handle = unsafe {
                OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
                    0,
                    self.pid,
                )
            };
            if handle.is_null() {
                return Err(std::io::Error::last_os_error().into());
            }
            let result = if self.matches() {
                unsafe { TerminateProcess(handle, 1) }
            } else {
                1
            };
            unsafe {
                CloseHandle(handle);
            }
            if result == 0 {
                return Err(std::io::Error::last_os_error().into());
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
fn identity(pid: u32) -> crate::Result<(PathBuf, u64)> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, FILETIME},
        System::Threading::{
            GetProcessTimes, OpenProcess, QueryFullProcessImageNameW,
            PROCESS_QUERY_LIMITED_INFORMATION,
        },
    };
    // SAFETY: all buffers and FILETIME outputs outlive these calls. Always
    // close our handle; query-only access cannot control the process.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return Err(std::io::Error::last_os_error().into());
    }
    let mut times = [FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    }; 4];
    let mut name = vec![0u16; 32768];
    let mut len = name.len() as u32;
    let ok = unsafe {
        let p = times.as_mut_ptr();
        GetProcessTimes(handle, p, p.add(1), p.add(2), p.add(3)) != 0
            && QueryFullProcessImageNameW(handle, 0, name.as_mut_ptr(), &mut len) != 0
    };
    unsafe {
        CloseHandle(handle);
    }
    if !ok {
        return Err(std::io::Error::last_os_error().into());
    }
    let created = ((times[0].dwHighDateTime as u64) << 32) | times[0].dwLowDateTime as u64;
    Ok((
        crate::safety_io::normalized(Path::new(&String::from_utf16_lossy(&name[..len as usize])))?,
        created,
    ))
}

#[cfg(not(windows))]
fn identity(_pid: u32) -> crate::Result<(PathBuf, u64)> {
    Err(crate::MigrateError::Other(
        "Windows process identity unavailable".into(),
    ))
}
