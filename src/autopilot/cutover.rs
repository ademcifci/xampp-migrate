//! The cutover phase of the automatic upgrade (installer pages 9-10): the
//! remaining cutover wizard steps, run in order through `run_step` so every
//! existing guard still applies. See docs/AUTOMATED_MODE_PLAN.md §4.3.
//!
//! Two modes. A rehearsal has no authorization: every production step dry
//! runs and nothing changes. A live run needs a `ProductionAuthorization`,
//! and a production step that comes back as a dry run counts as a failure,
//! never as success.
//!
//! Before the point of no return (Promote's rename of production), a
//! failure or cancel restarts the original services if they were being
//! stopped. After it, cancel is ignored, and a failure (including health
//! check regressions) rolls back automatically when the run asked for that
//! (Q2), or leaves the run `NeedsRollback` for `recover_with`.

use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;

use crate::cutover_wizard::{
    ensure_session, load_session, step_completed, ProductionAuthorization, StepRunReport,
    WizardContext, WizardStepId,
};
use crate::error::{MigrateError, Result};

use super::prepare::{existing_run, lock};
use super::run::{
    save_run, AutopilotRun, CutoverRun, CutoverState, RollbackRecord, RunState, TaskStatus,
};

const SERVICE_START_TIMEOUT: Duration = Duration::from_secs(45);
/// Services report "running" before every site answers.
const HEALTH_ATTEMPTS: u32 = 4;
const HEALTH_RETRY_DELAY: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum CutoverTask {
    StopTestStack,
    ReviewConfigDifferences,
    CaptureHealthBaseline,
    StopProductionServices,
    ColdDbSnapshot,
    PromoteTree,
    ValidateProduction,
    StartProductionServices,
    HealthCheck,
    Complete,
}

impl CutoverTask {
    pub fn all_in_order() -> &'static [CutoverTask] {
        use CutoverTask::*;
        &[
            StopTestStack,
            ReviewConfigDifferences,
            CaptureHealthBaseline,
            StopProductionServices,
            ColdDbSnapshot,
            PromoteTree,
            ValidateProduction,
            StartProductionServices,
            HealthCheck,
            Complete,
        ]
    }

    pub fn wizard_step(self) -> WizardStepId {
        use CutoverTask::*;
        match self {
            StopTestStack => WizardStepId::StopTestStack,
            ReviewConfigDifferences => WizardStepId::ReviewConfigDifferences,
            CaptureHealthBaseline => WizardStepId::CaptureHealthBaseline,
            StopProductionServices => WizardStepId::StopProductionServices,
            ColdDbSnapshot => WizardStepId::ColdDbSnapshot,
            PromoteTree => WizardStepId::PromoteTree,
            ValidateProduction => WizardStepId::ValidateProduction,
            StartProductionServices => WizardStepId::StartProductionServices,
            HealthCheck => WizardStepId::HealthCheck,
            Complete => WizardStepId::Complete,
        }
    }

    pub fn title(self) -> &'static str {
        use CutoverTask::*;
        match self {
            StopTestStack => "Stop the test copy of Apache and MariaDB",
            ReviewConfigDifferences => "Confirm the settings that won't carry over",
            CaptureHealthBaseline => "Check your sites before the upgrade",
            StopProductionServices => "Stop Apache and MariaDB",
            ColdDbSnapshot => "Copy the database files",
            PromoteTree => "Swap in the new version",
            ValidateProduction => "Check the new configuration",
            StartProductionServices => "Start Apache and MariaDB",
            HealthCheck => "Check your sites after the upgrade",
            Complete => "Finish",
        }
    }

    /// Whether a live run must actually do this step, not dry-run it.
    fn must_go_live(self) -> bool {
        let step = self.wizard_step();
        step.touches_production() || step.reads_production()
    }
}

