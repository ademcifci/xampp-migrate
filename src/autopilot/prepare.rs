use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;

use crate::cutover_wizard::lock::acquire_lock_file;
use crate::error::{MigrateError, Result};

use super::run::{
    load_run, save_run, AutopilotInputs, AutopilotRun, DowntimeEstimate, RunState, Secrets,
    TaskStatus,
};

const LOCK_FILE: &str = crate::work_root_guard::AUTOPILOT_LOCK_FILE;

/// The preparation phase, in order. Nothing here writes to production:
/// it reads production (audit, backup, baseline-style checks) and builds
/// everything else under the work root.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum PrepareTask {
    ResetTestStack,
    Audit,
    MigrationPlan,
    BackupDatabases,
    BackupFiles,
    VerifyBackup,
    Stage,
    CompareInstalls,
    ConfigPackage,
    IsolateTestStack,
    ValidateTestStack,
    InitTestDb,
    StartTestDb,
    ImportTestDb,
    AssembleTestSites,
    ApacheSmokeTest,
    WordPressRehearsal,
    PauseForManualTesting,
    Rehearse,
    StartWizardSession,
    WizardInitialize,
    WizardPreflightGates,
    WizardCutoverPlan,
    WizardServiceBackup,
    WizardStopTestStack,
    WizardAssemblyPreview,
    EstimateDowntime,
}

impl PrepareTask {
    pub fn all_in_order() -> &'static [PrepareTask] {
        use PrepareTask::*;
        &[
            ResetTestStack,
            Audit,
            MigrationPlan,
            BackupFiles,
            BackupDatabases,
            VerifyBackup,
            Stage,
            CompareInstalls,
            ConfigPackage,
            IsolateTestStack,
            ValidateTestStack,
            InitTestDb,
            StartTestDb,
            ImportTestDb,
            AssembleTestSites,
            ApacheSmokeTest,
            WordPressRehearsal,
            PauseForManualTesting,
            Rehearse,
            StartWizardSession,
            WizardInitialize,
            WizardPreflightGates,
            WizardCutoverPlan,
            WizardServiceBackup,
            WizardStopTestStack,
            WizardAssemblyPreview,
            EstimateDowntime,
        ]
    }

    pub fn title(self) -> &'static str {
        use PrepareTask::*;
        match self {
            ResetTestStack => "Clear leftovers from an earlier test stack",
            Audit => "Audit the current install",
            MigrationPlan => "Write the migration plan",
            BackupDatabases => "Export databases to SQL",
            BackupFiles => "Copy XAMPP files (excluding mysql/data)",
            VerifyBackup => "Verify the backup",
            Stage => "Download, verify, and extract the new XAMPP",
            CompareInstalls => "Compare the current and new installs",
            ConfigPackage => "Build the production config package",
            IsolateTestStack => "Set up the isolated test stack",
            ValidateTestStack => "Validate the test stack's configuration",
            InitTestDb => "Create the test database",
            StartTestDb => "Start the test database",
            ImportTestDb => "Import the backup into the test database",
            AssembleTestSites => "Copy selected sites into the isolated test stack",
            ApacheSmokeTest => "Check the test web server responds",
            WordPressRehearsal => "Rehearse WordPress sites on the test stack",
            PauseForManualTesting => "Wait while you try the sites on the test stack",
            Rehearse => "Rehearse the cutover checklist",
            StartWizardSession => "Start the cutover session",
            WizardInitialize => "Initialize the cutover session",
            WizardPreflightGates => "Run the pre-flight gates",
            WizardCutoverPlan => "Write the cutover plan",
            WizardServiceBackup => "Back up the Windows service settings",
            WizardStopTestStack => "Stop the test database",
            WizardAssemblyPreview => "Assemble the new install (production untouched)",
            EstimateDowntime => "Estimate the downtime",
        }
    }
}

/// What a task produced.
#[derive(Debug, Clone, Default)]
pub struct TaskResult {
    pub message: String,
    pub output: serde_json::Value,
    /// Nothing to do (e.g. no WordPress sites selected).
    pub skipped: bool,
    /// Task output is saved, but preparation stops (e.g. failed DB exports).
    pub blocked: bool,
}

/// Runs individual tasks. The orchestrator owns ordering, persistence,
/// resume, pause, and cancel; this owns what each task does.
pub trait PrepareExecutor {
    fn execute(
        &self,
        task: PrepareTask,
        run: &AutopilotRun,
        secrets: &Secrets,
    ) -> Result<TaskResult>;

