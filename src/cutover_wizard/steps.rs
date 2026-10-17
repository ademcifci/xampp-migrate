use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use crate::cutover::{
    build_plan, run_backup_services, run_gates_scoped, CutoverOptions, GateScope, DECISION_NO_GO,
};
use crate::rehearse::CheckStatus;
use crate::cutover_wizard::assembly::{apply_htdocs_overlay, load_profile};
use crate::cutover_wizard::lock::acquire_session_lock;
use crate::cutover_wizard::safety::{
    production_reads_allowed, production_writes_allowed, reads_blocked_error,
    writes_blocked_error, ProductionAuthorization,
};
use crate::cutover_wizard::session::{
    last_completed_at, CutoverWizardSession, StepOutcome, WizardStepId, record_step, save_session,
    step_completed,
};
use crate::elevation::require_elevated;
use crate::error::{MigrateError, Result};
use crate::jobs::{robocopy_mirror, robocopy_mirror_preserving_acls, robocopy_xampp_files, RobocopyResult};
use crate::production_config::{
    ensure_production_configs, production_root_config_problems, write_production_configs,
};
use crate::services::wait_for_service_state;
use crate::stage::staged_xampp_root;
use crate::test_db::stop_test_database;

/// How long to wait for `sc.exe stop`/`start` to actually take effect before
/// treating it as failed. `sc.exe`'s own exit code only reflects whether the
/// request was accepted, not whether the service got there.
const STOP_SERVICE_TIMEOUT: Duration = Duration::from_secs(30);
const START_SERVICE_TIMEOUT: Duration = Duration::from_secs(45);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StepRunReport {
    pub step: WizardStepId,
    pub summary: String,
    pub dry_run: bool,
    pub skipped: bool,
    pub report_path: Option<PathBuf>,
    pub planned_commands: Vec<String>,
}

pub struct WizardContext {
    /// Settings/CLI flag; only takes effect together with the env var.
    pub allow_production_writes: bool,
    pub allow_production_reads: bool,
    /// In-app opt-in (GUI). Grants writes and reads, but only for the
    /// session it was created for.
    pub authorization: Option<ProductionAuthorization>,
}

impl WizardContext {
    /// (writes allowed, reads allowed) for this session, after applying
    /// both opt-in paths.
    pub fn resolve_access(&self, session: &CutoverWizardSession) -> (bool, bool) {
        let authorized = self
            .authorization
            .as_ref()
            .is_some_and(|a| a.covers(session));
        (
            authorized || production_writes_allowed(self.allow_production_writes),
            authorized || production_reads_allowed(self.allow_production_reads),
        )
    }
}

fn services_for_step(root: &std::path::Path, live: bool) -> Result<(String, String)> {
    if live { crate::services::resolve_production_services(root) }
    else { Ok(("Apache2.4 (preview)".into(), "mysql (preview)".into())) }
}

fn require_writes(writes_ok: bool, action: &str) -> Result<()> {
    if writes_ok {
        Ok(())
    } else {
        Err(writes_blocked_error(action))
    }
}

fn require_reads(reads_ok: bool, action: &str) -> Result<()> {
    if reads_ok {
        Ok(())
    } else {
        Err(reads_blocked_error(action))
    }
}

fn cutover_opts(session: &CutoverWizardSession) -> CutoverOptions {
    CutoverOptions {
        work_root: session.work_root.clone(),
        production_root: session.production_root.clone(),
        staged_version: session.staged_version.clone(),
        rollback_root: session.rollback_root.clone(),
    }
}

/// Wizard step dispatch without acquiring the session lock. Only for the
/// automatic upgrade, which already holds `autopilot-run.lock`.
pub(crate) fn run_step_locked(
    session: &mut CutoverWizardSession,
    step: WizardStepId,
    ctx: &WizardContext,
) -> Result<StepRunReport> {
    let (writes_ok, reads_ok) = ctx.resolve_access(session);
    let result: Result<StepRunReport> = match step {
        WizardStepId::Initialize => run_initialize(session, writes_ok),
        WizardStepId::RunGates => run_gates_step(session),
        WizardStepId::WriteCutoverPlan => run_plan_step(session),
        WizardStepId::BackupServices => run_backup_services_step(session),
        WizardStepId::ColdDbSnapshot => run_cold_db_snapshot(session, !reads_ok, reads_ok),
        WizardStepId::StopTestStack => run_stop_test_stack(session),
        WizardStepId::AssemblyPreview => run_assembly_preview(session),
        WizardStepId::ReviewConfigDifferences => run_review_config_differences(session),
        WizardStepId::CaptureHealthBaseline => run_capture_health_baseline(session),
        WizardStepId::HealthCheck => run_health_check(session),
        WizardStepId::StopProductionServices => {
            let (apache, mysql) =
                services_for_step(&session.production_root, writes_ok)?;
            run_stop_production(
                !writes_ok,
                writes_ok,
                &session.work_root,
                &session.production_root,
                &[apache.as_str(), mysql.as_str()],
            )
        }
        WizardStepId::PromoteTree => run_promote_tree(session, !writes_ok, writes_ok),
        WizardStepId::ValidateProduction => run_validate_production(session, !reads_ok, reads_ok),
        WizardStepId::StartProductionServices => {
            let (apache, mysql) =
                services_for_step(&session.production_root, writes_ok)?;
            run_start_production(session, !writes_ok, writes_ok, &[mysql.as_str(), apache.as_str()])
        }
        // Never interrupt a rollback: a half-restored production is the
        // worst state this tool can leave behind.
        WizardStepId::RollbackProduction => crate::jobs::uncancellable(|| {
            run_rollback_production(session, !writes_ok, writes_ok)
        }),
        WizardStepId::Complete => run_complete(session),
    };
    let report = match result {
        Ok(report) => report,
        Err(e) => {
            // Best-effort: a failure to persist this record must not mask
            // the original error, and a failed step must not advance
            // current_step past itself (see record_step) so it can be
            // retried instead of silently looking like it never ran.
            let _ = record_step(session, step, StepOutcome::Failed, e.to_string(), None);
            return Err(e);
        }
    };
    let outcome = if report.skipped {
        StepOutcome::Skipped
    } else if report.dry_run && (step.touches_production() || step.reads_production_files()) {
        StepOutcome::DryRun
    } else {
        StepOutcome::Completed
    };
    record_step(
        session,
        step,
        outcome,
        report.summary.clone(),
        report.report_path.clone(),
    )?;
    Ok(report)
}

pub fn run_step(
    session: &mut CutoverWizardSession,
    step: WizardStepId,
    ctx: &WizardContext,
) -> Result<StepRunReport> {
    crate::work_root_guard::assert_wizard_step_may_start(&session.work_root)?;
    crate::safety_io::separate(&session.production_root, &session.work_root)?;
    let _production = crate::safety_io::operation_lock(&session.production_root)?;
    // Held for the whole step, not just the final save_session() write: two
    // CLI/GUI processes running *different* steps concurrently against the
    // same session is exactly the interleaving this guards against, not
    // just two writes landing at the same instant.
    let _lock = acquire_session_lock(&session.work_root)?;
    if let Some(current) = crate::cutover_wizard::session::load_session(&session.work_root) {
        if current.created_at != session.created_at || current.updated_at != session.updated_at {
            return Err(MigrateError::GateBlocked("session changed while waiting; reload it before running a step".into()));
        }
    }
    run_step_locked(session, step, ctx)
}

fn run_initialize(session: &mut CutoverWizardSession, writes_ok: bool) -> Result<StepRunReport> {
    session.production_writes_enabled = writes_ok;
    session.updated_at = Utc::now();
    save_session(session)?;
    let mode = if session.production_writes_enabled {
        "production writes ENABLED"
    } else {
        "safe mode: production XAMPP will not be modified"
    };
    Ok(StepRunReport {
        step: WizardStepId::Initialize,
        skipped: false,
        summary: format!("Session ready. {mode}."),
        dry_run: !session.production_writes_enabled,
        report_path: Some(crate::cutover_wizard::session::session_path(&session.work_root)),
        planned_commands: vec![],
    })
}

