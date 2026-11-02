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
    acquire_lock_file(work_root, LOCK_FILE, "a wizard step", timeout, poll_interval)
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
                return Ok(SessionLock { path, _operation: operation });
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
        return true;
    };
    !pid_is_running(pid)
}

pub(crate) fn pid_is_running(pid: u32) -> bool {
    match crate::platform::command("tasklist.exe")
        .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
        .output()
    {
        Ok(out) => tasklist_pid_is_running(pid, out.status.success(), &String::from_utf8_lossy(&out.stdout)),
        // Fail closed: if we can't check, assume it might still be
        // running rather than steal a lock that's actually still held.
        Err(_) => true,
    }
}

fn tasklist_pid_is_running(pid: u32, success: bool, stdout: &str) -> bool {
    if !success {
        return true;
    }
    // The second quoted CSV field is the PID. Do not match digits in an
    // executable name, session number, or memory size.
    for line in stdout.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if let Some(rest) = line.strip_prefix('"') {
            if let Some((_, fields)) = rest.split_once("\",\"") {
                if let Some((pid_field, _)) = fields.split_once('"') {
                    if let Ok(found) = pid_field.parse::<u32>() {
                        if found == pid { return true; }
                        continue;
                    }
                }
            }
        }
        // tasklist emits INFO rather than CSV when the filter has no matches.
        if line.starts_with("INFO:") { continue; }
        return true; // Unknown/error output is not evidence of a dead holder.
    }
    // Empty output is inconclusive too.
    stdout.trim().is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_listing_fails_closed_and_matches_only_pid_fields() {
        assert!(tasklist_pid_is_running(42, false, ""));
        assert!(tasklist_pid_is_running(42, true, "ERROR: Access denied"));
        assert!(tasklist_pid_is_running(42, true, ""));
        assert!(tasklist_pid_is_running(42, true, "\"node.exe\",\"42\",\"Console\",\"1\",\"123 K\""));
        assert!(!tasklist_pid_is_running(42, true, "\"node42.exe\",\"142\",\"Console\",\"1\",\"42 K\""));
        assert!(!tasklist_pid_is_running(42, true, "INFO: No tasks are running which match the specified criteria."));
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
        assert!(err.to_string().contains("another xampp-toolbox process"), "{err}");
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
}
