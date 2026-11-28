//! Orchestration of the automatic upgrade's preparation phase: ordering,
//! persistence, resume, pause, cancel, and crash recovery. Uses a fake
//! executor (the real tasks need a real XAMPP, MariaDB, and Apache), so it
//! never touches this machine's XAMPP.

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::PathBuf;

use xampp_toolbox::autopilot::{
    continue_after_tests_with, load_run, resume_prepare_with, run_path, start_prepare_with,
    start_test_site_with, validate_inputs, AutopilotInputs, AutopilotRun, PrepareExecutor,
    PrepareOutcome, PrepareTask, RunState, Secrets, TaskResult, TaskStatus,
};
use xampp_toolbox::jobs::{with_job, JobControl};
use xampp_toolbox::MigrateError;

#[derive(Default)]
struct FakeExecutor {
    calls: RefCell<Vec<PrepareTask>>,
    fail_once: RefCell<Option<PrepareTask>>,
    cancel_at: RefCell<Option<PrepareTask>>,
    invalid: RefCell<HashSet<PrepareTask>>,
    /// The test site: started/stopped counts, and whether starting fails.
    site_starts: RefCell<u32>,
    site_stops: RefCell<u32>,
    site_fails: RefCell<bool>,
}

impl PrepareExecutor for FakeExecutor {
    fn execute(
        &self,
        task: PrepareTask,
        _run: &AutopilotRun,
        _secrets: &Secrets,
    ) -> Result<TaskResult, MigrateError> {
        self.calls.borrow_mut().push(task);
        if *self.fail_once.borrow() == Some(task) {
            *self.fail_once.borrow_mut() = None;
            return Err(MigrateError::Other(format!("{task:?} broke")));
        }
        if *self.cancel_at.borrow() == Some(task) {
            *self.cancel_at.borrow_mut() = None;
            return Err(MigrateError::Cancelled);
        }
        let output = if task == PrepareTask::EstimateDowntime {
            serde_json::json!({
                "bytes_to_copy": 1000, "measured_bytes_per_sec": 10.0,
                "estimated_seconds": 190, "note": "fake"
            })
        } else {
            serde_json::Value::Null
        };
        Ok(TaskResult {
            message: "ok".into(),
            output,
            skipped: false,
            blocked: false,
        })
    }

    fn still_valid(&self, task: PrepareTask, _run: &AutopilotRun) -> bool {
        !self.invalid.borrow().contains(&task)
    }

    fn start_manual_testing(&self, _run: &AutopilotRun) -> Result<String, MigrateError> {
        *self.site_starts.borrow_mut() += 1;
        if *self.site_fails.borrow() {
            return Err(MigrateError::Other(
                "port 8080 is in use by something else".into(),
            ));
        }
        Ok("test site running".into())
    }

    fn stop_manual_testing(&self, _run: &AutopilotRun) -> Result<(), MigrateError> {
        *self.site_stops.borrow_mut() += 1;
        Ok(())
    }
}

impl FakeExecutor {
    fn take_calls(&self) -> Vec<PrepareTask> {
        std::mem::take(&mut *self.calls.borrow_mut())
    }
}