fn run_gates_step(session: &CutoverWizardSession) -> Result<StepRunReport> {
    // Pre-flight scope: the cold snapshot comes later in this sequence, so
    // the full gate set would always say NO_GO here and had to be advisory.
    // This one is blocking.
    let gates = run_gates_scoped(&cutover_opts(session), GateScope::PreFlight)?;
    if gates.decision == DECISION_NO_GO {
        let blockers: Vec<String> = gates
            .checks
            .iter()
            .filter(|c| c.status == CheckStatus::Blocker)
            .map(|c| format!("{}: {}", c.name, c.detail))
            .collect();
        return Err(MigrateError::GateBlocked(format!(
            "pre-flight gates NO_GO ({}); see {}",
            blockers.join("; "),
            gates.report_path.display()
        )));
    }
    Ok(StepRunReport {
        step: WizardStepId::RunGates,
        skipped: false,
        summary: format!("Gates decision: {}", gates.decision),
        dry_run: false,
        report_path: Some(gates.report_path),
        planned_commands: vec![],
    })
}

fn run_plan_step(session: &CutoverWizardSession) -> Result<StepRunReport> {
    let plan = build_plan(&cutover_opts(session))?;
    Ok(StepRunReport {
        step: WizardStepId::WriteCutoverPlan,
        skipped: false,
        summary: "Cutover plan written".into(),
        dry_run: false,
        report_path: Some(plan.report_path),
        planned_commands: vec![],
    })
}

fn run_backup_services_step(session: &CutoverWizardSession) -> Result<StepRunReport> {
    let report = run_backup_services(&session.work_root, Some(&session.production_root), vec![])?;
    Ok(StepRunReport {
        step: WizardStepId::BackupServices,
        skipped: false,
        summary: format!("Backed up {} service(s) under work root", report.services.len()),
        dry_run: false,
        report_path: Some(report.backup_dir),
        planned_commands: vec![],
    })
}

fn run_stop_test_stack(session: &CutoverWizardSession) -> Result<StepRunReport> {
    stop_test_database(&session.work_root, &session.staged_version)?;
    Ok(StepRunReport {
        step: WizardStepId::StopTestStack,
        skipped: false,
        summary: "Stop signal sent to isolated test MariaDB (if it was running)".into(),
        dry_run: false,
        report_path: None,
        planned_commands: vec![],
    })
}

fn run_assembly_preview(session: &CutoverWizardSession) -> Result<StepRunReport> {
    let staged = staged_xampp_root(&session.work_root, &session.staged_version);
    if !staged.is_dir() {
        return Err(MigrateError::Other("staged XAMPP not found; run stage first".into()));
    }
    let preview = session
        .work_root
        .join("cutover-wizard")
        .join("promotion-preview")
        .join(&session.staged_version);
    std::fs::create_dir_all(&preview)?;
    let log = session
        .work_root
        .join("cutover-wizard")
        .join("promotion-preview-robocopy.log");
    // `staged` is a full vendor XAMPP tree and ships its own stock
    // mysql/data — exclude it explicitly so that never lands in the
    // promotion preview (and thus never transiently in production either).
    robocopy_xampp_files(&staged, &preview, &log)?;
    let production_configs = write_production_configs(
        &session.work_root,
        &session.staged_version,
        &preview,
        &session.production_root,
    )?;
    let carried_over = crate::config_diff::carry_over(&session.production_root, &preview)?;
    let profile = load_profile(&session.work_root);
    let overlay_log = apply_htdocs_overlay(&session.work_root, &preview)?;
    ensure_production_configs(&preview, &session.work_root)?;
    let differences = crate::config_diff::compare(&session.production_root, &preview);
    let differences_path = config_differences_path(session);
    crate::config_diff::save(&differences, &differences_path)?;
    let manifest_path = session.work_root.join("cutover-wizard").join("promotion-preview-manifest.json");
    let manifest = serde_json::json!({
        "created_at": Utc::now(),
        "source_staged": staged,
        "preview_dir": preview,
        "production_configs_written": production_configs,
        "carried_over_from_production": carried_over,
        "config_differences": differences_path,
        "assembly_profile": profile,
        "htdocs_overlay_log": overlay_log,
        "note": "Preview only — production tree is untouched",
    });
    std::fs::write(&manifest_path, serde_json::to_string_pretty(&manifest)?)?;
    Ok(StepRunReport {
        step: WizardStepId::AssemblyPreview,
        skipped: false,
        summary: format!(
            "Copied staged tree to preview at {} (not production). Config differences: {}. Review {} before continuing",
            preview.display(),
            differences.summary(),
            differences_path.display()
        ),
        dry_run: false,
        report_path: Some(manifest_path),
        planned_commands: vec![],
    })
}

fn config_differences_path(session: &CutoverWizardSession) -> PathBuf {
    session.work_root.join("cutover-wizard").join("config-differences.json")
}

/// Running this step is the operator's acknowledgement of the differences
/// report written by Assembly preview. Promote requires it to be newer
/// than the latest preview.
fn run_review_config_differences(session: &CutoverWizardSession) -> Result<StepRunReport> {
    let path = config_differences_path(session);
    if !step_completed(session, WizardStepId::AssemblyPreview) || !path.is_file() {
        return Err(MigrateError::GateBlocked(
            "no configuration differences report; run Assembly preview first".into(),
        ));
    }
    let raw = std::fs::read_to_string(&path)?;
    let differences: crate::config_diff::ConfigDifferences = serde_json::from_str(&raw)?;
    Ok(StepRunReport {
        step: WizardStepId::ReviewConfigDifferences,
        skipped: false,
        summary: format!(
            "Reviewed: {}. {} item(s) from the current install will not be carried over",
            differences.summary(),
            differences.not_carried_over_count()
        ),
        dry_run: false,
        report_path: Some(path),
        planned_commands: vec![],
    })
}

fn config_review_is_current(session: &CutoverWizardSession) -> bool {
    match (
        last_completed_at(session, WizardStepId::ReviewConfigDifferences),
        last_completed_at(session, WizardStepId::AssemblyPreview),
    ) {
        (Some(review), Some(preview)) => review >= preview,
        _ => false,
    }
}

fn health_baseline_path(session: &CutoverWizardSession) -> PathBuf {
    session.work_root.join("cutover-wizard").join("health-baseline.json")
}

fn run_capture_health_baseline(session: &mut CutoverWizardSession) -> Result<StepRunReport> {
    crate::jobs::report_progress("Checking production sites and MariaDB");
    let extra = crate::health::load_extra_health_urls(&session.work_root);
    let snapshot = crate::health::capture(&session.production_root, &extra);
    let path = health_baseline_path(session);
    crate::health::save(&snapshot, &path)?;
    session.health_baseline_weak = snapshot.weak_http_baseline;
    crate::cutover_wizard::save_session(session)?;
    let ok = snapshot.responding_urls();
    let mut summary = format!(
        "Baseline: {ok} of {} URL(s) answering 2xx/3xx; MariaDB {}",
        snapshot.http.len(),
        if snapshot.db.responding { "responding" } else { "not responding" }
    );
    if snapshot.weak_http_baseline {
        summary.push_str(
            " — WARNING: no site URL returned 2xx/3xx; only database regressions will fail the after-upgrade check",
        );
    }
    Ok(StepRunReport {
        step: WizardStepId::CaptureHealthBaseline,
        skipped: false,
        summary,
        dry_run: false,
        report_path: Some(path),
        planned_commands: vec![],
    })
}

const HEALTH_CHECK_ATTEMPTS: u32 = 4;
const HEALTH_CHECK_RETRY_DELAY: Duration = Duration::from_secs(5);

fn run_health_check(session: &CutoverWizardSession) -> Result<StepRunReport> {
    if !step_completed(session, WizardStepId::StartProductionServices) {
        // Production wasn't started (live) by this session, so there's no
        // cutover result to check.
        return Ok(StepRunReport {
            step: WizardStepId::HealthCheck,
            skipped: true,
            summary: "Skipped: Start production services did not run live in this session".into(),
            dry_run: true,
            report_path: None,
            planned_commands: vec!["compare production HTTP/MariaDB against health-baseline.json".into()],
        });
    }
    let baseline_path = health_baseline_path(session);
    let baseline = crate::health::load(&baseline_path).map_err(|e| {
        MigrateError::GateBlocked(format!(
            "no health baseline from before the cutover ({e}); check the sites by hand"
        ))
    })?;
    // Services report "running" before every site is ready, so a regression
    // gets a few retries before it counts.
    let mut attempt = 1;
    let (current, regressions) = loop {
        crate::jobs::report_progress(&format!(
            "Checking production against the baseline (attempt {attempt} of {HEALTH_CHECK_ATTEMPTS})"
        ));
        let current = crate::health::recheck(&baseline);
        let regressions = crate::health::regressions(&baseline, &current);
        if regressions.is_empty() || attempt == HEALTH_CHECK_ATTEMPTS {
            break (current, regressions);
        }
        crate::jobs::check_cancelled()?;
        std::thread::sleep(HEALTH_CHECK_RETRY_DELAY);
        attempt += 1;
    };
    let path = session.work_root.join("cutover-wizard").join("health-check.json");
    crate::health::save(&current, &path)?;
    if !regressions.is_empty() {
        return Err(MigrateError::GateBlocked(format!(
            "post-cutover health check found {} regression(s): {}. Review {} and consider Rollback production",
            regressions.len(),
            regressions.join("; "),
            path.display()
        )));
    }
    Ok(StepRunReport {
        step: WizardStepId::HealthCheck,
        skipped: false,
        summary: format!(
            "No regressions: {} of {} URL(s) answering, MariaDB {}",
            current.responding_urls(),
            current.http.len(),
            if current.db.responding { "responding" } else { "not responding (was not responding before either)" }
        ),
        dry_run: false,
        report_path: Some(path),
        planned_commands: vec![],
    })
}

