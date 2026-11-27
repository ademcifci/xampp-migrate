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
        Self {
            child,
            tracking: Some(tracking),
            committed: false,
        }
    }

    pub fn commit(mut self) {
        self.committed = true;
    }

    /// Confirm exit through the original child handle before releasing tracking.
    pub fn terminate(&mut self) -> std::io::Result<()> {
        if self.child.try_wait()?.is_none() {
            self.child.kill()?;
        }
        self.child.wait()?;
        if let Some(path) = &self.tracking {
            match std::fs::remove_file(path) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                result => result?,
            }
        }
        Ok(())
    }
}

/// Ties `child` to this process: Windows ends it when this process exits,
/// however it exits (a crash included), so a scoped helper server can't be
/// orphaned holding a port or production's program. Only for children that
/// must not outlive the app.
pub(crate) fn end_with_this_process(child: &std::process::Child) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        static JOB: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
        // One job for the process lifetime; its handle is never closed, so
        // Windows closes it (ending every child in it) when this process ends.
        let job = *JOB.get_or_init(|| kill_on_close_job().unwrap_or(0));
        if job == 0 {
            return Err(std::io::Error::other(
                "couldn't create a job object to end helper servers with this app",
            ));
        }
        assign_to_job(job, child)
    }
    #[cfg(not(windows))]
    {
        let _ = child;
        Ok(())
    }
}

/// A new job object that ends every process in it when its last handle
/// closes (this process's exit or crash included).
#[cfg(windows)]
fn kill_on_close_job() -> std::io::Result<usize> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::JobObjects::CreateJobObjectW;
    // SAFETY: plain Win32 calls on a handle this function owns.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        if let Err(e) = set_kill_on_close(job as usize, true) {
            CloseHandle(job);
            return Err(e);
        }
        Ok(job as usize)
    }
}