#[test]
fn live_recovery_state_cannot_be_replaced_or_resumed_as_preparation() {
    use xampp_toolbox::autopilot::{CutoverRun, CutoverState};
    use xampp_toolbox::cutover_wizard::{session_path, start_session};
    for state in [
        CutoverState::Running,
        CutoverState::NeedsRollback,
        CutoverState::Interrupted,
        CutoverState::SiteRegressions,
        CutoverState::Completed,
    ] {
        let f = fixture("preserve-live-recovery");
        start_session(
            f.inputs.work_root.clone(),
            f.inputs.production_root.clone(),
            f.inputs.staged_version.clone(),
            f.inputs.rollback_root.clone(),
            false,
        )
        .unwrap();
        let mut run = AutopilotRun::new(f.inputs.clone());
        let mut cutover = CutoverRun::new(false, true, true);
        cutover.state = state;
        run.cutover = Some(cutover);
        let path = run_path(&f.inputs.work_root);
        std::fs::write(&path, serde_json::to_vec(&run).unwrap()).unwrap();
        let before = std::fs::read(&path).unwrap();
        let wizard_before = std::fs::read(session_path(&f.inputs.work_root)).unwrap();
        let exec = FakeExecutor::default();
        let mut changed = f.inputs.clone();
        changed.rollback_root = f.root.join("different-rollback");
        assert!(start_prepare_with(changed.clone(), &Secrets::default(), &exec).is_err());
        assert!(resume_prepare_with(&changed.work_root, &Secrets::default(), &exec).is_err());
        assert!(continue_after_tests_with(&changed.work_root, &Secrets::default(), &exec).is_err());
        assert!(start_session(
            changed.work_root.clone(),
            changed.production_root,
            changed.staged_version,
            changed.rollback_root,
            false
        )
        .is_err());
        assert!(exec.take_calls().is_empty());
        assert_eq!(std::fs::read(path).unwrap(), before);
        assert_eq!(
            std::fs::read(session_path(&changed.work_root)).unwrap(),
            wizard_before
        );
    }
}

#[test]
fn wizard_reset_preserves_an_unaccepted_promotion() {
    use xampp_toolbox::cutover_wizard::*;
    let f = fixture("preserve-wizard");
    let mut session = start_session(
        f.inputs.work_root.clone(),
        f.inputs.production_root.clone(),
        f.inputs.staged_version.clone(),
        f.inputs.rollback_root.clone(),
        false,
    )
    .unwrap();
    session.promote_live_completed = true;
    save_session(&mut session).unwrap();
    assert!(start_session(
        f.inputs.work_root.clone(),
        f.inputs.production_root.clone(),
        f.inputs.staged_version.clone(),
        f.root.join("other-rollback"),
        false
    )
    .is_err());
    assert!(
        load_session(&f.inputs.work_root)
            .unwrap()
            .promote_live_completed
    );
}

struct Fixture {
    root: PathBuf,
    inputs: AutopilotInputs,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn fixture(tag: &str) -> Fixture {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("xampp-toolbox-autopilot-{tag}-{nanos}"));
    let production_root = root.join("xampp");
    std::fs::create_dir_all(&production_root).unwrap();
    let inputs = AutopilotInputs {
        work_root: root.join("work"),
        production_root,
        rollback_root: root.join("xampp-original"),
        staged_version: "8.2.12".into(),
        archive_path: None,
        databases: vec![],
        exclude_databases: vec![],
        allow_partial_backup: false,
        wordpress_sites: vec![],
        preserve_acls: false,
        keep_test_stack_running: false,
        rollback_on_http_regression: true,
        extra_health_urls: vec![],
        accept_weak_baseline: false,
        carry_mailpit_messages: false,
    };
    Fixture { root, inputs }
}

fn secrets() -> Secrets {
    Secrets {
        db_password: Some("hunter2-not-persisted".into()),
    }
}

fn order_without_pause() -> Vec<PrepareTask> {
    PrepareTask::all_in_order()
        .iter()
        .copied()
        .filter(|t| *t != PrepareTask::PauseForManualTesting)
        .collect()
}

fn tasks_from(first: PrepareTask) -> Vec<PrepareTask> {
    order_without_pause()
        .into_iter()
        .skip_while(|t| *t != first)
        .collect()
}

fn run(f: &Fixture) -> AutopilotRun {
    load_run(&f.inputs.work_root).unwrap().unwrap()
}