fn run_stop_production(
    dry_run: bool,
    writes_ok: bool,
    work_root: &std::path::Path,
    production_root: &std::path::Path,
    services: &[&str],
) -> Result<StepRunReport> {
    let mut planned = Vec::new();
    for name in services {
        planned.push(format!("sc.exe stop {}", name));
    }
    if dry_run {
        return Ok(StepRunReport {
            step: WizardStepId::StopProductionServices,
            skipped: false,
            summary: "Dry run: would stop production services (no changes made)".into(),
            dry_run: true,
            report_path: None,
            planned_commands: planned,
        });
    }
    require_writes(writes_ok, "Stopping production services")?;
    require_elevated("Stopping production services")?;
    for name in services {
        let _ = Command::new("sc.exe").args(["stop", name]).status();
        wait_for_service_state(name, false, STOP_SERVICE_TIMEOUT).map_err(|e| {
            MigrateError::GateBlocked(format!("failed to confirm {name} stopped: {e}"))
        })?;
    }
    crate::services::wait_for_production_mariadb_quiescence(
        work_root,
        production_root,
        Duration::from_secs(5),
        Duration::from_secs(45),
    )?;
    Ok(StepRunReport {
        step: WizardStepId::StopProductionServices,
        skipped: false,
        summary: "Production services stopped and confirmed via sc.exe query".into(),
        dry_run: false,
        report_path: None,
        planned_commands: planned,
    })
}

fn run_promote_tree(
    session: &mut CutoverWizardSession,
    dry_run: bool,
    writes_ok: bool,
) -> Result<StepRunReport> {
    let prod = &session.production_root;
    let rollback = &session.rollback_root;
    let preview = session
        .work_root
        .join("cutover-wizard")
        .join("promotion-preview")
        .join(&session.staged_version);
    let db_snapshot = session.work_root.join("mysql-data-recovery");
    let planned = vec![
        format!("verify rollback path free: {}", rollback.display()),
        format!(
            "resync htdocs (quiesced production -> preview): {}/htdocs -> {}/htdocs",
            prod.display(),
            preview.display()
        ),
        format!("move {} -> {}", prod.display(), rollback.display()),
        format!("mirror {} -> {}", preview.display(), prod.display()),
        format!(
            "mirror {} -> {}/mysql/data",
            db_snapshot.display(),
            prod.display()
        ),
    ];
    if dry_run {
        return Ok(StepRunReport {
            step: WizardStepId::PromoteTree,
            skipped: false,
            summary: "Dry run: would resync htdocs from live production, rename production to rollback, promote preview, and restore mysql/data from cold snapshot (no changes made)".into(),
            dry_run: true,
            report_path: None,
            planned_commands: planned,
        });
    }
    require_writes(writes_ok, "Promoting tree to production")?;
    if session.preserve_promote_acls {
        // Checked before the rename: without it every ACL write fails and
        // the promote would stop half-done after the point of no return.
        require_elevated("Preserving NTFS ACLs on promote")?;
    }
    if !step_completed(session, WizardStepId::StopProductionServices) {
        return Err(MigrateError::GateBlocked(
            "StopProductionServices has not completed in this session; run it (live, not dry-run) before PromoteTree".into(),
        ));
    }
    if rollback.exists() {
        return Err(MigrateError::GateBlocked(format!(
            "rollback path already exists: {}",
            rollback.display()
        )));
    }
    if !preview.is_dir() || !step_completed(session, WizardStepId::AssemblyPreview) {
        // The directory alone isn't enough: a failed or cancelled preview
        // copy leaves a partial tree behind.
        return Err(MigrateError::GateBlocked(
            "Assembly preview has not completed in this session; run it before promote".into(),
        ));
    }
    if !config_review_is_current(session) {
        return Err(MigrateError::GateBlocked(
            "the configuration differences for the current preview haven't been reviewed; \
             run Review config differences (after the latest Assembly preview) before promoting"
                .into(),
        ));
    }
    let snapshot_attempt_failed = session
        .history
        .iter()
        .rev()
        .find(|r| r.step == WizardStepId::ColdDbSnapshot)
        .is_some_and(|r| matches!(r.outcome, StepOutcome::Failed));
    if snapshot_attempt_failed {
        // A failed or cancelled copy can still leave ibdata1 behind, which
        // would satisfy the snapshot_has_data check below.
        return Err(MigrateError::GateBlocked(
            "the last Cold DB snapshot attempt failed, so mysql-data-recovery may be partial; \
             re-run Cold DB snapshot before promoting"
                .into(),
        ));
    }
    require_current_snapshot(session)?;
    // Re-checked here, not just at Assembly preview: the preview may predate
    // this check or have been edited since.
    ensure_production_configs(&preview, &session.work_root)?;
    // Production services are stopped earlier in the wizard sequence, so the
    // live htdocs tree is quiesced here — resync it into the preview so the
    // promoted content always matches what was actually live at cutover time,
    // not whatever was last captured by a possibly days-old backup.
    if prod.join("htdocs").is_dir() {
        let htdocs_resync_log = session
            .work_root
            .join("cutover-wizard")
            .join("promote-htdocs-resync-robocopy.log");
        let result = if session.preserve_promote_acls {
            robocopy_mirror_preserving_acls(&prod.join("htdocs"), &preview.join("htdocs"), &htdocs_resync_log)?
        } else {
            robocopy_mirror(&prod.join("htdocs"), &preview.join("htdocs"), &htdocs_resync_log)?
        };
        require_complete_copy(&result, "htdocs resync from production")?;
    }
    let missing_entries = missing_htdocs_entries(&prod.join("htdocs"), &preview.join("htdocs"));
    if !missing_entries.is_empty() {
        return Err(MigrateError::GateBlocked(format!(
            "promotion preview is missing entr{} present in production htdocs: {}; \
             run Write default assembly profile + Assembly preview (with htdocs overlay enabled) before promoting",
            if missing_entries.len() == 1 { "y" } else { "ies" },
            missing_entries.join(", ")
        )));
    }
    let snapshot_has_data = std::fs::read_dir(&db_snapshot)
        .map(|mut it| it.next().is_some())
        .unwrap_or(false);
    if !snapshot_has_data {
        return Err(MigrateError::GateBlocked(format!(
            "cold DB snapshot not found at {}; run Cold DB snapshot before promoting",
            db_snapshot.display()
        )));
    }
    if !crate::ports::is_production_mariadb_port_free(&session.production_root) {
        let ep = crate::production_endpoints::parse_mariadb_endpoint(&session.production_root);
        return Err(MigrateError::GateBlocked(format!(
            "production MariaDB is listening on port {} again; it must stay stopped from \
             Cold DB snapshot through Promote tree, or the snapshot is stale — re-run \
             Cold DB snapshot after stopping it",
            ep.port
        )));
    }
    if let Some(reason) = crate::services::cutover_mysqld_block_reason(&session.work_root, &session.production_root) {
        return Err(mysqld_running_error(
            &session.work_root,
            &format!("{reason}; it must be fully stopped before the production tree is swapped out from under it"),
        ));
    }
    let last_stop = last_completed_at(session, WizardStepId::StopProductionServices);
    let last_snapshot = last_completed_at(session, WizardStepId::ColdDbSnapshot);
    if snapshot_is_stale(last_stop, last_snapshot) {
        return Err(MigrateError::GateBlocked(
            "production was stopped again after the cold DB snapshot was taken in this \
             session; re-run Cold DB snapshot so it reflects the current maintenance \
             window".into(),
        ));
    }
    // Past the rename, stopping halfway is worse than finishing: the copies
    // below ignore cancel requests.
    crate::jobs::uncancellable(|| promote_after_rename(session, &preview, &db_snapshot, planned))
}

