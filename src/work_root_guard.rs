//! Cross-checks the two work-root lock files so an automatic upgrade and
//! an independent wizard/backup/stage can't run at the same time. Locks held
//! by the current process are ignored so the automatic pipeline can call
//! guarded `run_*` helpers while it holds `autopilot-run.lock`.

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::cutover_wizard::lock::{lock_file_pid, lock_file_stale, lock_held_by_foreign_process};
use crate::error::{MigrateError, Result};

pub const AUTOPILOT_LOCK_FILE: &str = "autopilot-run.lock";
pub const WIZARD_LOCK_FILE: &str = "cutover-wizard-session.lock";

const LOCK_FILES: &[(&str, &str)] = &[
    (AUTOPILOT_LOCK_FILE, "an automatic upgrade"),
    (WIZARD_LOCK_FILE, "a cutover wizard step"),
];

fn foreign_holder_message(work_root: &Path, file_name: &str, activity: &str) -> Option<String> {
    let path = work_root.join(file_name);
    if lock_held_by_foreign_process(&path) {
        Some(format!(
            "another xampp-toolbox process may still be running {activity} on this work-root ({}); \
             wait for it to finish and check Task Manager for its PID. If the holder crashed and \
             Windows still reports that PID as running, stop every xampp-toolbox window before \
             deleting the lock file manually.",
            path.display()
        ))
    } else {
        None
    }
}

/// Blocks independent mutators (backup, stage, wizard start, wizard step).
pub fn assert_independent_work_root_access(
    work_root: &Path,
    action: &str,
) -> Result<crate::safety_io::OperationGuard> {
    if let Some(msg) =
        foreign_holder_message(work_root, AUTOPILOT_LOCK_FILE, "an automatic upgrade")
    {
        return Err(MigrateError::GateBlocked(format!("cannot {action}: {msg}")));
    }
    if let Some(msg) = foreign_holder_message(work_root, WIZARD_LOCK_FILE, "a cutover wizard step")
    {
        return Err(MigrateError::GateBlocked(format!("cannot {action}: {msg}")));
    }
    Ok(crate::safety_io::operation_lock(work_root)?)
}

pub fn guard_work_root_io(
    work_root: &Path,
    action: &str,
) -> std::io::Result<crate::safety_io::OperationGuard> {
    assert_independent_work_root_access(work_root, action)
        .map_err(|e| std::io::Error::other(e.to_string()))
}

/// Before starting or resuming an automatic upgrade.
pub fn assert_autopilot_may_start(work_root: &Path) -> Result<()> {
    if let Some(msg) = foreign_holder_message(work_root, WIZARD_LOCK_FILE, "a cutover wizard step")
    {
        return Err(MigrateError::GateBlocked(msg));
    }
    Ok(())
}