#[test]
fn full_run_executes_every_task_in_order_and_is_ready_for_review() {
    let f = fixture("full");
    let exec = FakeExecutor::default();
    let outcome = start_prepare_with(f.inputs.clone(), &secrets(), &exec).unwrap();
    assert_eq!(outcome, PrepareOutcome::ReadyForReview);
    assert_eq!(exec.take_calls(), order_without_pause());

    let r = run(&f);
    assert_eq!(r.state, RunState::ReadyForReview);
    assert_eq!(
        r.record(PrepareTask::PauseForManualTesting).status,
        TaskStatus::Skipped
    );
    assert!(r
        .tasks
        .iter()
        .all(|t| matches!(t.status, TaskStatus::Done | TaskStatus::Skipped)));
    assert_eq!(
        r.downtime_estimate.as_ref().map(|e| e.estimated_seconds),
        Some(190)
    );
}

#[test]
fn failure_stops_the_run_and_resume_picks_up_at_the_failed_task() {
    let f = fixture("fail-resume");
    let exec = FakeExecutor::default();
    *exec.fail_once.borrow_mut() = Some(PrepareTask::Stage);

    let err = start_prepare_with(f.inputs.clone(), &secrets(), &exec).unwrap_err();
    assert!(err.to_string().contains("Stage broke"), "{err}");
    let r = run(&f);
    assert_eq!(r.state, RunState::Failed);
    assert_eq!(r.record(PrepareTask::Stage).status, TaskStatus::Failed);
    assert_eq!(
        r.record(PrepareTask::CompareInstalls).status,
        TaskStatus::Pending
    );
    exec.take_calls();

    let outcome = resume_prepare_with(&f.inputs.work_root, &secrets(), &exec).unwrap();
    assert_eq!(outcome, PrepareOutcome::ReadyForReview);
    assert_eq!(
        exec.take_calls(),
        tasks_from(PrepareTask::Stage),
        "earlier tasks must not re-run"
    );
}

#[test]
fn pause_waits_for_the_operator_then_continues_without_redoing_work() {
    let f = fixture("pause");
    let mut inputs = f.inputs.clone();
    inputs.keep_test_stack_running = true;
    let exec = FakeExecutor::default();

    let outcome = start_prepare_with(inputs, &secrets(), &exec).unwrap();
    assert_eq!(outcome, PrepareOutcome::PausedForTests);
    assert_eq!(
        exec.take_calls().last(),
        Some(&PrepareTask::WordPressRehearsal)
    );
    assert_eq!(run(&f).state, RunState::PausedForTests);
    // The site to try is started for the pause, and still running.
    assert_eq!(*exec.site_starts.borrow(), 1);
    assert_eq!(*exec.site_stops.borrow(), 0);
    assert!(run(&f)
        .record(PrepareTask::PauseForManualTesting)
        .message
        .contains("test site running"));

    // A plain resume (e.g. app restarted) stays paused and redoes nothing.
    let outcome = resume_prepare_with(&f.inputs.work_root, &secrets(), &exec).unwrap();
    assert_eq!(outcome, PrepareOutcome::PausedForTests);
    assert!(exec.take_calls().is_empty());

    // Opening the pause page again (after a reboot, say) starts it again.
    start_test_site_with(&f.inputs.work_root, &exec).unwrap();
    assert_eq!(*exec.site_starts.borrow(), 3);

    let outcome = continue_after_tests_with(&f.inputs.work_root, &secrets(), &exec).unwrap();
    assert_eq!(outcome, PrepareOutcome::ReadyForReview);
    assert_eq!(exec.take_calls(), tasks_from(PrepareTask::Rehearse));
    assert_eq!(
        run(&f).record(PrepareTask::PauseForManualTesting).status,
        TaskStatus::Done
    );
    assert_eq!(*exec.site_stops.borrow(), 1);
    // Not paused any more: nothing to start.
    assert!(start_test_site_with(&f.inputs.work_root, &exec).is_err());
}

