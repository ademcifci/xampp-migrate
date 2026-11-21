use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::error::{MigrateError, Result};

const LOCK_FILE: &str = "cutover-wizard-session.lock";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(200);

/// Holds an exclusive advisory lock on the wizard session for one
/// `work_root`, so two CLI/GUI processes can't run wizard steps
/// concurrently and interleave writes to cutover-wizard-session.json.
/// Releases the lock (deletes the lock file) when dropped.
#[derive(Debug)]
pub struct SessionLock {
    path: PathBuf,
    _operation: crate::safety_io::OperationGuard,
}

impl Drop for SessionLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Acquires the lock for `work_root`, waiting up to 10 seconds for a
/// concurrent holder to finish. See `run_step`, the single chokepoint all
/// wizard step executions (CLI and GUI) go through, for where this is held.
pub fn acquire_session_lock(work_root: &Path) -> Result<SessionLock> {
    acquire_session_lock_with_timeout(work_root, DEFAULT_TIMEOUT, DEFAULT_POLL_INTERVAL)
}

fn acquire_session_lock_with_timeout(
    work_root: &Path,
    timeout: Duration,
    poll_interval: Duration,
) -> Result<SessionLock> {
    acquire_lock_file(
        work_root,
        LOCK_FILE,
        "a wizard step",
        timeout,
        poll_interval,
    )
}

/// Same lock mechanics (create-new file holding our PID, stale-PID
/// recovery) for another lock file under `work_root`. `holder` names what
/// the other process is doing, for the contention error.
pub(crate) fn acquire_lock_file(
    work_root: &Path,
    file_name: &str,
    holder: &str,
    timeout: Duration,
    poll_interval: Duration,
) -> Result<SessionLock> {
    let operation = crate::safety_io::operation_lock(work_root)?;
    std::fs::create_dir_all(work_root)?;
    let path = work_root.join(file_name);
    let start = Instant::now();
    loop {
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut f) => {
                write!(f, "{}", std::process::id())?;
                return Ok(SessionLock {
                    path,
                    _operation: operation,
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                // A lock left behind by a crashed process (its Drop never
                // ran) would otherwise wedge the wizard permanently until
                // someone finds and deletes a hidden lock file by hand —
                // worse than the interleaved-writes risk this exists to
                // prevent. Detect that case by checking whether the PID
                // recorded in the lock file is still alive.
                if lock_is_stale(&path) {
                    let _ = std::fs::remove_file(&path);
                    std::thread::yield_now();
                    continue;
                }
                if start.elapsed() >= timeout {
                    return Err(MigrateError::GateBlocked(format!(
                        "another xampp-toolbox process is running {holder} on this \
                         work-root ({}); wait for it to finish. Do not delete the lock file \
                         while another window may still be running — that can corrupt the \
                         session. Delete it only if you're certain no other instance is active.",
                        path.display()
                    )));
                }
                std::thread::sleep(poll_interval);
            }
            Err(e) => return Err(MigrateError::from(e)),
        }
    }
}

/// True when the lock file exists and its PID still looks alive.
pub(crate) fn lock_file_held_by_live_process(path: &Path) -> bool {
    path.is_file() && !lock_is_stale(path)
}

/// True when the lock file is missing, unreadable, has a non-PID body, or its PID is gone.
pub fn lock_file_stale(path: &Path) -> bool {
    !path.is_file() || lock_is_stale(path)
}

pub(crate) fn lock_file_pid(path: &Path) -> Option<u32> {
    if !path.is_file() {
        return None;
    }
    let Ok(contents) = std::fs::read_to_string(path) else {
        return None;
    };
    contents.trim().parse().ok()
}

/// True when another live process (not this one) holds the lock.
pub(crate) fn lock_held_by_foreign_process(path: &Path) -> bool {
    if !lock_file_held_by_live_process(path) {
        return false;
    }
    match lock_file_pid(path) {
        Some(pid) => pid != std::process::id(),
        None => true,
    }
}

fn lock_is_stale(path: &Path) -> bool {
    let Ok(contents) = std::fs::read_to_string(path) else {
        return true;
    };
    let Ok(pid) = contents.trim().parse::<u32>() else {
        // The holder creates the file and then writes its PID: a brand-new
        // empty file is a holder mid-write, not a stale lock.
        return !(contents.trim().is_empty() && modified_within(path, EMPTY_LOCK_GRACE));
    };
    !pid_is_running(pid) || (pid != std::process::id() && holder_is_another_program(pid))
}

/// How long an empty lock file is presumed to be mid-write by its creator.
const EMPTY_LOCK_GRACE: Duration = Duration::from_secs(5);

fn modified_within(path: &Path, window: Duration) -> bool {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age < window)
}

/// After a crash Windows may give the recorded PID to an unrelated program,
/// which would hold the lock forever. A live process whose program can be
/// read and isn't this tool's (`xampp-toolbox*.exe`, the CLI or the app) is
/// not the holder. Fails closed: a program that can't be identified (a
/// protected process, say) may still be.
fn holder_is_another_program(pid: u32) -> bool {
    crate::owned_process::executable_path_for_pid(pid)
        .and_then(|exe| {
            exe.file_name()
                .map(|n| n.to_string_lossy().to_ascii_lowercase())
        })
        .is_some_and(|name| !name.replace('_', "-").starts_with("xampp-toolbox"))
}