/// Runs the wizard steps. The orchestrator owns ordering, persistence,
/// cancel, and recovery; this owns what each step does.
pub trait CutoverExecutor {
    /// Fails if the run can't start a cutover at all (no session, a session
    /// for other folders, preview not built).
    fn check_ready(&self, run: &AutopilotRun) -> Result<()>;
    /// Live runs only: the authorization must cover the wizard session and
    /// the process must be elevated.
    fn check_access(&self, run: &AutopilotRun, ctx: &WizardContext) -> Result<()>;
    fn run_step(
        &self,
        step: WizardStepId,
        run: &AutopilotRun,
        ctx: &WizardContext,
    ) -> Result<StepRunReport>;
    /// Production has been renamed away (Promote got past its rename).
    fn point_of_no_return_passed(&self, run: &AutopilotRun) -> bool;
    /// Starts the original services again after a failure before the point
    /// of no return. Ok carries a summary.
    fn restart_production(&self, run: &AutopilotRun) -> Result<String>;
    /// After a rollback: production compared with the pre-cutover baseline.
    fn health_after_rollback(&self, run: &AutopilotRun) -> Result<String>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CutoverOutcome {
    Rehearsed,
    Upgraded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoverOutcome {
    /// Production had been swapped; the old install was put back.
    RolledBack,
    /// The swap never happened; the services were started again.
    Restarted,
}

/// Runs the cutover. `None` = rehearsal (nothing changes); `Some` = live.
/// `auto_rollback` (live only) puts the old install back by itself after a
/// failure past the point of no return.
pub fn start_cutover_with(
    work_root: &Path,
    authorization: Option<ProductionAuthorization>,
    db_password: Option<String>,
    auto_rollback: bool,
    rollback_on_http_regression: bool,
    exec: &dyn CutoverExecutor,
) -> Result<CutoverOutcome> {
    crate::work_root_guard::assert_autopilot_may_start(work_root)?;
    let _lock = lock(work_root)?;
    let mut run = existing_run(work_root)?;
    let _production = crate::safety_io::operation_lock(&run.inputs.production_root)?;
    crate::phpmyadmin_update::storage_repair::ensure_no_pending(work_root)?;
    crate::component_swap::ensure_no_component_update_open(work_root)?;
    if run.state != RunState::ReadyForReview {
        return Err(MigrateError::GateBlocked(
            "preparation hasn't finished; finish it before upgrading".into(),
        ));
    }
    if let Some(reason) = new_attempt_blocker(&run) {
        return Err(MigrateError::GateBlocked(reason.into()));
    }
    exec.check_ready(&run)?;

    let rehearsal = authorization.is_none();
    let ctx = WizardContext {
        allow_production_writes: false,
        allow_production_reads: false,
        authorization,
        db_password,
    };
    if !rehearsal {
        exec.check_access(&run, &ctx)?;
        crate::install_registry::claim(
            &run.inputs.production_root,
            work_root,
            crate::install_registry::Scope::Upgrade,
        )?;
    }
    run.inputs.rollback_on_http_regression = rollback_on_http_regression;
    save_run(&mut run)?;
    crate::health::add_extra_health_urls(&run.inputs.work_root, &run.inputs.extra_health_urls)?;
    run.begin_cutover(CutoverRun::new(
        rehearsal,
        auto_rollback && !rehearsal,
        rollback_on_http_regression,
    ));
    save_run(&mut run)?;
    drive(&mut run, &ctx, exec)?;
    Ok(if rehearsal {
        CutoverOutcome::Rehearsed
    } else {
        CutoverOutcome::Upgraded
    })
}

/// Why a new live attempt can't start after the last one, if it can't. An
/// attempt that failed before the swap, was cancelled, was rolled back, or
/// was recovered after an interruption may be tried again.
fn new_attempt_blocker(run: &AutopilotRun) -> Option<&'static str> {
    let previous = run.cutover.as_ref().filter(|c| !c.rehearsal)?;
    match previous.state {
        CutoverState::Completed => Some("this upgrade has already been done"),
        CutoverState::NeedsRollback | CutoverState::Interrupted => Some(
            "the last upgrade attempt stopped after production was changed, or was interrupted; \
             roll back (cutover wizard, Rollback production) before trying again",
        ),
        CutoverState::SiteRegressions => Some(
            "the last upgrade is in place but its site check found problems; keep it or put the \
             old XAMPP back before trying again",
        ),
        CutoverState::Running => Some("an upgrade is already running"),
        CutoverState::Failed | CutoverState::Cancelled | CutoverState::RolledBack => None,
    }
}

fn cutover(run: &mut AutopilotRun) -> Result<&mut CutoverRun> {
    run.cutover
        .as_mut()
        .ok_or_else(|| MigrateError::Other("cutover was not started".into()))
}

fn drive(run: &mut AutopilotRun, ctx: &WizardContext, exec: &dyn CutoverExecutor) -> Result<()> {
    let rehearsal = cutover(run)?.rehearsal;
    for &task in CutoverTask::all_in_order() {
        let passed = cutover(run)?.point_of_no_return_passed;
        if !passed {
            if let Err(e) = crate::jobs::check_cancelled() {
                return fail(run, task, e, ctx, exec);
            }
        }
        {
            let rec = cutover(run)?.record_mut(task);
            rec.status = TaskStatus::Running;
            rec.started_at = Some(Utc::now());
        }
        if let Err(e) = save_run(run) {
            return fail(run, task, e, ctx, exec);
        }
        crate::jobs::report_progress(task.title());

        let step = task.wizard_step();
        let snapshot = run.clone();
        let result = if passed {
            // Past the point of no return, stopping halfway is worse than
            // finishing: validate, start, and check regardless of Cancel. A
            // panic becomes an error, so `fail` still rolls back.
            crate::jobs::uncancellable_guarded(|| exec.run_step(step, &snapshot, ctx))
        } else if task == CutoverTask::PromoteTree && !rehearsal {
            // The promote crosses the point of no return part-way: a panic
            // inside it must still reach `fail` and its rollback.
            crate::jobs::catch_panic(|| exec.run_step(step, &snapshot, ctx))
        } else {
            exec.run_step(step, &snapshot, ctx)
        };
        if task == CutoverTask::PromoteTree && !rehearsal {
            cutover(run)?.point_of_no_return_passed = exec.point_of_no_return_passed(run);
        }
        let result = result.and_then(|report| {
            if !rehearsal && task.must_go_live() && report.dry_run {
                Err(MigrateError::GateBlocked(format!(
                    "\"{}\" ran as a dry run although the upgrade was authorized; stopping so \
                     nothing is reported as done that wasn't",
                    task.title()
                )))
            } else {
                Ok(report)
            }
        });
        match result {
            Ok(report) => {
                let rec = cutover(run)?.record_mut(task);
                rec.status = if report.skipped {
                    TaskStatus::Skipped
                } else {
                    TaskStatus::Done
                };
                rec.finished_at = Some(Utc::now());
                rec.message = report.summary;
                if let Err(e) = save_run(run) {
                    return fail(run, task, e, ctx, exec);
                }
            }
            Err(e) => return fail(run, task, e, ctx, exec),
        }
    }
    let c = cutover(run)?;
    c.state = CutoverState::Completed;
    c.finished_at = Some(Utc::now());
    if let Err(e) = save_run(run) {
        return fail(run, CutoverTask::Complete, e, ctx, exec);
    }
    Ok(())
}

fn health_failure_is_http_only(error: &MigrateError) -> bool {
    matches!(
        error,
        MigrateError::HealthCheckFailed {
            http_only: true,
            ..
        }
    )
}

fn fail(
    run: &mut AutopilotRun,
    task: CutoverTask,
    error: MigrateError,
    ctx: &WizardContext,
    exec: &dyn CutoverExecutor,
) -> Result<()> {
    let mut recovery_errors = Vec::new();
    let passed = cutover(run)?.point_of_no_return_passed;
    let cancelled =
        !passed && (matches!(error, MigrateError::Cancelled) || crate::jobs::cancel_requested());
    let rehearsal = cutover(run)?.rehearsal;
    // Only the site check failed: the new version runs and MariaDB is as it
    // was, so the operator may keep it unless the run rolls back by itself.
    let site_only = passed
        && !rehearsal
        && task == CutoverTask::HealthCheck
        && health_failure_is_http_only(&error);
    {
        let c = cutover(run)?;
        let rec = c.record_mut(task);
        rec.status = if cancelled {
            TaskStatus::Cancelled
        } else {
            TaskStatus::Failed
        };
        rec.finished_at = Some(Utc::now());
        rec.message = error.to_string();
        c.finished_at = Some(Utc::now());
        c.state = if site_only {
            CutoverState::SiteRegressions
        } else if passed {
            CutoverState::NeedsRollback
        } else if cancelled {
            CutoverState::Cancelled
        } else {
            CutoverState::Failed
        };
    }
    // Production is intact but may be stopped: bring it back before
    // reporting, so the failure costs as little downtime as possible.
    let stop_attempted = cutover(run)?
        .record(CutoverTask::StopProductionServices)
        .status
        != TaskStatus::Pending;
    if !passed && !rehearsal && stop_attempted {
        let recovered_state = cutover(run)?.state;
        // A crash during the restart must still offer recovery on launch.
        cutover(run)?.state = CutoverState::Interrupted;
        persist_recovery(run, &mut recovery_errors);
        crate::jobs::report_progress("Starting Apache and MariaDB again");
        match restart_production(run, exec) {
            Ok(note) => {
                let c = cutover(run)?;
                c.services_note = note;
                c.state = recovered_state;
            }
            Err(e) => {
                let c = cutover(run)?;
                c.services_note = e.to_string();
                c.state = CutoverState::Interrupted;
                recovery_errors.push(e.to_string());
            }
        }
    }
    persist_recovery(run, &mut recovery_errors);
    if passed && !rehearsal && cutover(run)?.auto_rollback {
        let skip = site_only && !cutover(run)?.rollback_on_http_regression;
        if !skip {
            if let Err(rollback_err) = roll_back(run, ctx, exec, true) {
                let note = format!("Automatic rollback reported an error: {rollback_err}");
                recovery_errors.push(note.clone());
                if let Some(rb) = cutover(run)?.rollback.as_mut() {
                    rb.message = if rb.message.is_empty() {
                        note
                    } else {
                        format!("{}; {}", rb.message, note)
                    };
                }
                persist_recovery(run, &mut recovery_errors);
            }
        }
    }
    Err(with_recovery_errors(
        if cancelled {
            MigrateError::Cancelled
        } else {
            error
        },
        recovery_errors,
    ))
}

/// Status persistence must never prevent restoring a stopped installation.
fn persist_recovery(run: &mut AutopilotRun, errors: &mut Vec<String>) {
    if let Err(e) = save_run(run) {
        let message = format!("couldn't save recovery status: {e}");
        if !errors.contains(&message) {
            errors.push(message);
        }
    }
}

fn with_recovery_errors(error: MigrateError, errors: Vec<String>) -> MigrateError {
    if errors.is_empty() {
        error
    } else {
        MigrateError::Other(format!("{error}; {}", errors.join("; ")))
    }
}

fn restart_production(run: &AutopilotRun, exec: &dyn CutoverExecutor) -> Result<String> {
    crate::jobs::uncancellable(|| exec.restart_production(run)).map_err(|e| {
        MigrateError::Other(format!(
            "Apache and MariaDB could not be confirmed running again ({e}). Start them from the \
             XAMPP Control Panel or Windows Services, or retry recovery."
        ))
    })
}

/// Puts the old install back (wizard Rollback production), then checks the
/// sites against the pre-cutover baseline. Never cancellable.
fn roll_back(
    run: &mut AutopilotRun,
    ctx: &WizardContext,
    exec: &dyn CutoverExecutor,
    automatic: bool,
) -> Result<()> {
    cutover(run)?.rollback = Some(RollbackRecord {
        automatic,
        status: TaskStatus::Running,
        started_at: Utc::now(),
        finished_at: None,
        message: String::new(),
        health: String::new(),
        displaced: None,
    });
    let mut persistence_errors = Vec::new();
    persist_recovery(run, &mut persistence_errors);
    crate::jobs::report_progress(ROLLBACK_TITLE);
    let snapshot = run.clone();
    // A panic is recorded as a failed rollback (NeedsRollback), not lost.
    let result = crate::jobs::uncancellable_guarded(|| {
        exec.run_step(WizardStepId::RollbackProduction, &snapshot, ctx)
    })
    .and_then(|report| {
        if report.dry_run || report.skipped {
            Err(MigrateError::GateBlocked(format!(
                "the rollback didn't run: {}",
                report.summary
            )))
        } else {
            Ok(report)
        }
    });
    match result {
        Ok(report) => {
            crate::jobs::report_progress(ROLLBACK_HEALTH_TITLE);
            let health =
                match crate::jobs::uncancellable_guarded(|| exec.health_after_rollback(run)) {
                    Ok(summary) => summary,
                    Err(e) => format!("Couldn't check the sites after the rollback: {e}"),
                };
            let c = cutover(run)?;
            c.state = CutoverState::RolledBack;
            let rb = c.rollback.as_mut().ok_or_else(|| {
                MigrateError::Other("rollback record missing after a successful rollback".into())
            })?;
            rb.status = TaskStatus::Done;
            rb.finished_at = Some(Utc::now());
            rb.message = report.summary;
            rb.health = health;
            rb.displaced = report.report_path;
            persist_recovery(run, &mut persistence_errors);
            if persistence_errors.is_empty() {
                Ok(())
            } else {
                Err(MigrateError::Other(format!(
                    "production was restored; {}",
                    persistence_errors.join("; ")
                )))
            }
        }
        Err(e) => {
            let c = cutover(run)?;
            c.state = CutoverState::NeedsRollback;
            let rb = c.rollback.as_mut().ok_or_else(|| {
                MigrateError::Other("rollback record missing after a failed rollback".into())
            })?;
            rb.status = TaskStatus::Failed;
            rb.finished_at = Some(Utc::now());
            rb.message = e.to_string();
            persist_recovery(run, &mut persistence_errors);
            Err(with_recovery_errors(e, persistence_errors))
        }
    }
}

/// Progress messages for the rollback (the UI shows them on page 10).
pub const ROLLBACK_TITLE: &str = "Restore previous XAMPP";
pub const ROLLBACK_HEALTH_TITLE: &str = "Check your sites after putting it back";

/// After a live cutover stopped part-way (`NeedsRollback`, or
/// `Interrupted` by a crash): puts the old install back if production had
/// been swapped, or just starts the services again if it hadn't. Decided
/// from the disk, not from the run file, which a crash can leave behind.
pub fn recover_with(
    work_root: &Path,
    authorization: ProductionAuthorization,
    exec: &dyn CutoverExecutor,
) -> Result<RecoverOutcome> {
    let _lock = lock(work_root)?;
    let mut run = existing_run(work_root)?;
    let _production = crate::safety_io::operation_lock(&run.inputs.production_root)?;
    let needs = run.cutover.as_ref().is_some_and(|c| {
        !c.rehearsal
            && (matches!(
                c.state,
                CutoverState::NeedsRollback
                    | CutoverState::Interrupted
                    | CutoverState::SiteRegressions
            ) || (c.state == CutoverState::Completed && c.finalized_at.is_none()))
    });
    if !needs {
        return Err(MigrateError::GateBlocked(
            "there's no stopped upgrade to recover from".into(),
        ));
    }
    // Finalize accepts the new install before it moves the old one aside, so
    // a finalize that stopped part-way leaves an accepted upgrade. Rolling
    // that back is refused for good (it would undo every later change), and
    // trying must not leave the run stuck at "needs rollback": the new install
    // is live and finalize is the way forward.
    let accepted = load_session(work_root).is_some_and(|s| {
        s.accepted_at.is_some()
            && s.production_root == run.inputs.production_root
            && s.rollback_root == run.inputs.rollback_root
    });
    if accepted {
        let healed = {
            let c = cutover(&mut run)?;
            let healed = c.state == CutoverState::NeedsRollback && c.finalized_at.is_none();
            if healed {
                c.state = CutoverState::Completed;
                c.rollback = None;
            }
            healed
        };
        if healed {
            save_run(&mut run)?;
        }
        return Err(MigrateError::GateBlocked(
            "this upgrade was already accepted, so the old XAMPP can't be put back: that would undo every change made since. The new XAMPP is the live one. Run Finalize again to finish (it retries moving the old install aside), or restore what you need from a backup."
                .into(),
        ));
    }
    let ctx = WizardContext {
        allow_production_writes: false,
        allow_production_reads: false,
        authorization: Some(authorization),
        db_password: None,
    };
    exec.check_access(&run, &ctx)?;
    // A completed upgrade is recovered only by rolling it back.
    let completed = run
        .cutover
        .as_ref()
        .is_some_and(|c| c.state == CutoverState::Completed);
    if completed && !exec.point_of_no_return_passed(&run) {
        return Err(MigrateError::GateBlocked(
            "there's no stopped upgrade to recover from, and nothing to roll back".into(),
        ));
    }
    if exec.point_of_no_return_passed(&run) {
        cutover(&mut run)?.point_of_no_return_passed = true;
        roll_back(&mut run, &ctx, exec, false)?;
        return Ok(RecoverOutcome::RolledBack);
    }
    crate::jobs::report_progress("Starting Apache and MariaDB again");
    let note = match restart_production(&run, exec) {
        Ok(note) => note,
        Err(e) => {
            let c = cutover(&mut run)?;
            c.state = CutoverState::Interrupted;
            c.services_note = e.to_string();
            let mut errors = Vec::new();
            persist_recovery(&mut run, &mut errors);
            return Err(with_recovery_errors(e, errors));
        }
    };
    if let Some(session) = load_session(work_root) {
        crate::cutover_wizard::clear_stale_promote_marker(&session)?;
    }
    let c = cutover(&mut run)?;
    c.services_note = note;
    c.state = CutoverState::Failed;
    save_run(&mut run)?;
    Ok(RecoverOutcome::Restarted)
}

/// After `SiteRegressions`: the operator checked the sites and keeps the new
/// version. Finishes the cutover (wizard Complete) so it can be finalized;
/// the old install stays in the rollback folder until then. Changes nothing
/// in production.
pub fn accept_site_regressions_with(work_root: &Path, exec: &dyn CutoverExecutor) -> Result<()> {
    let _lock = lock(work_root)?;
    let mut run = existing_run(work_root)?;
    let _production = crate::safety_io::operation_lock(&run.inputs.production_root)?;
    let waiting = run
        .cutover
        .as_ref()
        .is_some_and(|c| !c.rehearsal && c.state == CutoverState::SiteRegressions);
    if !waiting {
        return Err(MigrateError::GateBlocked(
            "there's no upgrade waiting for its site check problems to be accepted".into(),
        ));
    }
    // Keeping it means the new version must actually still be in place.
    if !exec.point_of_no_return_passed(&run) {
        return Err(MigrateError::GateBlocked(
            "the new version isn't in place any more (the old XAMPP was put back), so there's nothing to keep".into(),
        ));
    }
    let ctx = WizardContext {
        allow_production_writes: false,
        allow_production_reads: false,
        authorization: None,
        db_password: None,
    };
    let started = Utc::now();
    let snapshot = run.clone();
    let report = exec.run_step(WizardStepId::Complete, &snapshot, &ctx)?;
    let c = cutover(&mut run)?;
    let rec = c.record_mut(CutoverTask::Complete);
    rec.status = TaskStatus::Done;
    rec.started_at = Some(started);
    rec.finished_at = Some(Utc::now());
    rec.message = report.summary;
    c.site_regressions_accepted_at = Some(Utc::now());
    c.state = CutoverState::Completed;
    save_run(&mut run)?;
    Ok(())
}

/// The operator accepts a finished upgrade. Optionally deletes the old
/// install (the rollback folder), after checking it's what it should be;
/// rollback is impossible after that.
pub fn finalize_with(
    work_root: &Path,
    delete_old_install: bool,
    typed_production_path: Option<&str>,
) -> Result<()> {
    let _lock = lock(work_root)?;
    let mut run = existing_run(work_root)?;
    let _production = crate::safety_io::operation_lock(&run.inputs.production_root)?;
    let done = run
        .cutover
        .as_ref()
        .is_some_and(|c| !c.rehearsal && c.state == CutoverState::Completed);
    if !done {
        return Err(MigrateError::GateBlocked(
            "only a finished upgrade can be finalized".into(),
        ));
    }
    let mut session = load_session(work_root).filter(|s| {
        s.production_root == run.inputs.production_root
            && s.rollback_root == run.inputs.rollback_root
            && s.promote_live_completed
    }).ok_or_else(|| MigrateError::GateBlocked(
        "the finished upgrade's cutover session is missing, unreadable or does not match; recover its session before finalizing".into()
    ))?;
    let mut delete_path = None;
    if delete_old_install {
        let typed = typed_production_path.ok_or_else(|| {
            MigrateError::GateBlocked(
                "deleting the old install ends the rollback window; type the production XAMPP folder again to confirm"
                    .into(),
            )
        })?;
        crate::component_swap::confirm_typed_root(typed, &run.inputs.production_root)?;
        let old = run.inputs.rollback_root.clone();
        let prod = &run.inputs.production_root;
        let work = &run.inputs.work_root;
        use crate::cutover_wizard::ProductionPathRelation;
        let mut reasons: Vec<String> = Vec::new();
        if old == *prod {
            reasons.push("same path as production".into());
        }
        for (label, relation) in [
            (
                "rollback vs production",
                crate::cutover_wizard::production_path_relation(prod, &old),
            ),
            (
                "production vs rollback",
                crate::cutover_wizard::production_path_relation(&old, prod),
            ),
        ] {
            match relation {
                ProductionPathRelation::Under => {
                    reasons.push(format!("{label}: nested inside the other"))
                }
                ProductionPathRelation::Unknown => reasons.push(format!(
                    "{label}: could not verify paths are separate — fix paths or delete manually"
                )),
                ProductionPathRelation::Outside => {}
            }
        }
        if crate::safety_io::paths_overlap_by_prefix(&old, work).unwrap_or(true) {
            reasons.push("overlaps the work folder".into());
        }
        if !reasons.is_empty() {
            return Err(MigrateError::GateBlocked(format!(
                "not deleting {}: {}",
                old.display(),
                reasons.join("; ")
            )));
        }
        if old.exists() {
            if !crate::discover::is_probable_xampp(&old) {
                return Err(MigrateError::GateBlocked(format!(
                    "not deleting {}: it doesn't look like an XAMPP install",
                    old.display()
                )));
            }
            // Copies an earlier component update kept aren't in any backup:
            // this folder is their only copy (an upgrade from before the
            // promote refused them can have moved them here).
            let retained = crate::component_swap::retained_component_dirs(&old)?;
            if !retained.is_empty() {
                let names: Vec<String> = retained.iter().map(|d| d.display().to_string()).collect();
                return Err(MigrateError::GateBlocked(format!(
                    "not deleting {}: it holds {} kept from an earlier PHP, MariaDB or phpMyAdmin update \
                     that no backup includes ({}). Move {} out of that folder, or delete {} yourself, then \
                     delete the old install again. Nothing was changed",
                    old.display(),
                    if retained.len() == 1 { "a copy" } else { "copies" },
                    names.join(", "),
                    if retained.len() == 1 { "it" } else { "them" },
                    if retained.len() == 1 { "it" } else { "them" },
                )));
            }
            delete_path = Some(old);
        }
    }
    // Accepted: Rollback production (Advanced mode) must not put the old
    // install back over later changes. Persist this before unlocking them.
    crate::cutover_wizard::accept_promoted_install(&mut session)?;
    // Renamed out of the way first (one step, same folder), so a delete that
    // stops part-way leaves a folder that's plainly scrap, not a half XAMPP
    // at the rollback path that a retry would refuse to touch. The name
    // carries the shared set-aside prefix, so the next pre-flight reports
    // it if the delete doesn't finish.
    let doomed = match delete_path {
        Some(old) => {
            let name = old
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let doomed = old.with_file_name(format!(
                "{}{name}-{:016x}",
                crate::component_swap::DELETING_PREFIX,
                rand::random::<u64>()
            ));
            crate::component_swap::rename_with_retry(
                &old,
                &doomed,
                std::time::Duration::from_secs(30),
            )?;
            Some(doomed)
        }
        None => None,
    };
    if delete_old_install {
        cutover(&mut run)?.old_install_deleted = true;
    }
    cutover(&mut run)?.finalized_at = Some(Utc::now());
    save_run(&mut run)?;
    if let Some(doomed) = doomed {
        crate::jobs::report_progress("Deleting the old install");
        std::fs::remove_dir_all(&doomed).map_err(|e| {
            MigrateError::Other(format!(
                "the upgrade is finalized, but the old install could not be deleted completely ({e}); \
                 delete {} by hand",
                doomed.display()
            ))
        })?;
    }
    Ok(())
}

/// What deleting the old install would also delete, for its confirmation.
#[derive(Debug, Clone, Default, Serialize)]
pub struct FinalizeNotice {
    /// Items the person chose to leave in the carry review ("file: title").
    pub left: Vec<String>,
    /// Why `left` couldn't be read, if it couldn't.
    pub left_error: Option<String>,
    /// Copies kept by earlier component updates inside the old install;
    /// deleting is refused while there are any.
    pub retained: Vec<String>,
    /// The latest full backup, if one is recorded: after the delete it's the
    /// only way back, and it holds `HOW-TO-RESTORE.txt`.
    pub backup_dir: Option<String>,
}

/// Read-only: what the old install holds beyond the old XAMPP itself.
pub fn finalize_notice(work_root: &Path) -> Result<FinalizeNotice> {
    let run = existing_run(work_root)?;
    let (left, left_error) = match crate::carry_forward::left_items(work_root) {
        Ok(left) => (left, None),
        Err(e) => (Vec::new(), Some(e.to_string())),
    };
    let old = &run.inputs.rollback_root;
    let retained = if old.is_dir() {
        crate::component_swap::retained_component_dirs(old)?
            .iter()
            .map(|d| d.display().to_string())
            .collect()
    } else {
        Vec::new()
    };
    let backup_dir = crate::backup::resolve_latest_backup_migrate(
        work_root,
        crate::backup::LatestBackupPolicy::PointerOnly,
    )
    .ok()
    .flatten()
    .map(|d| d.display().to_string());
    Ok(FinalizeNotice {
        left,
        left_error,
        retained,
        backup_dir,
    })
}

/// Records, before the upgrade starts, the addresses that must answer
/// afterwards and whether to go ahead when the automatic check can't confirm
/// the sites or MariaDB first.
pub fn set_upgrade_preferences(
    work_root: &Path,
    extra_health_urls: Vec<String>,
    accept_weak_baseline: bool,
) -> Result<()> {
    // Same lock and ownership check as every other change to the run: a run
    // file copied here from another work folder is refused, not rewritten.
    let _lock = lock(work_root)?;
    let mut run = existing_run(work_root)?;
    // Refused only where a new attempt would be refused too: after an attempt
    // that failed, was cancelled, was rolled back or was recovered, the next
    // attempt takes its preferences from the page again.
    if let Some(reason) = new_attempt_blocker(&run) {
        return Err(MigrateError::GateBlocked(format!(
            "{reason}; its health checks can't change now"
        )));
    }
    run.inputs.extra_health_urls = extra_health_urls
        .into_iter()
        .map(|u| u.trim().to_string())
        .filter(|u| !u.is_empty())
        .collect();
    run.inputs.accept_weak_baseline = accept_weak_baseline;
    save_run(&mut run)
}

/// After the baseline is captured: if the person chose to go ahead without
/// an automatic confirmation, the baseline is acknowledged on their behalf
/// (the same acknowledgement Advanced mode has). Refused cases stay refused:
/// MariaDB not answering while no site answered, or no addresses listed for
/// a baseline where no site answered. Returns whether it was acknowledged.
pub fn acknowledge_weak_baseline_if_chosen(
    run: &AutopilotRun,
    session: &mut crate::cutover_wizard::CutoverWizardSession,
) -> bool {
    if !run.inputs.accept_weak_baseline
        || !crate::cutover_wizard::step_completed(session, WizardStepId::CaptureHealthBaseline)
        || (!session.health_baseline_weak && session.health_baseline_db_ok)
    {
        return false;
    }
    match crate::cutover_wizard::acknowledge_weak_health_baseline(session) {
        Ok(()) => true,
        Err(e) => {
            crate::diagnostics::record(
                "weak_baseline_not_acknowledged",
                "autopilot",
                &e.to_string(),
            );
            false
        }
    }
}

/// Runs each step through the cutover wizard, as the GUI's Advanced mode
/// and the CLI do.
pub struct RealCutoverExecutor;

fn promote_marker(work_root: &Path) -> std::path::PathBuf {
    work_root
        .join("cutover-wizard")
        .join("promote-incomplete.json")
}

impl CutoverExecutor for RealCutoverExecutor {
    fn check_ready(&self, run: &AutopilotRun) -> Result<()> {
        let i = &run.inputs;
        let session = load_session(&i.work_root).ok_or_else(|| {
            MigrateError::GateBlocked("no cutover session; run preparation again".into())
        })?;
        if session.production_root != i.production_root || session.rollback_root != i.rollback_root
        {
            return Err(MigrateError::GateBlocked(
                "the cutover session is for different folders (it was reset in Advanced mode); \
                 run preparation again"
                    .into(),
            ));
        }
        // Checked up front so a missing preview fails before anything is
        // stopped; Promote checks it again.
        let preview = i
            .work_root
            .join("cutover-wizard/promotion-preview")
            .join(&i.staged_version);
        if !step_completed(&session, WizardStepId::AssemblyPreview) || !preview.is_dir() {
            return Err(MigrateError::GateBlocked(
                "the new install hasn't been assembled in this session; run preparation again"
                    .into(),
            ));
        }
        // Changes made to production since preparation (during the test
        // pause, say) would be replaced by the upgrade.
        crate::cutover_wizard::ensure_production_matches_preview(&session).map_err(|e| {
            MigrateError::GateBlocked(format!("{e}. Nothing was stopped; run preparation again"))
        })?;
        // Nobody reviews the differences in this mode, so content the
        // promote would leave only in the rollback folder refuses. The saved
        // report is recomputed first: one from an older build can list files
        // the current rules know aren't lost.
        let report =
            crate::cutover_wizard::refresh_config_differences(&session)?.ok_or_else(|| {
                MigrateError::GateBlocked(
                    "the differences report is missing or damaged; run preparation again".into(),
                )
            })?;
        // Configs that couldn't be compared may hold settings the new
        // install drops; nobody reviews them in this mode.
        if !report.files_not_compared.is_empty() {
            return Err(MigrateError::GateBlocked(format!(
                "these production configs couldn't be compared, so settings in them may not carry over: {}. Save \
                 them as UTF-8 and run preparation again, or use Advanced mode to review them. Nothing was stopped",
                report.files_not_compared.join(", ")
            )));
        }
        // Everything the new install would drop (settings, files, folders) is
        // a decision for the person, made on the review page: carry it into
        // the new install, or say they'll handle it. Anything undecided, or
        // chosen to carry but not in the preview, keeps the upgrade from
        // starting. The report above is only used for what can't be decided.
        let undecided =
            crate::carry_forward::unsettled(&i.work_root, &i.production_root, &preview)?;
        if !undecided.is_empty() {
            let shown: Vec<String> = undecided.iter().map(|c| c.title.clone()).collect();
            let items = undecided
                .iter()
                .filter(|c| c.tier == crate::carry_forward::Tier::Decide)
                .count();
            let groups: std::collections::BTreeSet<_> =
                undecided.iter().filter_map(|c| c.folder.as_ref()).collect();
            return Err(MigrateError::GateBlocked(format!(
                "{} and {} need your choice before the upgrade: {}. Open the review page. Nothing was stopped",
                crate::plural(items, "item"), crate::plural(groups.len(), "group"),
                crate::config_diff::short_list(&shown)
            )));
        }
        // Settings the existing database files were created with must match
        // the new install's my.ini, or MariaDB may refuse the data after the
        // swap (found here, not after the stop).
        if let Some(reason) =
            crate::cutover_wizard::data_format_mismatch(&i.production_root, &preview)
        {
            return Err(MigrateError::GateBlocked(format!(
                "{reason}. Nothing was stopped"
            )));
        }
        // A promote marker on its own is stale after a rollback (the wizard
        // clears it); production is changed only if one of these holds.
        if session.promote_live_completed || i.rollback_root.exists() {
            return Err(MigrateError::GateBlocked(format!(
                "an earlier upgrade left production changed (rollback folder {} exists, or a \
                 promote is recorded); roll back before trying again",
                i.rollback_root.display()
            )));
        }
        Ok(())
    }