fn promote_after_rename(
    session: &mut CutoverWizardSession,
    preview: &std::path::Path,
    db_snapshot: &std::path::Path,
    planned: Vec<String>,
) -> Result<StepRunReport> {
    let prod = session.production_root.clone();
    // Written before the rename and removed only once both copies finish,
    // so a crash or power loss anywhere in between still leaves it behind.
    // Refuse to start the swap without that protection.
    write_promote_incomplete_marker(
        session,
        "promote in progress",
        "the promote did not finish; production may be renamed away or partly repopulated",
    )
    .ok_or_else(|| {
        MigrateError::GateBlocked(format!(
            "could not write {} before the production swap; not starting it",
            promote_incomplete_marker_path(session).display()
        ))
    })?;
    if let Err(e) = std::fs::rename(&prod, &session.rollback_root) {
        // rename is all-or-nothing: production is untouched.
        let _ = std::fs::remove_file(promote_incomplete_marker_path(session));
        return Err(e.into());
    }
    session.promote_live_completed = true;
    save_session(session)?;
    let log = session
        .work_root
        .join("cutover-wizard")
        .join("promote-to-production-robocopy.log");
    let promote_result = if session.preserve_promote_acls {
        robocopy_mirror_preserving_acls(preview, &prod, &log)
    } else {
        robocopy_mirror(preview, &prod, &log)
    };
    mirror_or_incomplete(session, promote_result, "promote preview to production")?;
    let db_log = session
        .work_root
        .join("cutover-wizard")
        .join("promote-to-production-db-robocopy.log");
    mirror_or_incomplete(
        session,
        robocopy_mirror(db_snapshot, &prod.join("mysql").join("data"), &db_log),
        "restore mysql/data from cold snapshot",
    )?;
    std::fs::remove_file(promote_incomplete_marker_path(session))?;
    let snapshot_age = snapshot_newest_mtime(db_snapshot)
        .map(|t| format!("{}", chrono::DateTime::<Utc>::from(t).format("%Y-%m-%d %H:%M:%S UTC")))
        .unwrap_or_else(|| "unknown".into());
    Ok(StepRunReport {
        step: WizardStepId::PromoteTree,
        skipped: false,
        summary: format!(
            "Production tree swapped using promotion preview; mysql/data restored from cold snapshot (snapshot captured {snapshot_age})"
        ),
        dry_run: false,
        report_path: None,
        planned_commands: planned,
    })
}

/// Robocopy's own exit code is 0-7 ("success", possibly with skipped/failed
/// files) even when individual files failed to copy — locked handles,
/// transient I/O — so `run_robocopy` returning `Ok` is not the same as every
/// file actually landing. Callers that feed the result straight into a
/// production swap must check this explicitly rather than trust the exit
/// code alone.
fn require_complete_copy(result: &RobocopyResult, what: &str) -> Result<()> {
    let failed = result.files_failed.unwrap_or(0);
    if failed > 0 {
        return Err(MigrateError::GateBlocked(format!(
            "{what}: robocopy reported {failed} failed file(s); see {}",
            result.log_path.display()
        )));
    }
    Ok(())
}

fn promote_incomplete_marker_path(session: &CutoverWizardSession) -> PathBuf {
    session
        .work_root
        .join("cutover-wizard")
        .join("promote-incomplete.json")
}

/// Refuses to proceed while `promote-incomplete.json` exists — i.e. a prior
/// promote renamed production away from its pre-cutover tree but failed to
/// fully repopulate it. Starting services against that half-repopulated
/// tree is exactly the state this marker exists to prevent; the operator
/// must run `RollbackProduction` (which doesn't touch this marker) or
/// manually confirm production is intact and delete the marker themselves.
/// `services::mysqld_process_running()` fails closed on *any* mysqld.exe on
/// the machine, not just production's — correct for safety, but a
/// forgotten isolated test MariaDB (port 3307) is a far more likely cause
/// of that block than an unrelated second install, and a generic message
/// gave no hint which one it was. Names the isolated instance specifically
/// when its own tracked PID is what's actually still alive.
fn mysqld_running_error(work_root: &std::path::Path, why: &str) -> MigrateError {
    let hint = if crate::test_db::isolated_test_db_is_running(work_root) {
        "this looks like the isolated test MariaDB (port 3307), not production — run \
         `test db-stop` first"
            .to_string()
    } else {
        "checked independent of port state, so this blocks on any mysqld.exe on the machine, \
         not only production's"
            .to_string()
    };
    MigrateError::GateBlocked(format!("mysqld.exe is still running — {why}; {hint}"))
}

/// A marker left by a promote that stopped before its rename took effect:
/// no live promote recorded, rollback path absent, production still in
/// place. Production was never touched, so the marker is safe to clear.
/// (Also the state right after a successful rollback.)
fn marker_is_stale(session: &CutoverWizardSession) -> bool {
    !session.promote_live_completed
        && !session.rollback_root.exists()
        && session.production_root.is_dir()
}

fn ensure_not_promote_incomplete(session: &CutoverWizardSession) -> Result<()> {
    let marker = promote_incomplete_marker_path(session);
    if marker.is_file() && marker_is_stale(session) {
        std::fs::remove_file(&marker)?;
        return Ok(());
    }
    if marker.is_file() {
        return Err(MigrateError::GateBlocked(format!(
            "production is marked incomplete from a failed promote ({}); do NOT start \
             services on a half-repopulated tree — run RollbackProduction, or delete this \
             marker only after manually confirming production is fully repopulated",
            marker.display()
        )));
    }
    Ok(())
}

/// Writes `cutover-wizard/promote-incomplete.json` recording which step of
/// the production swap failed. Separate from the session file so a GUI (or
/// the next `Status`/session load) can detect this exact state — production
/// already renamed away from its pre-cutover tree but not fully repopulated
/// — and keep warning about it even across restarts, rather than relying on
/// the operator having seen the one-time error text. `StartProductionServices`
/// checks this same path and refuses to run while it exists (see
/// `run_start_production`).
fn write_promote_incomplete_marker(
    session: &CutoverWizardSession,
    failed_step: &str,
    detail: &str,
) -> Option<PathBuf> {
    let path = promote_incomplete_marker_path(session);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok()?;
    }
    let marker = serde_json::json!({
        "at": Utc::now(),
        "failed_step": failed_step,
        "detail": detail,
        "session": session,
        "schema_version": 1,
        "action_required": "Production has been renamed to the rollback path but not fully \
            repopulated. Do not start production services. Run RollbackProduction now.",
    });
    crate::safety_io::atomic_write(&path, serde_json::to_string_pretty(&marker).ok()?.as_bytes()).ok()?;
    Some(path)
}

/// After the point of no return (`rename(prod, rollback)`), any failure
/// copying the preview tree or mysql/data back into `prod` leaves production
/// half-promoted. Wrap each post-rename copy so that failure here is
/// unmistakable — distinct wording, an explicit "do not start production"
/// instruction, and a durable marker file — rather than a generic robocopy
/// error that looks the same as any other failed step.
fn mirror_or_incomplete(
    session: &CutoverWizardSession,
    result: Result<RobocopyResult>,
    what: &str,
) -> Result<RobocopyResult> {
    fn incomplete_error(
        session: &CutoverWizardSession,
        what: &str,
        detail: String,
    ) -> MigrateError {
        let marker = write_promote_incomplete_marker(session, what, &detail);
        let marker_note = marker
            .map(|p| format!(" Details recorded at {}.", p.display()))
            .unwrap_or_default();
        MigrateError::GateBlocked(format!(
            "production is swapped but incomplete: {what} failed ({detail}). \
             Do NOT start production services — run \"Rollback production\" now.{marker_note}"
        ))
    }

    let result = result.map_err(|e| incomplete_error(session, what, e.to_string()))?;
    require_complete_copy(&result, what).map_err(|e| incomplete_error(session, what, e.to_string()))?;
    Ok(result)
}

/// True if production was stopped again (`last_stop`) more recently than the
/// cold DB snapshot was taken (`last_snapshot`) — i.e. the snapshot predates
/// the current maintenance window and may be missing writes made while
/// production was briefly live again. `None` for either side (step never
/// completed in this session) is not itself a staleness signal; the
/// `snapshot_has_data` directory check already covers "no snapshot at all".
fn snapshot_is_stale(
    last_stop: Option<chrono::DateTime<Utc>>,
    last_snapshot: Option<chrono::DateTime<Utc>>,
) -> bool {
    !matches!((last_stop, last_snapshot), (Some(stop), Some(snap)) if snap >= stop)
}