#[test]
fn a_test_site_that_wont_start_fails_the_pause_and_can_be_retried() {
    let f = fixture("site-fails");
    let mut inputs = f.inputs.clone();
    inputs.keep_test_stack_running = true;
    let exec = FakeExecutor::default();
    *exec.site_fails.borrow_mut() = true;

    let err = start_prepare_with(inputs, &secrets(), &exec).unwrap_err();
    assert!(err.to_string().contains("8080"), "{err}");
    let r = run(&f);
    assert_eq!(r.state, RunState::Failed);
    let rec = r.record(PrepareTask::PauseForManualTesting);
    assert_eq!(rec.status, TaskStatus::Failed);
    assert!(
        rec.message.contains("couldn't start the test site"),
        "{}",
        rec.message
    );

    *exec.site_fails.borrow_mut() = false;
    exec.take_calls();
    let outcome = resume_prepare_with(&f.inputs.work_root, &secrets(), &exec).unwrap();
    assert_eq!(outcome, PrepareOutcome::PausedForTests);
    assert!(
        exec.take_calls().is_empty(),
        "nothing before the pause runs again"
    );
}

#[test]
fn a_task_whose_outputs_vanished_reruns_with_everything_after_it() {
    let f = fixture("invalid");
    let exec = FakeExecutor::default();
    start_prepare_with(f.inputs.clone(), &secrets(), &exec).unwrap();
    exec.take_calls();

    exec.invalid.borrow_mut().insert(PrepareTask::Stage);
    resume_prepare_with(&f.inputs.work_root, &secrets(), &exec).unwrap();
    assert_eq!(exec.take_calls(), tasks_from(PrepareTask::Stage));
}

#[test]
fn cancel_is_recorded_and_resume_reruns_the_cancelled_task() {
    let f = fixture("cancel");
    let exec = FakeExecutor::default();
    *exec.cancel_at.borrow_mut() = Some(PrepareTask::BackupDatabases);

    let err = start_prepare_with(f.inputs.clone(), &secrets(), &exec).unwrap_err();
    assert!(matches!(err, MigrateError::Cancelled), "{err}");
    let r = run(&f);
    assert_eq!(r.state, RunState::Cancelled);
    assert_eq!(
        r.record(PrepareTask::BackupDatabases).status,
        TaskStatus::Cancelled
    );
    exec.take_calls();

    resume_prepare_with(&f.inputs.work_root, &secrets(), &exec).unwrap();
    assert_eq!(exec.take_calls(), tasks_from(PrepareTask::BackupDatabases));
}

#[test]
fn error_while_the_job_is_cancelled_counts_as_a_cancel() {
    // Backup surfaces cancellation as an io::Error string, not
    // MigrateError::Cancelled; the job's cancel flag decides.
    let f = fixture("cancel-flag");
    let exec = FakeExecutor::default();
    *exec.fail_once.borrow_mut() = Some(PrepareTask::Audit);
    let ctrl = JobControl::new(None);
    ctrl.cancel_flag()
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let err = with_job(ctrl, || {
        start_prepare_with(f.inputs.clone(), &secrets(), &exec)
    })
    .unwrap_err();
    assert!(matches!(err, MigrateError::Cancelled), "{err}");
    assert_eq!(
        run(&f).record(PrepareTask::Audit).status,
        TaskStatus::Cancelled
    );
}

#[test]
fn a_task_left_running_by_a_crash_is_reported_failed_and_rerun() {
    let f = fixture("crash");
    let exec = FakeExecutor::default();
    start_prepare_with(f.inputs.clone(), &secrets(), &exec).unwrap();
    exec.take_calls();

    // Simulate dying mid-Stage: rewrite the run file with Stage running.
    let path = run_path(&f.inputs.work_root);
    let mut json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    json["state"] = "preparing".into();
    for t in json["tasks"].as_array_mut().unwrap() {
        if t["task"] == "stage" {
            t["status"] = "running".into();
        }
    }
    std::fs::write(&path, serde_json::to_string(&json).unwrap()).unwrap();

    let r = run(&f);
    assert_eq!(r.state, RunState::Failed);
    assert_eq!(r.record(PrepareTask::Stage).status, TaskStatus::Failed);
    assert!(r.record(PrepareTask::Stage).message.contains("interrupted"));

    resume_prepare_with(&f.inputs.work_root, &secrets(), &exec).unwrap();
    assert_eq!(exec.take_calls(), tasks_from(PrepareTask::Stage));
}