    fn check_access(&self, run: &AutopilotRun, ctx: &WizardContext) -> Result<()> {
        crate::elevation::require_elevated("The upgrade")?;
        let session = ensure_session(&run.inputs.work_root)?;
        if ctx.resolve_access(&session) != (true, true) {
            return Err(MigrateError::GateBlocked(
                "the confirmation doesn't cover this upgrade's session; confirm again".into(),
            ));
        }
        Ok(())
    }

    fn run_step(
        &self,
        step: WizardStepId,
        run: &AutopilotRun,
        ctx: &WizardContext,
    ) -> Result<StepRunReport> {
        let mut session = ensure_session(&run.inputs.work_root)?;
        let report = crate::cutover_wizard::run_step_locked(&mut session, step, ctx)?;
        if step == WizardStepId::CaptureHealthBaseline
            && !report.dry_run
            && acknowledge_weak_baseline_if_chosen(run, &mut session)
        {
            crate::jobs::report_progress(
                "The sites couldn't be confirmed automatically; going ahead with the addresses you listed",
            );
        }
        Ok(report)
    }

    fn point_of_no_return_passed(&self, run: &AutopilotRun) -> bool {
        // Same rule as the wizard's rollback, so a marker it would treat as
        // stale (the promote never reached its rename) doesn't send recovery
        // into a rollback that only reports "skipped".
        let work = &run.inputs.work_root;
        match load_session(work) {
            Some(session) => {
                crate::cutover_wizard::promote_changed_production(&session)
                    || crate::cutover_wizard::rollback_restart_pending(&session).unwrap_or(true)
            }
            None => promote_marker(work).is_file(),
        }
    }