#[derive(Serialize, Deserialize)]
struct SnapshotCompletion {
    schema_version: u32,
    session_created_at: chrono::DateTime<Utc>,
    stopped_at: chrono::DateTime<Utc>,
    production_root: PathBuf,
    inventory: crate::file_inventory::FileInventory,
}

fn snapshot_completion_path(session: &CutoverWizardSession) -> PathBuf {
    session.work_root.join("cutover-wizard").join("snapshot-complete.json")
}

fn require_current_snapshot(session: &CutoverWizardSession) -> Result<()> {
    if !step_completed(session, WizardStepId::ColdDbSnapshot) {
        return Err(MigrateError::GateBlocked("Cold DB snapshot must complete live in this session before promote".into()));
    }
    let raw = std::fs::read(snapshot_completion_path(session)).map_err(|_| MigrateError::GateBlocked("snapshot has no completion record; take a fresh Cold DB snapshot".into()))?;
    let completion: SnapshotCompletion = serde_json::from_slice(&raw)?;
    if completion.schema_version != 1 || completion.session_created_at != session.created_at
        || Some(completion.stopped_at) != last_completed_at(session, WizardStepId::StopProductionServices)
        || completion.production_root != crate::safety_io::normalized(&session.production_root)? {
        return Err(MigrateError::GateBlocked("cold snapshot belongs to another session, source, or maintenance window".into()));
    }
    completion.inventory.verify(&session.work_root.join("mysql-data-recovery"))?;
    Ok(())
}

fn missing_htdocs_entries(prod_htdocs: &std::path::Path, preview_htdocs: &std::path::Path) -> Vec<String> {
    let list_entries = |p: &std::path::Path| -> std::collections::BTreeSet<String> {
        std::fs::read_dir(p)
            .map(|it| {
                it.filter_map(|e| e.ok())
                    .filter_map(|e| e.file_name().into_string().ok())
                    .collect()
            })
            .unwrap_or_default()
    };
    let prod_entries = list_entries(prod_htdocs);
    let preview_entries = list_entries(preview_htdocs);
    prod_entries.difference(&preview_entries).cloned().collect()
}

fn snapshot_newest_mtime(dir: &std::path::Path) -> Option<std::time::SystemTime> {
    walkdir::WalkDir::new(dir)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
        .filter_map(|e| e.metadata().ok())
        .filter_map(|m| m.modified().ok())
        .max()
}

fn run_cold_db_snapshot(
    session: &CutoverWizardSession,
    dry_run_reads: bool,
    reads_ok: bool,
) -> Result<StepRunReport> {
    let source = session.production_root.join("mysql").join("data");
    let dest = session.work_root.join("mysql-data-recovery");
    let planned = vec![
        format!(
            "robocopy {} {} (requires MariaDB stopped)",
            source.display(),
            dest.display()
        ),
    ];
    if dry_run_reads {
        return Ok(StepRunReport {
            step: WizardStepId::ColdDbSnapshot,
            skipped: false,
            summary: "Dry run: would copy mysql/data to work-root/mysql-data-recovery (no reads until enabled)".into(),
            dry_run: true,
            report_path: None,
            planned_commands: planned,
        });
    }
    require_reads(reads_ok, "Cold DB snapshot")?;
    let completion_path = snapshot_completion_path(session);
    if completion_path.exists() { std::fs::remove_file(&completion_path)?; }
    if !step_completed(session, WizardStepId::StopProductionServices) {
        return Err(MigrateError::GateBlocked(
            "StopProductionServices has not completed in this session; run it (live, not dry-run) before Cold DB snapshot".into(),
        ));
    }
    if !source.is_dir() {
        return Err(MigrateError::Other(format!(
            "production datadir not found: {}",
            source.display()
        )));
    }
    if !crate::ports::is_production_mariadb_port_free(&session.production_root) {
        let ep = crate::production_endpoints::parse_mariadb_endpoint(&session.production_root);
        return Err(MigrateError::GateBlocked(format!(
            "port {} is in use — stop production MariaDB before cold snapshot",
            ep.port
        )));
    }
    if let Some(reason) = crate::services::cutover_mysqld_block_reason(&session.work_root, &session.production_root) {
        return Err(mysqld_running_error(
            &session.work_root,
            &format!("{reason}; the datadir copy is only safe once it has fully exited"),
        ));
    }
    std::fs::create_dir_all(&dest)?;
    let log = session
        .work_root
        .join("cutover-wizard")
        .join("cold-db-robocopy.log");
    let result = robocopy_mirror(&source, &dest, &log)?;
    require_complete_copy(&result, "cold database snapshot")?;
    let completion = SnapshotCompletion {
        schema_version: 1,
        session_created_at: session.created_at,
        stopped_at: last_completed_at(session, WizardStepId::StopProductionServices)
            .ok_or_else(|| MigrateError::GateBlocked("no live production stop".into()))?,
        production_root: crate::safety_io::normalized(&session.production_root)?,
        inventory: crate::file_inventory::FileInventory::capture(&dest)?,
    };
    if completion.inventory.files.is_empty() { return Err(MigrateError::GateBlocked("cold snapshot contains no files".into())); }
    crate::safety_io::atomic_write(&completion_path, &serde_json::to_vec_pretty(&completion)?)?;
    Ok(StepRunReport {
        step: WizardStepId::ColdDbSnapshot,
        skipped: false,
        summary: format!(
            "Copied datadir to {} (production files read only; gate marker ibdata1 expected)",
            dest.display()
        ),
        dry_run: false,
        report_path: Some(log),
        planned_commands: planned,
    })
}

fn run_validate_production(
    session: &CutoverWizardSession,
    dry_run_reads: bool,
    reads_ok: bool,
) -> Result<StepRunReport> {
    let httpd = session.production_root.join("apache\\bin\\httpd.exe");
    let conf = session
        .production_root
        .join("apache\\conf\\httpd.conf");
    let cmd = format!("{} -t -f {}", httpd.display(), conf.display());
    if dry_run_reads {
        return Ok(StepRunReport {
            step: WizardStepId::ValidateProduction,
            skipped: false,
            summary: "Dry run: would run httpd -t on production (enable readonly access to execute)".into(),
            dry_run: true,
            report_path: None,
            planned_commands: vec![cmd],
        });
    }
    require_reads(reads_ok, "Production httpd -t validation")?;
    if !httpd.is_file() {
        return Err(MigrateError::Other("httpd.exe not found under production root".into()));
    }
    let output = Command::new(&httpd)
        .args(["-t", "-f", &conf.to_string_lossy()])
        .output()
        .map_err(|e| MigrateError::ToolMissing(e.to_string()))?;
    let ok = output.status.success();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !ok {
        return Err(MigrateError::GateBlocked(format!(
            "httpd -t failed: {}{}",
            stdout,
            stderr
        )));
    }
    // httpd -t only proves the syntax is valid; a config still pointed at
    // the test stack or the work folder passes it.
    let problems = production_root_config_problems(&session.production_root, &session.work_root);
    if !problems.is_empty() {
        return Err(MigrateError::GateBlocked(format!(
            "production configs are not pointed at production: {}",
            problems.join("; ")
        )));
    }
    Ok(StepRunReport {
        step: WizardStepId::ValidateProduction,
        skipped: false,
        summary: "httpd -t passed and configs point at the production root and ports (read-only check)".into(),
        dry_run: false,
        report_path: None,
        planned_commands: vec![cmd],
    })
}

