use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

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
