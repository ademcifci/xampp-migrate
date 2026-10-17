//! Cross-checks the two work-root lock files so an automatic upgrade and
//! an independent wizard/backup/stage can't run at the same time. Locks held
//! by the current process are ignored so the automatic pipeline can call
//! guarded `run_*` helpers while it holds `autopilot-run.lock`.

use std::path::Path;

use crate::cutover_wizard::lock::lock_held_by_foreign_process;
use crate::error::{MigrateError, Result};

pub const AUTOPILOT_LOCK_FILE: &str = "autopilot-run.lock";
pub const WIZARD_LOCK_FILE: &str = "cutover-wizard-session.lock";

fn foreign_holder_message(work_root: &Path, file_name: &str, activity: &str) -> Option<String> {
    let path = work_root.join(file_name);
    if lock_held_by_foreign_process(&path) {
        Some(format!(
            "another xampp-migrate process is running {activity} on this work-root ({}); \
             wait for it to finish, or delete the lock file if you're sure nothing else is running",
            path.display()
        ))
    } else {
        None
    }
}

/// Blocks independent mutators (backup, stage, wizard start, wizard step).
pub fn assert_independent_work_root_access(work_root: &Path, action: &str) -> Result<crate::safety_io::OperationGuard> {
    if let Some(msg) = foreign_holder_message(work_root, AUTOPILOT_LOCK_FILE, "an automatic upgrade") {
        return Err(MigrateError::GateBlocked(format!("cannot {action}: {msg}")));
    }
    if let Some(msg) = foreign_holder_message(work_root, WIZARD_LOCK_FILE, "a cutover wizard step") {
        return Err(MigrateError::GateBlocked(format!("cannot {action}: {msg}")));
    }
    Ok(crate::safety_io::operation_lock(work_root)?)
}

pub fn guard_work_root_io(work_root: &Path, action: &str) -> std::io::Result<crate::safety_io::OperationGuard> {
    assert_independent_work_root_access(work_root, action)
        .map_err(|e| std::io::Error::other(e.to_string()))
}

/// Before starting or resuming an automatic upgrade.
pub fn assert_autopilot_may_start(work_root: &Path) -> Result<()> {
    if let Some(msg) = foreign_holder_message(work_root, WIZARD_LOCK_FILE, "a cutover wizard step") {
        return Err(MigrateError::GateBlocked(msg));
    }
    Ok(())
}

/// Before a wizard step that acquires the wizard session lock (not used
/// while an automatic upgrade already holds `autopilot-run.lock`).
pub fn assert_wizard_step_may_start(work_root: &Path) -> Result<()> {
    if let Some(msg) = foreign_holder_message(work_root, AUTOPILOT_LOCK_FILE, "an automatic upgrade") {
        return Err(MigrateError::GateBlocked(msg));
    }
    Ok(())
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
        std::env::temp_dir().join(format!("xampp-migrate-test-wrg-{tag}-{nanos}"))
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
}