    /// Whether a task that already finished in this run still has its
    /// outputs on disk. False forces it, and everything after it, to re-run.
    fn still_valid(&self, _task: PrepareTask, _run: &AutopilotRun) -> bool {
        true
    }

    /// The pause for manual testing: start the test site the operator will
    /// browse. Ok carries a note for the task's message.
    fn start_manual_testing(&self, _run: &AutopilotRun) -> Result<String> {
        Ok(String::new())
    }

    /// The operator is done testing: stop what `start_manual_testing` started.
    fn stop_manual_testing(&self, _run: &AutopilotRun) -> Result<()> {
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrepareOutcome {
    PausedForTests,
    ReadyForReview,
}

/// Fails if the inputs are unsafe to run with at all.
pub fn validate_inputs(inputs: &AutopilotInputs) -> Result<()> {
    validate_backup_selection(inputs)?;
    crate::path_defaults::require_full_rollback_path(&inputs.rollback_root)?;
    let block = |m: String| Err(MigrateError::GateBlocked(m));
    crate::safety_io::require_supported_paths(&inputs.production_root, &inputs.work_root)?;
    if !crate::disk::same_drive(&inputs.rollback_root, &inputs.production_root) {
        return block("the rollback folder must be on the same drive as the XAMPP folder".into());
    }
    if !inputs.production_root.is_dir() {
        return block(format!(
            "XAMPP folder not found: {}",
            inputs.production_root.display()
        ));
    }
    if inputs.rollback_root.exists() {
        return block(format!(
            "rollback folder already exists: {}; choose a new path",
            inputs.rollback_root.display()
        ));
    }
    // Promote renames these; a link would be moved instead of the install,
    // and the new install written to another drive (pass 30 L2).
    if let Some(problem) =
        crate::cutover::root_link_blocker(&inputs.production_root, "XAMPP folder").or_else(|| {
            inputs.rollback_root.parent().and_then(|parent| {
                crate::cutover::root_link_blocker(parent, "folder the rollback copy goes in")
            })
        })
    {
        return block(problem);
    }
    if crate::safety_io::path_is_strictly_nested(&inputs.work_root, &inputs.production_root)
        .map_err(|e| MigrateError::GateBlocked(e.to_string()))?
    {
        return block(
            "the work folder can't be inside the XAMPP folder (the backup would copy itself)"
                .into(),
        );
    }
    if crate::safety_io::path_is_strictly_nested(&inputs.production_root, &inputs.work_root)
        .map_err(|e| MigrateError::GateBlocked(e.to_string()))?
    {
        return block("the XAMPP folder can't be inside the work folder".into());
    }
    if crate::safety_io::path_is_strictly_nested(&inputs.rollback_root, &inputs.production_root)
        .map_err(|e| MigrateError::GateBlocked(e.to_string()))?
    {
        return block("the rollback folder can't be inside the XAMPP folder".into());
    }
    for (a, b, msg) in [
        (
            &inputs.production_root,
            &inputs.work_root,
            "the work folder and XAMPP folder must not overlap",
        ),
        (
            &inputs.production_root,
            &inputs.rollback_root,
            "the rollback folder and XAMPP folder must not overlap",
        ),
        (
            &inputs.work_root,
            &inputs.rollback_root,
            "the work folder and rollback folder must not overlap",
        ),
    ] {
        crate::safety_io::paths_must_not_overlap(a, b)
            .map_err(|e| MigrateError::GateBlocked(format!("{msg}: {}", e)))?;
    }
    if inputs.staged_version.trim().is_empty() {
        return block("no target version selected".into());
    }
    // It becomes a folder name that is later deleted and recreated, so it
    // must be a known release (built in or pinned), never a path.
    if crate::release::by_version(&inputs.work_root, &inputs.staged_version).is_none() {
        return block(format!(
            "\"{}\" isn't a built-in or pinned XAMPP release; pin it first",
            inputs.staged_version
        ));
    }
    Ok(())
}

/// Automatic upgrades need the whole install. Corrupt-database decisions
/// live separately on the run and are confirmed after an export fails.
fn validate_backup_selection(inputs: &AutopilotInputs) -> Result<()> {
    if !inputs.databases.is_empty() || !inputs.exclude_databases.is_empty() {
        return Err(MigrateError::GateBlocked(
            "automatic upgrades require a backup of all databases. Start over to prepare a full backup; \
             if a corrupt database fails to export, use Repair or Exclude when preparation stops. \
             Selected-database backups are available in Advanced mode".into(),
        ));
    }
    Ok(())
}

/// Starts a fresh run (replacing any previous run file) and runs it.
pub fn start_prepare_with(
    inputs: AutopilotInputs,
    secrets: &Secrets,
    exec: &dyn PrepareExecutor,
) -> Result<PrepareOutcome> {
    validate_inputs(&inputs)?;
    // An unfinished upgrade or component update of this install in another
    // work folder: this preparation would build on what it's about to change.
    crate::install_registry::ensure_no_other_open_work(
        &inputs.production_root,
        &inputs.work_root,
        crate::install_registry::Scope::Upgrade,
    )?;
    let _production = crate::safety_io::operation_lock(&inputs.production_root)?;
    crate::phpmyadmin_update::storage_repair::ensure_no_pending(&inputs.work_root)?;
    crate::work_root_guard::assert_autopilot_may_start(&inputs.work_root)?;
    let work_root = inputs.work_root.clone();
    let _lock = lock(&work_root)?;
    crate::component_swap::ensure_no_full_upgrade_open_for(&work_root, "starting new preparation")?;
    // The WordPress sites found in htdocs join the catalog here, under the
    // run's locks and validated folders (the site list only previews it).
    crate::wordpress_rollout::sync_catalog_from_htdocs(
        &work_root,
        &inputs.production_root.join("htdocs"),
    )?;
    crate::component_swap::archive_history(&work_root, &super::run::run_path(&work_root))?;
    let mut run = AutopilotRun::new(inputs);
    save_run(&mut run)?;
    drive(&mut run, secrets, exec)
}

/// Continues the run in `work_root` from where it stopped.
pub fn resume_prepare_with(
    work_root: &Path,
    secrets: &Secrets,
    exec: &dyn PrepareExecutor,
) -> Result<PrepareOutcome> {
    crate::work_root_guard::assert_autopilot_may_start(work_root)?;
    let _lock = lock(work_root)?;
    let mut run = existing_run(work_root)?;
    let _production = crate::safety_io::operation_lock(&run.inputs.production_root)?;
    crate::component_swap::ensure_no_full_upgrade_open_for(work_root, "resuming preparation")?;
    if run
        .cutover
        .as_ref()
        .is_some_and(|c| !c.rehearsal && c.state == super::run::CutoverState::Completed)
    {
        return Err(MigrateError::GateBlocked(
            "this upgrade is complete; start a new preparation instead of resuming it".into(),
        ));
    }
    crate::phpmyadmin_update::storage_repair::ensure_no_pending(work_root)?;
    drive(&mut run, secrets, exec)
}

/// Starts the test site again for a run that's paused for testing (after
/// a reboot, say). Already running: nothing to do.
pub fn start_test_site_with(work_root: &Path, exec: &dyn PrepareExecutor) -> Result<String> {
    let _lock = lock(work_root)?;
    let run = existing_run(work_root)?;
    if run.state != RunState::PausedForTests {
        return Err(MigrateError::GateBlocked(
            "the run isn't paused for testing".into(),
        ));
    }
    exec.start_manual_testing(&run)
}

/// The operator is done trying the test stack; carry on.
pub fn continue_after_tests_with(
    work_root: &Path,
    secrets: &Secrets,
    exec: &dyn PrepareExecutor,
) -> Result<PrepareOutcome> {
    leave_test_pause(work_root, secrets, exec, false)
}

/// The operator goes on without trying the sites on the test copy (it
/// wouldn't start, say). The pause is recorded as skipped, never as checked,
/// and stays skipped if earlier tasks have to run again first.
pub fn skip_tests_with(
    work_root: &Path,
    secrets: &Secrets,
    exec: &dyn PrepareExecutor,
) -> Result<PrepareOutcome> {
    leave_test_pause(work_root, secrets, exec, true)
}

fn leave_test_pause(
    work_root: &Path,
    secrets: &Secrets,
    exec: &dyn PrepareExecutor,
    skip: bool,
) -> Result<PrepareOutcome> {
    let _lock = lock(work_root)?;
    let mut run = existing_run(work_root)?;
    // Only a run waiting at the test pause: anything else would be recorded
    // as tested without anyone having looked at it.
    if run.state != RunState::PausedForTests {
        return Err(MigrateError::GateBlocked(
            "this preparation isn't waiting for you to try the test copy any more; reload to see where it is. Nothing was changed"
                .into(),
        ));
    }
    let _production = crate::safety_io::operation_lock(&run.inputs.production_root)?;
    crate::component_swap::ensure_no_full_upgrade_open_for(work_root, "continuing preparation")?;
    crate::phpmyadmin_update::storage_repair::ensure_no_pending(work_root)?;
    exec.stop_manual_testing(&run)?;
    if skip {
        run.tests_skipped = true;
        run.tests_reviewed = false;
    } else {
        run.tests_reviewed = true;
    }
    save_run(&mut run)?;
    drive(&mut run, secrets, exec)
}

/// Read-only: the finished tasks before the test pause whose results are
/// gone (the test database after a reboot, say), so continuing would run
/// them again first, and then pause again for testing.
pub fn tasks_to_redo_before_tests_with(
    work_root: &Path,
    exec: &dyn PrepareExecutor,
) -> Result<Vec<PrepareTask>> {
    let run = existing_run(work_root)?;
    let mut redo = Vec::new();
    for &task in PrepareTask::all_in_order() {
        if task == PrepareTask::PauseForManualTesting {
            break;
        }
        let finished = matches!(
            run.record(task).status,
            TaskStatus::Done | TaskStatus::Skipped
        );
        if !redo.is_empty() || !finished || !exec.still_valid(task, &run) {
            redo.push(task);
        }
    }
    Ok(redo)
}

pub(super) fn lock(work_root: &Path) -> Result<crate::cutover_wizard::lock::SessionLock> {
    acquire_lock_file(
        work_root,
        LOCK_FILE,
        "an automatic upgrade",
        Duration::ZERO,
        Duration::from_millis(50),
    )
}

/// The run saved in `work_root`, for an action that will act on it. Every
/// task, backup path and save follows the run's own saved work folder, so
/// a run file copied or moved here from another work folder is refused
/// before anything is written: resuming it would quietly carry on in (or
/// recreate) the original folder while this one stays locked (AP-A03).
pub(super) fn existing_run(work_root: &Path) -> Result<AutopilotRun> {
    let run = load_run(work_root)?.ok_or_else(|| {
        MigrateError::GateBlocked(format!(
            "no automatic upgrade run in {}",
            work_root.display()
        ))
    })?;
    ensure_run_belongs_here(&run, work_root)?;
    Ok(run)
}

/// Whether `run` (loaded from `work_root`) names a different work folder as
/// its own — a run file copied or moved here. Compared the way every
/// action on a saved run compares them, so the screens can say so up front.
pub fn run_belongs_elsewhere(run: &AutopilotRun, work_root: &Path) -> Result<bool> {
    let key = |path: &Path| {
        crate::safety_io::normalized(path).map_err(|e| {
            MigrateError::GateBlocked(format!(
                "can't resolve the work folder {}: {e}",
                path.display()
            ))
        })
    };
    Ok(key(&run.inputs.work_root)? != key(work_root)?)
}

fn ensure_run_belongs_here(run: &AutopilotRun, work_root: &Path) -> Result<()> {
    let saved = &run.inputs.work_root;
    if !run_belongs_elsewhere(run, work_root)? {
        return Ok(());
    }
    Err(MigrateError::GateBlocked(format!(
        "the automatic upgrade saved in {} belongs to the work folder {} (it was probably copied or moved \
         here). Continuing it would keep working in {}, so nothing was done and neither folder was changed. \
         To continue that upgrade, select {} as the work folder again; otherwise start a new preparation here",
        work_root.display(),
        saved.display(),
        saved.display(),
        saved.display()
    )))
}

fn drive(
    run: &mut AutopilotRun,
    secrets: &Secrets,
    exec: &dyn PrepareExecutor,
) -> Result<PrepareOutcome> {
    validate_backup_selection(&run.inputs)?;
    crate::component_swap::ensure_no_full_upgrade_open_for(
        &run.inputs.work_root,
        "preparing an upgrade",
    )?;
    run.state = RunState::Preparing;
    save_run(run)?;
    crate::verify::reuse_passed_checks(|| drive_tasks(run, secrets, exec))
}

fn drive_tasks(
    run: &mut AutopilotRun,
    secrets: &Secrets,
    exec: &dyn PrepareExecutor,
) -> Result<PrepareOutcome> {
    // Once any task runs again, everything after it runs again too: its
    // earlier results were built on the old output.
    let mut rerun_rest = false;

    for &task in PrepareTask::all_in_order() {
        let status = run.record(task).status;
        let finished = matches!(status, TaskStatus::Done | TaskStatus::Skipped);
        if finished && !rerun_rest && exec.still_valid(task, run) {
            continue;
        }

        if task == PrepareTask::PauseForManualTesting {
            if !run.inputs.keep_test_stack_running {
                set_finished(run, task, TaskStatus::Skipped, "not requested".into());
                continue;
            }
            if run.tests_skipped {
                set_finished(
                    run,
                    task,
                    TaskStatus::Skipped,
                    "you chose to go on without trying the sites on the test copy".into(),
                );
                continue;
            }
            if run.tests_reviewed {
                set_finished(
                    run,
                    task,
                    TaskStatus::Done,
                    "you confirmed the test stack checks".into(),
                );
                continue;
            }
            crate::jobs::report_progress("Starting the test site");
            match exec.start_manual_testing(run) {
                Ok(note) => {
                    let rec = run.record_mut(task);
                    rec.status = TaskStatus::Pending;
                    rec.message = if note.is_empty() {
                        "waiting for you to finish trying the sites".into()
                    } else {
                        format!("waiting for you to finish trying the sites; {note}")
                    };
                    run.state = RunState::PausedForTests;
                    save_run(run)?;
                    return Ok(PrepareOutcome::PausedForTests);
                }
                Err(e) => {
                    // Pausing without a site to try would be pointless.
                    set_finished(
                        run,
                        task,
                        TaskStatus::Failed,
                        format!("couldn't start the test site: {e}"),
                    );
                    run.state = RunState::Failed;
                    save_run(run)?;
                    return Err(e);
                }
            }
        }

        rerun_rest = true;
        if PrepareTask::all_in_order().iter().position(|t| *t == task)
            < PrepareTask::all_in_order()
                .iter()
                .position(|t| *t == PrepareTask::PauseForManualTesting)
        {
            run.tests_reviewed = false;
        }
        {
            let rec = run.record_mut(task);
            rec.status = TaskStatus::Running;
            rec.started_at = Some(Utc::now());
            rec.finished_at = None;
            rec.message.clear();
        }
        save_run(run)?;
        crate::jobs::report_progress(task.title());

        match exec.execute(task, run, secrets) {
            Ok(result) => {
                let status = if result.blocked {
                    TaskStatus::Failed
                } else if result.skipped {
                    TaskStatus::Skipped
                } else {
                    TaskStatus::Done
                };
                if task == PrepareTask::EstimateDowntime {
                    run.downtime_estimate =
                        serde_json::from_value::<DowntimeEstimate>(result.output.clone()).ok();
                }
                run.record_mut(task).output = result.output;
                let blocked_message = result.message.clone();
                set_finished(run, task, status, result.message);
                save_run(run)?;
                if result.blocked {
                    run.state = RunState::Failed;
                    save_run(run)?;
                    return Err(MigrateError::GateBlocked(blocked_message));
                }
            }
            Err(e) => {
                // Some tasks surface cancellation as their own error type
                // (backup returns io::Error); the job flag is authoritative.
                let cancelled =
                    matches!(e, MigrateError::Cancelled) || crate::jobs::cancel_requested();
                let (status, state) = if cancelled {
                    (TaskStatus::Cancelled, RunState::Cancelled)
                } else {
                    (TaskStatus::Failed, RunState::Failed)
                };
                set_finished(run, task, status, e.to_string());
                run.state = state;
                save_run(run)?;
                return Err(if cancelled {
                    MigrateError::Cancelled
                } else {
                    e
                });
            }
        }
    }

    run.state = RunState::ReadyForReview;
    save_run(run)?;
    Ok(PrepareOutcome::ReadyForReview)
}

fn set_finished(run: &mut AutopilotRun, task: PrepareTask, status: TaskStatus, message: String) {
    let rec = run.record_mut(task);
    rec.status = status;
    rec.finished_at = Some(Utc::now());
    rec.message = message;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::HashSet;
    use std::path::PathBuf;

    /// Never touches a real service or file outside the fixture.
    #[derive(Default)]
    struct FakeExecutor {
        calls: RefCell<Vec<PrepareTask>>,
        invalid: RefCell<HashSet<PrepareTask>>,
        site_fails: Cell<bool>,
    }

    impl PrepareExecutor for FakeExecutor {
        fn execute(
            &self,
            task: PrepareTask,
            _run: &AutopilotRun,
            _secrets: &Secrets,
        ) -> Result<TaskResult> {
            self.calls.borrow_mut().push(task);
            Ok(TaskResult {
                message: "ok".into(),
                ..TaskResult::default()
            })
        }
        fn still_valid(&self, task: PrepareTask, _run: &AutopilotRun) -> bool {
            !self.invalid.borrow().contains(&task)
        }
        fn start_manual_testing(&self, _run: &AutopilotRun) -> Result<String> {
            if self.site_fails.get() {
                return Err(MigrateError::Other("port 8080 is in use".into()));
            }
            Ok("test site running".into())
        }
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

    impl Fixture {
        fn work(&self) -> &Path {
            &self.inputs.work_root
        }
        fn run(&self) -> AutopilotRun {
            load_run(self.work()).unwrap().unwrap()
        }
    }

    /// Paused for testing, with the fake executor.
    fn paused(tag: &str, exec: &FakeExecutor) -> Fixture {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("xampp-toolbox-prepare-{tag}-{nanos}"));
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
            keep_test_stack_running: true,
            rollback_on_http_regression: true,
            extra_health_urls: vec![],
            accept_weak_baseline: false,
            carry_mailpit_messages: false,
        };
        let f = Fixture { root, inputs };
        let outcome = start_prepare_with(f.inputs.clone(), &Secrets::default(), exec).unwrap();
        assert_eq!(outcome, PrepareOutcome::PausedForTests);
        exec.calls.borrow_mut().clear();
        f
    }

    #[test]
    fn a_relative_rollback_folder_is_refused_before_any_change() {
        let exec = FakeExecutor::default();
        let f = paused("relative-rollback", &exec);
        let mut inputs = f.inputs.clone();
        inputs.rollback_root = PathBuf::from("xampp-original");
        inputs.work_root = f.root.join("work2");
        let err = start_prepare_with(inputs.clone(), &Secrets::default(), &exec).unwrap_err();
        assert!(err.to_string().contains("must be a full path"), "{err}");
        assert!(!inputs.work_root.exists());
        assert!(exec.calls.borrow().is_empty());
    }

    /// M7 (pass 13): Continue acts only on a run waiting at the test pause.
    #[test]
    fn continue_after_tests_is_refused_unless_the_run_is_paused_for_tests() {
        let exec = FakeExecutor::default();
        let f = paused("continue-gate", &exec);
        for state in [
            RunState::ReadyForReview,
            RunState::Failed,
            RunState::Preparing,
        ] {
            let mut run = f.run();
            run.state = state;
            save_run(&mut run).unwrap();
            let err = continue_after_tests_with(f.work(), &Secrets::default(), &exec).unwrap_err();
            assert!(err.to_string().contains("isn't waiting"), "{err}");
            assert!(skip_tests_with(f.work(), &Secrets::default(), &exec).is_err());
            assert!(!f.run().tests_reviewed && !f.run().tests_skipped);
        }
        assert!(exec.calls.borrow().is_empty());
    }

    /// L9 (pass 13): skipping the test is recorded as skipped (not "you
    /// confirmed"), and stays skipped when the test database has to be
    /// rebuilt first, so it doesn't land back on the test pause.
    #[test]
    fn skipping_the_test_pause_is_recorded_as_skipped_even_after_a_rebuild() {
        let exec = FakeExecutor::default();
        let f = paused("skip", &exec);
        // After a reboot: the test database isn't running any more.
        exec.invalid.borrow_mut().insert(PrepareTask::StartTestDb);
        exec.site_fails.set(true);
        let redo = tasks_to_redo_before_tests_with(f.work(), &exec).unwrap();
        assert_eq!(redo.first(), Some(&PrepareTask::StartTestDb));
        assert_eq!(redo.last(), Some(&PrepareTask::WordPressRehearsal));
        assert!(!redo.contains(&PrepareTask::InitTestDb));

        let outcome = skip_tests_with(f.work(), &Secrets::default(), &exec).unwrap();
        assert_eq!(outcome, PrepareOutcome::ReadyForReview);
        assert!(exec.calls.borrow().contains(&PrepareTask::ImportTestDb));
        let run = f.run();
        let pause = run.record(PrepareTask::PauseForManualTesting);
        assert_eq!(pause.status, TaskStatus::Skipped);
        assert!(
            pause.message.contains("without trying"),
            "{}",
            pause.message
        );
        assert!(run.tests_skipped && !run.tests_reviewed);
    }

    #[test]
    fn nothing_is_redone_when_the_test_copy_is_intact() {
        let exec = FakeExecutor::default();
        let f = paused("redo-none", &exec);
        assert!(tasks_to_redo_before_tests_with(f.work(), &exec)
            .unwrap()
            .is_empty());
    }
}