fn run_rollback_production(
    session: &mut CutoverWizardSession,
    dry_run: bool,
    writes_ok: bool,
) -> Result<StepRunReport> {
    let prod = &session.production_root;
    let rollback = &session.rollback_root;
    let (apache, mysql) = services_for_step(prod, !dry_run)?;
    let planned = vec![
        format!("sc.exe stop {apache}"),
        format!("sc.exe stop {mysql}"),
        format!("move {} -> a unique sibling on the production volume", prod.display()),
        format!("move {} -> {}", rollback.display(), prod.display()),
        format!("sc.exe start {mysql}"),
        format!("sc.exe start {apache}"),
    ];
    // The marker counts too: a crash right after the rename can happen
    // before promote_live_completed was saved.
    let promote_started = session.promote_live_completed
        || (promote_incomplete_marker_path(session).is_file() && !marker_is_stale(session));
    if !promote_started {
        return Ok(StepRunReport {
            step: WizardStepId::RollbackProduction,
            skipped: true,
            summary: "Skipped: no live promote recorded in this session".into(),
            dry_run: true,
            report_path: None,
            planned_commands: planned,
        });
    }
    if dry_run {
        return Ok(StepRunReport {
            step: WizardStepId::RollbackProduction,
            skipped: false,
            summary: "Dry run: would restore rollback tree to production path".into(),
            dry_run: true,
            report_path: None,
            planned_commands: planned,
        });
    }
    require_writes(writes_ok, "Production rollback")?;
    // Rollback must proceed even if a service won't cooperate — that's the
    // whole point of this step — so failures here are collected as warnings
    // rather than aborting the file-swap below.
    let mut service_warnings = Vec::new();
    for name in [apache.as_str(), mysql.as_str()] {
        let _ = Command::new("sc.exe").args(["stop", name]).status();
        if let Err(e) = wait_for_service_state(name, false, STOP_SERVICE_TIMEOUT) {
            service_warnings.push(e.to_string());
        }
    }
    if !service_warnings.is_empty() {
        return Err(MigrateError::GateBlocked(format!("cannot restore files until verified services have stopped: {}", service_warnings.join("; "))));
    }
    if let Some(reason) = crate::services::cutover_mysqld_block_reason(&session.work_root, prod) {
        return Err(MigrateError::GateBlocked(reason));
    }
    let displaced = restore_rollback_files(session)?;
    session.promote_live_completed = false;
    save_session(session)?;
    if promote_incomplete_marker_path(session).exists() { std::fs::remove_file(promote_incomplete_marker_path(session))?; }
    for name in [mysql.as_str(), apache.as_str()] {
        let _ = Command::new("sc.exe").args(["start", name]).status();
        if let Err(e) = wait_for_service_state(name, true, START_SERVICE_TIMEOUT) {
            service_warnings.push(e.to_string());
        }
    }
    let mut summary = format!(
        "Restored production from rollback; displaced tree at {}",
        displaced.display()
    );
    if !service_warnings.is_empty() {
        summary.push_str(&format!(
            " — WARNING: service state not confirmed: {}",
            service_warnings.join("; ")
        ));
    }
    Ok(StepRunReport {
        step: WizardStepId::RollbackProduction,
        skipped: false,
        summary,
        dry_run: false,
        report_path: Some(displaced),
        planned_commands: planned,
    })
}

#[derive(Serialize, Deserialize)]
struct RestoreJournal {
    schema_version: u32,
    session: CutoverWizardSession,
    displaced: PathBuf,
    original_directory_id: String,
    restored: bool,
}

fn restore_rollback_files(session: &CutoverWizardSession) -> Result<PathBuf> {
    let path = session.work_root.join("cutover-wizard/rollback-recovery.json");
    let previous = std::fs::read(&path).ok().and_then(|raw| serde_json::from_slice::<RestoreJournal>(&raw).ok());
    let mut journal = if let Some(journal) = previous.filter(|j| j.session.created_at == session.created_at) {
        if journal.schema_version != 1 || journal.session.production_root != session.production_root || journal.session.rollback_root != session.rollback_root {
            return Err(MigrateError::GateBlocked("rollback journal does not match this session".into()));
        }
        journal
    } else {
        RestoreJournal {
            schema_version: 1,
            session: session.clone(),
            displaced: session.production_root.parent().ok_or_else(|| MigrateError::GateBlocked("production has no parent".into()))?
                .join(format!("xampp-displaced-promoted-{:016x}", rand::random::<u64>())),
            original_directory_id: crate::safety_io::directory_id(&session.rollback_root)?,
            restored: false,
        }
    };
    if !crate::disk::same_drive(&journal.displaced, &session.production_root)
        || journal.displaced.parent() != session.production_root.parent()
        || journal.displaced == session.production_root || journal.displaced == session.rollback_root {
        return Err(MigrateError::GateBlocked("unsafe rollback displacement destination".into()));
    }
    crate::safety_io::atomic_write(&path, &serde_json::to_vec_pretty(&journal)?)?;
    if session.rollback_root.exists() {
        if crate::safety_io::directory_id(&session.rollback_root)? != journal.original_directory_id {
            return Err(MigrateError::GateBlocked("rollback source identity changed".into()));
        }
        if session.production_root.exists() {
            if journal.displaced.exists() { return Err(MigrateError::GateBlocked("both production and displaced trees exist; inspect rollback journal before retrying".into())); }
            std::fs::rename(&session.production_root, &journal.displaced)?;
        }
        std::fs::rename(&session.rollback_root, &session.production_root)?;
    }
    if crate::safety_io::directory_id(&session.production_root)? != journal.original_directory_id {
        return Err(MigrateError::GateBlocked("restored production identity could not be established".into()));
    }
    journal.restored = true;
    crate::safety_io::atomic_write(&path, &serde_json::to_vec_pretty(&journal)?)?;
    Ok(journal.displaced)
}

fn run_start_production(
    session: &CutoverWizardSession,
    dry_run: bool,
    writes_ok: bool,
    services: &[&str],
) -> Result<StepRunReport> {
    let planned: Vec<String> = services
        .iter()
        .map(|name| format!("sc.exe start {}", name))
        .collect();
    if dry_run {
        return Ok(StepRunReport {
            step: WizardStepId::StartProductionServices,
            skipped: false,
            summary: "Dry run: would start production services (no changes made)".into(),
            dry_run: true,
            report_path: None,
            planned_commands: planned,
        });
    }
    require_writes(writes_ok, "Starting production services")?;
    require_elevated("Starting production services")?;
    ensure_not_promote_incomplete(session)?;
    for name in services {
        let _ = Command::new("sc.exe").args(["start", name]).status();
        wait_for_service_state(name, true, START_SERVICE_TIMEOUT).map_err(|e| {
            MigrateError::GateBlocked(format!("failed to confirm {name} started: {e}"))
        })?;
    }
    Ok(StepRunReport {
        step: WizardStepId::StartProductionServices,
        skipped: false,
        summary: "Production services started and confirmed via sc.exe query".into(),
        dry_run: false,
        report_path: None,
        planned_commands: planned,
    })
}

fn run_complete(session: &CutoverWizardSession) -> Result<StepRunReport> {
    Ok(StepRunReport {
        step: WizardStepId::Complete,
        skipped: false,
        summary: "Wizard marked complete (review history and reports)".into(),
        dry_run: false,
        report_path: Some(crate::cutover_wizard::session::session_path(&session.work_root)),
        planned_commands: vec![],
    })
}

/// `writes_ok`/`reads_ok` are already-resolved access (see
/// `WizardContext::resolve_access`), not raw settings flags.
pub fn list_step_descriptions(writes_ok: bool, reads_ok: bool) -> Vec<StepDescription> {
    WizardStepId::all_in_order()
        .iter()
        .map(|id| StepDescription {
            id: *id,
            title: id.title().to_string(),
            touches_production: id.touches_production(),
            reads_production: id.reads_production_files(),
            default_mode: default_mode_for_step(*id, writes_ok, reads_ok),
        })
        .collect()
}