#[cfg(windows)]
fn set_kill_on_close(job: usize, kill: bool) -> std::io::Result<()> {
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::JobObjects::{
        JobObjectExtendedLimitInformation, SetInformationJobObject,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    // SAFETY: `info` outlives the call and `job` is a live job handle.
    unsafe {
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = if kill {
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        } else {
            0
        };
        if SetInformationJobObject(
            job as HANDLE,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        ) == 0
        {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(windows)]
fn assign_to_job(job: usize, child: &std::process::Child) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
    // SAFETY: both handles are valid for the call; the child's is owned by `child`.
    if unsafe { AssignProcessToJobObject(job as HANDLE, child.as_raw_handle() as HANDLE) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Ties a server that should keep running after this app closes (once it
/// is up and recorded) to this process only while it starts: a crash, kill
/// or sign-out before [`EndsWithThisProcessUntilCommitted::commit`] ends it
/// with the app, so no untracked server is left holding its port and files.
/// Dropping the guard without committing ends the server too.
pub(crate) struct EndsWithThisProcessUntilCommitted {
    #[cfg(windows)]
    job: usize,
}

impl EndsWithThisProcessUntilCommitted {
    pub fn tie(child: &std::process::Child) -> std::io::Result<Self> {
        #[cfg(windows)]
        {
            let job = kill_on_close_job()?;
            let guard = Self { job };
            assign_to_job(job, child)?;
            Ok(guard)
        }
        #[cfg(not(windows))]
        {
            let _ = child;
            Ok(Self {})
        }
    }

    /// The server is up and recorded: from now on it outlives this app.
    pub fn commit(self) -> std::io::Result<()> {
        #[cfg(windows)]
        set_kill_on_close(self.job, false)?;
        Ok(()) // Drop closes the job handle; nothing in it is ended now.
    }
}

impl Drop for EndsWithThisProcessUntilCommitted {
    fn drop(&mut self) {
        // SAFETY: the guard owns this handle and closes it once.
        #[cfg(windows)]
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(
                self.job as windows_sys::Win32::Foundation::HANDLE,
            );
        };
    }
}

impl Drop for StartupChild {
    fn drop(&mut self) {
        if !self.committed {
            // Use the original child handle, never an unverified PID. Retain
            // tracking when termination/wait cannot confirm shutdown.
            let _ = self.terminate();
        }
    }
}

#[cfg(test)]
mod startup_tests {
    use super::*;

    #[test]
    fn a_helper_can_be_tied_to_this_process() {
        let mut child = std::process::Command::new("cmd.exe")
            .args(["/C", "ping -n 30 127.0.0.1 >NUL"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let tied = end_with_this_process(&child);
        let _ = child.kill();
        let _ = child.wait();
        tied.unwrap();
    }

    fn long_ping() -> std::process::Child {
        crate::platform::command("ping.exe")
            .args(["-n", "60", "127.0.0.1"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap()
    }

    fn exits_within(child: &mut std::process::Child, ms: u64) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(ms);
        while std::time::Instant::now() < deadline {
            if child.try_wait().unwrap().is_some() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        false
    }

    #[test]
    fn an_uncommitted_server_ends_with_its_guard_and_a_committed_one_does_not() {
        // Not committed: closing the job (as a crash would) ends the child.
        let mut child = long_ping();
        let guard = EndsWithThisProcessUntilCommitted::tie(&child).unwrap();
        drop(guard);
        let ended = exits_within(&mut child, 5000);
        let _ = child.kill();
        let _ = child.wait();
        assert!(ended, "an uncommitted server must end with the job");

        // Committed: the job's handle closes but the server keeps running.
        let mut child = long_ping();
        let guard = EndsWithThisProcessUntilCommitted::tie(&child).unwrap();
        guard.commit().unwrap();
        let ended = exits_within(&mut child, 1000);
        let _ = child.kill();
        let _ = child.wait();
        assert!(!ended, "a committed server must keep running");
    }

    #[test]
    fn identity_query_errors_cannot_be_treated_as_a_stopped_rehearsal() {
        let process = OwnedProcess {
            pid: 1,
            executable: PathBuf::from("fixture.exe"),
            created: 42,
            config: PathBuf::from("fixture.ini"),
        };
        assert!(process
            .check_identity_result(Err(std::io::Error::from(
                std::io::ErrorKind::PermissionDenied
            )))
            .is_err());
        assert!(process
            .check_identity_result(Err(std::io::Error::from(std::io::ErrorKind::Other)))
            .is_err());
        assert!(process
            .check_identity_result(Ok((process.executable.clone(), 42)))
            .unwrap());
        assert!(!process
            .check_identity_result(Ok((process.executable.clone(), 43)))
            .unwrap());
        #[cfg(windows)]
        assert!(!process
            .check_identity_result(Err(std::io::Error::from_raw_os_error(87)))
            .unwrap());
    }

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
            let root = std::env::temp_dir()
                .join(format!("startup-cleanup-{:016x}", rand::random::<u64>()));
            std::fs::create_dir_all(&root).unwrap();
            let ready = root.join("ready");
            let exe = std::env::current_exe().unwrap();
            let child = std::process::Command::new(&exe)
                .args([
                    "--exact",
                    "owned_process::startup_tests::child_helper",
                    "--nocapture",
                ])
                .env("XAMPP_STARTUP_GUARD_CHILD", &ready)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap();
            let tracking = root.join("process.json");
            let guard = StartupChild::new(child, tracking.clone());
            let owned = OwnedProcess::capture(guard.child.id(), &exe, &ready).unwrap();
            for _ in 0..250 {
                if ready.exists() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            let port: u16 = std::fs::read_to_string(&ready).unwrap().parse().unwrap();
            assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_ok());
            match phase {
                "capture" => assert!(OwnedProcess::capture(
                    guard.child.id(),
                    &root.join("wrong.exe"),
                    &ready
                )
                .is_err()),
                "save" => {
                    std::fs::create_dir(&tracking).unwrap();
                    assert!(owned.save(&tracking).is_err());
                }
                _ => {
                    owned.save(&tracking).unwrap();
                }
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

/// PIDs of the processes listening on TCP `port` (any address). Only the
/// number is interpolated into the PowerShell program. An error means the
/// listing itself failed, not that nothing is listening.
pub(crate) fn listening_pids(port: u16) -> std::io::Result<Vec<u32>> {
    listening_pids_with_script(&format!(
        "Get-NetTCPConnection -ErrorAction Stop | Where-Object {{ $_.State -eq 'Listen' -and $_.LocalPort -eq {port} }} | Select-Object -ExpandProperty OwningProcess -Unique"
    ))
}

fn listening_pids_with_script(query: &str) -> std::io::Result<Vec<u32>> {
    let out = crate::platform::output_with_timeout(
        crate::platform::command("powershell.exe").args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!("try {{ @({query}) -join ',' }} catch {{ Write-Error $_; exit 1 }}"),
        ]),
        crate::platform::PROBE_TIMEOUT,
    )?;
    if !out.status.success() {
        return Err(std::io::Error::other("the listener lookup failed"));
    }
    let mut pids: Vec<u32> = String::from_utf8_lossy(&out.stdout)
        .trim()
        .split(',')
        .filter(|p| !p.trim().is_empty())
        .map(|p| {
            p.trim()
                .parse()
                .map_err(|_| std::io::Error::other("invalid listener lookup output"))
        })
        .collect::<std::io::Result<_>>()?;
    pids.sort_unstable();
    pids.dedup();
    Ok(pids)
}

#[cfg(all(test, windows))]
mod listener_tests {
    #[test]
    fn empty_results_and_failed_queries_are_distinct() {
        assert!(super::listening_pids_with_script("@()").unwrap().is_empty());
        assert_eq!(
            super::listening_pids_with_script("Write-Output @(41, 9, 41)").unwrap(),
            vec![9, 41]
        );
        assert!(super::listening_pids_with_script(
            "Write-Error 'provider denied' -ErrorAction Stop"
        )
        .is_err());
        assert!(super::listening_pids_with_script("Write-Output 'not-a-pid'").is_err());
    }
}

/// (normalised image path, creation time) of a live process: with its PID,
/// the identity of that one process.
pub(crate) fn process_identity(pid: u32) -> std::io::Result<(PathBuf, u64)> {
    identity(pid)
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
    /// Cleanup must distinguish a gone/reused PID from an identity query failure.
    pub(crate) fn matches_checked(&self) -> crate::Result<bool> {
        self.check_identity_result(identity(self.pid))
    }

    fn check_identity_result(
        &self,
        result: std::io::Result<(PathBuf, u64)>,
    ) -> crate::Result<bool> {
        match result {
            Ok((exe, created)) => Ok(exe == self.executable && created == self.created),
            // OpenProcess reports ERROR_INVALID_PARAMETER for an exited PID.
            Err(e) if cfg!(windows) && e.raw_os_error() == Some(87) => Ok(false),
            Err(e) => Err(e.into()),
        }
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
        listening_pids(port).is_ok_and(|pids| pids == [self.pid])
    }
    pub fn stop(&self) -> crate::Result<()> {
        // An identity query that fails for any reason other than "process
        // gone" (e.g. access denied for an elevated process) is an error: the
        // process may still be running.
        if !self.matches_checked()? {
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
                let e = std::io::Error::last_os_error();
                // Exited between the identity check and now.
                if e.raw_os_error() == Some(87) {
                    return Ok(());
                }
                return Err(e.into());
            }
            let result = if self.matches_checked().unwrap_or(true) {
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
fn identity(pid: u32) -> std::io::Result<(PathBuf, u64)> {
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
        return Err(std::io::Error::last_os_error());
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
        return Err(std::io::Error::last_os_error());
    }
    let created = ((times[0].dwHighDateTime as u64) << 32) | times[0].dwLowDateTime as u64;
    Ok((
        crate::safety_io::normalized(Path::new(&String::from_utf16_lossy(&name[..len as usize])))?,
        created,
    ))
}

#[cfg(not(windows))]
fn identity(_pid: u32) -> std::io::Result<(PathBuf, u64)> {
    Err(std::io::Error::other(
        "Windows process identity unavailable",
    ))
}