#[test]
fn a_second_run_cannot_start_while_one_holds_the_lock() {
    let f = fixture("lock");
    std::fs::create_dir_all(&f.inputs.work_root).unwrap();
    // Our own PID: a live holder, so the lock is not treated as stale.
    std::fs::write(
        f.inputs.work_root.join("autopilot-run.lock"),
        std::process::id().to_string(),
    )
    .unwrap();
    let exec = FakeExecutor::default();
    let err = start_prepare_with(f.inputs.clone(), &secrets(), &exec).unwrap_err();
    assert!(err.to_string().contains("an automatic upgrade"), "{err}");
    assert!(exec.take_calls().is_empty());
}

#[test]
fn selected_database_backups_are_rejected_before_preparation_or_resume() {
    for selected in [true, false] {
        let f = fixture("backup-selection");
        let mut inputs = f.inputs.clone();
        if selected {
            inputs.databases = vec!["blog".into()];
        } else {
            inputs.exclude_databases = vec!["blog".into()];
        }
        let exec = FakeExecutor::default();
        let err = start_prepare_with(inputs.clone(), &secrets(), &exec).unwrap_err();
        assert!(err.to_string().contains("backup of all databases"), "{err}");
        assert!(!run_path(&inputs.work_root).exists());

        // A run saved by an older version must fail before repeating any work.
        std::fs::create_dir_all(&inputs.work_root).unwrap();
        let run = AutopilotRun::new(inputs.clone());
        let path = run_path(&inputs.work_root);
        let saved = serde_json::to_vec(&run).unwrap();
        std::fs::write(&path, &saved).unwrap();
        let err = resume_prepare_with(&inputs.work_root, &secrets(), &exec).unwrap_err();
        assert!(err.to_string().contains("Start over"), "{err}");
        assert!(exec.take_calls().is_empty());
        assert_eq!(std::fs::read(path).unwrap(), saved);
    }
}

#[test]
fn confirmed_corrupt_exclusions_can_resume_full_preparation() {
    let f = fixture("confirmed-backup-exclusion");
    std::fs::create_dir_all(&f.inputs.work_root).unwrap();
    let mut run = AutopilotRun::new(f.inputs.clone());
    run.confirmed_corrupt_exclusions = vec!["broken".into()];
    std::fs::write(
        run_path(&f.inputs.work_root),
        serde_json::to_vec(&run).unwrap(),
    )
    .unwrap();
    let exec = FakeExecutor::default();
    resume_prepare_with(&f.inputs.work_root, &secrets(), &exec).unwrap();
    assert!(exec.take_calls().contains(&PrepareTask::BackupDatabases));
    assert_eq!(
        load_run(&f.inputs.work_root)
            .unwrap()
            .unwrap()
            .confirmed_corrupt_exclusions,
        ["broken"]
    );
}

