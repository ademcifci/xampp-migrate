use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::error::{MigrateError, Result};

use super::cutover::CutoverTask;
use super::prepare::PrepareTask;

const RUN_FILE: &str = "autopilot-run.json";

/// Everything the operator chose on the input pages. Persisted with the run
/// so a resume uses the same choices. Secrets are not in here.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AutopilotInputs {
    pub work_root: PathBuf,
    pub production_root: PathBuf,
    pub rollback_root: PathBuf,
    pub staged_version: String,
    /// Local XAMPP ZIP; None = download the pinned release.
    #[serde(default)]
    pub archive_path: Option<PathBuf>,
    /// Empty = every detected database.
    #[serde(default)]
    pub databases: Vec<String>,
    #[serde(default)]
    pub exclude_databases: Vec<String>,
    #[serde(default)]
    pub allow_partial_backup: bool,
    /// WordPress site folders to rehearse on the test stack; empty = skip.
    #[serde(default)]
    pub wordpress_sites: Vec<String>,
    #[serde(default)]
    pub preserve_acls: bool,
    /// Pause after the test-stack checks so the operator can try the sites.
    #[serde(default)]
    pub keep_test_stack_running: bool,
    /// With auto-rollback enabled, also roll back when the after-upgrade site
    /// check fails (not only promote/validate/start failures).
    #[serde(default = "default_true")]
    pub rollback_on_http_regression: bool,
    /// Extra URLs written to `cutover-wizard/health-probes.json` before baseline capture.
    #[serde(default)]
    pub extra_health_urls: Vec<String>,
    /// Go ahead when the automatic check before the stop can't confirm the
    /// sites (or MariaDB): the person listed the addresses that must answer
    /// afterwards. Applied right after the baseline is captured.
    #[serde(default)]
    pub accept_weak_baseline: bool,
    /// Carry Mailpit SQLite files into the preview; requires Mailpit stopped.
    #[serde(default)]
    pub carry_mailpit_messages: bool,
}

fn default_true() -> bool {
    true
}

/// Never persisted: re-entered on every launch.
#[derive(Clone, Default)]
pub struct Secrets {
    pub db_password: Option<String>,
}

impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Secrets")
            .field(
                "db_password",
                &self.db_password.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Pending,
    Running,
    Done,
    Skipped,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskRecord {
    pub task: PrepareTask,
    pub status: TaskStatus,
    #[serde(default)]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub finished_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub message: String,
    /// The task's own result (report paths, counts, ...).
    #[serde(default)]
    pub output: serde_json::Value,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    Preparing,
    /// Waiting for the operator to finish trying the test stack.
    PausedForTests,
    /// Preparation finished; production untouched. Next: review + cutover.
    ReadyForReview,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DowntimeEstimate {
    pub bytes_to_copy: u64,
    /// Read to check htdocs while stopped (0 with the quick check).
    #[serde(default)]
    pub htdocs_check_bytes: u64,
    /// Files under production htdocs when measured (0 in older saved runs).
    #[serde(default)]
    pub htdocs_files: u64,
    pub measured_bytes_per_sec: f64,
    pub estimated_seconds: u64,
    pub note: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CutoverState {
    Running,
    Completed,
    /// Stopped before the point of no return; production was left as it
    /// was (services restarted if they had been stopped).
    Failed,
    Cancelled,
    /// Stopped after production was renamed away: it needs a rollback.
    NeedsRollback,
    /// Stopped after the swap, then the old install was put back.
    RolledBack,
    /// The app closed or crashed while the cutover was running.
    Interrupted,
    /// The new version is in place and running, but only the site check
    /// after it failed and no rollback ran: the operator keeps it
    /// (`accept_site_regressions`) or rolls back (`recover`).
    SiteRegressions,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CutoverRecord {
    pub task: CutoverTask,
    pub status: TaskStatus,
    #[serde(default)]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub finished_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub message: String,
}

/// Putting the old install back after a failed swap.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RollbackRecord {
    /// Started by the failure itself (auto-rollback), not by the operator.
    pub automatic: bool,
    pub status: TaskStatus,
    pub started_at: DateTime<Utc>,
    #[serde(default)]
    pub finished_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub message: String,
    /// The health check against the pre-cutover baseline, after rolling back.
    #[serde(default)]
    pub health: String,
    /// Where the new install was moved, with everything written to it since
    /// the upgrade. Nothing deletes it.
    #[serde(default)]
    pub displaced: Option<std::path::PathBuf>,
}

/// The cutover phase of a run. The authorization that allowed it is never
/// stored here (or anywhere): it lives only for the call that runs it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CutoverRun {
    /// Every production step ran as a dry run; nothing was changed.
    pub rehearsal: bool,
    pub started_at: DateTime<Utc>,
    #[serde(default)]
    pub finished_at: Option<DateTime<Utc>>,
    pub state: CutoverState,
    pub tasks: Vec<CutoverRecord>,
    #[serde(default)]
    pub point_of_no_return_passed: bool,
    /// What happened to the original services after a failure that
    /// stopped them; empty if they were never stopped.
    #[serde(default)]
    pub services_note: String,
    /// Roll back on its own after a failure past the point of no return.
    #[serde(default)]
    pub auto_rollback: bool,
    /// When `auto_rollback` is on, roll back if the post-cutover site check
    /// finds regressions. If false, a failed site check leaves the new
    /// install in place (operator must roll back manually).
    #[serde(default = "default_true")]
    pub rollback_on_http_regression: bool,
    #[serde(default)]
    pub rollback: Option<RollbackRecord>,
    /// The operator kept the new version despite site check failures.
    #[serde(default)]
    pub site_regressions_accepted_at: Option<DateTime<Utc>>,
    /// The operator accepted the upgrade (Finish page).
    #[serde(default)]
    pub finalized_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub old_install_deleted: bool,
}

impl CutoverRun {
    pub fn new(rehearsal: bool, auto_rollback: bool, rollback_on_http_regression: bool) -> Self {
        Self {
            rehearsal,
            started_at: Utc::now(),
            finished_at: None,
            state: CutoverState::Running,
            tasks: CutoverTask::all_in_order()
                .iter()
                .map(|t| CutoverRecord {
                    task: *t,
                    status: TaskStatus::Pending,
                    started_at: None,
                    finished_at: None,
                    message: String::new(),
                })
                .collect(),
            point_of_no_return_passed: false,
            services_note: String::new(),
            auto_rollback,
            rollback_on_http_regression,
            rollback: None,
            site_regressions_accepted_at: None,
            finalized_at: None,
            old_install_deleted: false,
        }
    }

    pub fn record(&self, task: CutoverTask) -> &CutoverRecord {
        self.tasks
            .iter()
            .find(|r| r.task == task)
            .expect("every cutover task has a record")
    }

    pub(crate) fn record_mut(&mut self, task: CutoverTask) -> &mut CutoverRecord {
        self.tasks
            .iter_mut()
            .find(|r| r.task == task)
            .expect("every cutover task has a record")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutopilotRun {
    pub id: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub inputs: AutopilotInputs,
    pub state: RunState,
    pub tasks: Vec<TaskRecord>,
    #[serde(default)]
    pub tests_reviewed: bool,
    /// The person chose to go on without trying the sites on the test copy
    /// (the pause is recorded as skipped, not as checked). Kept when earlier
    /// tasks run again: it's their decision, not a result of those tasks.
    #[serde(default)]
    pub tests_skipped: bool,
    #[serde(default)]
    pub downtime_estimate: Option<DowntimeEstimate>,
    /// The latest cutover attempt or rehearsal, once preparation is done.
    #[serde(default)]
    pub cutover: Option<CutoverRun>,
    /// Earlier live attempts that a later attempt or rehearsal replaced in
    /// `cutover`, oldest first. A rolled-back attempt keeps the folder the
    /// new version was moved to (and its data) here.
    #[serde(default)]
    pub earlier_cutovers: Vec<CutoverRun>,
    /// Databases left out of the backup because their export failed with
    /// table corruption and the person chose to exclude them (see
    /// `failed_exports`). The upgrade still touches their files.
    #[serde(default)]
    pub confirmed_corrupt_exclusions: Vec<String>,
}

impl AutopilotRun {
    pub fn new(inputs: AutopilotInputs) -> Self {
        let now = Utc::now();
        Self {
            id: now.format("%Y%m%d-%H%M%S").to_string(),
            created_at: now,
            updated_at: now,
            inputs,
            state: RunState::Preparing,
            tasks: PrepareTask::all_in_order()
                .iter()
                .map(|t| TaskRecord {
                    task: *t,
                    status: TaskStatus::Pending,
                    started_at: None,
                    finished_at: None,
                    message: String::new(),
                    output: serde_json::Value::Null,
                })
                .collect(),
            tests_reviewed: false,
            tests_skipped: false,
            downtime_estimate: None,
            cutover: None,
            earlier_cutovers: Vec::new(),
            confirmed_corrupt_exclusions: Vec::new(),
        }
    }

    /// Starts a new cutover attempt or rehearsal, keeping a live attempt it
    /// replaces in `earlier_cutovers` (its rollback record says where the
    /// new version, and anything saved on it, was moved).
    pub(crate) fn begin_cutover(&mut self, next: CutoverRun) {
        if let Some(previous) = self.cutover.take() {
            if !previous.rehearsal {
                self.earlier_cutovers.push(previous);
            }
        }
        self.cutover = Some(next);
    }

    /// Whether a live upgrade was ever started for this run.
    pub fn live_attempt_made(&self) -> bool {
        self.cutover.as_ref().is_some_and(|c| !c.rehearsal) || !self.earlier_cutovers.is_empty()
    }

    pub fn record(&self, task: PrepareTask) -> &TaskRecord {
        self.tasks
            .iter()
            .find(|r| r.task == task)
            .expect("every prepare task has a record")
    }

    pub(crate) fn record_mut(&mut self, task: PrepareTask) -> &mut TaskRecord {
        self.tasks
            .iter_mut()
            .find(|r| r.task == task)
            .expect("every prepare task has a record")
    }

    pub fn output_of(&self, task: PrepareTask) -> &serde_json::Value {
        &self.record(task).output
    }
}

/// WordPress folders successfully copied into `test-sites-pending` for this run.
/// Falls back to checking the filesystem when the assemble task has no output yet.
pub fn assembled_wordpress_sites(run: &AutopilotRun) -> Vec<String> {
    if let Some(list) = run
        .output_of(PrepareTask::AssembleTestSites)
        .get("assembled")
        .and_then(|v| v.as_array())
    {
        return list
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
    }
    run.inputs
        .wordpress_sites
        .iter()
        .filter(|site| {
            run.inputs
                .work_root
                .join("test-sites-pending")
                .join(site)
                .join("wp-config.php")
                .is_file()
        })
        .cloned()
        .collect()
}

pub fn run_path(work_root: &Path) -> PathBuf {
    work_root.join(RUN_FILE)
}

/// Splits the pre-0.7.6 combined `backup` task into `backup_databases` + `backup_files`.
fn migrate_legacy_backup_task(value: &mut serde_json::Value) {
    let tasks = match value.get_mut("tasks").and_then(|t| t.as_array_mut()) {
        Some(t) => t,
        None => return,
    };
    let mut migrated = Vec::new();
    for task in tasks.drain(..) {
        if task.get("task").and_then(|t| t.as_str()) != Some("backup") {
            migrated.push(task);
            continue;
        }
        let status = task
            .get("status")
            .and_then(|s| s.as_str())
            .unwrap_or("pending");
        let mut databases = task.clone();
        databases["task"] = serde_json::json!("backup_databases");

        let mut files = serde_json::json!({
            "task": "backup_files",
            "status": "pending",
            "message": "",
            "output": serde_json::Value::Null,
            "started_at": serde_json::Value::Null,
            "finished_at": serde_json::Value::Null
        });
        if status == "done" {
            files["status"] = serde_json::json!("done");
            files["output"] = task
                .get("output")
                .cloned()
                .unwrap_or(serde_json::Value::Null);
            files["message"] = serde_json::json!("Completed with the former combined backup step");
        } else if status == "cancelled" {
            files["status"] = serde_json::json!("cancelled");
            files["message"] = task
                .get("message")
                .cloned()
                .unwrap_or(serde_json::Value::Null);
        } else if let Some(dir) = task
            .get("output")
            .and_then(|o| o.get("backup_dir"))
            .and_then(|d| d.as_str())
        {
            let path = PathBuf::from(dir);
            if crate::manifest::BackupManifest::load(&path)
                .ok()
                .and_then(|m| m.file_copy)
                .is_some()
            {
                files["status"] = serde_json::json!("done");
                files["output"] = task
                    .get("output")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null);
                files["message"] =
                    serde_json::json!("File copy already present from the combined backup step");
            }
        }
        migrated.push(files);
        migrated.push(databases);
    }
    *tasks = migrated;
}

/// Loads the run, turning any task left `Running` (the process died
/// mid-task) into `Failed` so a resume re-runs it.
pub fn load_run(work_root: &Path) -> Result<Option<AutopilotRun>> {
    load_run_settled(work_root, true)
}

/// True while a live process (this one or another) holds the run's lock:
/// a preparation, cutover, recovery or other action on it is under way.
pub fn run_in_progress(work_root: &Path) -> bool {
    crate::cutover_wizard::lock::lock_file_held_by_live_process(
        &work_root.join(crate::work_root_guard::AUTOPILOT_LOCK_FILE),
    )
}

/// The run as the screens should show it, and whether an action on it is
/// still running. While one is, a task or cutover marked `Running` really
/// is running: it is shown as such, not as interrupted by a crash (which is
/// what `load_run` assumes, and still does once the lock is released).
pub fn load_run_view(work_root: &Path) -> Result<Option<(AutopilotRun, bool)>> {
    let running = run_in_progress(work_root);
    Ok(load_run_settled(work_root, !running)?.map(|run| (run, running)))
}

fn load_run_settled(work_root: &Path, settle: bool) -> Result<Option<AutopilotRun>> {
    let path = run_path(work_root);
    if !path.is_file() {
        return Ok(None);
    }
    let raw = std::fs::read_to_string(&path)?;
    let mut value: serde_json::Value = serde_json::from_str(&raw)?;
    migrate_legacy_backup_task(&mut value);
    if !(1..=2).contains(
        &value
            .get("schema_version")
            .and_then(|v| v.as_u64())
            .unwrap_or(1),
    ) {
        return Err(MigrateError::GateBlocked(
            "unsupported automatic-run format; use the matching application version".into(),
        ));
    }
    let mut run: AutopilotRun = serde_json::from_value(value)
        .map_err(|e| MigrateError::Other(format!("unreadable {}: {e}", path.display())))?;
    let fresh = AutopilotRun::new(run.inputs.clone());
    let mut added_task = false;
    for task in fresh.tasks {
        if !run.tasks.iter().any(|r| r.task == task.task) {
            run.tasks.push(task);
            added_task = true;
        }
    }
    run.tasks.sort_by_key(|r| {
        PrepareTask::all_in_order()
            .iter()
            .position(|t| *t == r.task)
    });
    if added_task && !run.cutover.as_ref().is_some_and(|c| !c.rehearsal) {
        run.state = RunState::Failed;
        run.tests_reviewed = false;
    }
    if !settle {
        // An action holds the run: what it marked running is running, and
        // a rollback it's doing must not be second-guessed mid-way.
        return Ok(Some(run));
    }
    for r in run
        .tasks
        .iter_mut()
        .filter(|r| r.status == TaskStatus::Running)
    {
        r.status = TaskStatus::Failed;
        r.message = "interrupted (the app closed or crashed while this was running)".into();
    }
    if run.state == RunState::Preparing && run.tasks.iter().any(|r| r.status == TaskStatus::Failed)
    {
        run.state = RunState::Failed;
    }
    const INTERRUPTED: &str = "interrupted (the app closed or crashed while this was running)";
    if let Some(c) = run.cutover.as_mut() {
        if c.state == CutoverState::Running {
            c.state = CutoverState::Interrupted;
            for r in c
                .tasks
                .iter_mut()
                .filter(|r| r.status == TaskStatus::Running)
            {
                r.status = TaskStatus::Failed;
                r.message = INTERRUPTED.into();
            }
        }
        // A rollback cut short: production may be half-restored.
        if let Some(rb) = c
            .rollback
            .as_mut()
            .filter(|rb| rb.status == TaskStatus::Running)
        {
            rb.status = TaskStatus::Failed;
            rb.message = INTERRUPTED.into();
            c.state = CutoverState::Interrupted;
        }
    }
    reconcile_with_wizard_rollback(&mut run);
    Ok(Some(run))
}

/// A live upgrade that the wizard has since rolled back (in Advanced mode,
/// or automatically just before a crash that kept this file from saying so)
/// is RolledBack, whatever this file last recorded. Otherwise it would stay
/// "Completed" or "needs rollback", blocking every later change and offering
/// to keep or finalize a version that isn't installed. A finalized run is
/// left as it is.
fn reconcile_with_wizard_rollback(run: &mut AutopilotRun) {
    let i = &run.inputs;
    let Some(c) = run
        .cutover
        .as_mut()
        .filter(|c| !c.rehearsal && c.finalized_at.is_none())
    else {
        return;
    };
    if !matches!(
        c.state,
        CutoverState::Completed
            | CutoverState::SiteRegressions
            | CutoverState::NeedsRollback
            | CutoverState::Interrupted
    ) {
        return;
    }
    if crate::cutover_wizard::production_rolled_back(
        &i.work_root,
        &i.production_root,
        &i.rollback_root,
        c.started_at,
    ) {
        c.state = CutoverState::RolledBack;
        if c.services_note.is_empty() {
            c.services_note = "The old XAMPP was put back by the cutover wizard's rollback.".into();
        }
    }
}

pub fn save_run(run: &mut AutopilotRun) -> Result<()> {
    run.updated_at = Utc::now();
    std::fs::create_dir_all(&run.inputs.work_root)?;
    let path = run_path(&run.inputs.work_root);
    // Write-then-rename so a crash mid-write can't leave a truncated file.
    let mut value = serde_json::to_value(run)?;
    value["schema_version"] = serde_json::json!(2);
    crate::safety_io::atomic_write(&path, &serde_json::to_vec_pretty(&value)?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs(work: &Path) -> AutopilotInputs {
        AutopilotInputs {
            work_root: work.to_path_buf(),
            production_root: work.join("xampp"),
            rollback_root: work.join("xampp-old"),
            staged_version: "9.9.9".into(),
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
        }
    }

    fn temp_work(tag: &str) -> PathBuf {
        let work = std::env::temp_dir().join(format!(
            "xampp-run-{tag}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&work).unwrap();
        work
    }

    /// M5 (pass 13): while the run's lock is held by a live process (a
    /// reloaded page, with the job still going), the screens see the run as
    /// running, not as interrupted by a crash. Once the lock is gone, the
    /// crash-time conversion applies as before.
    #[test]
    fn a_run_whose_lock_is_held_is_shown_running_not_interrupted() {
        let work = temp_work("view");
        let mut run = AutopilotRun::new(inputs(&work));
        run.state = RunState::ReadyForReview;
        let mut c = CutoverRun::new(false, true, true);
        c.record_mut(CutoverTask::PromoteTree).status = TaskStatus::Running;
        run.cutover = Some(c);
        save_run(&mut run).unwrap();

        let lock = work.join(crate::work_root_guard::AUTOPILOT_LOCK_FILE);
        std::fs::write(&lock, std::process::id().to_string()).unwrap();
        assert!(run_in_progress(&work));
        let (shown, running) = load_run_view(&work).unwrap().unwrap();
        assert!(running);
        let c = shown.cutover.unwrap();
        assert_eq!(c.state, CutoverState::Running);
        assert_eq!(
            c.record(CutoverTask::PromoteTree).status,
            TaskStatus::Running
        );

        std::fs::remove_file(&lock).unwrap();
        let (shown, running) = load_run_view(&work).unwrap().unwrap();
        assert!(!running);
        let c = shown.cutover.unwrap();
        assert_eq!(c.state, CutoverState::Interrupted);
        assert_eq!(
            c.record(CutoverTask::PromoteTree).status,
            TaskStatus::Failed
        );
        // load_run itself always settles.
        std::fs::write(&lock, std::process::id().to_string()).unwrap();
        assert_eq!(
            load_run(&work).unwrap().unwrap().cutover.unwrap().state,
            CutoverState::Interrupted
        );
        std::fs::remove_dir_all(work).unwrap();
    }

    /// A saved run with a relative rollback folder (from before it was refused)
    /// still loads and settles; only new operations refuse that path.
    #[test]
    fn a_saved_run_with_a_relative_rollback_still_loads() {
        let work = temp_work("relative-rollback");
        let mut i = inputs(&work);
        i.rollback_root = PathBuf::from("xampp-original");
        let mut run = AutopilotRun::new(i);
        run.state = RunState::ReadyForReview;
        run.cutover = Some(CutoverRun::new(false, true, true));
        save_run(&mut run).unwrap();
        let loaded = load_run(&work).unwrap().unwrap();
        assert_eq!(loaded.inputs.rollback_root, PathBuf::from("xampp-original"));
        std::fs::remove_dir_all(work).unwrap();
    }

    /// L11 (pass 13): a rehearsal after a rolled-back upgrade keeps the
    /// upgrade's record, with the folder its new version was moved to.
    #[test]
    fn a_new_cutover_keeps_the_live_attempt_it_replaces() {
        let work = temp_work("earlier");
        let mut run = AutopilotRun::new(inputs(&work));
        assert!(!run.live_attempt_made());
        let mut live = CutoverRun::new(false, true, true);
        live.state = CutoverState::RolledBack;
        live.rollback = Some(RollbackRecord {
            automatic: true,
            status: TaskStatus::Done,
            started_at: Utc::now(),
            finished_at: None,
            message: String::new(),
            health: String::new(),
            displaced: Some(work.join("displaced")),
        });
        run.begin_cutover(live);
        assert!(run.earlier_cutovers.is_empty());
        run.begin_cutover(CutoverRun::new(true, false, true));
        assert_eq!(run.earlier_cutovers.len(), 1);
        assert!(run.live_attempt_made());
        // A rehearsal replaced by another isn't kept.
        run.begin_cutover(CutoverRun::new(true, false, true));
        assert_eq!(run.earlier_cutovers.len(), 1);
        save_run(&mut run).unwrap();
        let loaded = load_run(&work).unwrap().unwrap();
        assert_eq!(
            loaded.earlier_cutovers[0]
                .rollback
                .as_ref()
                .unwrap()
                .displaced
                .as_deref(),
            Some(work.join("displaced").as_path())
        );
        std::fs::remove_dir_all(work).unwrap();
    }
}