fn default_mode_for_step(id: WizardStepId, writes_ok: bool, reads_ok: bool) -> String {
    if id.reads_production_files() && !reads_ok {
        return "dry_run".to_string();
    }
    if id.touches_production() && !writes_ok {
        return "dry_run".to_string();
    }
    if id.touches_production() || id.reads_production_files() {
        "live".to_string()
    } else {
        "safe".to_string()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StepDescription {
    pub id: WizardStepId,
    pub title: String,
    pub touches_production: bool,
    pub reads_production: bool,
    pub default_mode: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_completion_is_bound_to_the_session_and_stop() {
        let mut session = temp_session("snapshot-generation");
        let data = session.work_root.join("mysql-data-recovery");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("ibdata1"), "synthetic database").unwrap();
        let stopped = Utc::now();
        for step in [WizardStepId::StopProductionServices, WizardStepId::ColdDbSnapshot] {
            session.history.push(crate::cutover_wizard::session::StepRecord { step, outcome: StepOutcome::Completed, at: stopped, summary: String::new(), report_path: None });
        }
        let completion = SnapshotCompletion {
            schema_version: 1, session_created_at: session.created_at, stopped_at: stopped,
            production_root: crate::safety_io::normalized(&session.production_root).unwrap(),
            inventory: crate::file_inventory::FileInventory::capture(&data).unwrap(),
        };
        crate::safety_io::atomic_write(&snapshot_completion_path(&session), &serde_json::to_vec(&completion).unwrap()).unwrap();
        require_current_snapshot(&session).unwrap();
        session.created_at += chrono::Duration::seconds(1);
        assert!(require_current_snapshot(&session).is_err());
        session.created_at -= chrono::Duration::seconds(1);
        session.history.retain(|r| r.step != WizardStepId::ColdDbSnapshot);
        assert!(require_current_snapshot(&session).is_err());
        std::fs::remove_dir_all(&session.work_root).unwrap();
    }

    #[test]
    fn rollback_recovers_after_displacement_and_is_idempotent() {
        let mut session = temp_session("rollback-crash");
        let base = session.work_root.with_file_name(format!("rollback-files-{:016x}", rand::random::<u64>()));
        session.production_root = base.join("production");
        session.rollback_root = base.join("rollback");
        let displaced = base.join("displaced");
        std::fs::create_dir_all(&session.production_root).unwrap();
        std::fs::create_dir_all(&session.rollback_root).unwrap();
        std::fs::write(session.production_root.join("new-data"), "preserved").unwrap();
        std::fs::write(session.rollback_root.join("old-data"), "original").unwrap();
        let journal = RestoreJournal { schema_version: 1, session: session.clone(), displaced: displaced.clone(), original_directory_id: crate::safety_io::directory_id(&session.rollback_root).unwrap(), restored: false };
        crate::safety_io::atomic_write(&session.work_root.join("cutover-wizard/rollback-recovery.json"), &serde_json::to_vec(&journal).unwrap()).unwrap();
        // Simulated crash after first rename, before restoration/checkpoint.
        std::fs::rename(&session.production_root, &displaced).unwrap();
        assert_eq!(restore_rollback_files(&session).unwrap(), displaced);
        assert!(session.production_root.join("old-data").is_file());
        assert!(displaced.join("new-data").is_file());
        assert_eq!(restore_rollback_files(&session).unwrap(), displaced);
        std::fs::remove_dir_all(base).unwrap();
        std::fs::remove_dir_all(session.work_root).unwrap();
    }

    #[test]
    fn rollback_displacement_stays_on_production_volume() {
        let mut session = temp_session("different-work-volume");
        // Production fixture is in the workspace volume; the work fixture
        // is in OS temp (C: versus D: on the development machine).
        let base = std::env::current_dir().unwrap().join(".local-work").join(format!("rollback-volume-{:016x}", rand::random::<u64>()));
        session.production_root = base.join("production");
        session.rollback_root = base.join("rollback");
        std::fs::create_dir_all(&session.production_root).unwrap();
        std::fs::create_dir_all(&session.rollback_root).unwrap();
        let result = restore_rollback_files(&session);
        let correct = result.as_ref().is_ok_and(|p| p.parent() == session.production_root.parent() && p.exists());
        std::fs::remove_dir_all(&base).unwrap();
        let _ = std::fs::remove_dir_all(&session.work_root);
        assert!(correct, "rollback failed: {result:?}");
    }

    fn robocopy_result(files_failed: Option<u64>) -> RobocopyResult {
        RobocopyResult {
            exit_code: 1,
            log_path: PathBuf::from("robocopy.log"),
            dirs_copied: Some(1),
            files_copied: Some(10),
            files_skipped: Some(0),
            files_failed,
        }
    }

    #[test]
    fn require_complete_copy_passes_with_no_failures() {
        assert!(require_complete_copy(&robocopy_result(Some(0)), "test").is_ok());
        assert!(require_complete_copy(&robocopy_result(None), "test").is_ok());
    }

    #[test]
    fn require_complete_copy_blocks_on_any_failed_file() {
        let err = require_complete_copy(&robocopy_result(Some(3)), "cold DB snapshot")
            .expect_err("should block on failed files");
        let msg = err.to_string();
        assert!(msg.contains("cold DB snapshot"));
        assert!(msg.contains('3'));
    }

    /// Session with a unique scratch `work_root` under the OS temp dir, so
    /// marker-file tests don't collide with each other or with a real
    /// work-root. Callers are responsible for cleaning it up.
    fn temp_session(tag: &str) -> CutoverWizardSession {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let work_root = std::env::temp_dir().join(format!("xampp-migrate-test-{tag}-{nanos}"));
        let production_root = work_root.with_file_name(format!("xampp-migrate-test-production-{tag}-{nanos}"));
        CutoverWizardSession {
            created_at: Utc::now(),
            updated_at: Utc::now(),
            work_root,
            production_root,
            staged_version: "8.2.12".into(),
            rollback_root: PathBuf::from("R"),
            current_step: WizardStepId::PromoteTree,
            history: Vec::new(),
            production_writes_enabled: true,
            promote_live_completed: false,
            preserve_promote_acls: false,
            health_baseline_weak: false,
        }
    }

    fn marker_path(session: &CutoverWizardSession) -> PathBuf {
        session
            .work_root
            .join("cutover-wizard")
            .join("promote-incomplete.json")
    }

    #[test]
    fn mirror_or_incomplete_blocks_and_writes_marker_on_partial_copy() {
        let session = temp_session("partial-copy");
        let err = mirror_or_incomplete(
            &session,
            Ok(robocopy_result(Some(2))),
            "promote preview to production",
        )
        .expect_err("should block on failed files");
        let msg = err.to_string();
        assert!(msg.contains("Rollback production"), "{msg}");
        assert!(msg.contains("promote preview to production"), "{msg}");
        assert!(marker_path(&session).is_file());
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    #[test]
    fn mirror_or_incomplete_blocks_and_writes_marker_on_robocopy_error() {
        let session = temp_session("robocopy-error");
        let err = mirror_or_incomplete(
            &session,
            Err(MigrateError::Other("robocopy.exe not found".into())),
            "restore mysql/data from cold snapshot",
        )
        .expect_err("should propagate robocopy failure");
        let msg = err.to_string();
        assert!(msg.contains("Rollback production"), "{msg}");
        assert!(msg.contains("robocopy.exe not found"), "{msg}");
        assert!(marker_path(&session).is_file());
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    #[test]
    fn mirror_or_incomplete_passes_through_on_success_without_marker() {
        let session = temp_session("success");
        let result = mirror_or_incomplete(
            &session,
            Ok(robocopy_result(Some(0))),
            "promote preview to production",
        );
        assert!(result.is_ok());
        assert!(!marker_path(&session).exists());
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    #[test]
    fn ensure_not_promote_incomplete_passes_when_no_marker() {
        let session = temp_session("no-marker");
        assert!(ensure_not_promote_incomplete(&session).is_ok());
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    #[test]
    fn ensure_not_promote_incomplete_blocks_when_marker_present() {
        let session = temp_session("marker-present");
        let marker = marker_path(&session);
        std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
        std::fs::write(&marker, "{}").unwrap();
        let err = ensure_not_promote_incomplete(&session).expect_err("should block");
        let msg = err.to_string();
        assert!(msg.contains("RollbackProduction"), "{msg}");
        assert!(msg.contains("promote-incomplete.json"), "{msg}");
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    // ColdDbSnapshot is used because its live path fails on the
    // StopProductionServices ordering check before reading anything, so
    // "went live" is observable here without touching real services/files.
    fn ctx_with(authorization: Option<ProductionAuthorization>) -> WizardContext {
        WizardContext {
            allow_production_writes: false,
            allow_production_reads: false,
            authorization,
        }
    }

    #[test]
    fn authorization_for_this_session_enables_live_steps() {
        let mut session = temp_session("auth-live");
        let ctx = ctx_with(Some(ProductionAuthorization::granted_for_test(&session)));
        assert_eq!(ctx.resolve_access(&session), (true, true));
        let err = run_step(&mut session, WizardStepId::ColdDbSnapshot, &ctx)
            .expect_err("live path should hit the ordering gate");
        assert!(err.to_string().contains("StopProductionServices has not completed"), "{err}");
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    #[test]
    fn authorization_for_another_session_still_dry_runs() {
        let mut session = temp_session("auth-foreign");
        let mut other = session.clone();
        other.created_at = session.created_at - chrono::Duration::seconds(5);
        let ctx = ctx_with(Some(ProductionAuthorization::granted_for_test(&other)));
        assert_eq!(ctx.resolve_access(&session), (false, false));
        let report = run_step(&mut session, WizardStepId::ColdDbSnapshot, &ctx).unwrap();
        assert!(report.dry_run);
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    fn completed(step: WizardStepId, outcome: StepOutcome) -> crate::cutover_wizard::session::StepRecord {
        crate::cutover_wizard::session::StepRecord {
            step,
            outcome,
            at: Utc::now(),
            summary: String::new(),
            report_path: None,
        }
    }

    // These call the live promote path directly; every case is blocked by
    // a pre-rename check, so nothing is copied or renamed.
    #[test]
    fn promote_refuses_a_preview_that_did_not_complete() {
        let mut session = temp_session("promote-preview-incomplete");
        session
            .history
            .push(completed(WizardStepId::StopProductionServices, StepOutcome::Completed));
        let preview = session
            .work_root
            .join("cutover-wizard")
            .join("promotion-preview")
            .join(&session.staged_version);
        std::fs::create_dir_all(&preview).unwrap();
        session
            .history
            .push(completed(WizardStepId::AssemblyPreview, StepOutcome::Failed));
        let err = run_promote_tree(&mut session, false, true).unwrap_err();
        assert!(err.to_string().contains("Assembly preview has not completed"), "{err}");
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    #[test]
    fn promote_refuses_after_a_failed_snapshot_attempt() {
        let mut session = temp_session("promote-snapshot-failed");
        let preview = session
            .work_root
            .join("cutover-wizard")
            .join("promotion-preview")
            .join(&session.staged_version);
        std::fs::create_dir_all(&preview).unwrap();
        session.history.extend([
            completed(WizardStepId::StopProductionServices, StepOutcome::Completed),
            completed(WizardStepId::AssemblyPreview, StepOutcome::Completed),
            completed(WizardStepId::ReviewConfigDifferences, StepOutcome::Completed),
            completed(WizardStepId::ColdDbSnapshot, StepOutcome::Completed),
            completed(WizardStepId::ColdDbSnapshot, StepOutcome::Failed),
        ]);
        let err = run_promote_tree(&mut session, false, true).unwrap_err();
        assert!(err.to_string().contains("last Cold DB snapshot attempt failed"), "{err}");
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    #[test]
    fn promote_requires_a_review_newer_than_the_latest_preview() {
        let mut session = temp_session("promote-review-stale");
        let preview = session
            .work_root
            .join("cutover-wizard")
            .join("promotion-preview")
            .join(&session.staged_version);
        std::fs::create_dir_all(&preview).unwrap();
        let mut review = completed(WizardStepId::ReviewConfigDifferences, StepOutcome::Completed);
        review.at = Utc::now() - chrono::Duration::minutes(5);
        session.history.extend([
            completed(WizardStepId::StopProductionServices, StepOutcome::Completed),
            review,
            // Preview rebuilt after the review: the review no longer counts.
            completed(WizardStepId::AssemblyPreview, StepOutcome::Completed),
        ]);
        let err = run_promote_tree(&mut session, false, true).unwrap_err();
        assert!(err.to_string().contains("haven't been reviewed"), "{err}");
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    #[test]
    fn review_step_needs_a_differences_report() {
        let session = temp_session("review-no-report");
        let err = run_review_config_differences(&session).unwrap_err();
        assert!(err.to_string().contains("run Assembly preview first"), "{err}");
    }

    #[test]
    fn review_step_summarizes_the_report() {
        let mut session = temp_session("review-ok");
        session
            .history
            .push(completed(WizardStepId::AssemblyPreview, StepOutcome::Completed));
        let diff = crate::config_diff::ConfigDifferences {
            carried_over: vec!["apache/conf/extra/httpd-vhosts.conf".into()],
            files_only_in_current: vec!["apache/conf/ssl.crt/site.crt".into()],
            files: vec![],
        };
        crate::config_diff::save(&diff, &config_differences_path(&session)).unwrap();
        let report = run_review_config_differences(&session).unwrap();
        assert!(report.summary.contains("1 item(s) from the current install will not be carried over"), "{}", report.summary);
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    fn write_marker(session: &CutoverWizardSession) {
        let marker = marker_path(session);
        std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
        std::fs::write(&marker, "{}").unwrap();
    }

    #[test]
    fn stale_marker_is_cleared_when_production_was_never_renamed() {
        let mut session = temp_session("marker-stale");
        session.production_root = session.work_root.join("prod");
        session.rollback_root = session.work_root.join("rollback-absent");
        std::fs::create_dir_all(&session.production_root).unwrap();
        write_marker(&session);
        assert!(ensure_not_promote_incomplete(&session).is_ok());
        assert!(!marker_path(&session).exists());
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    #[test]
    fn marker_without_saved_promote_flag_still_allows_rollback() {
        // Crash right after the rename, before promote_live_completed was
        // saved: production gone, rollback tree present, marker present.
        let mut session = temp_session("marker-crash");
        session.production_root = session.work_root.join("prod-gone");
        session.rollback_root = session.work_root.join("rollback");
        std::fs::create_dir_all(&session.rollback_root).unwrap();
        write_marker(&session);
        assert!(ensure_not_promote_incomplete(&session).is_err(), "must still block Start");
        let report = run_rollback_production(&mut session, true, false).unwrap();
        assert!(!report.skipped, "rollback must be offered, not skipped");
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    #[test]
    fn failed_rename_leaves_no_marker_behind() {
        let mut session = temp_session("marker-rename-fails");
        session.production_root = session.work_root.join("prod-does-not-exist");
        session.rollback_root = session.work_root.join("rollback");
        std::fs::create_dir_all(&session.work_root).unwrap();
        let preview = session.work_root.join("preview");
        let snapshot = session.work_root.join("snapshot");
        assert!(promote_after_rename(&mut session, &preview, &snapshot, vec![]).is_err());
        assert!(!marker_path(&session).exists());
        assert!(!session.promote_live_completed);
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    fn closed_port() -> u16 {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        port
    }

    #[test]
    fn health_check_skips_when_production_was_not_started_live() {
        let session = temp_session("health-skip");
        let report = run_health_check(&session).unwrap();
        assert!(report.skipped);
    }

    #[test]
    fn health_check_blocks_without_a_baseline() {
        let mut session = temp_session("health-no-baseline");
        session
            .history
            .push(completed(WizardStepId::StartProductionServices, StepOutcome::Completed));
        let err = run_health_check(&session).unwrap_err();
        assert!(err.to_string().contains("no health baseline"), "{err}");
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    #[test]
    fn health_check_passes_when_nothing_that_worked_broke() {
        let mut session = temp_session("health-pass");
        session
            .history
            .push(completed(WizardStepId::StartProductionServices, StepOutcome::Completed));
        // Baseline where nothing was answering (closed local ports), so a
        // recheck that also gets nothing is not a regression.
        let port = closed_port();
        let baseline = crate::health::HealthSnapshot {
            taken_at: Utc::now(),
            http: vec![crate::health::HttpProbe {
                url: format!("http://127.0.0.1:{port}/"),
                host_header: None,
                status: None,
                error: Some("refused".into()),
            }],
            db: crate::health::DbProbe {
                port: closed_port(),
                responding: false,
                detail: String::new(),
            },
            weak_http_baseline: true,
        };
        crate::health::save(&baseline, &health_baseline_path(&session)).unwrap();
        let report = run_health_check(&session).unwrap();
        assert!(!report.skipped && !report.dry_run);
        assert!(report.summary.contains("No regressions"), "{}", report.summary);
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    #[test]
    fn health_steps_sit_around_the_maintenance_window() {
        let order = WizardStepId::all_in_order();
        let pos = |s| order.iter().position(|x| *x == s).unwrap();
        assert!(pos(WizardStepId::CaptureHealthBaseline) < pos(WizardStepId::StopProductionServices));
        assert!(pos(WizardStepId::HealthCheck) > pos(WizardStepId::StartProductionServices));
        assert!(pos(WizardStepId::HealthCheck) < pos(WizardStepId::Complete));
    }

    #[test]
    fn step_list_reports_live_modes_only_with_resolved_access() {
        let modes = |w, r| -> Vec<String> {
            list_step_descriptions(w, r)
                .into_iter()
                .filter(|d| d.touches_production || d.reads_production)
                .map(|d| d.default_mode)
                .collect()
        };
        assert!(modes(false, false).iter().all(|m| m == "dry_run"));
        assert!(modes(true, true).iter().all(|m| m == "live"));
    }

    #[test]
    fn snapshot_is_unusable_when_either_side_never_ran() {
        assert!(snapshot_is_stale(None, None));
        assert!(snapshot_is_stale(Some(Utc::now()), None));
        assert!(snapshot_is_stale(None, Some(Utc::now())));
    }

    #[test]
    fn snapshot_not_stale_when_snapshot_taken_after_last_stop() {
        let stop = Utc::now();
        let snap = stop + chrono::Duration::seconds(30);
        assert!(!snapshot_is_stale(Some(stop), Some(snap)));
    }

    #[test]
    fn snapshot_stale_when_production_stopped_again_after_snapshot() {
        let snap = Utc::now();
        let stop = snap + chrono::Duration::seconds(30);
        assert!(snapshot_is_stale(Some(stop), Some(snap)));
    }
}