#[test]
fn unsafe_inputs_are_rejected_before_anything_runs() {
    let f = fixture("inputs");
    let mut inside = f.inputs.clone();
    inside.work_root = f.inputs.production_root.join("work");
    assert!(validate_inputs(&inside)
        .unwrap_err()
        .to_string()
        .contains("inside the XAMPP folder"));

    let existing_rollback = f.inputs.clone();
    std::fs::create_dir_all(&existing_rollback.rollback_root).unwrap();
    assert!(validate_inputs(&existing_rollback)
        .unwrap_err()
        .to_string()
        .contains("already exists"));

    let mut missing = f.inputs.clone();
    missing.production_root = f.root.join("no-such-xampp");
    assert!(validate_inputs(&missing).is_err());

    // Promote renames production to the rollback path; renames can't
    // cross drives. Pick a drive letter that isn't the fixture's.
    let mut other_drive = f.inputs.clone();
    let here = xampp_toolbox::disk::drive_of(&f.root).unwrap_or_default();
    let elsewhere = if here.starts_with('q') {
        r"R:\xampp-original"
    } else {
        r"Q:\xampp-original"
    };
    other_drive.rollback_root = PathBuf::from(elsewhere);
    assert!(validate_inputs(&other_drive)
        .unwrap_err()
        .to_string()
        .contains("same drive"));

    // The version names a folder that is deleted and recreated.
    std::fs::remove_dir_all(&f.inputs.rollback_root).unwrap();
    for version in [r"..\..\xampp", "9.9.9", "8.2.12/../x"] {
        let mut bad = f.inputs.clone();
        bad.staged_version = version.into();
        assert!(
            validate_inputs(&bad)
                .unwrap_err()
                .to_string()
                .contains("built-in or pinned"),
            "{version}"
        );
    }
}

#[test]
fn the_database_password_is_never_written_to_the_run_file() {
    let f = fixture("secret");
    start_prepare_with(f.inputs.clone(), &secrets(), &FakeExecutor::default()).unwrap();
    let raw = std::fs::read_to_string(run_path(&f.inputs.work_root)).unwrap();
    assert!(!raw.contains("hunter2"));
}

/// AP-A02: a fresh preparation ("Start over") must not reuse a pending test
/// site whose wp-config.php an earlier run rewrote for its (now reset) test
/// database. Copying the selected sites again restores the backup's config
/// and drops the earlier run's generated files.
#[test]
fn assembling_test_sites_again_replaces_an_earlier_runs_rewritten_copy() {
    use xampp_toolbox::autopilot::RealExecutor;

    let mut f = fixture("reassemble");
    f.inputs.wordpress_sites = vec!["shop".into()];
    let work = f.inputs.work_root.clone();
    let backup = work.join("backups").join("fixture-backup");
    let original = "<?php\ndefine('DB_NAME', 'shopdb');\ndefine('DB_USER', 'root');\ndefine('DB_HOST', 'localhost');\n";
    let source = backup.join("files").join("htdocs").join("shop");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(source.join("wp-config.php"), original).unwrap();
    std::fs::write(source.join("index.php"), "<?php // site\n").unwrap();
    std::fs::create_dir_all(work.join("reports")).unwrap();

    // What an earlier run's rehearsal left behind.
    let pending = work.join("test-sites-pending").join("shop");
    std::fs::create_dir_all(pending.join("wp-content").join("mu-plugins")).unwrap();
    std::fs::write(
        pending.join("wp-config.php"),
        "<?php\ndefine('DB_NAME', 'shopdb');\ndefine('DB_USER', 'wp_shop');\ndefine('DB_PASSWORD', 'old-generated');\ndefine('DB_HOST', '127.0.0.1:3307');\n",
    )
    .unwrap();
    std::fs::write(
        pending
            .join("wp-content")
            .join("mu-plugins")
            .join("xampp-isolated-http-guard.php"),
        "<?php // old guard\n",
    )
    .unwrap();

    let mut run = AutopilotRun::new(f.inputs.clone());
    for record in &mut run.tasks {
        if record.task == PrepareTask::BackupFiles {
            record.status = TaskStatus::Done;
            record.output = serde_json::json!({ "backup_dir": backup });
        }
    }
    let result = RealExecutor
        .execute(PrepareTask::AssembleTestSites, &run, &Secrets::default())
        .unwrap();
    assert!(!result.blocked, "{}: {}", result.message, result.output);
    assert_eq!(result.output["assembled"], serde_json::json!(["shop"]));
    assert_eq!(
        std::fs::read_to_string(pending.join("wp-config.php")).unwrap(),
        original
    );
    assert!(pending.join("index.php").is_file());
    assert!(
        !pending
            .join("wp-content/mu-plugins/xampp-isolated-http-guard.php")
            .exists(),
        "the earlier run's generated guard must not survive a fresh copy"
    );
}