/// Asks Windows directly (no `tasklist` output to parse, so it works in any
/// display language). Fails closed: only "no such process" or an exited
/// process counts as not running; anything else may still be the holder.
#[cfg(windows)]
pub(crate) fn pid_is_running(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_INVALID_PARAMETER, STILL_ACTIVE,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: query-only access; the handle is closed on every path and
    // `code` outlives the call.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return GetLastError() != ERROR_INVALID_PARAMETER;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        ok == 0 || code == STILL_ACTIVE as u32
    }
}

#[cfg(not(windows))]
pub(crate) fn pid_is_running(_pid: u32) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_and_missing_processes_are_told_apart() {
        assert!(pid_is_running(std::process::id()));
        assert!(!pid_is_running(999_999_999));
        // System: running, whether or not it can be queried.
        assert!(pid_is_running(4));
    }

    fn temp_work_root(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("xampp-toolbox-test-lock-{tag}-{nanos}"))
    }

    #[test]
    fn acquires_and_releases_on_drop() {
        let work_root = temp_work_root("basic");
        let lock_path = work_root.join(LOCK_FILE);
        {
            let _lock = acquire_session_lock(&work_root).unwrap();
            assert!(lock_path.is_file());
        }
        assert!(!lock_path.exists(), "lock file should be removed on drop");
        let _ = std::fs::remove_dir_all(&work_root);
    }

    #[test]
    fn second_acquire_times_out_while_first_is_held() {
        let work_root = temp_work_root("contended");
        let _held = acquire_session_lock(&work_root).unwrap();
        let err = acquire_session_lock_with_timeout(
            &work_root,
            Duration::from_millis(150),
            Duration::from_millis(30),
        )
        .expect_err("should time out while the first lock is held");
        assert!(
            err.to_string().contains("another xampp-toolbox process"),
            "{err}"
        );
        let _ = std::fs::remove_dir_all(&work_root);
    }

    #[test]
    fn stale_lock_from_a_dead_pid_is_removed_and_acquired() {
        let work_root = temp_work_root("stale");
        std::fs::create_dir_all(&work_root).unwrap();
        let lock_path = work_root.join(LOCK_FILE);
        // PID 999999999 is never a real process.
        std::fs::write(&lock_path, "999999999").unwrap();
        let lock = acquire_session_lock_with_timeout(
            &work_root,
            Duration::from_millis(500),
            Duration::from_millis(20),
        )
        .expect("should detect the stale lock and acquire");
        drop(lock);
        let _ = std::fs::remove_dir_all(&work_root);
    }

    #[test]
    fn lock_with_garbage_contents_is_treated_as_stale() {
        let work_root = temp_work_root("garbage");
        std::fs::create_dir_all(&work_root).unwrap();
        let lock_path = work_root.join(LOCK_FILE);
        std::fs::write(&lock_path, "not-a-pid").unwrap();
        let lock = acquire_session_lock_with_timeout(
            &work_root,
            Duration::from_millis(500),
            Duration::from_millis(20),
        )
        .expect("garbage contents should be treated as stale, not as a live lock");
        drop(lock);
        let _ = std::fs::remove_dir_all(&work_root);
    }

    #[test]
    fn a_just_created_empty_lock_is_live_but_an_old_one_is_stale() {
        let work_root = temp_work_root("empty");
        std::fs::create_dir_all(&work_root).unwrap();
        let path = work_root.join(LOCK_FILE);
        std::fs::write(&path, "").unwrap();
        assert!(!lock_file_stale(&path), "creator may be mid-write");
        assert!(lock_held_by_foreign_process(&path));
        let old = std::time::SystemTime::now() - Duration::from_secs(60);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(old)
            .unwrap();
        assert!(
            lock_file_stale(&path),
            "an old empty file is a crashed holder"
        );
        let _ = std::fs::remove_dir_all(&work_root);
    }

    #[test]
    fn a_lock_whose_pid_now_belongs_to_another_program_is_stale() {
        let work_root = temp_work_root("reused-pid");
        std::fs::create_dir_all(&work_root).unwrap();
        let path = work_root.join(LOCK_FILE);

        // A live process that is not this tool: the PID was reused.
        let mut other = std::process::Command::new("ping.exe")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .expect("ping.exe");
        std::fs::write(&path, other.id().to_string()).unwrap();
        assert!(pid_is_running(other.id()));
        assert!(
            lock_file_stale(&path),
            "another program's PID doesn't hold the lock"
        );
        assert!(!lock_held_by_foreign_process(&path));
        // ...so a new holder takes the lock instead of waiting out the timeout.
        let lock = acquire_session_lock_with_timeout(
            &work_root,
            Duration::from_millis(200),
            Duration::from_millis(10),
        )
        .unwrap();
        drop(lock);
        let _ = other.kill();
        let _ = other.wait();

        // This process is never judged stale by its own program name, and a
        // process that can't be identified (System) still counts as the holder.
        std::fs::write(&path, std::process::id().to_string()).unwrap();
        assert!(!lock_file_stale(&path));
        std::fs::write(&path, "4").unwrap();
        assert!(
            !lock_file_stale(&path),
            "an unidentifiable live holder is kept"
        );
        let _ = std::fs::remove_dir_all(&work_root);
    }
}