    fn restart_production(&self, run: &AutopilotRun) -> Result<String> {
        // The shared Stop step recorded which services were running before it
        // stopped them; only those start again (a deliberately stopped or
        // disabled service, or one whose port IIS holds, stays as it was).
        if let Some(mut session) = load_session(&run.inputs.work_root).filter(|s| {
            s.production_root == run.inputs.production_root
                && s.rollback_root == run.inputs.rollback_root
        }) {
            return crate::cutover_wizard::restart_original_production(&mut session);
        }
        let (apache, mysql) =
            crate::services::resolve_production_services(&run.inputs.production_root)?;
        let mut problems = Vec::new();
        for name in [mysql.as_str(), apache.as_str()] {
            let _ = crate::platform::output_with_timeout(
                crate::platform::command("sc.exe").args(["start", name]),
                crate::platform::SHORT_TIMEOUT,
            );
            if let Err(e) =
                crate::services::wait_for_service_state(name, true, SERVICE_START_TIMEOUT)
            {
                problems.push(format!("{name}: {e}"));
            }
        }
        if problems.is_empty() {
            Ok(format!(
                "{mysql} and {apache} were started again; production wasn't changed"
            ))
        } else {
            Err(MigrateError::Other(crate::failure_logs::append(
                &problems.join("; "),
                &run.inputs.production_root,
                &[
                    crate::failure_logs::Server::Apache,
                    crate::failure_logs::Server::Php,
                    crate::failure_logs::Server::MariaDb,
                ],
            )))
        }
    }