/// Before a wizard step that acquires the wizard session lock (not used
/// while an automatic upgrade already holds `autopilot-run.lock`).
pub fn assert_wizard_step_may_start(work_root: &Path) -> Result<()> {
    if let Some(msg) =
        foreign_holder_message(work_root, AUTOPILOT_LOCK_FILE, "an automatic upgrade")
    {
        return Err(MigrateError::GateBlocked(msg));
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkRootLockRow {
    pub file_name: String,
    pub path: PathBuf,
    pub exists: bool,
    pub pid: Option<u32>,
    /// Basename of the lock holder's executable when the PID is alive and queryable.
    pub holder_executable: Option<String>,
    pub stale: bool,
    pub held_by_foreign_process: bool,
    pub held_by_this_process: bool,
    pub activity: String,
}

pub fn work_root_lock_status(work_root: &Path) -> Vec<WorkRootLockRow> {
    LOCK_FILES
        .iter()
        .map(|(file_name, activity)| {
            let path = work_root.join(file_name);
            let exists = path.is_file();
            let pid = lock_file_pid(&path);
            let stale = lock_file_stale(&path);
            let foreign = lock_held_by_foreign_process(&path);
            let held_by_this = exists && !stale && pid.is_some_and(|p| p == std::process::id());
            let holder_executable = if stale {
                None
            } else {
                pid.and_then(|p| {
                    crate::owned_process::executable_path_for_pid(p).and_then(|exe| {
                        exe.file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                    })
                })
            };
            WorkRootLockRow {
                file_name: (*file_name).to_string(),
                path,
                exists,
                pid,
                holder_executable,
                stale,
                held_by_foreign_process: foreign,
                held_by_this_process: held_by_this,
                activity: (*activity).to_string(),
            }
        })
        .collect()
}

/// Remove one or both work-root lock files when the recorded PID is gone or invalid.
pub fn break_work_root_lock(work_root: &Path, lock_file: Option<&str>) -> Result<Vec<PathBuf>> {
    let targets: Vec<&str> = match lock_file {
        Some(name) => {
            if name != AUTOPILOT_LOCK_FILE && name != WIZARD_LOCK_FILE {
                return Err(MigrateError::GateBlocked(format!(
                    "unknown lock file '{name}'; use {AUTOPILOT_LOCK_FILE} or {WIZARD_LOCK_FILE}"
                )));
            }
            vec![name]
        }
        None => vec![AUTOPILOT_LOCK_FILE, WIZARD_LOCK_FILE],
    };
    let mut removed = Vec::new();
    for file_name in targets {
        let path = work_root.join(file_name);
        if !path.is_file() {
            continue;
        }
        if lock_held_by_foreign_process(&path) {
            let pid = lock_file_pid(&path)
                .map(|p| p.to_string())
                .unwrap_or_else(|| "unknown".into());
            return Err(MigrateError::GateBlocked(format!(
                "refusing to remove {} while another process may still hold it (PID {pid}). \
                 Wait for that process to finish, confirm it exited in Task Manager, or use the lock \
                 panel. If the holder crashed and Windows still reports that PID as running, stop all \
                 xampp-toolbox windows and delete the lock file only after you are sure nothing \
                 else is using this work folder.",
                path.display()
            )));
        }
        std::fs::remove_file(&path)?;
        removed.push(path);
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cutover_wizard::lock::acquire_lock_file;
    use std::path::PathBuf;
    use std::time::Duration;

    fn temp_work_root(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("xampp-toolbox-test-wrg-{tag}-{nanos}"))
    }

    /// A PID that is always running on Windows (System).
    const FOREIGN_PID: u32 = 4;

    fn write_foreign_lock(work_root: &Path, file_name: &str) {
        std::fs::create_dir_all(work_root).unwrap();
        std::fs::write(work_root.join(file_name), FOREIGN_PID.to_string()).unwrap();
    }

    #[test]
    fn wizard_step_blocked_while_foreign_autopilot_lock_held() {
        let work_root = temp_work_root("ap-blocks-wiz");
        write_foreign_lock(&work_root, AUTOPILOT_LOCK_FILE);
        let err = assert_wizard_step_may_start(&work_root).unwrap_err();
        assert!(err.to_string().contains("automatic upgrade"), "{err}");
        let _ = std::fs::remove_dir_all(&work_root);
    }

    #[test]
    fn autopilot_blocked_while_foreign_wizard_lock_held() {
        let work_root = temp_work_root("wiz-blocks-ap");
        write_foreign_lock(&work_root, WIZARD_LOCK_FILE);
        let err = assert_autopilot_may_start(&work_root).unwrap_err();
        assert!(err.to_string().contains("wizard step"), "{err}");
        let _ = std::fs::remove_dir_all(&work_root);
    }

    #[test]
    fn same_process_autopilot_lock_does_not_block_independent_access() {
        let work_root = temp_work_root("same-pid");
        let _held = acquire_lock_file(
            &work_root,
            AUTOPILOT_LOCK_FILE,
            "an automatic upgrade",
            Duration::ZERO,
            Duration::from_millis(10),
        )
        .unwrap();
        assert_independent_work_root_access(&work_root, "run a backup").unwrap();
        let _ = std::fs::remove_dir_all(&work_root);
    }

    #[test]
    fn break_lock_refuses_live_foreign_pid() {
        let work_root = temp_work_root("break-refuse");
        write_foreign_lock(&work_root, WIZARD_LOCK_FILE);
        assert!(break_work_root_lock(&work_root, None).is_err());
        let _ = std::fs::remove_dir_all(&work_root);
    }

    #[test]
    fn break_lock_removes_stale_lock_file() {
        let work_root = temp_work_root("break-stale");
        std::fs::create_dir_all(&work_root).unwrap();
        std::fs::write(work_root.join(WIZARD_LOCK_FILE), "999999999").unwrap();
        let removed = break_work_root_lock(&work_root, Some(WIZARD_LOCK_FILE)).unwrap();
        assert_eq!(removed.len(), 1);
        let _ = std::fs::remove_dir_all(&work_root);
    }

    #[test]
    fn lock_status_reports_foreign_holder() {
        let work_root = temp_work_root("status-foreign");
        write_foreign_lock(&work_root, AUTOPILOT_LOCK_FILE);
        let rows = work_root_lock_status(&work_root);
        let row = rows
            .iter()
            .find(|r| r.file_name == AUTOPILOT_LOCK_FILE)
            .unwrap();
        assert!(row.held_by_foreign_process);
        let _ = std::fs::remove_dir_all(&work_root);
    }
}