#[test]
fn a_published_site_is_not_rehearsed_without_checking_its_database_credentials() {
    use xampp_toolbox::autopilot::RealExecutor;
    let mut f = fixture("published-is-not-verified");
    f.inputs.wordpress_sites = vec!["shop".into()];
    let served =
        xampp_toolbox::stage::staged_xampp_root(&f.inputs.work_root, &f.inputs.staged_version)
            .join("htdocs/shop");
    std::fs::create_dir_all(&served).unwrap();
    std::fs::write(
        served.join("wp-config.php"),
        "<?php // stale credentials from an earlier database",
    )
    .unwrap();
    let mut run = AutopilotRun::new(f.inputs.clone());
    run.tasks
        .iter_mut()
        .find(|record| record.task == PrepareTask::AssembleTestSites)
        .unwrap()
        .output = serde_json::json!({"assembled": ["shop"]});
    // No rollout catalog/configuration or verified database is available.
    // Merely finding the previously published config must never count as a
    // successful rehearsal or allow manual testing to claim this site works.
    let result = RealExecutor
        .execute(PrepareTask::WordPressRehearsal, &run, &Secrets::default())
        .unwrap();
    assert!(result.blocked);
    assert_eq!(result.output["rehearsed"], serde_json::json!([]));
    assert_eq!(result.output["skipped"][0]["site"], "shop");
}

fn copy_tree(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

/// Every file under `root` with its contents, for "nothing changed" checks.
fn snapshot(root: &std::path::Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                files.push((
                    path.strip_prefix(root).unwrap().to_path_buf(),
                    std::fs::read(&path).unwrap(),
                ));
            }
        }
    }
    files.sort();
    files
}

/// AP-A03: a run copied from work folder A into B names A as its work
/// folder. Acting on it from B must refuse before anything runs, leaving
/// both folders exactly as they were.
#[test]
fn a_run_copied_to_another_work_folder_is_refused_and_neither_folder_changes() {
    let f = fixture("copied-run");
    let exec = FakeExecutor::default();
    *exec.fail_once.borrow_mut() = Some(PrepareTask::VerifyBackup);
    start_prepare_with(f.inputs.clone(), &secrets(), &exec).unwrap_err();
    exec.take_calls();

    let a = f.inputs.work_root.clone();
    let b = f.root.join("work-copy");
    copy_tree(&a, &b);
    let before_a = snapshot(&a);
    let before_b = snapshot(&b);

    let err = resume_prepare_with(&b, &secrets(), &exec).unwrap_err();
    let message = err.to_string();
    assert!(
        message.contains("belongs to the work folder")
            && message.contains(&a.display().to_string()),
        "{message}"
    );
    let err = start_test_site_with(&b, &exec).unwrap_err();
    assert!(
        err.to_string().contains("belongs to the work folder"),
        "{err}"
    );
    let err = continue_after_tests_with(&b, &secrets(), &exec).unwrap_err();
    assert!(
        err.to_string().contains("belongs to the work folder"),
        "{err}"
    );

    assert!(exec.take_calls().is_empty(), "no task may run");
    assert_eq!(*exec.site_starts.borrow(), 0);
    assert_eq!(*exec.site_stops.borrow(), 0);
    assert_eq!(snapshot(&a), before_a, "the original work folder changed");
    assert_eq!(snapshot(&b), before_b, "the selected work folder changed");

    // The original folder, however it's spelled, still resumes.
    let outcome = resume_prepare_with(&a.join("."), &secrets(), &exec).unwrap();
    assert_eq!(outcome, PrepareOutcome::ReadyForReview);
}