    fn health_after_rollback(&self, run: &AutopilotRun) -> Result<String> {
        let path = run
            .inputs
            .work_root
            .join("cutover-wizard")
            .join("health-baseline.json");
        let baseline = crate::health::load(&path)?;
        let mut attempt = 1;
        loop {
            let current = crate::health::recheck(&baseline);
            let regressions = crate::health::regressions(&baseline, &current);
            if regressions.is_empty() {
                return Ok(format!(
                    "Back to how it was before: {} of {} answering, MariaDB {}",
                    current.responding_urls(),
                    crate::plural(current.http.len(), "URL"),
                    if current.db.responding {
                        "responding"
                    } else {
                        "not responding (it wasn't before either)"
                    }
                ));
            }
            if attempt == HEALTH_ATTEMPTS {
                return Ok(crate::failure_logs::append(
                    &format!(
                        "Still not right after the rollback: {}",
                        regressions.join("; ")
                    ),
                    &run.inputs.production_root,
                    &[
                        crate::failure_logs::Server::Apache,
                        crate::failure_logs::Server::Php,
                        crate::failure_logs::Server::MariaDb,
                    ],
                ));
            }
            std::thread::sleep(HEALTH_RETRY_DELAY);
            attempt += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::autopilot::run::{load_run, AutopilotInputs};
    use crate::cutover_wizard::start_session;
    use crate::jobs::{with_job, JobControl};
    use std::cell::{Cell, RefCell};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    /// Never touches a real service or file outside the fixture.
    #[derive(Default)]
    struct FakeExecutor {
        calls: RefCell<Vec<WizardStepId>>,
        fail_at: Cell<Option<WizardStepId>>,
        /// Production steps report dry_run even in a live run.
        dry_run_live: Cell<bool>,
        /// Promote passes the point of no return (even if it then fails).
        promote_renames: Cell<bool>,
        renamed: Cell<bool>,
        restarts: Cell<u32>,
        /// Set the job's cancel flag when this step runs.
        cancel_at: Cell<Option<WizardStepId>>,
        cancel_flag: RefCell<Option<Arc<AtomicBool>>>,
        hash_before_promote: Cell<bool>,
        health_checks: Cell<u32>,
        fail_rollback: Cell<bool>,
        /// The health check fails this way: `Some(http_only)`.
        health_failure: Cell<Option<bool>>,
        fail_restart: Cell<bool>,
        /// Panic (instead of returning an error) when this step runs.
        panic_at: Cell<Option<WizardStepId>>,
        panic_rollback: Cell<bool>,
        #[cfg(windows)]
        fail_persist_at: Cell<Option<WizardStepId>>,
        #[cfg(windows)]
        persistence_lock: RefCell<Option<std::fs::File>>,
    }

    impl CutoverExecutor for FakeExecutor {
        fn check_ready(&self, _run: &AutopilotRun) -> Result<()> {
            Ok(())
        }
        fn check_access(&self, _run: &AutopilotRun, ctx: &WizardContext) -> Result<()> {
            assert!(ctx.authorization.is_some());
            Ok(())
        }
        fn run_step(
            &self,
            step: WizardStepId,
            _run: &AutopilotRun,
            ctx: &WizardContext,
        ) -> Result<StepRunReport> {
            self.calls.borrow_mut().push(step);
            #[cfg(windows)]
            if self.fail_persist_at.get() == Some(step) {
                use std::os::windows::fs::OpenOptionsExt;
                *self.persistence_lock.borrow_mut() = Some(
                    std::fs::OpenOptions::new()
                        .read(true)
                        .share_mode(1)
                        .open(crate::autopilot::run_path(&_run.inputs.work_root))
                        .unwrap(),
                );
            }
            if self.cancel_at.get() == Some(step) {
                self.cancel_flag
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .store(true, Ordering::SeqCst);
            }
            if step == WizardStepId::PromoteTree && self.hash_before_promote.get() {
                let htdocs = _run.inputs.production_root.join("htdocs");
                crate::file_inventory::FileInventory::htdocs_missing_from_preview(
                    &htdocs,
                    &_run.inputs.work_root.join("preview/htdocs"),
                    12,
                    100,
                )?;
            }
            if step == WizardStepId::PromoteTree && self.promote_renames.get() {
                self.renamed.set(true);
                let mut session = load_session(&_run.inputs.work_root).unwrap();
                session.promote_live_completed = true;
                crate::cutover_wizard::save_session(&mut session)?;
            }
            if self.panic_at.get() == Some(step)
                || (step == WizardStepId::RollbackProduction && self.panic_rollback.get())
            {
                panic!("{step:?} hit a bug");
            }
            if let Some(http_only) = self
                .health_failure
                .get()
                .filter(|_| step == WizardStepId::HealthCheck)
            {
                return Err(MigrateError::HealthCheckFailed {
                    http_only,
                    message: "sites got worse".into(),
                });
            }
            let failing_rollback =
                step == WizardStepId::RollbackProduction && self.fail_rollback.get();
            if self.fail_at.get() == Some(step) || failing_rollback {
                return Err(MigrateError::Other(format!("{step:?} broke")));
            }
            let live = ctx.authorization.is_some() && !self.dry_run_live.get();
            if step == WizardStepId::PromoteTree && live {
                self.renamed.set(true);
                let mut session = load_session(&_run.inputs.work_root).unwrap();
                session.promote_live_completed = true;
                crate::cutover_wizard::save_session(&mut session)?;
            }
            Ok(StepRunReport {
                step,
                summary: "ok".into(),
                dry_run: !live && (step.touches_production() || step.reads_production()),
                skipped: false,
                report_path: (step == WizardStepId::RollbackProduction).then(|| "displaced".into()),
                planned_commands: vec![],
            })
        }
        fn point_of_no_return_passed(&self, _run: &AutopilotRun) -> bool {
            self.renamed.get()
        }
        fn restart_production(&self, _run: &AutopilotRun) -> Result<String> {
            self.restarts.set(self.restarts.get() + 1);
            if self.fail_restart.get() {
                return Err(MigrateError::Other("service start failed".into()));
            }
            Ok("restarted".into())
        }
        fn health_after_rollback(&self, _run: &AutopilotRun) -> Result<String> {
            self.health_checks.set(self.health_checks.get() + 1);
            Ok("back to how it was".into())
        }
    }

    fn rolled_back(exec: &FakeExecutor) -> bool {
        exec.calls
            .borrow()
            .contains(&WizardStepId::RollbackProduction)
    }

    struct Fixture {
        root: PathBuf,
        auth: ProductionAuthorization,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    impl Fixture {
        fn work(&self) -> PathBuf {
            self.root.join("work")
        }
        fn run(&self) -> AutopilotRun {
            load_run(&self.work()).unwrap().unwrap()
        }
        fn cutover(&self) -> CutoverRun {
            self.run().cutover.unwrap()
        }
    }

    /// A run that finished preparation, plus a session to authorize.
    fn fixture(tag: &str) -> Fixture {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("xampp-toolbox-cutover-{tag}-{nanos}"));
        let work = root.join("work");
        let inputs = AutopilotInputs {
            work_root: work.clone(),
            production_root: root.join("xampp"),
            rollback_root: root.join("xampp-original"),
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
        };
        let session = start_session(
            work.clone(),
            inputs.production_root.clone(),
            "9.9.9".into(),
            inputs.rollback_root.clone(),
            false,
        )
        .unwrap();
        let mut run = AutopilotRun::new(inputs);
        run.state = RunState::ReadyForReview;
        save_run(&mut run).unwrap();
        Fixture {
            auth: ProductionAuthorization::granted_for_test(&session),
            root,
        }
    }

    fn statuses(c: &CutoverRun) -> Vec<TaskStatus> {
        c.tasks.iter().map(|r| r.status).collect()
    }

    #[test]
    fn rehearsal_runs_every_step_in_order_without_authorization() {
        let f = fixture("rehearsal");
        let exec = FakeExecutor::default();
        let outcome = start_cutover_with(&f.work(), None, None, false, true, &exec).unwrap();
        assert_eq!(outcome, CutoverOutcome::Rehearsed);
        let expected: Vec<WizardStepId> = CutoverTask::all_in_order()
            .iter()
            .map(|t| t.wizard_step())
            .collect();
        assert_eq!(*exec.calls.borrow(), expected);
        let c = f.cutover();
        assert!(c.rehearsal);
        assert_eq!(c.state, CutoverState::Completed);
        assert!(statuses(&c).iter().all(|s| *s == TaskStatus::Done));
    }

    #[test]
    fn live_run_completes_and_records_the_point_of_no_return() {
        let f = fixture("live");
        let exec = FakeExecutor::default();
        exec.promote_renames.set(true);
        let outcome =
            start_cutover_with(&f.work(), Some(f.auth.clone()), None, false, true, &exec).unwrap();
        assert_eq!(outcome, CutoverOutcome::Upgraded);
        let c = f.cutover();
        assert!(!c.rehearsal);
        assert_eq!(c.state, CutoverState::Completed);
        assert!(c.point_of_no_return_passed);
        assert_eq!(exec.restarts.get(), 0);
    }

    #[test]
    fn a_production_step_that_dry_runs_in_a_live_run_is_a_failure() {
        let f = fixture("dry-live");
        let exec = FakeExecutor::default();
        exec.dry_run_live.set(true);
        let err = start_cutover_with(&f.work(), Some(f.auth.clone()), None, false, true, &exec)
            .unwrap_err();
        assert!(err.to_string().contains("ran as a dry run"), "{err}");
        let c = f.cutover();
        assert_eq!(c.state, CutoverState::Failed);
        assert_eq!(
            c.record(CutoverTask::CaptureHealthBaseline).status,
            TaskStatus::Failed
        );
        assert_eq!(
            c.record(CutoverTask::StopProductionServices).status,
            TaskStatus::Pending
        );
        // Failure is before production services are stopped.
        assert_eq!(exec.restarts.get(), 0);
    }

    #[test]
    fn failure_before_stopping_leaves_the_services_alone() {
        let f = fixture("early");
        let exec = FakeExecutor::default();
        exec.fail_at.set(Some(WizardStepId::CaptureHealthBaseline));
        start_cutover_with(&f.work(), Some(f.auth.clone()), None, false, true, &exec).unwrap_err();
        assert_eq!(f.cutover().state, CutoverState::Failed);
        assert_eq!(exec.restarts.get(), 0);
        assert!(f.cutover().services_note.is_empty());
    }

    #[test]
    fn failure_after_stopping_but_before_the_swap_restarts_the_services() {
        let f = fixture("final-gate");
        let exec = FakeExecutor::default();
        // Promote's pre-rename checks fail: production untouched.
        exec.fail_at.set(Some(WizardStepId::PromoteTree));
        start_cutover_with(&f.work(), Some(f.auth.clone()), None, false, true, &exec).unwrap_err();
        let c = f.cutover();
        assert_eq!(c.state, CutoverState::Failed);
        assert!(!c.point_of_no_return_passed);
        assert_eq!(exec.restarts.get(), 1);
        assert_eq!(c.services_note, "restarted");
        // Nothing after the failed step ran.
        assert_eq!(
            c.record(CutoverTask::ValidateProduction).status,
            TaskStatus::Pending
        );
    }

    #[test]
    fn failure_after_the_swap_needs_a_rollback_and_never_restarts_the_old_services() {
        let f = fixture("after-swap");
        let exec = FakeExecutor::default();
        exec.promote_renames.set(true);
        exec.fail_at.set(Some(WizardStepId::ValidateProduction));
        start_cutover_with(&f.work(), Some(f.auth.clone()), None, false, true, &exec).unwrap_err();
        let c = f.cutover();
        assert_eq!(c.state, CutoverState::NeedsRollback);
        assert!(c.point_of_no_return_passed);
        assert_eq!(exec.restarts.get(), 0);
        // And a new live attempt is refused until it's rolled back.
        let again = start_cutover_with(
            &f.work(),
            Some(f.auth.clone()),
            None,
            false,
            true,
            &FakeExecutor::default(),
        )
        .unwrap_err();
        assert!(again.to_string().contains("roll back"), "{again}");
    }

    #[test]
    fn a_panic_inside_the_promote_after_its_rename_still_rolls_back() {
        let f = fixture("promote-panic");
        let exec = FakeExecutor::default();
        exec.promote_renames.set(true);
        exec.panic_at.set(Some(WizardStepId::PromoteTree));
        let err = start_cutover_with(&f.work(), Some(f.auth.clone()), None, true, true, &exec)
            .unwrap_err();
        assert!(err.to_string().contains("internal error"), "{err}");
        let c = f.cutover();
        assert!(c.point_of_no_return_passed);
        assert!(rolled_back(&exec));
        assert_eq!(c.state, CutoverState::RolledBack);
        assert_eq!(
            c.record(CutoverTask::PromoteTree).status,
            TaskStatus::Failed
        );
    }

    #[test]
    fn a_panic_after_the_swap_still_rolls_back() {
        let f = fixture("after-swap-panic");
        let exec = FakeExecutor::default();
        exec.promote_renames.set(true);
        exec.panic_at.set(Some(WizardStepId::ValidateProduction));
        start_cutover_with(&f.work(), Some(f.auth.clone()), None, true, true, &exec).unwrap_err();
        let c = f.cutover();
        assert!(rolled_back(&exec));
        assert_eq!(c.state, CutoverState::RolledBack);
        assert_eq!(exec.restarts.get(), 0);
    }

    #[test]
    fn a_panic_during_the_rollback_is_recorded_as_needing_a_rollback() {
        let f = fixture("rollback-panic");
        let exec = FakeExecutor::default();
        exec.promote_renames.set(true);
        exec.fail_at.set(Some(WizardStepId::ValidateProduction));
        exec.panic_rollback.set(true);
        let err = start_cutover_with(&f.work(), Some(f.auth.clone()), None, true, true, &exec)
            .unwrap_err();
        assert!(err.to_string().contains("internal error"), "{err}");
        let c = f.cutover();
        assert_eq!(c.state, CutoverState::NeedsRollback);
        assert_eq!(c.rollback.as_ref().unwrap().status, TaskStatus::Failed);
    }

    #[test]
    fn promote_failing_after_its_rename_counts_as_past_the_point_of_no_return() {
        let f = fixture("promote-half");
        let exec = FakeExecutor::default();
        exec.promote_renames.set(true);
        exec.fail_at.set(Some(WizardStepId::PromoteTree));
        start_cutover_with(&f.work(), Some(f.auth.clone()), None, false, true, &exec).unwrap_err();
        assert_eq!(f.cutover().state, CutoverState::NeedsRollback);
        assert_eq!(exec.restarts.get(), 0);
    }

    #[test]
    fn cancel_before_the_swap_stops_and_restarts_the_services() {
        let f = fixture("cancel-early");
        let exec = FakeExecutor::default();
        exec.cancel_at.set(Some(WizardStepId::ColdDbSnapshot));
        let ctrl = JobControl::new(None);
        *exec.cancel_flag.borrow_mut() = Some(ctrl.cancel_flag());
        let err = with_job(ctrl, || {
            start_cutover_with(&f.work(), Some(f.auth.clone()), None, false, true, &exec)
        })
        .unwrap_err();
        assert!(matches!(err, MigrateError::Cancelled), "{err}");
        let c = f.cutover();
        assert_eq!(c.state, CutoverState::Cancelled);
        assert_eq!(
            c.record(CutoverTask::PromoteTree).status,
            TaskStatus::Cancelled
        );
        assert_eq!(exec.restarts.get(), 1);
        assert!(!exec.calls.borrow().contains(&WizardStepId::PromoteTree));
    }

    #[test]
    fn cancel_during_htdocs_hashing_preserves_files_and_restarts_services() {
        for pass in [1, 2] {
            let f = fixture(&format!("cancel-hashing-{pass}"));
            let prod = f.run().inputs.production_root;
            let preview = f.work().join("preview/htdocs");
            std::fs::create_dir_all(prod.join("htdocs")).unwrap();
            std::fs::create_dir_all(&preview).unwrap();
            std::fs::write(prod.join("htdocs/site.txt"), "original").unwrap();
            std::fs::write(preview.join("site.txt"), "original").unwrap();
            let cancel = Arc::new(std::sync::OnceLock::<Arc<AtomicBool>>::new());
            let target = cancel.clone();
            let ctrl = JobControl::new(Some(Arc::new(move |message| {
                if message.starts_with(&format!("Checking site files, pass {pass} of 2")) {
                    target.get().unwrap().store(true, Ordering::SeqCst);
                }
            })));
            // The progress callback cancels the actual inventory worker.
            cancel.set(ctrl.cancel_flag()).unwrap();
            let exec = FakeExecutor::default();
            exec.hash_before_promote.set(true);
            let err = with_job(ctrl, || {
                start_cutover_with(&f.work(), Some(f.auth.clone()), None, false, true, &exec)
            });
            assert!(matches!(err, Err(MigrateError::Cancelled)), "{err:?}");
            assert_eq!(f.cutover().state, CutoverState::Cancelled);
            assert_eq!(exec.restarts.get(), 1);
            assert!(!exec.renamed.get());
            assert_eq!(
                std::fs::read_to_string(prod.join("htdocs/site.txt")).unwrap(),
                "original"
            );
            assert!(!f.run().inputs.rollback_root.exists());
        }
    }

    #[test]
    fn cancel_after_the_swap_is_ignored_and_the_upgrade_finishes() {
        let f = fixture("cancel-late");
        let exec = FakeExecutor::default();
        exec.promote_renames.set(true);
        exec.cancel_at.set(Some(WizardStepId::ValidateProduction));
        let ctrl = JobControl::new(None);
        *exec.cancel_flag.borrow_mut() = Some(ctrl.cancel_flag());
        with_job(ctrl, || {
            start_cutover_with(&f.work(), Some(f.auth.clone()), None, false, true, &exec)
        })
        .unwrap();
        assert_eq!(f.cutover().state, CutoverState::Completed);
        assert_eq!(exec.restarts.get(), 0);
    }

    #[test]
    fn needs_finished_preparation() {
        let f = fixture("not-ready");
        let mut run = f.run();
        run.state = RunState::Failed;
        save_run(&mut run).unwrap();
        let err = start_cutover_with(&f.work(), None, None, false, true, &FakeExecutor::default())
            .unwrap_err();
        assert!(
            err.to_string().contains("preparation hasn't finished"),
            "{err}"
        );
    }

    #[test]
    fn a_rehearsal_or_an_early_failure_doesnt_block_the_real_thing() {
        let f = fixture("retry");
        start_cutover_with(&f.work(), None, None, false, true, &FakeExecutor::default()).unwrap();
        let failing = FakeExecutor::default();
        failing.fail_at.set(Some(WizardStepId::ColdDbSnapshot));
        start_cutover_with(&f.work(), Some(f.auth.clone()), None, false, true, &failing)
            .unwrap_err();
        start_cutover_with(
            &f.work(),
            Some(f.auth.clone()),
            None,
            false,
            true,
            &FakeExecutor::default(),
        )
        .unwrap();
        assert_eq!(f.cutover().state, CutoverState::Completed);
        let done = start_cutover_with(
            &f.work(),
            Some(f.auth.clone()),
            None,
            false,
            true,
            &FakeExecutor::default(),
        )
        .unwrap_err();
        assert!(done.to_string().contains("already been done"), "{done}");
    }

    #[test]
    fn the_authorization_is_never_written_to_the_run_file() {
        let f = fixture("no-auth-on-disk");
        start_cutover_with(
            &f.work(),
            Some(f.auth.clone()),
            None,
            false,
            true,
            &FakeExecutor::default(),
        )
        .unwrap();
        let raw = std::fs::read_to_string(crate::autopilot::run_path(&f.work())).unwrap();
        assert!(!raw.contains("granted_at"), "{raw}");
        assert!(!raw.contains("authorization"), "{raw}");
    }

    #[test]
    fn a_cutover_left_running_by_a_crash_loads_as_interrupted() {
        let f = fixture("crash");
        let mut run = f.run();
        let mut c = CutoverRun::new(false, false, true);
        c.record_mut(CutoverTask::PromoteTree).status = TaskStatus::Running;
        run.cutover = Some(c);
        save_run(&mut run).unwrap();
        let c = f.cutover();
        assert_eq!(c.state, CutoverState::Interrupted);
        assert_eq!(
            c.record(CutoverTask::PromoteTree).status,
            TaskStatus::Failed
        );
        let err = start_cutover_with(
            &f.work(),
            Some(f.auth.clone()),
            None,
            false,
            true,
            &FakeExecutor::default(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("roll back"), "{err}");
    }

    #[test]
    fn auto_rollback_puts_the_old_install_back_after_a_failed_swap() {
        let f = fixture("auto-rollback");
        let exec = FakeExecutor::default();
        exec.promote_renames.set(true);
        exec.fail_at.set(Some(WizardStepId::ValidateProduction));
        let err = start_cutover_with(&f.work(), Some(f.auth.clone()), None, true, true, &exec)
            .unwrap_err();
        // The upgrade's own error is what's reported.
        assert!(
            err.to_string().contains("ValidateProduction broke"),
            "{err}"
        );
        assert!(rolled_back(&exec));
        let c = f.cutover();
        assert_eq!(c.state, CutoverState::RolledBack);
        let rb = c.rollback.unwrap();
        assert!(rb.automatic);
        assert_eq!(rb.status, TaskStatus::Done);
        assert_eq!(rb.health, "back to how it was");
        assert_eq!(
            rb.displaced.as_deref(),
            Some(std::path::Path::new("displaced"))
        );
        assert_eq!(exec.restarts.get(), 0);
    }

    #[test]
    fn health_check_regressions_count_as_a_failed_swap_and_roll_back() {
        let f = fixture("health-rollback");
        let exec = FakeExecutor::default();
        exec.promote_renames.set(true);
        exec.fail_at.set(Some(WizardStepId::HealthCheck));
        start_cutover_with(&f.work(), Some(f.auth.clone()), None, true, true, &exec).unwrap_err();
        assert_eq!(f.cutover().state, CutoverState::RolledBack);
    }

    #[test]
    fn only_site_check_failures_can_skip_the_automatic_rollback() {
        for (http_only, rolled) in [(true, false), (false, true)] {
            let f = fixture(if http_only {
                "http-only-kept"
            } else {
                "db-failure-rolled"
            });
            let exec = FakeExecutor::default();
            exec.promote_renames.set(true);
            exec.health_failure.set(Some(http_only));
            start_cutover_with(&f.work(), Some(f.auth.clone()), None, true, false, &exec)
                .unwrap_err();
            assert_eq!(rolled_back(&exec), rolled, "http_only = {http_only}");
            let expected = if rolled {
                CutoverState::RolledBack
            } else {
                CutoverState::SiteRegressions
            };
            assert_eq!(f.cutover().state, expected);
        }
    }

    #[test]
    fn site_check_failures_without_auto_rollback_can_be_kept_and_finalized() {
        let f = fixture("keep-despite-sites");
        let exec = FakeExecutor::default();
        exec.promote_renames.set(true);
        exec.health_failure.set(Some(true));
        start_cutover_with(&f.work(), Some(f.auth.clone()), None, false, true, &exec).unwrap_err();
        assert_eq!(f.cutover().state, CutoverState::SiteRegressions);
        assert!(!rolled_back(&exec));
        assert!(
            finalize_with(&f.work(), false, None).is_err(),
            "not finalizable before it's kept"
        );
        let again = start_cutover_with(&f.work(), Some(f.auth.clone()), None, false, true, &exec)
            .unwrap_err();
        assert!(again.to_string().contains("keep it or put"), "{again}");

        accept_site_regressions_with(&f.work(), &exec).unwrap();
        assert_eq!(exec.calls.borrow().last(), Some(&WizardStepId::Complete));
        let c = f.cutover();
        assert_eq!(c.state, CutoverState::Completed);
        assert!(c.site_regressions_accepted_at.is_some());
        assert_eq!(
            c.record(CutoverTask::HealthCheck).status,
            TaskStatus::Failed
        );
        assert_eq!(c.record(CutoverTask::Complete).status, TaskStatus::Done);
        assert!(accept_site_regressions_with(&f.work(), &exec).is_err());
        finalize_with(&f.work(), false, None).unwrap();
    }

    /// What the wizard's RollbackProduction leaves behind once it finished.
    fn record_wizard_rollback(f: &Fixture) {
        let mut session = load_session(&f.work()).unwrap();
        session.promote_live_completed = false;
        crate::cutover_wizard::save_session(&mut session).unwrap();
        let journal = serde_json::json!({
            "schema_version": 1, "session": session, "displaced": f.root.join("xampp-displaced-promoted-1"),
            "original_directory_id": "fixture", "restored": true, "services_restarted": true,
        });
        std::fs::create_dir_all(f.work().join("cutover-wizard")).unwrap();
        std::fs::write(
            f.work().join("cutover-wizard/rollback-recovery.json"),
            serde_json::to_vec(&journal).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn a_rollback_done_in_advanced_mode_closes_the_automatic_run() {
        let f = fixture("advanced-rollback");
        let exec = FakeExecutor::default();
        exec.promote_renames.set(true);
        exec.health_failure.set(Some(true));
        start_cutover_with(&f.work(), Some(f.auth.clone()), None, false, true, &exec).unwrap_err();
        assert_eq!(f.cutover().state, CutoverState::SiteRegressions);
        assert!(crate::component_swap::open_full_upgrade(&f.work())
            .unwrap()
            .is_some());
        // The operator rolls back in the cutover wizard instead.
        record_wizard_rollback(&f);
        exec.renamed.set(false);
        assert_eq!(f.cutover().state, CutoverState::RolledBack);
        assert!(
            crate::component_swap::open_full_upgrade(&f.work())
                .unwrap()
                .is_none(),
            "nothing stays blocked"
        );
        assert!(
            accept_site_regressions_with(&f.work(), &exec).is_err(),
            "nothing to keep"
        );
        assert!(
            finalize_with(&f.work(), false, None).is_err(),
            "nothing to finalize"
        );
        // The same applies to an upgrade recorded as completed.
        let mut run = f.run();
        run.cutover.as_mut().unwrap().state = CutoverState::Completed;
        save_run(&mut run).unwrap();
        assert_eq!(f.cutover().state, CutoverState::RolledBack);
    }

    #[test]
    fn keeping_site_regressions_needs_the_new_version_still_in_place() {
        let f = fixture("keep-after-put-back");
        let exec = FakeExecutor::default();
        exec.promote_renames.set(true);
        exec.health_failure.set(Some(true));
        start_cutover_with(&f.work(), Some(f.auth.clone()), None, false, true, &exec).unwrap_err();
        exec.renamed.set(false);
        let refused = accept_site_regressions_with(&f.work(), &exec)
            .unwrap_err()
            .to_string();
        assert!(refused.contains("isn't in place"), "{refused}");
        assert_eq!(f.cutover().state, CutoverState::SiteRegressions);
    }

    #[test]
    fn a_completed_unfinalized_upgrade_can_still_be_rolled_back() {
        let f = fixture("roll-back-completed");
        let exec = FakeExecutor::default();
        exec.promote_renames.set(true);
        start_cutover_with(&f.work(), Some(f.auth.clone()), None, true, true, &exec).unwrap();
        assert_eq!(f.cutover().state, CutoverState::Completed);
        assert_eq!(
            recover_with(&f.work(), f.auth.clone(), &exec).unwrap(),
            RecoverOutcome::RolledBack
        );
        assert!(rolled_back(&exec));
    }

    #[test]
    fn site_check_failures_can_still_be_rolled_back() {
        let f = fixture("roll-back-after-sites");
        let exec = FakeExecutor::default();
        exec.promote_renames.set(true);
        exec.health_failure.set(Some(true));
        start_cutover_with(&f.work(), Some(f.auth.clone()), None, true, false, &exec).unwrap_err();
        assert_eq!(f.cutover().state, CutoverState::SiteRegressions);
        assert_eq!(
            recover_with(&f.work(), f.auth.clone(), &exec).unwrap(),
            RecoverOutcome::RolledBack
        );
        assert_eq!(f.cutover().state, CutoverState::RolledBack);
    }

    #[test]
    fn auto_rollback_never_runs_before_the_swap_or_in_a_rehearsal() {
        let f = fixture("no-early-rollback");
        let exec = FakeExecutor::default();
        exec.fail_at.set(Some(WizardStepId::ColdDbSnapshot));
        start_cutover_with(&f.work(), Some(f.auth.clone()), None, true, true, &exec).unwrap_err();
        assert!(!rolled_back(&exec));
        assert_eq!(f.cutover().state, CutoverState::Failed);

        let rehearsal = FakeExecutor::default();
        rehearsal
            .fail_at
            .set(Some(WizardStepId::ValidateProduction));
        start_cutover_with(&f.work(), None, None, true, true, &rehearsal).unwrap_err();
        assert!(!rolled_back(&rehearsal));
        assert!(!f.cutover().auto_rollback);
    }

    #[test]
    fn a_failed_auto_rollback_leaves_the_run_needing_one() {
        let f = fixture("auto-rollback-fails");
        let exec = FakeExecutor::default();
        exec.promote_renames.set(true);
        exec.fail_at
            .set(Some(WizardStepId::StartProductionServices));
        exec.fail_rollback.set(true);
        let err = start_cutover_with(&f.work(), Some(f.auth.clone()), None, true, true, &exec)
            .unwrap_err();
        assert!(
            err.to_string().contains("StartProductionServices broke"),
            "{err}"
        );
        let c = f.cutover();
        assert_eq!(c.state, CutoverState::NeedsRollback);
        let rb = c.rollback.unwrap();
        assert!(rb.automatic);
        assert_eq!(rb.status, TaskStatus::Failed);
        assert!(
            rb.message.contains("RollbackProduction broke"),
            "{}",
            rb.message
        );
    }

    #[test]
    fn a_failed_manual_rollback_can_be_tried_again() {
        let f = fixture("manual-rollback-fails");
        let first = FakeExecutor::default();
        first.promote_renames.set(true);
        first
            .fail_at
            .set(Some(WizardStepId::StartProductionServices));
        start_cutover_with(&f.work(), Some(f.auth.clone()), None, false, true, &first).unwrap_err();
        assert_eq!(f.cutover().state, CutoverState::NeedsRollback);

        let failing = FakeExecutor::default();
        failing.renamed.set(true);
        failing.fail_rollback.set(true);
        recover_with(&f.work(), f.auth.clone(), &failing).unwrap_err();
        let c = f.cutover();
        assert_eq!(c.state, CutoverState::NeedsRollback);
        assert!(!c.rollback.unwrap().automatic);

        let working = FakeExecutor::default();
        working.renamed.set(true);
        assert_eq!(
            recover_with(&f.work(), f.auth.clone(), &working).unwrap(),
            RecoverOutcome::RolledBack
        );
        assert_eq!(f.cutover().state, CutoverState::RolledBack);
    }

    #[test]
    fn recover_rolls_back_when_production_was_swapped() {
        let f = fixture("recover-rollback");
        let first = FakeExecutor::default();
        first.promote_renames.set(true);
        first.fail_at.set(Some(WizardStepId::ValidateProduction));
        start_cutover_with(&f.work(), Some(f.auth.clone()), None, false, true, &first).unwrap_err();

        let exec = FakeExecutor::default();
        exec.renamed.set(true);
        assert_eq!(
            recover_with(&f.work(), f.auth.clone(), &exec).unwrap(),
            RecoverOutcome::RolledBack
        );
        assert_eq!(f.cutover().state, CutoverState::RolledBack);
        assert!(!f.cutover().rollback.unwrap().automatic);
        // And then a fresh attempt is allowed.
        start_cutover_with(
            &f.work(),
            Some(f.auth.clone()),
            None,
            true,
            true,
            &FakeExecutor::default(),
        )
        .unwrap();
    }

    #[test]
    fn recover_after_a_crash_before_the_swap_only_restarts_the_services() {
        let f = fixture("recover-restart");
        let mut run = f.run();
        let mut c = CutoverRun::new(false, true, true);
        c.record_mut(CutoverTask::ColdDbSnapshot).status = TaskStatus::Running;
        run.cutover = Some(c);
        save_run(&mut run).unwrap();
        assert_eq!(f.cutover().state, CutoverState::Interrupted);

        let exec = FakeExecutor::default();
        assert_eq!(
            recover_with(&f.work(), f.auth.clone(), &exec).unwrap(),
            RecoverOutcome::Restarted
        );
        assert!(!rolled_back(&exec));
        assert_eq!(exec.restarts.get(), 1);
        let c = f.cutover();
        assert_eq!(c.state, CutoverState::Failed);
        assert_eq!(c.services_note, "restarted");

        // The Upgrade button saves its preferences first; that must not
        // refuse the retry (it did after a power loss on the VM, 1.0.9).
        set_upgrade_preferences(&f.work(), vec!["http://127.0.0.1/app/".into()], false).unwrap();
        assert_eq!(f.run().inputs.extra_health_urls, ["http://127.0.0.1/app/"]);
        start_cutover_with(
            &f.work(),
            Some(f.auth.clone()),
            None,
            true,
            true,
            &FakeExecutor::default(),
        )
        .unwrap();
        // Once done, they can't change any more.
        let err = set_upgrade_preferences(&f.work(), Vec::new(), true).unwrap_err();
        assert!(err.to_string().contains("already been done"), "{err}");
    }

    #[test]
    fn recover_is_refused_when_nothing_stopped_part_way() {
        let f = fixture("recover-nothing");
        start_cutover_with(
            &f.work(),
            Some(f.auth.clone()),
            None,
            true,
            true,
            &FakeExecutor::default(),
        )
        .unwrap();
        let err = recover_with(&f.work(), f.auth.clone(), &FakeExecutor::default()).unwrap_err();
        assert!(
            err.to_string().contains("nothing") || err.to_string().contains("no stopped"),
            "{err}"
        );
    }

    fn fake_xampp(dir: &Path) {
        for sub in ["apache", "mysql", "php", "htdocs"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
    }

    #[test]
    fn finalize_marks_a_finished_upgrade_and_keeps_the_old_install_by_default() {
        let f = fixture("finalize-keep");
        let old = f.run().inputs.rollback_root;
        start_cutover_with(
            &f.work(),
            Some(f.auth.clone()),
            None,
            true,
            true,
            &FakeExecutor::default(),
        )
        .unwrap();
        fake_xampp(&old);
        finalize_with(&f.work(), false, None).unwrap();
        let c = f.cutover();
        assert!(c.finalized_at.is_some());
        assert!(!c.old_install_deleted);
        assert!(old.is_dir());
    }

    #[test]
    fn finalize_can_delete_the_old_install_but_only_if_it_looks_like_xampp() {
        let f = fixture("finalize-delete");
        let old = f.run().inputs.rollback_root;
        start_cutover_with(
            &f.work(),
            Some(f.auth.clone()),
            None,
            true,
            true,
            &FakeExecutor::default(),
        )
        .unwrap();
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("precious.txt"), "not xampp").unwrap();
        let prod = f
            .run()
            .inputs
            .production_root
            .to_string_lossy()
            .into_owned();
        let err = finalize_with(&f.work(), true, Some(&prod)).unwrap_err();
        assert!(
            err.to_string()
                .contains("doesn't look like an XAMPP install"),
            "{err}"
        );
        assert!(old.join("precious.txt").is_file());

        let err = finalize_with(&f.work(), true, None).unwrap_err();
        assert!(
            err.to_string().contains("type the production XAMPP folder"),
            "{err}"
        );
        let err = finalize_with(&f.work(), true, Some("D:\\wrong")).unwrap_err();
        assert!(err.to_string().contains("doesn't match"), "{err}");

        fake_xampp(&old);
        finalize_with(&f.work(), true, Some(&prod)).unwrap();
        assert!(!old.exists());
        assert!(f.cutover().old_install_deleted);
        assert!(
            crate::component_swap::leftover_dirs(old.parent().unwrap()).is_empty(),
            "the set-aside copy was deleted"
        );
    }

    #[test]
    fn deleting_the_old_install_refuses_while_it_holds_a_kept_component_copy() {
        let f = fixture("finalize-retained");
        let old = f.run().inputs.rollback_root;
        start_cutover_with(
            &f.work(),
            Some(f.auth.clone()),
            None,
            true,
            true,
            &FakeExecutor::default(),
        )
        .unwrap();
        fake_xampp(&old);
        let kept = old.join("mysql-previous-10.4.32-ab12");
        std::fs::create_dir_all(kept.join("data")).unwrap();
        let notice = finalize_notice(&f.work()).unwrap();
        assert_eq!(notice.retained.len(), 1, "{notice:?}");
        let prod = f
            .run()
            .inputs
            .production_root
            .to_string_lossy()
            .into_owned();
        let err = finalize_with(&f.work(), true, Some(&prod)).unwrap_err();
        assert!(
            err.to_string().contains("mysql-previous-10.4.32-ab12"),
            "{err}"
        );
        assert!(kept.is_dir());
        assert!(f.cutover().finalized_at.is_none(), "nothing was finalized");

        std::fs::remove_dir_all(&kept).unwrap();
        finalize_with(&f.work(), true, Some(&prod)).unwrap();
        assert!(!old.exists());
    }

    #[test]
    fn finalize_needs_a_finished_live_upgrade() {
        let f = fixture("finalize-early");
        let err = finalize_with(&f.work(), false, None).unwrap_err();
        assert!(err.to_string().contains("only a finished upgrade"), "{err}");
        start_cutover_with(&f.work(), None, None, false, true, &FakeExecutor::default()).unwrap();
        assert!(
            finalize_with(&f.work(), false, None).is_err(),
            "a rehearsal isn't an upgrade"
        );
    }

    #[cfg(windows)]
    #[test]
    fn persistence_failures_never_prevent_service_restart_or_rollback() {
        for (step, fail_step, rollback) in [
            (WizardStepId::StopProductionServices, false, false),
            (WizardStepId::ColdDbSnapshot, true, false),
            (WizardStepId::ValidateProduction, false, true),
        ] {
            let f = fixture("unwritable-run");
            let exec = FakeExecutor::default();
            exec.fail_persist_at.set(Some(step));
            if fail_step {
                exec.fail_at.set(Some(step));
            }
            let error =
                start_cutover_with(&f.work(), Some(f.auth.clone()), None, true, true, &exec)
                    .unwrap_err();
            assert!(
                error.to_string().contains("save recovery status"),
                "{error}"
            );
            assert_eq!(rolled_back(&exec), rollback, "{step:?}");
            assert_eq!(exec.restarts.get(), u32::from(!rollback), "{step:?}");
            exec.persistence_lock.borrow_mut().take();
            assert_eq!(
                f.cutover().state,
                CutoverState::Interrupted,
                "last durable state stays recoverable"
            );
        }
    }

    #[test]
    fn failed_restart_stays_recoverable_until_a_successful_retry() {
        let f = fixture("restart-retry");
        let exec = FakeExecutor::default();
        exec.fail_at.set(Some(WizardStepId::ColdDbSnapshot));
        exec.fail_restart.set(true);
        let error = start_cutover_with(&f.work(), Some(f.auth.clone()), None, true, true, &exec)
            .unwrap_err();
        assert!(error.to_string().contains("service start failed"));
        assert_eq!(f.cutover().state, CutoverState::Interrupted);
        assert!(recover_with(&f.work(), f.auth.clone(), &exec)
            .unwrap_err()
            .to_string()
            .contains("service start failed"));
        assert_eq!(f.cutover().state, CutoverState::Interrupted);
        exec.fail_restart.set(false);
        assert_eq!(
            recover_with(&f.work(), f.auth.clone(), &exec).unwrap(),
            RecoverOutcome::Restarted
        );
        assert_eq!(f.cutover().state, CutoverState::Failed);
    }

    /// Pass 30 M1: an earlier attempt's rollback journal stays for the rest of
    /// the session. A second attempt that stopped production and then couldn't
    /// restart it must not be relabelled "rolled back and running" because of
    /// it: it stays Interrupted, and Recover starts the services again.
    #[test]
    fn an_earlier_rollback_does_not_hide_a_later_attempt_that_left_production_stopped() {
        let f = fixture("second-attempt-stopped");
        let exec = FakeExecutor::default();
        exec.promote_renames.set(true);
        exec.health_failure.set(Some(true));
        start_cutover_with(&f.work(), Some(f.auth.clone()), None, false, true, &exec).unwrap_err();
        record_wizard_rollback(&f);
        exec.renamed.set(false);
        assert_eq!(f.cutover().state, CutoverState::RolledBack);

        // Attempt 2 starts later, stops production, fails before the rename,
        // and the restart fails too.
        std::thread::sleep(std::time::Duration::from_millis(20));
        exec.promote_renames.set(false);
        exec.health_failure.set(None);
        exec.fail_at.set(Some(WizardStepId::ColdDbSnapshot));
        exec.fail_restart.set(true);
        let restarts = exec.restarts.get();
        start_cutover_with(&f.work(), Some(f.auth.clone()), None, true, true, &exec).unwrap_err();
        assert_eq!(
            f.cutover().state,
            CutoverState::Interrupted,
            "attempt 1's rollback says nothing about attempt 2"
        );

        exec.fail_restart.set(false);
        assert_eq!(
            recover_with(&f.work(), f.auth.clone(), &exec).unwrap(),
            RecoverOutcome::Restarted
        );
        assert!(
            exec.restarts.get() > restarts + 1,
            "Recover started the services"
        );
        assert_eq!(f.cutover().state, CutoverState::Failed);
    }

    #[test]
    fn finalization_requires_matching_session_and_repairs_legacy_acceptance_gap() {
        let f = fixture("finalize-session");
        start_cutover_with(
            &f.work(),
            Some(f.auth.clone()),
            None,
            true,
            true,
            &FakeExecutor::default(),
        )
        .unwrap();
        let mut session = load_session(&f.work()).unwrap();
        let production = session.production_root.clone();
        session.production_root = f.root.join("other-install");
        crate::cutover_wizard::save_session(&mut session).unwrap();
        assert!(finalize_with(&f.work(), false, None).is_err());
        assert!(f.cutover().finalized_at.is_none());
        session.production_root = production;
        crate::cutover_wizard::save_session(&mut session).unwrap();
        let mut run = f.run();
        run.cutover.as_mut().unwrap().finalized_at = Some(Utc::now());
        save_run(&mut run).unwrap();
        assert!(crate::component_swap::ensure_no_full_upgrade_open(&f.work()).is_err());
        finalize_with(&f.work(), false, None).unwrap();
        assert!(load_session(&f.work()).unwrap().accepted_at.is_some());
        assert!(crate::component_swap::ensure_no_full_upgrade_open(&f.work()).is_ok());
        std::fs::remove_file(crate::cutover_wizard::session_path(&f.work())).unwrap();
        let previous =
            crate::cutover_wizard::session_path(&f.work()).with_extension("json.previous");
        if previous.exists() {
            std::fs::remove_file(previous).unwrap();
        }
        assert!(finalize_with(&f.work(), false, None).is_err());
        assert!(crate::component_swap::ensure_no_full_upgrade_open(&f.work()).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn acceptance_is_durable_before_finalization_unlocks_components() {
        use std::os::windows::fs::OpenOptionsExt;
        let f = fixture("acceptance-order");
        start_cutover_with(
            &f.work(),
            Some(f.auth.clone()),
            None,
            true,
            true,
            &FakeExecutor::default(),
        )
        .unwrap();
        let session_lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(crate::cutover_wizard::session_path(&f.work()))
            .unwrap();
        assert!(finalize_with(&f.work(), false, None).is_err());
        assert!(f.cutover().finalized_at.is_none());
        assert!(crate::component_swap::ensure_no_full_upgrade_open(&f.work()).is_err());
        drop(session_lock);
        let run_lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(crate::autopilot::run_path(&f.work()))
            .unwrap();
        assert!(finalize_with(&f.work(), false, None).is_err());
        assert!(load_session(&f.work()).unwrap().accepted_at.is_some());
        assert!(crate::component_swap::ensure_no_full_upgrade_open(&f.work()).is_err());
        drop(run_lock);
        finalize_with(&f.work(), false, None).unwrap();
        assert!(crate::component_swap::ensure_no_full_upgrade_open(&f.work()).is_ok());
    }

    #[cfg(windows)]
    #[test]
    fn recovering_an_accepted_upgrade_is_refused_without_wedging_the_run() {
        use std::os::windows::fs::OpenOptionsExt;
        let f = fixture("accepted-recover");
        start_cutover_with(
            &f.work(),
            Some(f.auth.clone()),
            None,
            true,
            true,
            &FakeExecutor::default(),
        )
        .unwrap();
        // Finalize accepts the session, then fails to save the run.
        let run_lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(crate::autopilot::run_path(&f.work()))
            .unwrap();
        assert!(finalize_with(&f.work(), false, None).is_err());
        drop(run_lock);
        assert!(load_session(&f.work()).unwrap().accepted_at.is_some());
        let error = recover_with(&f.work(), f.auth.clone(), &FakeExecutor::default())
            .unwrap_err()
            .to_string();
        assert!(error.contains("already accepted"), "{error}");
        assert_eq!(f.cutover().state, CutoverState::Completed);
        // A run an older build left at "needs rollback" is healed too.
        let mut run = existing_run(&f.work()).unwrap();
        run.cutover.as_mut().unwrap().state = CutoverState::NeedsRollback;
        save_run(&mut run).unwrap();
        assert!(recover_with(&f.work(), f.auth.clone(), &FakeExecutor::default()).is_err());
        assert_eq!(f.cutover().state, CutoverState::Completed);
        finalize_with(&f.work(), false, None).unwrap();
    }
}
