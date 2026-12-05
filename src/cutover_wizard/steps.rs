use chrono::Utc;
#[cfg(test)]
#[path = "current_review_tests.rs"]
mod current_review_tests;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::Duration;

use crate::cutover::{
    build_plan, run_backup_services, run_gates_scoped, CutoverOptions, GateScope, DECISION_NO_GO,
};
use crate::cutover_wizard::assembly::{apply_htdocs_overlay, load_profile};
use crate::cutover_wizard::lock::acquire_session_lock;
use crate::cutover_wizard::safety::{
    production_reads_allowed, production_writes_allowed, reads_blocked_error, writes_blocked_error,
    ProductionAuthorization,
};
use crate::cutover_wizard::session::{
    last_completed_at, record_step, save_session, step_completed, CutoverWizardSession,
    StepOutcome, WizardStepId,
};
use crate::elevation::require_elevated;
use crate::error::{MigrateError, Result};
use crate::jobs::{
    robocopy_mirror_preserving_acls_scoped, robocopy_mirror_scoped, robocopy_xampp_files,
    RobocopyResult,
};
use crate::production_config::{
    ensure_production_configs, production_root_config_problems, write_production_configs,
};
use crate::rehearse::CheckStatus;
use crate::services::wait_for_service_state;
use crate::stage::staged_xampp_root;
use crate::test_db::stop_test_database;

/// How long to wait for `sc.exe stop`/`start` to actually take effect before
/// treating it as failed. `sc.exe`'s own exit code only reflects whether the
/// request was accepted, not whether the service got there.
const STOP_SERVICE_TIMEOUT: Duration = Duration::from_secs(30);
/// A large MariaDB can take minutes to flush and stop (MariaDB mode allows
/// the same).
const MARIADB_STOP_TIMEOUT: Duration = Duration::from_secs(300);
/// Antivirus or an Explorer window can hold a handle briefly.
const RENAME_TIMEOUT: Duration = Duration::from_secs(30);
const START_SERVICE_TIMEOUT: Duration = Duration::from_secs(45);
/// Kept free on the XAMPP drive on top of the promoted tree and data.
const PROMOTE_FREE_SPACE_MARGIN: u64 = 1 << 30;

/// sc.exe exits with the Win32 error code. These mean the service is already
/// in (or moving to) the wanted state; the caller's wait confirms it.
/// 1056 ERROR_SERVICE_ALREADY_RUNNING, 1061 ERROR_SERVICE_CANNOT_ACCEPT_CTRL
/// (start/stop pending), 1062 ERROR_SERVICE_NOT_ACTIVE.
fn sc_exit_ok(code: Option<i32>) -> bool {
    matches!(code, Some(0 | 1056 | 1061 | 1062))
}

fn run_sc(args: &[&str]) -> Result<()> {
    let label = format!("sc.exe {}", args.join(" "));
    let status = crate::platform::output_with_timeout(
        crate::platform::command("sc.exe").args(args),
        crate::platform::SHORT_TIMEOUT,
    )
    .map(|o| o.status)
    .map_err(|e| MigrateError::GateBlocked(format!("{label} failed: {e}")))?;
    if !sc_exit_ok(status.code()) {
        return Err(MigrateError::GateBlocked(format!(
            "{label} returned exit code {}",
            status.code().unwrap_or(-1)
        )));
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StepRunReport {
    pub step: WizardStepId,
    pub summary: String,
    pub dry_run: bool,
    pub skipped: bool,
    pub report_path: Option<PathBuf>,
    pub planned_commands: Vec<String>,
}

/// How a wizard step was invoked (GUI always uses the default).
#[derive(Debug, Clone, Copy, Default)]
pub struct RunStepOptions {
    /// CLI passed `--step` instead of running `session.current_step`.
    pub explicit_step: bool,
    /// Allow `--step` to name a step other than `current_step` (gates still required).
    pub force_step: bool,
}

pub struct WizardContext {
    /// Settings/CLI flag; only takes effect together with the env var.
    pub allow_production_writes: bool,
    pub allow_production_reads: bool,
    /// In-app opt-in (GUI). Grants writes and reads, but only for the
    /// session it was created for.
    pub authorization: Option<ProductionAuthorization>,
    /// MariaDB root password, for `mariadb-upgrade` after a series change.
    /// Never stored.
    pub db_password: Option<String>,
}

impl WizardContext {
    /// The password given for this run, else `XAMPP_TOOLBOX_DB_PASSWORD`.
    pub(crate) fn db_password(&self) -> Option<String> {
        self.db_password
            .clone()
            .filter(|p| !p.is_empty())
            .or_else(|| std::env::var("XAMPP_TOOLBOX_DB_PASSWORD").ok())
    }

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
    if live {
        crate::services::resolve_production_services(root)
    } else {
        Ok(("Apache2.4 (preview)".into(), "mysql (preview)".into()))
    }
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
fn require_preflight_gates(session: &CutoverWizardSession, step: WizardStepId) -> Result<()> {
    match step {
        WizardStepId::Initialize
        | WizardStepId::ReviewServiceRegistrations
        | WizardStepId::HandleCorruptDatabases
        | WizardStepId::RunGates
        | WizardStepId::RollbackProduction => Ok(()),
        _ if step_completed(session, WizardStepId::RunGates) => Ok(()),
        _ => Err(MigrateError::GateBlocked(
            "cutover pre-flight gates have not completed in this session; run RunGates \
             (or complete the wizard in order) before this step"
                .into(),
        )),
    }
}

pub(crate) fn run_step_locked(
    session: &mut CutoverWizardSession,
    step: WizardStepId,
    ctx: &WizardContext,
) -> Result<StepRunReport> {
    if session.accepted_at.is_some()
        && matches!(
            step,
            WizardStepId::StopProductionServices | WizardStepId::PromoteTree
        )
    {
        return Err(MigrateError::GateBlocked("this wizard session was already accepted; initialize a fresh session before another maintenance window; nothing was stopped".into()));
    }
    require_preflight_gates(session, step)?;
    if step != WizardStepId::RollbackProduction && rollback_restart_pending(session)? {
        return Err(MigrateError::GateBlocked("rollback restored the files but service recovery is still pending; retry Rollback production before continuing".into()));
    }
    let (writes_ok, reads_ok) = ctx.resolve_access(session);
    // Not before a rollback: putting the old install back must never wait
    // on another work folder.
    if writes_ok && step.touches_production() && step != WizardStepId::RollbackProduction {
        crate::install_registry::claim(
            &session.production_root,
            &session.work_root,
            crate::install_registry::Scope::Upgrade,
        )?;
    }
    let result: Result<StepRunReport> = match step {
        WizardStepId::Initialize => run_initialize(session, writes_ok),
        WizardStepId::ReviewServiceRegistrations => run_review_service_registrations_step(session),
        WizardStepId::HandleCorruptDatabases => {
            crate::cutover_wizard::repair::run_handle_corrupt_databases_step(
                session, ctx, !writes_ok, writes_ok,
            )
        }
        WizardStepId::RunGates => run_gates_step(session),
        WizardStepId::WriteCutoverPlan => run_plan_step(session),
        WizardStepId::BackupServices => run_backup_services_step(session),
        WizardStepId::ColdDbSnapshot => run_cold_db_snapshot(session, !reads_ok, reads_ok),
        WizardStepId::StopTestStack => run_stop_test_stack(session),
        WizardStepId::AssemblyPreview => run_assembly_preview(session),
        WizardStepId::ReviewConfigDifferences => run_review_config_differences(session),
        WizardStepId::CaptureHealthBaseline => {
            run_capture_health_baseline(session, !reads_ok, reads_ok)
        }
        WizardStepId::HealthCheck => run_health_check(session, !reads_ok, reads_ok),
        WizardStepId::StopProductionServices => {
            let (apache, mysql) = services_for_step(&session.production_root, writes_ok)?;
            let checked = if writes_ok {
                check_before_stop(session, ctx)
            } else {
                Ok(())
            };
            checked.and_then(|()| {
                let shutdown = if writes_ok && needs_upgrade_shutdown(session) {
                    require_elevated("Stopping production services")?;
                    Some(crate::mariadb_update::shutdown::UpgradeShutdown::begin(
                        &session.production_root,
                        ctx.db_password().as_deref(),
                    )?)
                } else {
                    None
                };
                let password = ctx.db_password();
                let restore_mode = |shutdown: &crate::mariadb_update::shutdown::UpgradeShutdown| {
                    shutdown.restore(&session.production_root, password.as_deref())
                };
                stop_with_shutdown_proof(session, shutdown, restore_mode, || {
                    run_stop_production(
                        session,
                        !writes_ok,
                        writes_ok,
                        &[
                            (apache.as_str(), STOP_SERVICE_TIMEOUT),
                            (mysql.as_str(), MARIADB_STOP_TIMEOUT),
                        ],
                    )
                })
            })
        }
        WizardStepId::PromoteTree => run_promote_tree(session, !writes_ok, writes_ok),
        WizardStepId::ValidateProduction => run_validate_production(session, !reads_ok, reads_ok),
        WizardStepId::StartProductionServices => {
            let (apache, mysql) = services_for_step(&session.production_root, writes_ok)?;
            // After the swap the old tree is the rollback copy.
            let upgrade = crate::mariadb_update::series_upgrade(
                &session.rollback_root,
                &session.production_root,
            )
            .is_some();
            run_start_production(
                session,
                !writes_ok,
                writes_ok,
                &start_sequence(&mysql, &apache, upgrade),
                ctx.db_password().as_deref(),
            )
        }
        // Never interrupt a rollback: a half-restored production is the
        // worst state this tool can leave behind. A panic becomes an error,
        // so the failure is recorded and recovery is offered.
        WizardStepId::RollbackProduction => crate::jobs::uncancellable_guarded(|| {
            run_rollback_production(session, !writes_ok, writes_ok)
        }),
        WizardStepId::Complete => run_complete(session, !writes_ok),
    };
    let report = match result {
        Ok(report) => report,
        Err(e) => {
            let e = if matches!(
                step,
                WizardStepId::StopProductionServices
                    | WizardStepId::ColdDbSnapshot
                    | WizardStepId::PromoteTree
                    | WizardStepId::ValidateProduction
                    | WizardStepId::StartProductionServices
            ) && super::maintenance::pending(session).unwrap_or(true)
            {
                MigrateError::GateBlocked(format!("{e}. Production services may be stopped. Use Start production again / Rollback production to restart the original install before promotion, or restore the previous tree after promotion; recovery remains pending until startup is confirmed"))
            } else {
                e
            };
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
    } else if report.dry_run && (step.touches_production() || step.reads_production()) {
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
    run_step_with_options(session, step, ctx, RunStepOptions::default())
}

pub fn run_step_with_options(
    session: &mut CutoverWizardSession,
    step: WizardStepId,
    ctx: &WizardContext,
    options: RunStepOptions,
) -> Result<StepRunReport> {
    if options.explicit_step && step != session.current_step && !options.force_step {
        return Err(MigrateError::GateBlocked(format!(
            "wizard step {:?} is not the session's current step ({:?}); pass --force-step to override",
            step,
            session.current_step
        )));
    }
    crate::work_root_guard::assert_wizard_step_may_start(&session.work_root)?;
    crate::safety_io::separate(&session.production_root, &session.work_root)?;
    let _production = crate::safety_io::operation_lock(&session.production_root)?;
    crate::phpmyadmin_update::storage_repair::ensure_no_pending(&session.work_root)?;
    crate::component_swap::ensure_no_component_update_open(&session.work_root)?;
    // Held for the whole step, not just the final save_session() write: two
    // CLI/GUI processes running *different* steps concurrently against the
    // same session is exactly the interleaving this guards against, not
    // just two writes landing at the same instant.
    let _lock = acquire_session_lock(&session.work_root)?;
    if let Some(current) = crate::cutover_wizard::session::load_session(&session.work_root) {
        if current.created_at != session.created_at || current.revision != session.revision {
            return Err(MigrateError::GateBlocked(
                "session changed while waiting; reload it before running a step".into(),
            ));
        }
    }
    let report = run_step_locked(session, step, ctx)?;
    // Completing the wizard accepts the swapped-in install. The automatic
    // upgrade runs Complete itself and accepts only when it's finalized
    // (`accept_promoted_install`), so it isn't done here for it.
    if step == WizardStepId::Complete
        && !report.dry_run
        && session.promote_live_completed
        && session.accepted_at.is_none()
    {
        session.accepted_at = Some(Utc::now());
        save_session(session)?;
    }
    Ok(report)
}

/// Closes the rollback window of a promoted install (see
/// `CutoverWizardSession::accepted_at`). Nothing if no promote is recorded.
pub fn accept_promoted_install(session: &mut CutoverWizardSession) -> Result<()> {
    if session.promote_live_completed && session.accepted_at.is_none() {
        session.accepted_at = Some(Utc::now());
        save_session(session)?;
    }
    Ok(())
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
        report_path: Some(crate::cutover_wizard::session::session_path(
            &session.work_root,
        )),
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

/// Read-only: lists registrations and either auto-confirms the common case
/// (exactly 2 matches, nothing confirmed yet) or requires the operator to
/// have called `cutover_wizard_confirm_service_registrations` first.
/// Never blocks the wizard on an unexpected count by itself — it only
/// records what was confirmed and names what wasn't, same as the existing
/// "Production services" gate note staying `Review`, not `Blocker`.
fn run_review_service_registrations_step(
    session: &mut CutoverWizardSession,
) -> Result<StepRunReport> {
    let found = crate::cutover::list_production_service_registrations(&session.production_root)?;
    if session.confirmed_service_registrations.is_empty() {
        if found.len() == 2 {
            session.confirmed_service_registrations =
                found.iter().map(|s| s.name.clone()).collect();
            save_session(session)?;
        } else {
            return Err(MigrateError::GateBlocked(format!(
                "{} referencing the production path (expected 2); review them \
                 and confirm which are expected before continuing",
                crate::plural(found.len(), "service registration")
            )));
        }
    }
    let unmarked: Vec<&str> = found
        .iter()
        .filter(|s| {
            !session
                .confirmed_service_registrations
                .iter()
                .any(|c| c.eq_ignore_ascii_case(&s.name))
        })
        .map(|s| s.name.as_str())
        .collect();
    let summary = if unmarked.is_empty() {
        format!(
            "Confirmed {}: {}",
            crate::plural(
                session.confirmed_service_registrations.len(),
                "service registration"
            ),
            session.confirmed_service_registrations.join(", ")
        )
    } else {
        format!(
            "Confirmed {}: {}; NOT confirmed (unexpected): {}",
            crate::plural(
                session.confirmed_service_registrations.len(),
                "service registration"
            ),
            session.confirmed_service_registrations.join(", "),
            unmarked.join(", ")
        )
    };
    Ok(StepRunReport {
        step: WizardStepId::ReviewServiceRegistrations,
        skipped: false,
        summary,
        dry_run: false,
        report_path: None,
        planned_commands: vec![],
    })
}

/// Stages which listed service registrations the operator confirmed are
/// expected, ahead of running `ReviewServiceRegistrations`. Mirrors
/// `acknowledge_weak_health_baseline`'s shape: a standalone, session-locked
/// action outside the generic step dispatch, since it carries a payload the
/// dispatch match (keyed only on `WizardStepId`) has no room for.
pub fn confirm_service_registrations(
    session: &mut CutoverWizardSession,
    confirmed: Vec<String>,
) -> Result<()> {
    let _lock = acquire_session_lock(&session.work_root)?;
    if let Some(current) = crate::cutover_wizard::session::load_session(&session.work_root) {
        if current.created_at != session.created_at || current.revision != session.revision {
            return Err(MigrateError::GateBlocked(
                "session changed; reload it before confirming service registrations".into(),
            ));
        }
    }
    session.confirmed_service_registrations = confirmed;
    save_session(session)
}

fn run_backup_services_step(session: &CutoverWizardSession) -> Result<StepRunReport> {
    let report = run_backup_services(&session.work_root, Some(&session.production_root), vec![])?;
    Ok(StepRunReport {
        step: WizardStepId::BackupServices,
        skipped: false,
        summary: format!(
            "Backed up {} under work root",
            crate::plural(report.services.len(), "service")
        ),
        dry_run: false,
        report_path: Some(report.backup_dir),
        planned_commands: vec![],
    })
}

fn run_stop_test_stack(session: &CutoverWizardSession) -> Result<StepRunReport> {
    // The test site too: started from Advanced or the upgrade's testing page,
    // it would otherwise keep serving through the cutover with no database.
    crate::apache_smoke::stop_test_apache(&session.work_root)?;
    stop_test_database(&session.work_root, &session.staged_version)?;
    Ok(StepRunReport {
        step: WizardStepId::StopTestStack,
        skipped: false,
        summary: "Stopped the test site and the isolated test MariaDB (if they were running)"
            .into(),
        dry_run: false,
        report_path: None,
        planned_commands: vec![],
    })
}

fn run_assembly_preview(session: &CutoverWizardSession) -> Result<StepRunReport> {
    let messages = crate::carry_forward::load_decisions(&session.work_root)?.carry_mailpit_messages;
    if messages {
        crate::mailpit_update::carry::require_stopped(
            &crate::module_process::LiveProcesses,
            &session.production_root,
        )?;
    }
    let staged = staged_xampp_root(&session.work_root, &session.staged_version);
    if !staged.is_dir() {
        return Err(MigrateError::Other(
            "staged XAMPP not found; run stage first".into(),
        ));
    }
    crate::stage::require_complete_stage(&staged)?;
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
    crate::jobs::report_progress("Copying staged XAMPP tree into promotion preview");
    let preview_copy = robocopy_xampp_files(&staged, &preview, &log)?;
    crate::jobs::require_robocopy_integrity(&preview_copy, "assembly preview from staged tree")?;
    let production_configs = write_production_configs(
        &session.work_root,
        &session.staged_version,
        &preview,
        &session.production_root,
    )?;
    let mut carried_over = crate::config_diff::carry_over(&session.production_root, &preview)?;
    // This app's own Local HTTPS and Local domains setup, which the new
    // XAMPP's configs don't have.
    carried_over.extend(crate::local_https::carry_into_preview(
        &session.production_root,
        &preview,
    )?);
    carried_over.extend(crate::local_sites::carry_into_preview(
        &session.production_root,
        &preview,
    )?);
    // Mailpit, when this app set it up; messages are carried only by choice.
    carried_over.extend(crate::mailpit_update::carry::carry_with_messages(
        &crate::module_process::LiveProcesses,
        &session.production_root,
        &preview,
        messages,
    )?);
    // What the person chose to carry forward (settings, files, folders the
    // new install wouldn't otherwise have); the choices are made on the
    // review page and applied every time the preview is built.
    let carry =
        crate::carry_forward::assemble(&session.work_root, &session.production_root, &preview)?;
    carried_over.extend(carry.carried.iter().map(|id| format!("chosen: {id}")));
    let profile = load_profile(&session.work_root)?;
    let overlay = apply_htdocs_overlay(&session.work_root, &session.production_root, &preview)?;
    let kept_php_note = crate::php_update::kept::carry_into_preview(
        &session.production_root,
        &session.work_root,
        &preview,
    )?;
    let overlay_log = overlay.log;
    let dashboard = overlay.dashboard;
    ensure_production_configs(&preview, &session.work_root)?;
    // A carried config naming a certificate the new install won't have would
    // stop Apache starting after the swap: refuse before any downtime.
    super::cert_refs::require_referenced_certificates(&preview, &session.production_root)?;
    let differences = crate::config_diff::compare(&session.production_root, &preview);
    let differences_path = config_differences_path(session);
    crate::config_diff::save(&differences, &differences_path)?;
    // What the preview was built from; checked again before downtime.
    let fingerprint = crate::config_diff::production_fingerprint(&session.production_root)?;
    crate::safety_io::atomic_write(
        &preview_fingerprint_path(session),
        &serde_json::to_vec_pretty(&fingerprint)?,
    )?;
    let manifest_path = session
        .work_root
        .join("cutover-wizard")
        .join("promotion-preview-manifest.json");
    let (htdocs_max_depth, htdocs_max_files) = crate::file_inventory::htdocs_reconcile_limits();
    let prod_htdocs = session.production_root.join("htdocs");
    crate::jobs::report_progress(&format!(
        "Scanning production htdocs for promote limits (depth {htdocs_max_depth}, up to {htdocs_max_files} files)"
    ));
    let htdocs_scan = crate::file_inventory::scan_htdocs_for_promote(
        &prod_htdocs,
        htdocs_max_depth,
        htdocs_max_files,
    )?;
    let manifest = serde_json::json!({
        "created_at": Utc::now(),
        "source_staged": staged,
        "preview_dir": preview,
        "production_configs_written": production_configs,
        "carried_over_from_production": carried_over,
        "carry_choices_not_applied": carry.skipped,
        "config_differences": differences_path,
        "assembly_profile": profile,
        "htdocs_overlay_log": overlay_log,
        "xampp_dashboard": dashboard,
        "htdocs_reconcile_limits": {
            "max_depth": htdocs_max_depth,
            "max_files": htdocs_max_files,
        },
        "htdocs_scan": htdocs_scan,
        "htdocs_scan_risk": htdocs_scan.risk_label(),
        "note": "Preview only — production tree is untouched",
    });
    std::fs::write(&manifest_path, serde_json::to_string_pretty(&manifest)?)?;
    let htdocs_note = match htdocs_scan.risk_label() {
        "over_limit" => format!(
            " WARNING: production htdocs exceeds promote reconcile limits ({} files, depth {}); \
             raise them in Settings → Promote / htdocs reconcile limits, or promote will refuse — see {}",
            htdocs_scan.file_count,
            htdocs_scan.max_depth_seen,
            manifest_path.display()
        ),
        "near_limit" => format!(
            " Note: htdocs is near promote reconcile limits ({} files, depth {}).",
            htdocs_scan.file_count, htdocs_scan.max_depth_seen
        ),
        _ => String::new(),
    };
    let dashboard_note = match (dashboard.from_new_install, dashboard.only_in_current.len()) {
        (false, _) => String::new(),
        (true, 0) => " The new version's XAMPP dashboard (htdocs\\dashboard) replaces the current one.".to_string(),
        (true, n) => format!(
            " The new version's XAMPP dashboard (htdocs\\dashboard) replaces the current one; {} only \
             the current dashboard has are not carried (listed in {}; they stay in the backup and the rollback folder).",
            crate::plural(n, "file"),
            manifest_path.display()
        ),
    };
    crate::diagnostics::record(
        "dashboard_decided",
        "cutover_wizard",
        &format!(
            "from the new install: {}; files only in the current dashboard: {}",
            dashboard.from_new_install,
            dashboard.only_in_current.len()
        ),
    );
    Ok(StepRunReport {
        step: WizardStepId::AssemblyPreview,
        skipped: false,
        summary: format!(
            "Copied staged tree to preview at {} (not production). Config differences: {}. Review {} before continuing.{}{} {}",
            preview.display(),
            differences.summary(),
            differences_path.display(),
            htdocs_note,
            dashboard_note,
            kept_php_note
        ),
        dry_run: false,
        report_path: Some(manifest_path),
        planned_commands: vec![],
    })
}

/// Recomputes the display report against the current preview. The assembly
/// report is an immutable drift baseline until Assembly preview runs again.
/// `None` when no preview exists.
pub fn refresh_config_differences(
    session: &CutoverWizardSession,
) -> Result<Option<crate::config_diff::ConfigDifferences>> {
    let preview = session
        .work_root
        .join("cutover-wizard")
        .join("promotion-preview")
        .join(&session.staged_version);
    if !preview.is_dir() {
        return Ok(None);
    }
    let differences = crate::config_diff::compare(&session.production_root, &preview);
    crate::config_diff::save(
        &differences,
        &session
            .work_root
            .join("cutover-wizard/config-differences-current.json"),
    )?;
    crate::diagnostics::record(
        "config_differences_refreshed",
        "cutover_wizard",
        &format!(
            "{} won't carry over ({} of your own files, {} replaced, {} review-only); preview {}",
            crate::plural(differences.not_carried_over_count(), "item"),
            differences.content_only_in_current.len() + differences.files_only_in_current.len(),
            differences.files_differing.len(),
            differences.files_differing_for_review.len(),
            preview.display()
        ),
    );
    Ok(Some(differences))
}

fn config_differences_path(session: &CutoverWizardSession) -> PathBuf {
    session
        .work_root
        .join("cutover-wizard")
        .join("config-differences.json")
}

fn preview_fingerprint_path(session: &CutoverWizardSession) -> PathBuf {
    session
        .work_root
        .join("cutover-wizard")
        .join("preview-production-fingerprint.json")
}

/// Production must still be what Assembly preview was built from: a config
/// edit, a component update or a local-domain change made since would be
/// silently replaced by the promote. A preview without a record (older
/// session) must be rebuilt.
pub(crate) fn ensure_production_matches_preview(session: &CutoverWizardSession) -> Result<()> {
    let preview = session
        .work_root
        .join("cutover-wizard/promotion-preview")
        .join(&session.staged_version);
    crate::php_update::kept::verify_carry(&session.production_root, &session.work_root, &preview)?;
    let path = preview_fingerprint_path(session);
    let raw = std::fs::read(&path).map_err(|_| {
        MigrateError::GateBlocked(
            "the preview doesn't record what it was built from; run Assembly preview again".into(),
        )
    })?;
    let recorded: std::collections::BTreeMap<String, String> = serde_json::from_slice(&raw)
        .map_err(|_| {
            MigrateError::GateBlocked(format!(
                "{} is damaged; run Assembly preview again",
                path.display()
            ))
        })?;
    let changed = crate::config_diff::production_drift(&session.production_root, &recorded)?;
    if !changed.is_empty() {
        return Err(MigrateError::GateBlocked(format!(
            "production changed after Assembly preview ({}); the upgrade would replace those changes. Run Assembly \
             preview (and Review) again so the new install includes them",
            changed.join(", ")
        )));
    }
    ensure_no_unreviewed_content(session)
}

/// Content production gained after the preview (new mail under a vendor
/// folder, an edited `sendmail.ini`) isn't in the reviewed report, and the
/// promote would leave it only in the rollback folder. A missing preview is
/// refused by Promote and the pre-stop checks themselves.
fn ensure_no_unreviewed_content(session: &CutoverWizardSession) -> Result<()> {
    let preview = session
        .work_root
        .join("cutover-wizard")
        .join("promotion-preview")
        .join(&session.staged_version);
    if !preview.is_dir() {
        return Ok(());
    }
    let path = config_differences_path(session);
    let recorded: crate::config_diff::ConfigDifferences = std::fs::read(&path)
        .ok()
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .ok_or_else(|| {
            MigrateError::GateBlocked(format!(
                "{} is missing or damaged; run Assembly preview again",
                path.display()
            ))
        })?;
    let mut added =
        crate::config_diff::content_added_since(&session.production_root, &preview, &recorded);
    // A carried file or folder isn't in the report any more, so a change to
    // it in production since the preview was built is checked directly.
    added.extend(crate::carry_forward::stale_carried_content(
        &session.work_root,
        &session.production_root,
        &preview,
    ));
    if added.is_empty() {
        return Ok(());
    }
    Err(MigrateError::GateBlocked(format!(
        "production gained files after Assembly preview that the new install wouldn't include ({}); they'd be left \
         only in the rollback folder. Run Assembly preview (and Review) again so they're listed",
        crate::config_diff::short_list(&added)
    )))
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
    ensure_production_matches_preview(session)?;
    Ok(StepRunReport {
        step: WizardStepId::ReviewConfigDifferences,
        skipped: false,
        summary: format!(
            "Reviewed: {}. {} from the current install will not be carried over",
            differences.summary(),
            crate::plural(differences.not_carried_over_count() as usize, "item")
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
    session
        .work_root
        .join("cutover-wizard")
        .join("health-baseline.json")
}

/// `health-baseline.json` as the wizard writes it: the snapshot plus which
/// session captured it, and when. The extra fields sit beside the snapshot's
/// own, so `health::load` still reads the file.
#[derive(Serialize, Deserialize)]
struct SessionHealthBaseline {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session_created_at: Option<chrono::DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    captured_at: Option<chrono::DateTime<Utc>>,
    #[serde(flatten)]
    snapshot: crate::health::HealthSnapshot,
}

fn save_session_baseline(
    session: &CutoverWizardSession,
    snapshot: &crate::health::HealthSnapshot,
) -> Result<PathBuf> {
    let path = health_baseline_path(session);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let bound = SessionHealthBaseline {
        session_created_at: Some(session.created_at),
        captured_at: Some(snapshot.taken_at),
        snapshot: snapshot.clone(),
    };
    crate::safety_io::atomic_write(&path, serde_json::to_string_pretty(&bound)?.as_bytes())?;
    Ok(path)
}

/// This session's health baseline, or why it can't be used (a sentence
/// without advice; each caller says what to do). With `stopped_at`, the
/// baseline must also have been captured before that stop.
fn session_baseline(
    session: &CutoverWizardSession,
    stopped_at: Option<chrono::DateTime<Utc>>,
) -> std::result::Result<crate::health::HealthSnapshot, String> {
    let path = health_baseline_path(session);
    let raw = std::fs::read(&path).map_err(|e| {
        format!(
            "there is no health baseline from before the cutover ({} can't be read: {e})",
            path.display()
        )
    })?;
    let baseline: SessionHealthBaseline = serde_json::from_slice(&raw)
        .map_err(|e| format!("the health baseline {} is damaged ({e})", path.display()))?;
    let (Some(owner), Some(captured_at)) = (baseline.session_created_at, baseline.captured_at)
    else {
        return Err(format!(
            "the health baseline {} was saved by an older version of XAMPP Toolbox and doesn't record which wizard \
             session captured it, so it may describe a different moment than this upgrade",
            path.display()
        ));
    };
    if owner != session.created_at {
        return Err(format!(
            "the health baseline {} was captured by an earlier wizard session, not this one, so it may not show how \
             your sites worked just before this upgrade",
            path.display()
        ));
    }
    if stopped_at.is_some_and(|stopped| captured_at >= stopped) {
        return Err(format!(
            "the health baseline {} was captured after production was last stopped, so it doesn't show how your \
             sites worked before the upgrade",
            path.display()
        ));
    }
    Ok(baseline.snapshot)
}

/// A baseline captured once the promote has changed production, or while
/// production's services are stopped for the upgrade, would record the new
/// install or sites that are down, and Health check would then pass whatever
/// the upgrade broke.
fn capture_baseline_blocker(session: &CutoverWizardSession) -> Result<Option<String>> {
    if promote_changed_production(session) {
        return Ok(Some(
            "The new install has already replaced production, so a baseline captured now would describe the new \
             install instead of the one you had, and Health check couldn't see anything the upgrade broke. Run \
             Health check (it uses the baseline captured before the stop), or roll back production. Nothing was \
             captured"
                .into(),
        ));
    }
    if super::maintenance::pending(session)? {
        return Ok(Some(
            "Production's services are stopped for the upgrade, so a baseline captured now would show your sites as \
             down. Carry on with the upgrade (Health check uses the baseline captured before the stop), or bring the \
             original install back with Start production services or Rollback production and capture the baseline \
             again before the next stop. Nothing was captured"
                .into(),
        ));
    }
    Ok(None)
}

fn run_capture_health_baseline(
    session: &mut CutoverWizardSession,
    dry_run_reads: bool,
    reads_ok: bool,
) -> Result<StepRunReport> {
    if let Some(reason) = capture_baseline_blocker(session)? {
        return Err(MigrateError::GateBlocked(reason));
    }
    crate::health::require_readable_probe_file(&session.work_root)?;
    let planned = crate::health::health_targets(&session.production_root, &session.work_root)?
        .into_iter()
        .map(|t| t.url)
        .collect::<Vec<_>>();
    if dry_run_reads {
        return Ok(StepRunReport {
            step: WizardStepId::CaptureHealthBaseline,
            skipped: false,
            summary: "Dry run: would probe production HTTP URLs and MariaDB (enable production read access or authorize in the app)".into(),
            dry_run: true,
            report_path: None,
            planned_commands: planned,
        });
    }
    require_reads(reads_ok, "Capture health baseline")?;
    crate::jobs::report_progress("Checking production sites and MariaDB");
    let snapshot = crate::health::capture(&session.production_root, &session.work_root)?;
    let path = save_session_baseline(session, &snapshot)?;
    session.health_baseline_weak = snapshot.weak_http_baseline;
    session.health_baseline_db_ok = snapshot.db.responding;
    session.weak_baseline_acknowledged = false;
    crate::cutover_wizard::save_session(session)?;
    let ok = snapshot.responding_urls();
    let mut summary = format!(
        "Baseline: {ok} of {} answering 2xx/3xx; MariaDB {}",
        crate::plural(snapshot.http.len(), "URL"),
        if snapshot.db.responding {
            "responding"
        } else {
            "not responding"
        }
    );
    if !snapshot.apache_listen_endpoints.is_empty() {
        summary.push_str(&format!(
            "; Apache Listen: {}; MariaDB probe: {}",
            snapshot.apache_listen_endpoints.join(", "),
            snapshot
                .mariadb_endpoint_note
                .as_deref()
                .unwrap_or("unknown")
        ));
    }
    if snapshot.weak_http_baseline {
        summary.push_str(
            " — WARNING: no site URL returned 2xx/3xx; add URLs to cutover-wizard/health-probes.json \
             (or the GUI health probe list) before acknowledging, then post-cutover will require them to answer",
        );
        let probe_path = crate::health::health_probes_path(&session.work_root);
        if !probe_path.is_file() {
            crate::health::save_extra_health_urls(&session.work_root, &[])?;
        }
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

fn run_health_check(
    session: &CutoverWizardSession,
    dry_run_reads: bool,
    reads_ok: bool,
) -> Result<StepRunReport> {
    if !completed_since_promote(session, WizardStepId::StartProductionServices) {
        // The new install is in place but hasn't been started since: checking
        // now would test whatever was running before the promote.
        if session.promote_live_completed {
            return Err(MigrateError::GateBlocked(
                "Start production services hasn't run live since the new install was promoted, so there's \
                 nothing to check yet. Run Start production services (with production access enabled), then \
                 Health check"
                    .into(),
            ));
        }
        // Production wasn't started (live) by this session, so there's no
        // cutover result to check.
        return Ok(StepRunReport {
            step: WizardStepId::HealthCheck,
            skipped: true,
            summary: "Skipped: Start production services did not run live in this session".into(),
            dry_run: true,
            report_path: None,
            planned_commands: vec![
                "compare production HTTP/MariaDB against health-baseline.json".into(),
            ],
        });
    }
    if dry_run_reads {
        return Ok(StepRunReport {
            step: WizardStepId::HealthCheck,
            skipped: false,
            summary: "Dry run: would compare production against health-baseline.json (enable production read access)".into(),
            dry_run: true,
            report_path: None,
            planned_commands: vec!["compare production HTTP/MariaDB against health-baseline.json".into()],
        });
    }
    require_reads(reads_ok, "Post-cutover health check")?;
    crate::health::require_readable_probe_file(&session.work_root)?;
    let baseline = session_baseline(
        session,
        last_completed_at(session, WizardStepId::StopProductionServices),
    )
    .map_err(|reason| {
        MigrateError::GateBlocked(format!(
            "{reason}. The health check can't use it to show whether the upgrade broke anything. Check your sites \
             by hand. The upgrade can't be marked complete without a passing health check, so if you want to \
             finish it, roll back production, then run the upgrade again from Capture health baseline (before \
             Stop production services)"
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
    let path = session
        .work_root
        .join("cutover-wizard")
        .join("health-check.json");
    crate::health::save(&current, &path)?;
    let http_only = crate::health::regressions_db(&baseline, &current).is_empty();
    if !regressions.is_empty() {
        return Err(MigrateError::HealthCheckFailed {
            http_only,
            message: crate::failure_logs::append(&format!(
                "post-cutover health check found {}: {}. Review {} and consider Rollback production",
                crate::plural(regressions.len(), "regression"), regressions.join("; "), path.display()
            ), &session.production_root, &[crate::failure_logs::Server::Apache, crate::failure_logs::Server::Php, crate::failure_logs::Server::MariaDb]),
        });
    }
    if let Some(message) =
        crate::health::weak_baseline_post_cutover_failures(&baseline, &current, &session.work_root)
    {
        return Err(MigrateError::HealthCheckFailed {
            http_only,
            message: crate::failure_logs::append(
                &message,
                &session.production_root,
                &[
                    crate::failure_logs::Server::Apache,
                    crate::failure_logs::Server::Php,
                    crate::failure_logs::Server::MariaDb,
                ],
            ),
        });
    }
    // A changed HTTPS certificate isn't a regression (the page still loads),
    // but browsers may now refuse the site, so it's reported (pass 30 L3).
    let certificate_changes = crate::health::certificate_changes(&baseline.http, &current.http);
    let certificate_note = if certificate_changes.is_empty() {
        String::new()
    } else {
        format!(". Warning: {}", certificate_changes.join("; "))
    };
    Ok(StepRunReport {
        step: WizardStepId::HealthCheck,
        skipped: false,
        summary: format!(
            "No regressions: {} of {} answering without a PHP error, MariaDB {}{certificate_note}",
            current.responding_urls(),
            crate::plural(current.http.len(), "URL"),
            if current.db.responding {
                "responding"
            } else {
                "not responding (was not responding before either)"
            }
        ),
        dry_run: false,
        report_path: Some(path),
        planned_commands: vec![],
    })
}

fn run_stop_production(
    session: &CutoverWizardSession,
    dry_run: bool,
    writes_ok: bool,
    services: &[(&str, Duration)],
) -> Result<StepRunReport> {
    let mut planned = Vec::new();
    for (name, _) in services {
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
    crate::jobs::check_cancelled()?;
    let names = (services[0].0.to_owned(), services[1].0.to_owned());
    super::maintenance::begin(session, &names, &crate::discover::list_services_via_sc()?)?;
    for &(name, timeout) in services {
        run_sc(&["stop", name])?;
        wait_for_service_state(name, false, timeout).map_err(|e| {
            MigrateError::GateBlocked(format!("failed to confirm {name} stopped: {e}"))
        })?;
    }
    crate::services::wait_for_production_mariadb_quiescence(
        &session.work_root,
        &session.production_root,
        Duration::from_secs(5),
        Duration::from_secs(45),
    )?;
    if let Some(reason) =
        crate::services::production_tree_block_reason(&session.production_root, false)
    {
        return Err(MigrateError::GateBlocked(reason));
    }
    Ok(StepRunReport {
        step: WizardStepId::StopProductionServices,
        skipped: false,
        summary: "Production services stopped and confirmed via sc.exe query".into(),
        dry_run: false,
        report_path: None,
        planned_commands: planned,
    })
}

#[derive(Serialize, Deserialize)]
struct SessionShutdownProof {
    schema_version: u32,
    session_created_at: chrono::DateTime<Utc>,
    production_root: PathBuf,
    proof: crate::mariadb_update::shutdown::ShutdownProof,
}

fn needs_upgrade_shutdown(session: &CutoverWizardSession) -> bool {
    crate::mariadb_update::series_upgrade(
        &session.production_root,
        &staged_xampp_root(&session.work_root, &session.staged_version),
    )
    .is_some()
}

fn stop_with_shutdown_proof(
    session: &CutoverWizardSession,
    shutdown: Option<crate::mariadb_update::shutdown::UpgradeShutdown>,
    restore_mode: impl FnOnce(&crate::mariadb_update::shutdown::UpgradeShutdown),
    stop: impl FnOnce() -> Result<StepRunReport>,
) -> Result<StepRunReport> {
    // A failed stop may leave MariaDB running with the slow-shutdown mode
    // set for the upgrade; put the server's own mode back (MDB F9).
    let mut report = match stop() {
        Ok(report) => report,
        Err(e) => {
            if let Some(shutdown) = &shutdown {
                restore_mode(shutdown);
            }
            return Err(e);
        }
    };
    if let Some(shutdown) = shutdown {
        let proof = SessionShutdownProof {
            schema_version: 1,
            session_created_at: session.created_at,
            production_root: crate::safety_io::normalized(&session.production_root)?,
            proof: shutdown.verify()?,
        };
        let path = session
            .work_root
            .join("cutover-wizard")
            .join(format!("shutdown-{:032x}.json", rand::random::<u128>()));
        crate::safety_io::atomic_write(&path, &serde_json::to_vec_pretty(&proof)?)?;
        report.report_path = Some(path);
    }
    Ok(report)
}

fn require_shutdown_proof(session: &CutoverWizardSession) -> Result<()> {
    let path = session.history.iter().rev()
        .find(|r| r.step == WizardStepId::StopProductionServices)
        .filter(|r| matches!(r.outcome, StepOutcome::Completed))
        .and_then(|r| r.report_path.as_ref())
        .ok_or_else(|| MigrateError::GateBlocked("this MariaDB series change needs a newly verified clean shutdown; run Stop production services again".into()))?;
    if crate::safety_io::normalized(path)?.parent()
        != Some(crate::safety_io::normalized(&session.work_root.join("cutover-wizard"))?.as_path())
    {
        return Err(MigrateError::GateBlocked(
            "unsafe shutdown evidence path".into(),
        ));
    }
    let proof: SessionShutdownProof = serde_json::from_slice(&std::fs::read(path)?)?;
    if proof.schema_version != 1
        || proof.session_created_at != session.created_at
        || proof.production_root != crate::safety_io::normalized(&session.production_root)?
    {
        return Err(MigrateError::GateBlocked(
            "shutdown evidence belongs to another session or install; stop production again".into(),
        ));
    }
    proof.proof.verify_unchanged()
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
    if promote_finished_unrecorded(session) {
        // A crash between removing the marker and recording the step: both
        // copies finished (the marker goes only after them), so record it
        // instead of leaving Rollback as the only way on (WIZ F11).
        return Ok(StepRunReport {
            step: WizardStepId::PromoteTree,
            skipped: false,
            summary: "The promote had already finished (production swapped, both copies complete) before the wizard \
                      could record it; recorded as completed now. Nothing was copied again"
                .into(),
            dry_run: false,
            report_path: None,
            planned_commands: planned,
        });
    }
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
    ensure_no_retained_component_copies(prod)?;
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
    if let Some(reason) = weak_baseline_blocker(session) {
        return Err(MigrateError::GateBlocked(format!(
            "{reason} before promoting"
        )));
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
    // Checked before the stop too, but a php.ini, my.ini or vhost edit (or a
    // carried file changed) while the services were stopped would otherwise
    // be left only in the rollback folder.
    ensure_production_matches_preview(session)
        .map_err(|e| MigrateError::GateBlocked(format!("{e}. Nothing was promoted")))?;
    // Production services are stopped earlier in the wizard sequence, so the
    // live htdocs tree is quiesced here — resync it into the preview so the
    // promoted content always matches what was actually live at cutover time,
    // not whatever was last captured by a possibly days-old backup.
    let prod_htdocs = prod.join("htdocs");
    let preview_htdocs = preview.join("htdocs");
    // As Assembly preview decided, not as the setting reads now: the preview
    // holds the new version's dashboard only if it was built that way.
    let new_dashboard = super::assembly::load_dashboard_decision(&session.work_root)
        .from_new_install
        && super::assembly::replaces_dashboard(&prod_htdocs, &preview_htdocs, false);
    if prod_htdocs.is_dir() {
        let htdocs_resync_log = session
            .work_root
            .join("cutover-wizard")
            .join("promote-htdocs-resync-robocopy.log");
        let exclude = if new_dashboard {
            super::assembly::dashboard_exclusions(&prod_htdocs, &preview_htdocs)
        } else {
            Vec::new()
        };
        let result = crate::jobs::robocopy_mirror_excluding_scoped(
            &prod_htdocs,
            &preview_htdocs,
            &htdocs_resync_log,
            &exclude,
            session.preserve_promote_acls,
            Some(&session.work_root),
        )?;
        crate::jobs::require_robocopy_integrity(&result, "htdocs resync from production")?;
    }
    let missing_entries = missing_htdocs_entries(&prod_htdocs, &preview_htdocs);
    if !missing_entries.is_empty() {
        return Err(MigrateError::GateBlocked(format!(
            "promotion preview is missing entr{} present in production htdocs: {}; \
             run Write default assembly profile + Assembly preview (with htdocs overlay enabled) before promoting",
            if missing_entries.len() == 1 { "y" } else { "ies" },
            missing_entries.join(", ")
        )));
    }
    let (htdocs_max_depth, htdocs_max_files) = crate::file_inventory::htdocs_reconcile_limits();
    if prod_htdocs.is_dir() {
        let nested_missing = crate::file_inventory::FileInventory::htdocs_missing_from_preview(
            &prod_htdocs,
            &preview_htdocs,
            htdocs_max_depth,
            htdocs_max_files,
        )
        .map_err(|e| {
            let msg = e.to_string();
            let manifest = session
                .work_root
                .join("cutover-wizard")
                .join("promotion-preview-manifest.json");
            if msg.contains(crate::file_inventory::HTDOCS_RECONCILE_LIMIT_PREFIX) {
                MigrateError::GateBlocked(format!(
                    "{msg} See assembly report {} and re-run Assembly preview after fixing htdocs.",
                    manifest.display()
                ))
            } else {
                MigrateError::GateBlocked(msg)
            }
        })?;
        // The dashboard is the new version's on purpose, so it differs.
        let nested_missing: Vec<_> = nested_missing
            .into_iter()
            .filter(|p| !(new_dashboard && is_under_dashboard(p)))
            .collect();
        if !nested_missing.is_empty() {
            let sample: Vec<String> = nested_missing
                .iter()
                .take(8)
                .map(|p| p.display().to_string())
                .collect();
            let more = nested_missing.len().saturating_sub(8);
            return Err(MigrateError::GateBlocked(format!(
                "promotion preview is missing or out of date for {} under htdocs (e.g. {}{}); \
                 re-run Assembly preview after the latest htdocs resync",
                crate::plural(nested_missing.len(), "file"),
                sample.join(", "),
                if more > 0 {
                    format!("; and {more} more")
                } else {
                    String::new()
                }
            )));
        }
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
    crate::services::assert_production_mariadb_stopped_for_cutover(
        &session.work_root,
        &session.production_root,
    )?;
    if let Some(reason) =
        crate::services::production_tree_block_reason(&session.production_root, false)
    {
        return Err(MigrateError::GateBlocked(reason));
    }
    let last_stop = last_completed_at(session, WizardStepId::StopProductionServices);
    let last_snapshot = last_completed_at(session, WizardStepId::ColdDbSnapshot);
    if snapshot_is_stale(last_stop, last_snapshot) {
        return Err(MigrateError::GateBlocked(
            "production was stopped again after the cold DB snapshot was taken in this \
             session; re-run Cold DB snapshot so it reflects the current maintenance \
             window"
                .into(),
        ));
    }
    let dir = crate::backup::resolve_latest_backup_migrate(
        &session.work_root,
        crate::backup::LatestBackupPolicy::PointerOnly,
    )?
    .ok_or_else(|| {
        MigrateError::GateBlocked(
            "no backup found under work root (latest-backup.json missing or stale); run backup \
             and verify before promoting"
                .into(),
        )
    })?;
    let v = crate::verify::verify_backup(&dir);
    if !v.usable_for_full_upgrade(false) {
        return Err(MigrateError::GateBlocked(format!(
            "latest backup is not fully verified ({}); fix backup/verify before promoting. \
             Promote restores mysql/data from a cold file snapshot, not from SQL dumps alone",
            v.full_upgrade_refusal()
        )));
    }
    // Checked now, not just at preparation: the old install stays on this
    // drive as the rollback copy while the new tree and data are copied in.
    crate::jobs::report_progress("Checking free space for the new install");
    let needed = crate::disk::checked_dir_size(&preview)?
        .saturating_add(crate::disk::checked_dir_size(&db_snapshot)?)
        .saturating_add(PROMOTE_FREE_SPACE_MARGIN);
    // Free space that can't be read refuses too: running out after the
    // rename leaves production half-copied.
    match crate::disk::free_space(prod) {
        Some(free) if free < needed => {
            return Err(MigrateError::GateBlocked(format!(
                "not enough free space on the XAMPP drive for the new install ({} MB needed, {} MB free); \
                 nothing was changed. Free up space and run Promote again",
                needed >> 20,
                free >> 20
            )));
        }
        None => {
            return Err(MigrateError::GateBlocked(
                "couldn't read the free space on the XAMPP drive; nothing was changed. Start production \
                 services again and check the drive before promoting"
                    .into(),
            ));
        }
        Some(_) => {}
    }
    // Links inside htdocs to another htdocs folder (workspace links) aren't
    // copied (robocopy /XJ); they're made again in the new install. Read from
    // the live, stopped htdocs now, before it's renamed away. Any other link
    // was refused by the checks above; refuse it here too rather than drop it.
    let (htdocs_links, uncarried) = crate::htdocs_links::scan(&prod_htdocs)?;
    if !uncarried.is_empty() {
        return Err(MigrateError::GateBlocked(format!(
            "htdocs holds links the upgrade can't carry (they point outside htdocs or back to a folder \
             holding them): {}; nothing was changed",
            uncarried
                .iter()
                .take(5)
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        )));
    }
    // Past the rename, stopping halfway is worse than finishing: the copies
    // below ignore cancel requests. A panic becomes an error, so the caller
    // records the failure and (in the automatic upgrade) rolls back.
    crate::jobs::report_progress(SWAP_STARTING);
    crate::jobs::uncancellable_guarded(|| {
        promote_after_rename(session, &preview, &db_snapshot, &htdocs_links, planned)
    })
}

/// A copy an earlier PHP, MariaDB or phpMyAdmin update kept in the install
/// isn't backed up and isn't in the preview: the promote would leave it only
/// in the rollback folder, and deleting the old install would delete it.
fn ensure_no_retained_component_copies(production_root: &std::path::Path) -> Result<()> {
    let dirs = crate::component_swap::retained_component_dirs(production_root)?;
    if dirs.is_empty() {
        Ok(())
    } else {
        Err(MigrateError::GateBlocked(
            crate::component_swap::retained_component_dirs_message(&dirs),
        ))
    }
}

/// Progress messages the automatic-upgrade UI matches (ui/src/autopilot.ts).
pub const SWAP_STARTING: &str = "Starting the swap; it can't be cancelled now";
pub const MOVED_ASIDE: &str = "Your old XAMPP has been moved aside";

/// Restore live progress after the WebView reconnects, using the existing
/// recovery checkpoint rather than inferring a rename from the task title.
pub fn promote_progress(session: &CutoverWizardSession) -> Option<&'static str> {
    if session.promote_live_completed {
        Some(MOVED_ASIDE)
    } else if promote_incomplete_marker_path(session).is_file() {
        Some(SWAP_STARTING)
    } else {
        None
    }
}

fn promote_after_rename(
    session: &mut CutoverWizardSession,
    preview: &std::path::Path,
    db_snapshot: &std::path::Path,
    htdocs_links: &[crate::htdocs_links::HtdocsLink],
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
    // Retried while antivirus or the indexer briefly holds a handle, as the
    // rollback renames are; each attempt is all-or-nothing.
    if let Err(e) =
        crate::component_swap::rename_with_retry(&prod, &session.rollback_root, RENAME_TIMEOUT)
    {
        // rename is all-or-nothing: production is untouched.
        let _ = std::fs::remove_file(promote_incomplete_marker_path(session));
        return Err(MigrateError::GateBlocked(format!(
            "{e}. Production wasn't changed, but its services are stopped: start them (Start production \
             services, the XAMPP Control Panel or `sc start`), or close what holds files in {} and promote again",
            prod.display()
        )));
    }
    session.promote_live_completed = true;
    crate::jobs::report_progress(MOVED_ASIDE);
    save_session(session).map_err(|e| {
        incomplete_error(
            session,
            "saving the wizard session after the production rename",
            e.to_string(),
        )
    })?;
    let log = session
        .work_root
        .join("cutover-wizard")
        .join("promote-to-production-robocopy.log");
    let work = &session.work_root;
    let promote_result = if session.preserve_promote_acls {
        robocopy_mirror_preserving_acls_scoped(preview, &prod, &log, Some(work))
    } else {
        robocopy_mirror_scoped(preview, &prod, &log, Some(work))
    };
    mirror_or_incomplete(session, promote_result, "promote preview to production")?;
    let db_log = session
        .work_root
        .join("cutover-wizard")
        .join("promote-to-production-db-robocopy.log");
    mirror_or_incomplete(
        session,
        robocopy_mirror_scoped(
            db_snapshot,
            &prod.join("mysql").join("data"),
            &db_log,
            Some(work),
        ),
        "restore mysql/data from cold snapshot",
    )?;
    // Before the marker goes: a link that can't be made leaves the promote
    // incomplete, so it's rolled back like any other failed copy.
    if !htdocs_links.is_empty() {
        crate::jobs::report_progress(&format!(
            "Making {} again in the new install",
            crate::plural(htdocs_links.len(), "htdocs link")
        ));
        crate::htdocs_links::recreate(&prod.join("htdocs"), htdocs_links).map_err(|e| {
            incomplete_error(session, "making the htdocs links again", e.to_string())
        })?;
    }
    crate::component_swap::remove_file_with_retry(
        &promote_incomplete_marker_path(session),
        crate::component_swap::FILE_LOCK_TIMEOUT,
    )?;
    // The new install is in place: Mailpit's task runs as Local Service, which
    // needs its new folders again. A failure is a warning, never a failed or
    // rolled-back upgrade.
    let mailpit_note = crate::mailpit_update::carry::regrant_after_upgrade(
        &crate::mailpit_update::env::LiveEnv::new(&session.work_root),
        &prod,
    )
    .unwrap_or_else(|e| {
        Some(format!(
            "Warning: could not check Mailpit's folder access ({e}). If Mailpit does not start with \
             Windows, turn Start with Windows off and on again in Components, then Mailpit test mail."
        ))
    });
    let snapshot_age = snapshot_newest_mtime(db_snapshot)
        .map(|t| {
            format!(
                "{}",
                chrono::DateTime::<Utc>::from(t).format("%Y-%m-%d %H:%M:%S UTC")
            )
        })
        .unwrap_or_else(|| "unknown".into());
    Ok(StepRunReport {
        step: WizardStepId::PromoteTree,
        skipped: false,
        summary: format!(
            "Production tree swapped using promotion preview; mysql/data restored from cold snapshot (snapshot captured {snapshot_age}){}",
            if htdocs_links.is_empty() {
                String::new()
            } else {
                format!("; {} made again", crate::plural(htdocs_links.len(), "htdocs link"))
            }
        ) + &mailpit_note.map(|n| format!(". {n}")).unwrap_or_default(),
        dry_run: false,
        report_path: None,
        planned_commands: planned,
    })
}

/// Production was renamed away and repopulated (the marker is removed only
/// after both copies), but the completed step never reached the history.
fn promote_finished_unrecorded(session: &CutoverWizardSession) -> bool {
    session.promote_live_completed
        && !step_completed(session, WizardStepId::PromoteTree)
        && !promote_incomplete_marker_path(session).exists()
        && session.rollback_root.is_dir()
        && session.production_root.is_dir()
}

fn promote_incomplete_marker_path(session: &CutoverWizardSession) -> PathBuf {
    session
        .work_root
        .join("cutover-wizard")
        .join("promote-incomplete.json")
}

/// A marker left by a promote that stopped before its rename took effect:
/// no live promote recorded, rollback path absent, production still in
/// place. Production was never touched, so the marker is safe to clear.
/// (Also the state right after a successful rollback.)
fn marker_is_stale(session: &CutoverWizardSession) -> bool {
    let journal = session
        .work_root
        .join("cutover-wizard/rollback-recovery.json");
    let pending = std::fs::read(&journal)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<RestoreJournal>(&bytes).ok())
        .is_some_and(|j| j.session.created_at == session.created_at && !j.restored);
    !pending
        && !session.promote_live_completed
        && !session.rollback_root.exists()
        && session.production_root.is_dir()
}

/// Whether a promote in this session has renamed production away (or may
/// have). The marker counts too: a crash right after the rename can come
/// before `promote_live_completed` was saved. A stale marker (left by a
/// promote that never got to its rename) doesn't.
pub fn promote_changed_production(session: &CutoverWizardSession) -> bool {
    session.promote_live_completed
        || (promote_incomplete_marker_path(session).is_file() && !marker_is_stale(session))
}

/// Shared by independent mutators and the install registry. Rollback intent
/// survives even when the session checkpoint did not reach disk.
pub fn recovery_pending(session: &CutoverWizardSession) -> Result<bool> {
    let marker = promote_incomplete_marker_path(session);
    match std::fs::read(&marker) {
        Ok(bytes) => {
            let value: serde_json::Value = serde_json::from_slice(&bytes)?;
            let recorded: CutoverWizardSession =
                serde_json::from_value(value.get("session").cloned().unwrap_or_default())?;
            if value.get("schema_version").and_then(|v| v.as_u64()) != Some(1)
                || recorded.created_at != session.created_at
                || recorded.production_root != session.production_root
            {
                return Err(MigrateError::GateBlocked(
                    "promotion recovery marker does not match this session".into(),
                ));
            }
            if !marker_is_stale(session) {
                return Ok(true);
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let path = session
        .work_root
        .join("cutover-wizard/rollback-recovery.json");
    match std::fs::read(&path) {
        Ok(bytes) => {
            let journal: RestoreJournal = serde_json::from_slice(&bytes).map_err(|_| {
                MigrateError::GateBlocked("rollback recovery journal is unreadable; recover it before changing this installation".into())
            })?;
            if journal.schema_version != 1 {
                return Err(MigrateError::GateBlocked(
                    "unsupported rollback recovery journal".into(),
                ));
            }
            if !journal.restored
                || (journal.session.created_at == session.created_at
                    && !journal.services_restarted(session))
            {
                return Ok(true);
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(super::maintenance::pending(session)?
        || (session.accepted_at.is_none() && promote_changed_production(session)))
}

pub fn production_stop_pending(session: &CutoverWizardSession) -> Result<bool> {
    Ok(!promote_changed_production(session) && super::maintenance::pending(session)?)
}

/// Removes a promote marker that never had a rename behind it (see
/// `marker_is_stale`). One left behind blocks starting a new session.
pub fn clear_stale_promote_marker(session: &CutoverWizardSession) -> Result<()> {
    let marker = promote_incomplete_marker_path(session);
    if marker.is_file() && marker_is_stale(session) {
        std::fs::remove_file(&marker)?;
    }
    Ok(())
}

fn ensure_not_promote_incomplete(session: &CutoverWizardSession) -> Result<()> {
    clear_stale_promote_marker(session)?;
    let marker = promote_incomplete_marker_path(session);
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
    crate::safety_io::atomic_write(
        &path,
        serde_json::to_string_pretty(&marker).ok()?.as_bytes(),
    )
    .ok()?;
    Some(path)
}

fn incomplete_error(session: &CutoverWizardSession, what: &str, detail: String) -> MigrateError {
    let marker = write_promote_incomplete_marker(session, what, &detail);
    let marker_note = marker
        .map(|p| format!(" Details recorded at {}.", p.display()))
        .unwrap_or_default();
    MigrateError::GateBlocked(format!(
        "production is swapped but incomplete: {what} failed ({detail}). \
         Do NOT start production services — run \"Rollback production\" now.{marker_note}"
    ))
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
    let result = result.map_err(|e| incomplete_error(session, what, e.to_string()))?;
    crate::jobs::require_robocopy_integrity(&result, what)
        .map_err(|e| incomplete_error(session, what, e.to_string()))?;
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
    session
        .work_root
        .join("cutover-wizard")
        .join("snapshot-complete.json")
}

fn require_current_snapshot(session: &CutoverWizardSession) -> Result<()> {
    if needs_upgrade_shutdown(session) {
        require_shutdown_proof(session)?;
    }
    if !step_completed(session, WizardStepId::ColdDbSnapshot) {
        return Err(MigrateError::GateBlocked(
            "Cold DB snapshot must complete live in this session before promote".into(),
        ));
    }
    let raw = std::fs::read(snapshot_completion_path(session)).map_err(|_| {
        MigrateError::GateBlocked(
            "snapshot has no completion record; take a fresh Cold DB snapshot".into(),
        )
    })?;
    let completion: SnapshotCompletion = serde_json::from_slice(&raw)?;
    if completion.inventory.schema_version != 1 {
        return Err(MigrateError::GateBlocked("this cold snapshot has no complete content inventory; take a fresh Cold DB snapshot before promoting".into()));
    }
    if completion.schema_version != 1
        || completion.session_created_at != session.created_at
        || Some(completion.stopped_at)
            != last_completed_at(session, WizardStepId::StopProductionServices)
        || completion.production_root != crate::safety_io::normalized(&session.production_root)?
    {
        return Err(MigrateError::GateBlocked(
            "cold snapshot belongs to another session, source, or maintenance window".into(),
        ));
    }
    completion
        .inventory
        .verify(&session.work_root.join("mysql-data-recovery"))?;
    completion.inventory.verify(&session.production_root.join("mysql/data")).map_err(|e| {
        MigrateError::GateBlocked(format!("production data changed since the cold snapshot ({e}); promote refused to preserve newer writes. Start a new maintenance window and take a fresh Cold DB snapshot"))
    })?;
    Ok(())
}

/// Whether a path relative to `htdocs` lies in XAMPP's dashboard folder
/// (the name compared without regard to case, as Windows does).
fn is_under_dashboard(relative: &std::path::Path) -> bool {
    relative.components().count() > 1
        && relative.components().next().is_some_and(|first| {
            first
                .as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(super::assembly::DASHBOARD_DIR)
        })
}

fn missing_htdocs_entries(
    prod_htdocs: &std::path::Path,
    preview_htdocs: &std::path::Path,
) -> Vec<String> {
    // A carried link isn't copied; the promote makes it again afterwards.
    let list_entries = |p: &std::path::Path| -> std::collections::BTreeSet<String> {
        std::fs::read_dir(p)
            .map(|it| {
                it.filter_map(|e| e.ok())
                    .filter(|e| crate::htdocs_links::internal_link(p, &e.path()).is_none())
                    .filter_map(|e| e.file_name().into_string().ok())
                    .collect()
            })
            .unwrap_or_default()
    };
    // Windows names don't differ by case: `Site` renamed from `site` after
    // the backup is the same folder (robocopy /MIR keeps the old case).
    let prod_entries = list_entries(prod_htdocs);
    let preview_entries: std::collections::BTreeSet<String> = list_entries(preview_htdocs)
        .iter()
        .map(|e| e.to_lowercase())
        .collect();
    prod_entries
        .into_iter()
        .filter(|e| !preview_entries.contains(&e.to_lowercase()))
        .collect()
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
    let planned = vec![format!(
        "robocopy {} {} (requires MariaDB stopped)",
        source.display(),
        dest.display()
    )];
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
    if let Some(problem) =
        crate::mariadb_update::inventory::external_tablespace_blocker(&session.production_root)
    {
        return Err(MigrateError::GateBlocked(problem));
    }
    if needs_upgrade_shutdown(session) {
        require_shutdown_proof(session)?;
    }
    let completion_path = snapshot_completion_path(session);
    if completion_path.exists() {
        std::fs::remove_file(&completion_path)?;
    }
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
    crate::services::assert_production_mariadb_stopped_for_cutover(
        &session.work_root,
        &session.production_root,
    )?;
    std::fs::create_dir_all(&dest)?;
    // The data files hold every account's password hash: keep the copy as
    // private as a backup (see `backup::new_backup_dir`). Promote copies it
    // back with /COPY:DAT, so production's own permissions apply there.
    crate::safety_io::restrict_dir_to_owner_and_admins(&dest).map_err(|e| {
        MigrateError::GateBlocked(format!(
            "couldn't make {} private ({e}); nothing was copied",
            dest.display()
        ))
    })?;
    let log = session
        .work_root
        .join("cutover-wizard")
        .join("cold-db-robocopy.log");
    let result = robocopy_mirror_scoped(&source, &dest, &log, Some(&session.work_root))?;
    crate::jobs::require_robocopy_integrity(&result, "cold database snapshot")?;
    let completion = SnapshotCompletion {
        schema_version: 1,
        session_created_at: session.created_at,
        stopped_at: last_completed_at(session, WizardStepId::StopProductionServices)
            .ok_or_else(|| MigrateError::GateBlocked("no live production stop".into()))?,
        production_root: crate::safety_io::normalized(&session.production_root)?,
        inventory: crate::file_inventory::FileInventory::capture(&dest)?,
    };
    if completion.inventory.files.is_empty() && completion.inventory.total_file_count == 0 {
        return Err(MigrateError::GateBlocked(
            "cold snapshot contains no files".into(),
        ));
    }
    completion.inventory.verify(&source).map_err(|e| {
        MigrateError::GateBlocked(format!(
            "production changed during the cold snapshot ({e}); no completion record was saved"
        ))
    })?;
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
    let conf = session.production_root.join("apache\\conf\\httpd.conf");
    let cmd = format!("{} -t -f {}", httpd.display(), conf.display());
    if dry_run_reads {
        return Ok(StepRunReport {
            step: WizardStepId::ValidateProduction,
            skipped: false,
            summary:
                "Dry run: would run httpd -t on production (enable readonly access to execute)"
                    .into(),
            dry_run: true,
            report_path: None,
            planned_commands: vec![cmd],
        });
    }
    require_reads(reads_ok, "Production httpd -t validation")?;
    if !httpd.is_file() {
        return Err(MigrateError::Other(
            "httpd.exe not found under production root".into(),
        ));
    }
    let output = crate::platform::output_with_timeout(
        crate::platform::command(&httpd).args(["-t", "-f", &conf.to_string_lossy()]),
        crate::platform::SHORT_TIMEOUT,
    )
    .map_err(|e| MigrateError::ToolMissing(e.to_string()))?;
    let ok = output.status.success();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !ok {
        return Err(MigrateError::GateBlocked(format!(
            "httpd -t failed: {}{}",
            stdout, stderr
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
        summary:
            "httpd -t passed and configs point at the production root and ports (read-only check)"
                .into(),
        dry_run: false,
        report_path: None,
        planned_commands: vec![cmd],
    })
}

/// Before any swap: restarts the original install's services that were
/// running when the maintenance window's stop began, as its durable record
/// says. Services already stopped then (deliberately, or disabled) stay
/// stopped. For the automatic upgrade's restart after an early failure.
/// Nothing pending (production was never stopped) restarts nothing.
pub(crate) fn restart_original_production(session: &mut CutoverWizardSession) -> Result<String> {
    if !production_stop_pending(session)? {
        return Ok("Production services weren't stopped, so nothing was restarted.".into());
    }
    let all = crate::discover::list_services_via_sc()?;
    let names = crate::services::resolve_services_from_list(&all, &session.production_root)?;
    let legacy =
        super::maintenance::restart_original_with(session, &names, &all, |name, timeout| {
            crate::jobs::report_progress(&format!("Restarting original production service {name}"));
            run_sc(&["start", name])?;
            wait_for_service_state(name, true, timeout)
        })
        .map_err(|e| {
            crate::failure_logs::append_error(
                e,
                &session.production_root,
                &[
                    crate::failure_logs::Server::Apache,
                    crate::failure_logs::Server::Php,
                    crate::failure_logs::Server::MariaDb,
                ],
            )
        })?;
    Ok(if legacy {
        "Both original production services were started (this session didn't record which were running before the stop).".into()
    } else {
        "The production services that were running before the stop were restarted; any that were stopped before stay stopped.".into()
    })
}

fn run_rollback_production(
    session: &mut CutoverWizardSession,
    dry_run: bool,
    writes_ok: bool,
) -> Result<StepRunReport> {
    if production_stop_pending(session)? && !rollback_restart_pending(session)? {
        let planned = vec!["restart the original install's previously running services; invalidate the old snapshot".into()];
        if dry_run {
            return Ok(StepRunReport { step: WizardStepId::RollbackProduction, skipped: false, dry_run: true,
                summary: "Dry run: would restart the original production services and abandon this maintenance window".into(), report_path: None, planned_commands: planned });
        }
        require_writes(writes_ok, "Restarting original production services")?;
        require_elevated("Restarting original production services")?;
        let all = crate::discover::list_services_via_sc()?;
        let names = crate::services::resolve_services_from_list(&all, &session.production_root)?;
        let legacy =
            super::maintenance::restart_original_with(session, &names, &all, |name, timeout| {
                crate::jobs::report_progress(&format!(
                    "Restarting original production service {name}"
                ));
                run_sc(&["start", name])?;
                wait_for_service_state(name, true, timeout)
            })
            .map_err(|e| {
                crate::failure_logs::append_error(
                    e,
                    &session.production_root,
                    &[
                        crate::failure_logs::Server::Apache,
                        crate::failure_logs::Server::Php,
                        crate::failure_logs::Server::MariaDb,
                    ],
                )
            })?;
        let restored = if legacy {
            "Both original production services were started. This older session did not record which services were running before its stop."
        } else {
            "The previously running production services were restarted; services already stopped before the window were left stopped."
        };
        return Ok(StepRunReport { step: WizardStepId::RollbackProduction, skipped: false, dry_run: false,
            summary: format!("Original production files were kept. {restored} This maintenance window was abandoned; capture a fresh baseline, stop and snapshot before promoting again"),
            report_path: None, planned_commands: planned });
    }
    let names = services_for_step(&session.production_root, !dry_run)?;
    let log_root = session.production_root.clone();
    run_rollback_with(
        session,
        dry_run,
        writes_ok,
        &names,
        |action, name, timeout| {
            let result = run_sc(&[action, name])
                .and_then(|()| wait_for_service_state(name, action == "start", timeout));
            if action == "start" {
                result.map_err(|error| {
                    crate::failure_logs::append_error(
                        error,
                        &log_root,
                        &[
                            crate::failure_logs::Server::Apache,
                            crate::failure_logs::Server::Php,
                            crate::failure_logs::Server::MariaDb,
                        ],
                    )
                })
            } else {
                result
            }
        },
        |prod, rollback| {
            if let Some(reason) = crate::services::rollback_mysqld_block_reason(prod, rollback) {
                Err(MigrateError::GateBlocked(reason))
            } else {
                Ok(())
            }
        },
    )
}

fn run_rollback_with(
    session: &mut CutoverWizardSession,
    dry_run: bool,
    writes_ok: bool,
    names: &(String, String),
    mut service: impl FnMut(&str, &str, Duration) -> Result<()>,
    quiescent: impl FnOnce(&std::path::Path, &std::path::Path) -> Result<()>,
) -> Result<StepRunReport> {
    let prod = &session.production_root;
    let rollback = &session.rollback_root;
    let (apache, mysql) = names;
    let restarting = rollback_restart_pending(session)?;
    let planned = vec![
        format!("sc.exe stop {apache}"),
        format!("sc.exe stop {mysql}"),
        format!(
            "move {} -> a unique sibling on the production volume",
            prod.display()
        ),
        format!("move {} -> {}", rollback.display(), prod.display()),
        format!("sc.exe start {mysql}"),
        format!("sc.exe start {apache}"),
    ];
    if !promote_changed_production(session) && !restarting {
        return Ok(StepRunReport {
            step: WizardStepId::RollbackProduction,
            skipped: true,
            summary: "Skipped: no live promote recorded in this session".into(),
            dry_run: true,
            report_path: None,
            planned_commands: planned,
        });
    }
    if let Some(accepted) = session.accepted_at {
        return Err(MigrateError::GateBlocked(format!(
            "this upgrade was accepted on {}, so it can't be rolled back any more: putting the old \
             install back now would restore its files and mysql\\data as they were at the cutover and \
             silently undo every change made since (sites' data, component updates, local domains, \
             HTTPS). Restore what you need from a backup instead.",
            accepted.format("%Y-%m-%d %H:%M UTC")
        )));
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
    // After files are restored, retries only verify identity and start services.
    let mut service_warnings = Vec::new();
    if !restarting {
        for (name, timeout) in [
            (apache.as_str(), STOP_SERVICE_TIMEOUT),
            (mysql.as_str(), MARIADB_STOP_TIMEOUT),
        ] {
            if let Err(e) = service("stop", name, timeout) {
                service_warnings.push(e.to_string());
            }
        }
        if !service_warnings.is_empty() {
            return Err(MigrateError::GateBlocked(format!(
                "cannot restore files until verified services have stopped: {}",
                service_warnings.join("; ")
            )));
        }
        quiescent(prod, rollback)?;
    }
    let displaced = restore_rollback_files(session)?;
    // The old install comes back as it was: services stopped before the
    // window (deliberately, or disabled) stay stopped.
    let running_before = super::maintenance::originally_running(session)?;
    for name in [mysql.as_str(), apache.as_str()] {
        if running_before
            .as_ref()
            .is_some_and(|running| !running.iter().any(|r| r == name))
        {
            continue;
        }
        if let Err(e) = service("start", name, START_SERVICE_TIMEOUT) {
            service_warnings.push(e.to_string());
        }
    }
    if !service_warnings.is_empty() {
        return Err(MigrateError::GateBlocked(format!(
            "production files were restored from rollback (displaced tree at {}), but Apache/MySQL \
             could not be confirmed running: {}. Start the services manually with sc.exe or the XAMPP \
             control panel, then confirm the site before treating rollback as complete.",
            displaced.display(),
            service_warnings.join("; ")
        )));
    }
    let path = session
        .work_root
        .join("cutover-wizard/rollback-recovery.json");
    let mut journal: RestoreJournal = crate::safety_io::read_optional_json(&path)?
        .ok_or_else(|| MigrateError::GateBlocked("rollback recovery journal is missing".into()))?;
    journal.services_restarted = Some(true);
    crate::safety_io::atomic_write(&path, &serde_json::to_vec_pretty(&journal)?)?;
    // A promote that never finished never served the displaced tree: it
    // holds no newer site data and is only a (possibly partial) copy.
    let never_served =
        !session.promote_live_completed || promote_incomplete_marker_path(session).exists();
    session.promote_live_completed = false;
    super::maintenance::finish(session)?;
    super::maintenance::invalidate_window(session)?;
    if promote_incomplete_marker_path(session).exists() {
        std::fs::remove_file(promote_incomplete_marker_path(session))?;
    }
    let notes = rollback_notes(
        never_served,
        &displaced,
        crate::disk::free_space(&session.production_root),
    );
    Ok(StepRunReport {
        step: WizardStepId::RollbackProduction,
        skipped: false,
        summary: format!(
            "Restored production from rollback; displaced tree at {}{notes}",
            displaced.display()
        ),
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
    #[serde(default)]
    services_restarted: Option<bool>,
}

impl RestoreJournal {
    fn services_restarted(&self, session: &CutoverWizardSession) -> bool {
        self.services_restarted.unwrap_or_else(|| {
            session.history.iter().any(|record| {
                record.step == WizardStepId::RollbackProduction
                    && matches!(record.outcome, StepOutcome::Completed)
                    && record.at >= self.session.updated_at
            })
        })
    }
}

pub fn rollback_restart_pending(session: &CutoverWizardSession) -> Result<bool> {
    let path = session
        .work_root
        .join("cutover-wizard/rollback-recovery.json");
    let journal: Option<RestoreJournal> = crate::safety_io::read_optional_json(&path)?;
    Ok(journal.is_some_and(|j| {
        j.session.created_at == session.created_at
            && j.session.production_root == session.production_root
            && j.restored
            && !j.services_restarted(session)
    }))
}

/// After a finished Rollback production: (the moved-aside new install, the
/// production folder it was moved out of).
/// The session's latest promote was put back and its services restarted:
/// production is the old install again. Read from the wizard's own records,
/// so a rollback run in Advanced mode (or one whose automatic run state was
/// never saved) is seen by the automatic upgrade too.
/// Whether the wizard put the old install back after the upgrade attempt that
/// started at `attempt_started_at`. A rollback of an earlier attempt in the
/// same session leaves its journal in place, so on its own it says nothing
/// about a later attempt that stopped production again (pass 30 M1): that
/// rollback must be dated within this attempt, and no stop may still be
/// waiting for its restart.
pub fn production_rolled_back(
    work_root: &std::path::Path,
    production_root: &std::path::Path,
    rollback_root: &std::path::Path,
    attempt_started_at: chrono::DateTime<chrono::Utc>,
) -> bool {
    let Some(session) = super::session::load_session(work_root) else {
        return false;
    };
    if session.production_root != production_root || session.rollback_root != rollback_root {
        return false;
    }
    let Some(journal) = std::fs::read(work_root.join("cutover-wizard/rollback-recovery.json"))
        .ok()
        .and_then(|raw| serde_json::from_slice::<RestoreJournal>(&raw).ok())
    else {
        return false;
    };
    let this_attempt = journal.session.updated_at >= attempt_started_at
        || session.history.iter().any(|record| {
            record.step == WizardStepId::RollbackProduction
                && matches!(record.outcome, StepOutcome::Completed)
                && record.at >= attempt_started_at
        });
    journal.restored
        && journal.session.created_at == session.created_at
        && this_attempt
        && journal.services_restarted(&session)
        && !session.promote_live_completed
        && !session.rollback_root.exists()
        && !super::maintenance::pending(&session).unwrap_or(true)
}

pub fn rolled_back_displaced(work_root: &std::path::Path) -> Option<(PathBuf, PathBuf)> {
    rolled_back_displaced_checked(work_root).ok().flatten()
}

/// As [`rolled_back_displaced`], but a rollback record that can't be read is
/// an error, not "no rollback recorded": the moved-aside folder may still be
/// on disk with the data in it.
pub fn rolled_back_displaced_checked(
    work_root: &std::path::Path,
) -> Result<Option<(PathBuf, PathBuf)>> {
    let path = work_root.join("cutover-wizard/rollback-recovery.json");
    let raw = match std::fs::read(&path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(MigrateError::GateBlocked(format!(
                "the rollback record {} can't be read ({e}); name the moved-aside folder instead",
                path.display()
            )))
        }
    };
    let journal: RestoreJournal = serde_json::from_slice(&raw).map_err(|_| {
        MigrateError::GateBlocked(format!(
            "the rollback record {} is damaged, so the folder the rollback moved aside isn't known; name that \
             folder instead (it is next to the install, called xampp-displaced-...)",
            path.display()
        ))
    })?;
    Ok(journal
        .restored
        .then_some((journal.displaced, journal.session.production_root)))
}

fn restore_rollback_files(session: &CutoverWizardSession) -> Result<PathBuf> {
    let path = session
        .work_root
        .join("cutover-wizard/rollback-recovery.json");
    let previous = std::fs::read(&path)
        .ok()
        .and_then(|raw| serde_json::from_slice::<RestoreJournal>(&raw).ok())
        .filter(|j| j.session.created_at == session.created_at);
    if let Some(done) = previous.as_ref().filter(|j| j.restored) {
        // This promote was already put back (a crash came before the session
        // was saved). Otherwise the journal is from an earlier promote in this
        // session, whose displaced tree is kept: start a new one.
        if !session.rollback_root.exists()
            && crate::safety_io::directory_id(&session.production_root)
                .ok()
                .as_ref()
                == Some(&done.original_directory_id)
        {
            return Ok(done.displaced.clone());
        }
    }
    let mut journal = if let Some(journal) = previous.filter(|j| !j.restored) {
        if journal.schema_version != 1
            || journal.session.production_root != session.production_root
            || journal.session.rollback_root != session.rollback_root
        {
            return Err(MigrateError::GateBlocked(
                "rollback journal does not match this session".into(),
            ));
        }
        journal
    } else {
        RestoreJournal {
            schema_version: 1,
            session: session.clone(),
            displaced: session
                .production_root
                .parent()
                .ok_or_else(|| MigrateError::GateBlocked("production has no parent".into()))?
                .join(format!(
                    "xampp-displaced-promoted-{:016x}",
                    rand::random::<u64>()
                )),
            original_directory_id: crate::safety_io::directory_id(&session.rollback_root)?,
            restored: false,
            services_restarted: Some(false),
        }
    };
    if !crate::disk::same_drive(&journal.displaced, &session.production_root)
        || journal.displaced.parent() != session.production_root.parent()
        || journal.displaced == session.production_root
        || journal.displaced == session.rollback_root
    {
        return Err(MigrateError::GateBlocked(
            "unsafe rollback displacement destination".into(),
        ));
    }
    crate::safety_io::atomic_write(&path, &serde_json::to_vec_pretty(&journal)?)?;
    if session.rollback_root.exists() {
        if crate::safety_io::directory_id(&session.rollback_root)? != journal.original_directory_id
        {
            return Err(MigrateError::GateBlocked(
                "rollback source identity changed".into(),
            ));
        }
        if session.production_root.exists() {
            if journal.displaced.exists() {
                return Err(MigrateError::GateBlocked("both production and displaced trees exist; inspect rollback journal before retrying".into()));
            }
            crate::component_swap::rename_with_retry(
                &session.production_root,
                &journal.displaced,
                RENAME_TIMEOUT,
            )?;
        }
        crate::component_swap::rename_with_retry(
            &session.rollback_root,
            &session.production_root,
            RENAME_TIMEOUT,
        )?;
    }
    if crate::safety_io::directory_id(&session.production_root)? != journal.original_directory_id {
        return Err(MigrateError::GateBlocked(
            "restored production identity could not be established".into(),
        ));
    }
    journal.restored = true;
    crate::safety_io::atomic_write(&path, &serde_json::to_vec_pretty(&journal)?)?;
    Ok(journal.displaced)
}

/// The session-state part of `check_before_stop`: a live health baseline
/// from this session (Health check compares against it, and it's the only
/// automatic check before the upgrade is accepted), a current config
/// review and a free rollback folder (Promote refuses without them, which
/// would waste the outage).
fn check_before_stop_session(session: &CutoverWizardSession) -> Result<()> {
    if !step_completed(session, WizardStepId::CaptureHealthBaseline) {
        return Err(MigrateError::GateBlocked(
            "Capture health baseline hasn't run live in this session (a dry run or a skipped run doesn't count), so \
             after the upgrade there'd be nothing to compare your sites against. Enable production access, run \
             Capture health baseline, then stop production. Nothing was stopped"
                .into(),
        ));
    }
    session_baseline(session, None).map_err(|reason| {
        MigrateError::GateBlocked(format!(
            "{reason}. Run Capture health baseline again, then stop production. Nothing was stopped"
        ))
    })?;
    if !config_review_is_current(session) {
        return Err(MigrateError::GateBlocked(
            "the configuration differences for the current preview haven't been reviewed, and Promote would refuse \
             with your sites already down. Run Review config differences (after the latest Assembly preview), then \
             stop production. Nothing was stopped"
                .into(),
        ));
    }
    if session.rollback_root.exists() {
        return Err(MigrateError::GateBlocked(format!(
            "the rollback folder {} already exists, and Promote needs it free to move your current install there. \
             Move or rename that folder (it may hold an earlier install you want to keep), then stop production. \
             Nothing was stopped",
            session.rollback_root.display()
        )));
    }
    Ok(())
}

/// What would fail later in the window, checked before anything stops so
/// the downtime isn't wasted.
fn check_before_stop(session: &CutoverWizardSession, ctx: &WizardContext) -> Result<()> {
    crate::jobs::report_progress(
        "Checking read access, disk space, rollback volume and backup before stopping production",
    );
    check_before_stop_session(session)?;
    let (_, reads_ok) = ctx.resolve_access(session);
    check_before_stop_resources(
        session,
        reads_ok,
        crate::disk::free_space(&session.work_root),
    )
    .map_err(|e| MigrateError::GateBlocked(format!("{e}; nothing was stopped")))?;
    ensure_production_matches_preview(session)
        .map_err(|e| MigrateError::GateBlocked(format!("{e}; nothing was stopped")))?;
    ensure_no_retained_component_copies(&session.production_root)
        .map_err(|e| MigrateError::GateBlocked(format!("{e}; nothing was stopped")))?;
    if let Some(reason) = weak_baseline_blocker(session) {
        return Err(MigrateError::GateBlocked(format!(
            "{reason}. Nothing was stopped"
        )));
    }
    let preview = session
        .work_root
        .join("cutover-wizard/promotion-preview")
        .join(&session.staged_version);
    if let Some(reason) = port_mismatch(&session.production_root, &preview) {
        return Err(MigrateError::GateBlocked(format!(
            "{reason}. Nothing was stopped"
        )));
    }
    if let Some(reason) = data_format_mismatch(&session.production_root, &preview) {
        return Err(MigrateError::GateBlocked(format!(
            "{reason}. Nothing was stopped"
        )));
    }
    if !crate::disk::same_drive(
        &crate::safety_io::normalized(&session.work_root)?,
        &crate::safety_io::normalized(&session.production_root)?,
    ) {
        crate::disk::require_free_space(
            &session.production_root,
            promote_copy_bytes_before_stop(session)?,
            "the promoted install and database copy",
        )?;
    }
    if let Some(reason) =
        crate::services::production_tree_block_reason(&session.production_root, true)
    {
        return Err(MigrateError::GateBlocked(reason));
    }
    // A rehearsal server left by a crashed MariaDB preparation runs
    // production's mysqld.exe, which the check below allows.
    crate::mariadb_update::prepare::stop_leftover_rehearsals(
        &session.production_root,
        &session.work_root,
    )
    .map_err(|e| MigrateError::GateBlocked(format!("{e}; nothing was stopped")))?;
    if let Some(reason) = crate::services::cutover_pre_stop_database_block_reason(
        &session.work_root,
        &session.production_root,
    ) {
        return Err(MigrateError::GateBlocked(format!(
            "{reason}; nothing was stopped"
        )));
    }
    // Promote would refuse this with the sites already down.
    if let Some(reason) = crate::cutover::htdocs_limit_blocker(&session.production_root) {
        return Err(MigrateError::GateBlocked(format!(
            "{reason}. Nothing was stopped."
        )));
    }
    // Checked at preparation too, but production may have changed since:
    // the snapshot and promote copy only mysql\data and refuse links, after
    // the stop.
    let layout = crate::cutover::production_datadir_blocker(&session.production_root)
        .or_else(|| crate::cutover::production_link_blocker(&session.production_root))
        .or_else(|| {
            crate::mariadb_update::inventory::external_tablespace_blocker(&session.production_root)
        });
    if let Some(reason) = layout {
        return Err(MigrateError::GateBlocked(format!(
            "{reason} Nothing was stopped."
        )));
    }
    check_upgrade_login(session, ctx.db_password().as_deref())
}

/// What a finished rollback must also say: the displaced tree's state, and
/// whether the drive the old install restarted on is (nearly) full.
const LOW_FREE_SPACE_AFTER_ROLLBACK: u64 = 1 << 30;

fn rollback_notes(never_served: bool, displaced: &std::path::Path, free: Option<u64>) -> String {
    let mut notes = String::new();
    if never_served {
        notes.push_str(&format!(
            ". The new install never served your sites, so {} holds no newer site data; delete it once you no longer \
             need it, to free its space",
            displaced.display()
        ));
    }
    match free {
        Some(free) if free < LOW_FREE_SPACE_AFTER_ROLLBACK => notes.push_str(&format!(
            ". WARNING: the drive has only {} MB free. Your sites and MariaDB may fail to write; free space before \
             treating the rollback as complete",
            free >> 20
        )),
        None => notes.push_str(". The drive's free space couldn't be read; check it before treating the rollback as complete"),
        Some(_) => {}
    }
    notes
}

/// The full upgrade doesn't carry production's ports: the new install
/// listens where its own configs say. A production that listens elsewhere
/// (Apache on 8080 because IIS has 80, MariaDB on 3307) isn't supported by
/// this mode, so it's refused before downtime rather than discovered as a
/// failed start or a site-check regression after the swap.
pub(crate) fn port_mismatch(
    production: &std::path::Path,
    preview: &std::path::Path,
) -> Option<String> {
    let ports = |root: &std::path::Path| {
        let mut ports: Vec<u16> = crate::production_endpoints::parse_apache_listen_endpoints(root)
            .iter()
            .map(|e| e.port)
            .collect();
        ports.sort_unstable();
        ports.dedup();
        ports
    };
    let (now, new) = (ports(production), ports(preview));
    let mut problems = Vec::new();
    if now != new {
        problems.push(format!(
            "Apache listens on {now:?} now but would listen on {new:?} after the upgrade"
        ));
    }
    let (db_now, db_new) = (
        crate::production_endpoints::parse_mariadb_endpoint(production).port,
        crate::production_endpoints::parse_mariadb_endpoint(preview).port,
    );
    if db_now != db_new {
        problems.push(format!(
            "MariaDB uses port {db_now} now but would use {db_new} after the upgrade"
        ));
    }
    (!problems.is_empty()).then(|| {
        format!(
            "{}. The full upgrade doesn't carry custom ports; set production back to XAMPP's ports first, or update \
             PHP, MariaDB and phpMyAdmin separately (those keep your ports)",
            problems.join("; ")
        )
    })
}

/// Settings the existing database files were created with
/// (`recovery_copy::DATA_FORMAT_OPTIONS`) that production's `my.ini` and the
/// new install's disagree on. The promote brings the new install's `my.ini`,
/// and a server started with other values can refuse the data (or misread it)
/// only after the stop, so it is refused before downtime. `None` when they
/// agree.
pub(crate) fn data_format_mismatch(
    production: &std::path::Path,
    preview: &std::path::Path,
) -> Option<String> {
    let read = |root: &std::path::Path| -> std::result::Result<String, String> {
        let path = root.join("mysql").join("bin").join("my.ini");
        match std::fs::read_to_string(&path) {
            Ok(text) => Ok(text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            Err(e) => Err(format!("{} can't be read ({e})", path.display())),
        }
    };
    let (now, new) = match (read(production), read(preview)) {
        (Ok(now), Ok(new)) => (now, new),
        (Err(e), _) | (_, Err(e)) => {
            return Some(format!(
            "the my.ini files can't be compared for the settings the database files depend on: {e}"
        ))
        }
    };
    let value = |text: &str, name: &str| {
        crate::mariadb_update::ini::server_option(text, name)
            .filter(|v| !v.is_empty())
            .map(|v| data_format_value_key(&v))
    };
    let differing: Vec<String> = crate::recovery_copy::DATA_FORMAT_OPTIONS
        .iter()
        .filter_map(|name| {
            let (a, b) = (value(&now, name), value(&new, name));
            (a != b).then(|| {
                format!(
                    "{name} (yours {}, new install {})",
                    a.as_deref().unwrap_or("not set"),
                    b.as_deref().unwrap_or("not set")
                )
            })
        })
        .collect();
    (!differing.is_empty()).then(|| {
        format!(
            "production's my.ini and the new install's differ on settings the existing database files depend on: \
             {}. A server started with other values can refuse your data after the swap. Make them match in your \
             current my.ini first (then restart MariaDB), or update MariaDB on its own, which keeps your my.ini",
            differing.join("; ")
        )
    })
}

/// `5M` and `5242880` are the same size; paths compare without case or
/// slash style.
fn data_format_value_key(value: &str) -> String {
    let value: String = value
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .replace('\\', "/")
        .to_ascii_lowercase();
    let (digits, unit) = value.split_at(
        value
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(value.len()),
    );
    let factor = match unit {
        "" => Some(1u64),
        "k" => Some(1 << 10),
        "m" => Some(1 << 20),
        "g" => Some(1 << 30),
        _ => None,
    };
    match (digits.parse::<u64>(), factor) {
        (Ok(n), Some(f)) if !digits.is_empty() => n.saturating_mul(f).to_string(),
        _ => value,
    }
}

/// A baseline that can't show a regression: no site URL answered (and
/// not acknowledged), or MariaDB wasn't responding. Promote refuses it, so
/// it is refused before the stop too, not after a stop and data copy.
fn weak_baseline_blocker(session: &CutoverWizardSession) -> Option<String> {
    if !session.health_baseline_weak {
        // The sites answered but MariaDB didn't: after the swap a MariaDB
        // that starts yet refuses connections wouldn't count as a
        // regression, so the database check says nothing until acknowledged.
        if step_completed(session, WizardStepId::CaptureHealthBaseline)
            && !session.health_baseline_db_ok
            && !session.weak_baseline_acknowledged
        {
            return Some(
                "MariaDB was not responding when the health baseline was captured, so the check after the swap \
                 can't show whether it comes back. Fix the database (or its port or address) and capture the \
                 baseline again, or acknowledge this (GUI: Accept weak baseline, or cutover wizard \
                 acknowledge-weak-baseline; in the automatic upgrade, \"If my sites can't be checked \
                 automatically\" on the upgrade page) if MariaDB is up but listens where the probe can't reach it"
                    .into(),
            );
        }
        return None;
    }
    if !session.health_baseline_db_ok {
        return Some(
            "the health baseline had no working site URLs and MariaDB was not responding; fix production or \
             capture a new baseline"
                .into(),
        );
    }
    if !session.weak_baseline_acknowledged {
        return Some(
            "the health baseline had no working site URLs; acknowledge the weak baseline (GUI: Accept weak \
             baseline, or cutover wizard acknowledge-weak-baseline; in the automatic upgrade, list the \
             addresses under \"If my sites can't be checked automatically\" on the upgrade page and tick the box) — post-cutover checks require every URL in health-probes.json to \
             answer 2xx/3xx"
                .into(),
        );
    }
    None
}

fn promote_copy_bytes_before_stop(session: &CutoverWizardSession) -> Result<u64> {
    let preview = session
        .work_root
        .join("cutover-wizard/promotion-preview")
        .join(&session.staged_version);
    let programs = crate::disk::checked_dir_size(&preview)?
        .saturating_sub(crate::disk::checked_dir_size(&preview.join("htdocs"))?);
    Ok(programs
        .saturating_add(crate::disk::checked_dir_size(
            &session.production_root.join("htdocs"),
        )?)
        .saturating_add(crate::disk::checked_dir_size(
            &session.production_root.join("mysql/data"),
        )?)
        .saturating_add(PROMOTE_FREE_SPACE_MARGIN))
}

fn check_before_stop_resources(
    session: &CutoverWizardSession,
    reads_ok: bool,
    free: Option<u64>,
) -> Result<()> {
    if !reads_ok {
        return Err(MigrateError::GateBlocked("production read access is required for the cold snapshot and health checks; nothing was stopped".into()));
    }
    if !crate::disk::same_drive(
        &crate::safety_io::normalized(&session.production_root)?,
        &crate::safety_io::normalized(&session.rollback_root)?,
    ) {
        return Err(MigrateError::GateBlocked("the rollback folder must be on the production volume for the rename; nothing was stopped".into()));
    }
    let mut bytes = crate::disk::checked_dir_size(&session.production_root.join("mysql/data"))?
        .saturating_add(crate::disk::checked_dir_size(
            &session.production_root.join("htdocs"),
        )?)
        .saturating_add(PROMOTE_FREE_SPACE_MARGIN);
    if crate::disk::same_drive(
        &crate::safety_io::normalized(&session.work_root)?,
        &crate::safety_io::normalized(&session.production_root)?,
    ) {
        bytes = bytes.saturating_add(
            promote_copy_bytes_before_stop(session)?.saturating_sub(PROMOTE_FREE_SPACE_MARGIN),
        );
    }
    match free {
        None => return Err(MigrateError::GateBlocked("couldn't read free space for the cold snapshot and htdocs resync; nothing was stopped".into())),
        Some(free) if free < bytes => return Err(MigrateError::GateBlocked(format!("not enough work-drive space for the cold snapshot and htdocs resync ({} MB needed, {} MB free); nothing was stopped", bytes >> 20, free >> 20))),
        _ => {},
    }
    let backup = crate::backup::resolve_latest_backup(
        &session.work_root,
        crate::backup::LatestBackupPolicy::PointerOnly,
    )?
    .ok_or_else(|| {
        MigrateError::GateBlocked(
            "a verified backup is required before stopping production; nothing was stopped".into(),
        )
    })?;
    let verified = crate::verify::verify_backup(&backup);
    if !verified.usable_for_full_upgrade(false) {
        return Err(MigrateError::GateBlocked(format!(
            "the backup would be refused by Promote ({}); nothing was stopped",
            verified.full_upgrade_refusal()
        )));
    }
    Ok(())
}

/// When the new XAMPP moves MariaDB to a newer series, Start production
/// services runs `mariadb-upgrade` as root. Check that login while
/// production still runs, not after the swap.
fn check_upgrade_login(session: &CutoverWizardSession, password: Option<&str>) -> Result<()> {
    let staged = staged_xampp_root(&session.work_root, &session.staged_version);
    let Some((from, to)) = crate::mariadb_update::series_upgrade(&session.production_root, &staged)
    else {
        return Ok(());
    };
    crate::mariadb_update::switch::sql(&session.production_root, "mysql.exe", password, &["-N", "-e", "SELECT 1"])
        .map(drop)
        .map_err(|e| {
            MigrateError::GateBlocked(format!(
                "The new XAMPP moves MariaDB from {from} to {to}, so its system tables are upgraded \
                 after the swap, and that needs the MariaDB root login. The login failed ({e}). Make \
                 sure MariaDB is running and enter the root password (or set XAMPP_TOOLBOX_DB_PASSWORD). \
                 Nothing was stopped."
            ))
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StartAction<'a> {
    Start(&'a str),
    Stop(&'a str),
    UpgradeSystemTables,
}

impl StartAction<'_> {
    fn planned(&self) -> String {
        match self {
            StartAction::Start(name) => format!("sc.exe start {name}"),
            StartAction::Stop(name) => format!("sc.exe stop {name}"),
            StartAction::UpgradeSystemTables => {
                "mariadb-upgrade (system tables, then restart MariaDB)".into()
            }
        }
    }
}

/// MariaDB first. After a series change, `mariadb-upgrade` and a restart so
/// the server runs on the upgraded system tables, and only then Apache, so
/// no site is served from the old ones.
fn start_sequence<'a>(mysql: &'a str, apache: &'a str, upgrade: bool) -> Vec<StartAction<'a>> {
    let mut actions = vec![StartAction::Start(mysql)];
    if upgrade {
        actions.extend([
            StartAction::UpgradeSystemTables,
            StartAction::Stop(mysql),
            StartAction::Start(mysql),
        ]);
    }
    actions.push(StartAction::Start(apache));
    actions
}

/// Stops at the first failure.
fn run_start_actions<'a>(
    actions: &[StartAction<'a>],
    exec: impl FnMut(&StartAction<'a>) -> Result<()>,
) -> Result<()> {
    actions.iter().try_for_each(exec)
}

/// How long `mariadb-upgrade` may run after the full upgrade's swap. It
/// checks every table, so the short client limit killed it part-way on any
/// sizeable install and the upgrade rolled back on every attempt. Nothing
/// rehearses it on a copy here, so the limit is a guess, and it errs long:
/// a limit that's too short fails a working upgrade on every attempt, while
/// one that's too long only delays the rollback of a hung tool. Twice MariaDB
/// mode's floor, which has a rehearsal to size it (pass 32 M1).
const SYSTEM_TABLES_UPGRADE_TIMEOUT: Duration = Duration::from_secs(60 * 60);

fn upgrade_system_tables(root: &std::path::Path, password: Option<&str>) -> Result<()> {
    crate::jobs::report_progress(&format!(
        "Upgrading MariaDB's system tables (this checks every table and can take up to {} minutes on a large install)",
        SYSTEM_TABLES_UPGRADE_TIMEOUT.as_secs() / 60
    ));
    let mut command = crate::platform::command(crate::mariadb_update::upgrade_tool(root));
    let _defaults = crate::production_endpoints::configure_client(&mut command, root, password)?;
    crate::mariadb_update::prepare::run_with_timeout(&mut command, SYSTEM_TABLES_UPGRADE_TIMEOUT)
        .map(drop)
        .map_err(|e| system_tables_upgrade_error(&e, SYSTEM_TABLES_UPGRADE_TIMEOUT))
}

/// Says when the limit was the cause, and the route that works for an
/// install too large to upgrade in that time.
fn system_tables_upgrade_error(e: &MigrateError, limit: Duration) -> MigrateError {
    let text = e.to_string();
    if text.contains("did not finish within") {
        MigrateError::GateBlocked(format!(
            "mariadb-upgrade didn't finish within {} minutes and was stopped ({text}). For an install this \
             large, update MariaDB first with the MariaDB update, to the series the new XAMPP ships (it times \
             the upgrade on a copy of your data and allows for it), then run the full upgrade again",
            limit.as_secs() / 60
        ))
    } else {
        MigrateError::GateBlocked(format!("mariadb-upgrade failed: {text}"))
    }
}

fn run_start_production(
    session: &CutoverWizardSession,
    dry_run: bool,
    writes_ok: bool,
    actions: &[StartAction],
    db_password: Option<&str>,
) -> Result<StepRunReport> {
    let planned: Vec<String> = actions.iter().map(StartAction::planned).collect();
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
    // A dry-run Validate advances the wizard as well; never start services
    // (or run mariadb-upgrade) on a promoted tree whose config checks didn't run.
    if session.promote_live_completed
        && !completed_since_promote(session, WizardStepId::ValidateProduction)
    {
        return Err(MigrateError::GateBlocked(
            "Validate production hasn't run live since the new install was promoted, so its config checks \
             haven't passed; run it live (with production access enabled) before starting services, or roll back"
                .into(),
        ));
    }
    if let Some(secret) = db_password {
        crate::diagnostics::register_secrets(&[secret.to_owned()]);
    }
    run_start_actions(actions, |action| match *action {
        StartAction::Start(name) => {
            run_sc(&["start", name])?;
            wait_for_service_state(name, true, START_SERVICE_TIMEOUT).map_err(|e| {
                MigrateError::GateBlocked(format!("failed to confirm {name} started: {e}"))
            })
        }
        StartAction::Stop(name) => {
            run_sc(&["stop", name])?;
            wait_for_service_state(name, false, MARIADB_STOP_TIMEOUT).map_err(|e| {
                MigrateError::GateBlocked(format!("failed to confirm {name} stopped: {e}"))
            })
        }
        StartAction::UpgradeSystemTables => {
            upgrade_system_tables(&session.production_root, db_password)
        }
    })
    .map_err(|error| {
        crate::failure_logs::append_error(
            error,
            &session.production_root,
            &[
                crate::failure_logs::Server::Apache,
                crate::failure_logs::Server::Php,
                crate::failure_logs::Server::MariaDb,
            ],
        )
    })?;
    super::maintenance::finish(session)?;
    let upgraded = actions.contains(&StartAction::UpgradeSystemTables);
    Ok(StepRunReport {
        step: WizardStepId::StartProductionServices,
        skipped: false,
        summary: if upgraded {
            "MariaDB's system tables upgraded; production services started and confirmed via sc.exe query".into()
        } else {
            "Production services started and confirmed via sc.exe query".into()
        },
        dry_run: false,
        report_path: None,
        planned_commands: planned,
    })
}

/// `step`'s latest record completed live, after the most recent completed
/// promote (or at all, if no promote record is in the history). A later
/// failed, skipped or dry-run record of `step` cancels an earlier pass.
fn completed_since_promote(session: &CutoverWizardSession, step: WizardStepId) -> bool {
    let promoted =
        crate::cutover_wizard::session::last_completed_at(session, WizardStepId::PromoteTree);
    step_completed(session, step)
        && crate::cutover_wizard::session::last_completed_at(session, step)
            .is_some_and(|at| promoted.is_none_or(|promoted| at >= promoted))
}

fn run_complete(session: &CutoverWizardSession, dry_run: bool) -> Result<StepRunReport> {
    // A rehearsal promotes nothing; it only shows the step. Without write
    // access nothing is accepted either: accepting closes the rollback window.
    if dry_run {
        return Ok(StepRunReport {
            step: WizardStepId::Complete,
            skipped: false,
            summary: "Dry run: would mark the upgrade complete once the new install is in place"
                .into(),
            dry_run: true,
            report_path: None,
            planned_commands: vec![],
        });
    }
    // Complete means the new install is the one running. After a rollback
    // (or before a promote) it isn't, and "complete" would describe the old
    // install as a successful upgrade.
    if !session.promote_live_completed {
        return Err(MigrateError::GateBlocked(
            "the new install isn't in place (it was never promoted here, or production was rolled back), so the \
             upgrade can't be marked complete. Start over from the preview to upgrade again"
                .into(),
        ));
    }
    // Dry-run and skipped steps advance the wizard too, so reaching Complete
    // proves nothing about the new install. Accepting it ends rollback: it
    // must have been validated, started and health-checked live first.
    if !completed_since_promote(session, WizardStepId::HealthCheck) {
        return Err(MigrateError::GateBlocked(
            "the post-cutover health check hasn't passed live since the new install was promoted, so the upgrade \
             can't be accepted yet. Run Validate production, Start production services and Health check live \
             (with production access enabled), or roll back"
                .into(),
        ));
    }
    Ok(StepRunReport {
        step: WizardStepId::Complete,
        skipped: false,
        summary: "Wizard marked complete (review history and reports)".into(),
        dry_run: false,
        report_path: Some(crate::cutover_wizard::session::session_path(
            &session.work_root,
        )),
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
            reads_production: id.reads_production(),
            default_mode: default_mode_for_step(*id, writes_ok, reads_ok),
        })
        .collect()
}

fn default_mode_for_step(id: WizardStepId, writes_ok: bool, reads_ok: bool) -> String {
    if id.reads_production() && !reads_ok {
        return "dry_run".to_string();
    }
    if id.touches_production() && !writes_ok {
        return "dry_run".to_string();
    }
    if id.touches_production() || id.reads_production() {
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

#[cfg(all(test, windows))]
#[path = "cancellation_qualification.rs"]
mod cancellation_qualification;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconnect_progress_distinguishes_checks_swap_and_successful_rename() {
        let mut session = temp_session("progress-reconnect");
        assert_eq!(promote_progress(&session), None);
        write_promote_incomplete_marker(&session, "promote in progress", "test").unwrap();
        assert_eq!(promote_progress(&session), Some(SWAP_STARTING));
        session.promote_live_completed = true;
        assert_eq!(promote_progress(&session), Some(MOVED_ASIDE));
        std::fs::remove_file(promote_incomplete_marker_path(&session)).unwrap();
        assert_eq!(promote_progress(&session), Some(MOVED_ASIDE));
        std::fs::remove_dir_all(&session.work_root).unwrap();
    }

    #[test]
    fn swap_progress_messages_match_the_ui() {
        let ui = include_str!("../../ui/src/autopilot.ts");
        for m in [SWAP_STARTING, MOVED_ASIDE] {
            assert!(ui.contains(&format!("\"{m}\"")), "{m}");
        }
    }

    #[test]
    fn an_accepted_session_cannot_stop_production_for_another_window() {
        let mut session = temp_session("accepted-stop");
        session.accepted_at = Some(Utc::now());
        let ctx = WizardContext {
            allow_production_writes: true,
            allow_production_reads: true,
            authorization: None,
            db_password: None,
        };
        let error = run_step_locked(&mut session, WizardStepId::StopProductionServices, &ctx)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("fresh session") && error.contains("nothing was stopped"),
            "{error}"
        );
        assert!(!session.work_root.exists());
    }

    #[test]
    fn only_files_inside_the_top_level_dashboard_folder_are_excused_from_the_htdocs_check() {
        use std::path::Path;
        assert!(is_under_dashboard(Path::new("dashboard/index.html")));
        assert!(is_under_dashboard(Path::new("Dashboard\\docs\\faq.html")));
        // A file called dashboard, a site's own dashboard folder, a lookalike.
        assert!(!is_under_dashboard(Path::new("dashboard")));
        assert!(!is_under_dashboard(Path::new("shop/dashboard/index.php")));
        assert!(!is_under_dashboard(Path::new("dashboard2/index.html")));
    }

    #[test]
    fn predictable_stop_refusals_are_checked_before_the_maintenance_window() {
        let mut session = temp_session("before-stop-resources");
        session.rollback_root = session.production_root.with_extension("rollback");
        for dir in ["mysql/data", "htdocs"] {
            std::fs::create_dir_all(session.production_root.join(dir)).unwrap();
        }
        std::fs::create_dir_all(&session.work_root).unwrap();
        std::fs::write(session.production_root.join("mysql/data/ibdata1"), b"rows").unwrap();
        let preview = session
            .work_root
            .join("cutover-wizard/promotion-preview")
            .join(&session.staged_version);
        std::fs::create_dir_all(preview.join("htdocs")).unwrap();
        std::fs::write(preview.join("program"), b"binary").unwrap();
        std::fs::write(preview.join("htdocs/site.php"), b"stale").unwrap();
        std::fs::write(
            session.production_root.join("htdocs/site.php"),
            b"latest bytes",
        )
        .unwrap();
        assert_eq!(
            promote_copy_bytes_before_stop(&session).unwrap(),
            22 + PROMOTE_FREE_SPACE_MARGIN
        );
        let individual = PROMOTE_FREE_SPACE_MARGIN + 22;
        let error = check_before_stop_resources(&session, true, Some(individual))
            .unwrap_err()
            .to_string();
        assert!(error.contains("not enough work-drive space"), "{error}");
        for (reads, free, expected) in [
            (false, Some(u64::MAX), "read access"),
            (true, None, "couldn't read free space"),
            (true, Some(0), "not enough work-drive space"),
        ] {
            let error = check_before_stop_resources(&session, reads, free)
                .unwrap_err()
                .to_string();
            assert!(
                error.contains(expected) && error.contains("nothing was stopped"),
                "{error}"
            );
        }
        let backup = session.work_root.join("backups/fixture");
        std::fs::create_dir_all(backup.join("sql")).unwrap();
        std::fs::create_dir_all(backup.join("files")).unwrap();
        std::fs::write(backup.join("robocopy.log"), b"fixture").unwrap();
        crate::file_inventory::FileInventory::capture(&backup.join("files"))
            .unwrap()
            .save(&backup.join("file-inventory.json"))
            .unwrap();
        let sql = b"synthetic export";
        std::fs::write(backup.join("sql/shop.sql"), sql).unwrap();
        let mut manifest = serde_json::json!({
            "schema_version": 2, "created_at": Utc::now(), "xampp_root": session.production_root,
            "install_snapshot": { "root": session.production_root, "apache": null, "mysql": null, "php": null,
                "htdocs": session.production_root.join("htdocs"), "services": [], "detected_databases": ["shop"], "database_discovery_error": null },
            "databases": [{ "name": "shop", "sql_file": "sql/shop.sql", "bytes": sql.len(), "sha256": crate::hash::sha256_bytes(sql), "success": true, "error": null }],
            "excluded_databases": [], "notes": [], "scope": "all_databases",
            "file_copy": { "tool": "robocopy", "exit_code": 1, "log_path": "robocopy.log", "dirs_copied": 0, "files_copied": 0, "files_skipped": 0, "files_failed": 0 }
        });
        let save_manifest = |value: &serde_json::Value| {
            std::fs::write(
                backup.join("backup-manifest.json"),
                serde_json::to_vec(value).unwrap(),
            )
            .unwrap()
        };
        save_manifest(&manifest);
        std::fs::write(
            session.work_root.join("latest-backup.json"),
            serde_json::to_vec(&serde_json::json!({ "path": backup, "created_at": Utc::now() }))
                .unwrap(),
        )
        .unwrap();
        check_before_stop_resources(&session, true, Some(u64::MAX)).unwrap();
        // A verified database-only backup never stands behind a full upgrade.
        let file_copy = manifest["file_copy"].take();
        save_manifest(&manifest);
        let verified = crate::verify::verify_backup(&backup);
        assert!(
            verified.integrity_ok && verified.errors.is_empty() && !verified.full_install,
            "{verified:?}"
        );
        assert!(check_before_stop_resources(&session, true, Some(u64::MAX))
            .unwrap_err()
            .to_string()
            .contains("nothing was stopped"));
        manifest["file_copy"] = file_copy;
        save_manifest(&manifest);
        check_before_stop_resources(&session, true, Some(u64::MAX)).unwrap();
        manifest["install_snapshot"]["database_discovery_error"] = "fixture listing failed".into();
        save_manifest(&manifest);
        let verified = crate::verify::verify_backup(&backup);
        assert!(
            verified.errors.is_empty() && !verified.integrity_ok,
            "the exact gate/promote mismatch from the audit"
        );
        assert!(check_before_stop_resources(&session, true, Some(u64::MAX))
            .unwrap_err()
            .to_string()
            .contains("nothing was stopped"));
        manifest["install_snapshot"]["database_discovery_error"] = serde_json::Value::Null;
        manifest["databases"][0]["success"] = false.into();
        save_manifest(&manifest);
        assert!(
            check_before_stop_resources(&session, true, Some(u64::MAX)).is_err(),
            "failed exports are still refused"
        );
        let other = if crate::disk::drive_of(&session.production_root)
            .unwrap()
            .starts_with('c')
        {
            'D'
        } else {
            'C'
        };
        session.rollback_root = PathBuf::from(format!(
            "{other}:\\xampp-toolbox-fixture-rollback-{:016x}",
            rand::random::<u64>()
        ));
        let error = check_before_stop_resources(&session, true, Some(u64::MAX))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("production volume") && error.contains("nothing was stopped"),
            "{error}"
        );
        std::fs::remove_dir_all(session.production_root).unwrap();
        std::fs::remove_dir_all(session.work_root).unwrap();
    }

    #[test]
    fn a_rollback_says_when_the_drive_is_full_and_the_displaced_copy_never_served() {
        let displaced = std::path::Path::new(r"D:\xampp-displaced-promoted-1");
        assert_eq!(rollback_notes(false, displaced, Some(10 << 30)), "");
        let full = rollback_notes(true, displaced, Some(5 << 20));
        assert!(
            full.contains("never served") && full.contains("only 5 MB free"),
            "{full}"
        );
        assert!(rollback_notes(false, displaced, None).contains("couldn't be read"));
    }

    #[test]
    fn custom_production_ports_are_refused_before_the_stop() {
        let base = std::env::temp_dir().join(format!("xampp-ports-{:016x}", rand::random::<u64>()));
        let (prod, preview) = (base.join("prod"), base.join("preview"));
        for root in [&prod, &preview] {
            std::fs::create_dir_all(root.join("apache/conf")).unwrap();
            std::fs::create_dir_all(root.join("mysql/bin")).unwrap();
            std::fs::write(root.join("apache/conf/httpd.conf"), "Listen 80\n").unwrap();
            std::fs::write(root.join("mysql/bin/my.ini"), "[mysqld]\nport=3306\n").unwrap();
        }
        assert_eq!(port_mismatch(&prod, &preview), None);
        std::fs::write(prod.join("apache/conf/httpd.conf"), "Listen 8080\n").unwrap();
        std::fs::write(prod.join("mysql/bin/my.ini"), "[mysqld]\nport=3307\n").unwrap();
        let refused = port_mismatch(&prod, &preview).unwrap();
        assert!(
            refused.contains("8080") && refused.contains("3307"),
            "{refused}"
        );
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn a_weak_baseline_is_refused_before_the_stop_unless_acknowledged() {
        let mut session = temp_session("weak-baseline");
        assert_eq!(weak_baseline_blocker(&session), None);
        session.health_baseline_weak = true;
        session.health_baseline_db_ok = true;
        assert!(weak_baseline_blocker(&session).is_some_and(|r| r.contains("acknowledge")));
        session.weak_baseline_acknowledged = true;
        assert_eq!(weak_baseline_blocker(&session), None);
        session.health_baseline_db_ok = false;
        assert!(
            weak_baseline_blocker(&session)
                .is_some_and(|r| r.contains("MariaDB was not responding")),
            "even acknowledged"
        );
    }

    #[test]
    fn complete_needs_the_new_install_in_place() {
        let mut session = temp_session("complete-after-rollback");
        let refused = run_complete(&session, false).unwrap_err().to_string();
        assert!(refused.contains("can't be marked complete"), "{refused}");
        assert!(
            run_complete(&session, true).unwrap().dry_run,
            "a rehearsal only shows it"
        );
        session.promote_live_completed = true;
        // Audit 2026-11-06: dry-run/skipped Validate, Start and Health still
        // advance the wizard; reaching Complete must not accept an install
        // that was never health-checked, nor accept anything in a dry run.
        let refused = run_complete(&session, false).unwrap_err().to_string();
        assert!(
            refused.contains("health check hasn't passed live"),
            "{refused}"
        );
        assert!(
            run_complete(&session, true).unwrap().dry_run,
            "no write access: nothing is accepted"
        );
        session
            .history
            .push(completed(WizardStepId::HealthCheck, StepOutcome::Completed));
        std::thread::sleep(std::time::Duration::from_millis(5));
        session
            .history
            .push(completed(WizardStepId::PromoteTree, StepOutcome::Completed));
        assert!(
            run_complete(&session, false).is_err(),
            "a health check from before the latest promote doesn't count"
        );
        session
            .history
            .push(completed(WizardStepId::HealthCheck, StepOutcome::Skipped));
        assert!(
            run_complete(&session, false).is_err(),
            "a skipped health check doesn't count"
        );
        session
            .history
            .push(completed(WizardStepId::HealthCheck, StepOutcome::Completed));
        assert!(!run_complete(&session, false).unwrap().dry_run);
        session
            .history
            .push(completed(WizardStepId::HealthCheck, StepOutcome::Failed));
        assert!(
            run_complete(&session, false).is_err(),
            "a later failed health check cancels the pass"
        );
    }

    #[test]
    fn start_after_a_promote_needs_a_live_validate_since_it() {
        let mut session = temp_session("start-needs-validate");
        session
            .history
            .push(completed(WizardStepId::PromoteTree, StepOutcome::Completed));
        session.history.push(completed(
            WizardStepId::ValidateProduction,
            StepOutcome::DryRun,
        ));
        assert!(!completed_since_promote(
            &session,
            WizardStepId::ValidateProduction
        ));
        session.history.push(completed(
            WizardStepId::ValidateProduction,
            StepOutcome::Completed,
        ));
        assert!(completed_since_promote(
            &session,
            WizardStepId::ValidateProduction
        ));
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    #[test]
    fn start_upgrades_system_tables_before_apache_after_a_series_change() {
        use StartAction::*;
        assert_eq!(
            start_sequence("mysql", "Apache2.4", false),
            vec![Start("mysql"), Start("Apache2.4")]
        );
        let actions = start_sequence("mysql", "Apache2.4", true);
        let mut ran = Vec::new();
        run_start_actions(&actions, |a| {
            ran.push(*a);
            Ok(())
        })
        .unwrap();
        assert_eq!(
            ran,
            vec![
                Start("mysql"),
                UpgradeSystemTables,
                Stop("mysql"),
                Start("mysql"),
                Start("Apache2.4")
            ]
        );
    }

    #[test]
    fn failed_system_table_upgrade_leaves_apache_stopped() {
        let actions = start_sequence("mysql", "Apache2.4", true);
        let mut ran = Vec::new();
        let err = run_start_actions(&actions, |a| {
            ran.push(*a);
            match a {
                StartAction::UpgradeSystemTables => {
                    Err(MigrateError::GateBlocked("mariadb-upgrade failed".into()))
                }
                _ => Ok(()),
            }
        })
        .unwrap_err();
        assert!(err.to_string().contains("mariadb-upgrade"));
        assert!(!ran.contains(&StartAction::Start("Apache2.4")));
    }

    /// Pass 32 M1: the full upgrade's mariadb-upgrade isn't held to the short
    /// client limit, and never gets less time than MariaDB mode's live switch.
    #[test]
    fn system_table_upgrade_gets_at_least_the_live_switch_limit() {
        use crate::mariadb_update::prepare::{CLIENT_TIMEOUT, UPGRADE_TIMEOUT};
        assert!(SYSTEM_TABLES_UPGRADE_TIMEOUT >= UPGRADE_TIMEOUT);
        assert!(SYSTEM_TABLES_UPGRADE_TIMEOUT > CLIENT_TIMEOUT);
    }

    #[test]
    fn a_system_table_upgrade_timeout_says_so_and_names_the_mariadb_update() {
        let limit = Duration::from_secs(30 * 60);
        let timed_out = MigrateError::Other(
            "the database tool did not finish within 1800 seconds and was stopped".into(),
        );
        let message = system_tables_upgrade_error(&timed_out, limit).to_string();
        assert!(
            message.contains("didn't finish within 30 minutes"),
            "{message}"
        );
        assert!(message.contains("MariaDB update"), "{message}");

        let other = MigrateError::Other("Access denied for user 'root'".into());
        let message = system_tables_upgrade_error(&other, limit).to_string();
        assert!(
            message.contains("mariadb-upgrade failed: Access denied"),
            "{message}"
        );
        assert!(!message.contains("didn't finish"), "{message}");
    }

    /// A real child that outlives the old 120-second client limit isn't
    /// needed: `run_with_timeout` is what enforces the limit given here.
    #[cfg(windows)]
    #[test]
    fn the_upgrade_limit_is_what_stops_a_slow_tool() {
        let mut slow = crate::platform::command("powershell.exe");
        slow.args(["-NoProfile", "-Command", "Start-Sleep -Seconds 5"]);
        let err =
            crate::mariadb_update::prepare::run_with_timeout(&mut slow, Duration::from_secs(1))
                .unwrap_err();
        let message = system_tables_upgrade_error(&err, Duration::from_secs(30 * 60)).to_string();
        assert!(
            message.contains("didn't finish within 30 minutes"),
            "{message}"
        );
    }

    #[test]
    fn sc_already_in_state_is_not_a_failure() {
        for ok in [0, 1056, 1061, 1062] {
            assert!(sc_exit_ok(Some(ok)), "{ok}");
        }
        // Access denied, service doesn't exist, killed by a signal.
        for bad in [Some(5), Some(1060), None] {
            assert!(!sc_exit_ok(bad), "{bad:?}");
        }
    }

    #[test]
    fn snapshot_completion_is_bound_to_the_session_and_stop() {
        let mut session = temp_session("snapshot-generation");
        let data = session.work_root.join("mysql-data-recovery");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("ibdata1"), "synthetic database").unwrap();
        std::fs::create_dir_all(data.join("shop")).unwrap();
        std::fs::write(data.join("shop/orders.ibd"), "synthetic database").unwrap();
        let stopped = Utc::now();
        for step in [
            WizardStepId::StopProductionServices,
            WizardStepId::ColdDbSnapshot,
        ] {
            session
                .history
                .push(crate::cutover_wizard::session::StepRecord {
                    step,
                    outcome: StepOutcome::Completed,
                    at: stopped,
                    summary: String::new(),
                    report_path: None,
                });
        }
        let completion = SnapshotCompletion {
            schema_version: 1,
            session_created_at: session.created_at,
            stopped_at: stopped,
            production_root: crate::safety_io::normalized(&session.production_root).unwrap(),
            inventory: crate::file_inventory::FileInventory::capture(&data).unwrap(),
        };
        crate::safety_io::atomic_write(
            &snapshot_completion_path(&session),
            &serde_json::to_vec(&completion).unwrap(),
        )
        .unwrap();
        let live = session.production_root.join("mysql/data");
        std::fs::create_dir_all(&live).unwrap();
        std::fs::copy(data.join("ibdata1"), live.join("ibdata1")).unwrap();
        std::fs::create_dir_all(live.join("shop")).unwrap();
        std::fs::copy(data.join("shop/orders.ibd"), live.join("shop/orders.ibd")).unwrap();
        require_current_snapshot(&session).unwrap();
        // Same-sized writes must be detected, including files the old
        // tiered snapshot inventory did not hash.
        std::fs::write(live.join("shop/orders.ibd"), "newer database row").unwrap();
        let error = require_current_snapshot(&session).unwrap_err().to_string();
        assert!(error.contains("newer writes"), "{error}");
        std::fs::copy(data.join("shop/orders.ibd"), live.join("shop/orders.ibd")).unwrap();
        session.created_at += chrono::Duration::seconds(1);
        assert!(require_current_snapshot(&session).is_err());
        session.created_at -= chrono::Duration::seconds(1);
        session
            .history
            .retain(|r| r.step != WizardStepId::ColdDbSnapshot);
        assert!(require_current_snapshot(&session).is_err());
        std::fs::remove_dir_all(&session.production_root).unwrap();
        std::fs::remove_dir_all(&session.work_root).unwrap();
    }

    #[test]
    fn rollback_recovers_after_displacement_and_is_idempotent() {
        let mut session = temp_session("rollback-crash");
        let base = session
            .work_root
            .with_file_name(format!("rollback-files-{:016x}", rand::random::<u64>()));
        session.production_root = base.join("production");
        session.rollback_root = base.join("rollback");
        let displaced = base.join("displaced");
        std::fs::create_dir_all(&session.production_root).unwrap();
        std::fs::create_dir_all(&session.rollback_root).unwrap();
        std::fs::write(session.production_root.join("new-data"), "preserved").unwrap();
        std::fs::write(session.rollback_root.join("old-data"), "original").unwrap();
        let journal = RestoreJournal {
            schema_version: 1,
            session: session.clone(),
            displaced: displaced.clone(),
            original_directory_id: crate::safety_io::directory_id(&session.rollback_root).unwrap(),
            restored: false,
            services_restarted: Some(false),
        };
        crate::safety_io::atomic_write(
            &session
                .work_root
                .join("cutover-wizard/rollback-recovery.json"),
            &serde_json::to_vec(&journal).unwrap(),
        )
        .unwrap();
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
    fn rollback_resumes_after_both_renames_before_journal_update() {
        let mut session = temp_session("rollback-final-write");
        session.rollback_root = session.production_root.with_extension("rollback");
        std::fs::create_dir_all(&session.production_root).unwrap();
        let displaced = session.production_root.with_extension("displaced");
        std::fs::create_dir_all(&displaced).unwrap();
        let journal = RestoreJournal {
            schema_version: 1,
            session: session.clone(),
            displaced: displaced.clone(),
            original_directory_id: crate::safety_io::directory_id(&session.production_root)
                .unwrap(),
            restored: false,
            services_restarted: Some(false),
        };
        let path = session
            .work_root
            .join("cutover-wizard/rollback-recovery.json");
        crate::safety_io::atomic_write(&path, &serde_json::to_vec(&journal).unwrap()).unwrap();
        crate::safety_io::atomic_write(&marker_path(&session), b"{}").unwrap();
        assert!(promote_changed_production(&session));
        let report = run_rollback_with(
            &mut session,
            true,
            true,
            &("Apache".into(), "mysql".into()),
            |_, _, _| Ok(()),
            |_, _| Ok(()),
        )
        .unwrap();
        assert!(!report.skipped);
        assert_eq!(restore_rollback_files(&session).unwrap(), displaced);
        assert!(rollback_restart_pending(&session).unwrap());
        std::fs::remove_dir_all(&session.production_root).unwrap();
        std::fs::remove_dir_all(displaced).unwrap();
        std::fs::remove_dir_all(session.work_root).unwrap();
    }

    #[test]
    fn a_second_rollback_in_the_session_keeps_the_first_displaced_tree() {
        let mut session = temp_session("rollback-twice");
        let base = session.work_root.with_file_name(format!(
            "rollback-twice-files-{:016x}",
            rand::random::<u64>()
        ));
        session.production_root = base.join("production");
        session.rollback_root = base.join("rollback");
        std::fs::create_dir_all(&session.production_root).unwrap();
        std::fs::write(session.production_root.join("old-data"), "original").unwrap();
        let promote = |marker: &str| {
            std::fs::rename(&session.production_root, &session.rollback_root).unwrap();
            std::fs::create_dir_all(&session.production_root).unwrap();
            std::fs::write(session.production_root.join("new-data"), marker).unwrap();
        };
        promote("first attempt");
        let first = restore_rollback_files(&session).unwrap();
        promote("second attempt");
        let second = restore_rollback_files(&session).unwrap();
        assert_ne!(first, second);
        assert_eq!(
            std::fs::read_to_string(first.join("new-data")).unwrap(),
            "first attempt"
        );
        assert_eq!(
            std::fs::read_to_string(second.join("new-data")).unwrap(),
            "second attempt"
        );
        assert!(session.production_root.join("old-data").is_file());
        assert!(!session.rollback_root.exists());
        assert_eq!(rolled_back_displaced(&session.work_root).unwrap().0, second);
        std::fs::remove_dir_all(base).unwrap();
        std::fs::remove_dir_all(session.work_root).unwrap();
    }

    #[test]
    fn rollback_displacement_stays_on_production_volume() {
        let mut session = temp_session("different-work-volume");
        // Production fixture is in the workspace volume; the work fixture
        // is in OS temp (C: versus D: on the development machine).
        let base = std::env::current_dir()
            .unwrap()
            .join(".local-work")
            .join(format!("rollback-volume-{:016x}", rand::random::<u64>()));
        session.production_root = base.join("production");
        session.rollback_root = base.join("rollback");
        std::fs::create_dir_all(&session.production_root).unwrap();
        std::fs::create_dir_all(&session.rollback_root).unwrap();
        let result = restore_rollback_files(&session);
        let correct = result
            .as_ref()
            .is_ok_and(|p| p.parent() == session.production_root.parent() && p.exists());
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

    /// Session with a unique scratch `work_root` under the OS temp dir, so
    /// marker-file tests don't collide with each other or with a real
    /// work-root. Callers are responsible for cleaning it up.
    #[test]
    fn promote_refuses_while_production_holds_a_kept_component_copy() {
        let mut session = temp_session("promote-retained");
        session.history.push(completed(
            WizardStepId::StopProductionServices,
            StepOutcome::Completed,
        ));
        let kept = session.production_root.join("php-previous-8.2.12-ab12");
        std::fs::create_dir_all(&kept).unwrap();
        let err = run_promote_tree(&mut session, false, true).unwrap_err();
        assert!(
            err.to_string().contains("php-previous-8.2.12-ab12"),
            "{err}"
        );
        assert!(
            kept.is_dir() && session.production_root.is_dir(),
            "nothing moved"
        );
        assert!(!session.promote_live_completed);
        let _ = std::fs::remove_dir_all(&session.production_root);
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    pub(super) fn temp_session(tag: &str) -> CutoverWizardSession {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let work_root = std::env::temp_dir().join(format!("xampp-toolbox-test-{tag}-{nanos}"));
        let production_root =
            work_root.with_file_name(format!("xampp-toolbox-test-production-{tag}-{nanos}"));
        CutoverWizardSession {
            created_at: Utc::now(),
            updated_at: Utc::now(),
            revision: 0,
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
            health_baseline_db_ok: false,
            weak_baseline_acknowledged: false,
            accepted_at: None,
            confirmed_service_registrations: Vec::new(),
            staged_corrupt_db_actions: None,
            confirmed_corrupt_exclusions: Vec::new(),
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
            db_password: None,
        }
    }

    fn gates_completed(session: &mut CutoverWizardSession) {
        session
            .history
            .push(completed(WizardStepId::RunGates, StepOutcome::Completed));
    }

    #[test]
    fn authorization_for_this_session_enables_live_steps() {
        let mut session = temp_session("auth-live");
        gates_completed(&mut session);
        let ctx = ctx_with(Some(ProductionAuthorization::granted_for_test(&session)));
        assert_eq!(ctx.resolve_access(&session), (true, true));
        let err = run_step(&mut session, WizardStepId::ColdDbSnapshot, &ctx)
            .expect_err("live path should hit the ordering gate");
        assert!(
            err.to_string()
                .contains("StopProductionServices has not completed"),
            "{err}"
        );
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    #[test]
    fn authorization_for_another_session_still_dry_runs() {
        let mut session = temp_session("auth-foreign");
        gates_completed(&mut session);
        let mut other = session.clone();
        other.created_at = session.created_at - chrono::Duration::seconds(5);
        let ctx = ctx_with(Some(ProductionAuthorization::granted_for_test(&other)));
        assert_eq!(ctx.resolve_access(&session), (false, false));
        let report = run_step(&mut session, WizardStepId::ColdDbSnapshot, &ctx).unwrap();
        assert!(report.dry_run);
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    fn completed(
        step: WizardStepId,
        outcome: StepOutcome,
    ) -> crate::cutover_wizard::session::StepRecord {
        crate::cutover_wizard::session::StepRecord {
            step,
            outcome,
            at: Utc::now(),
            summary: String::new(),
            report_path: None,
        }
    }

    #[test]
    fn component_switches_wait_for_a_live_promote_to_complete() {
        let mut session = temp_session("component-gate");
        std::fs::create_dir_all(&session.work_root).unwrap();
        session.promote_live_completed = true;
        save_session(&mut session).unwrap();
        assert!(crate::component_swap::ensure_no_full_upgrade_open(&session.work_root).is_err());
        session
            .history
            .push(completed(WizardStepId::Complete, StepOutcome::Completed));
        save_session(&mut session).unwrap();
        assert!(crate::component_swap::ensure_no_full_upgrade_open(&session.work_root).is_err());
        accept_promoted_install(&mut session).unwrap();
        assert!(crate::component_swap::ensure_no_full_upgrade_open(&session.work_root).is_ok());
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    // These call the live promote path directly; every case is blocked by
    // a pre-rename check, so nothing is copied or renamed.
    #[test]
    fn promote_refuses_a_preview_that_did_not_complete() {
        let mut session = temp_session("promote-preview-incomplete");
        session.history.push(completed(
            WizardStepId::StopProductionServices,
            StepOutcome::Completed,
        ));
        let preview = session
            .work_root
            .join("cutover-wizard")
            .join("promotion-preview")
            .join(&session.staged_version);
        std::fs::create_dir_all(&preview).unwrap();
        session.history.push(completed(
            WizardStepId::AssemblyPreview,
            StepOutcome::Failed,
        ));
        let err = run_promote_tree(&mut session, false, true).unwrap_err();
        assert!(
            err.to_string()
                .contains("Assembly preview has not completed"),
            "{err}"
        );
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
            completed(
                WizardStepId::ReviewConfigDifferences,
                StepOutcome::Completed,
            ),
            completed(WizardStepId::ColdDbSnapshot, StepOutcome::Completed),
            completed(WizardStepId::ColdDbSnapshot, StepOutcome::Failed),
        ]);
        let err = run_promote_tree(&mut session, false, true).unwrap_err();
        assert!(
            err.to_string()
                .contains("last Cold DB snapshot attempt failed"),
            "{err}"
        );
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
        let mut review = completed(
            WizardStepId::ReviewConfigDifferences,
            StepOutcome::Completed,
        );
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
        assert!(
            err.to_string().contains("run Assembly preview first"),
            "{err}"
        );
    }

    #[test]
    fn review_step_summarizes_the_report() {
        let mut session = temp_session("review-ok");
        session.history.push(completed(
            WizardStepId::AssemblyPreview,
            StepOutcome::Completed,
        ));
        let diff = crate::config_diff::ConfigDifferences {
            carried_over: vec!["apache/conf/extra/httpd-vhosts.conf".into()],
            files_only_in_current: vec!["apache/conf/ssl.crt/site.crt".into()],
            files: vec![],
            content_only_in_current: vec!["projects/".into()],
            files_differing: vec![],
            files_differing_for_review: vec![],
            files_not_compared: vec![],
            folder_fingerprints: Default::default(),
        };
        crate::config_diff::save(&diff, &config_differences_path(&session)).unwrap();
        assert!(
            run_review_config_differences(&session)
                .unwrap_err()
                .to_string()
                .contains("run Assembly preview again"),
            "a preview without a production record must be rebuilt"
        );
        let fingerprint =
            crate::config_diff::production_fingerprint(&session.production_root).unwrap();
        crate::safety_io::atomic_write(
            &preview_fingerprint_path(&session),
            &serde_json::to_vec(&fingerprint).unwrap(),
        )
        .unwrap();
        let report = run_review_config_differences(&session).unwrap();
        assert!(
            report
                .summary
                .contains("2 items from the current install will not be carried over"),
            "{}",
            report.summary
        );
        assert!(
            report
                .summary
                .contains("left only in the rollback folder: projects/"),
            "{}",
            report.summary
        );
        // Production changed after the preview: refused before review and stop.
        let vhosts = session
            .production_root
            .join("apache/conf/extra/httpd-vhosts.conf");
        std::fs::create_dir_all(vhosts.parent().unwrap()).unwrap();
        std::fs::write(&vhosts, "ServerName added-after-preview.test\n").unwrap();
        let refused = run_review_config_differences(&session)
            .unwrap_err()
            .to_string();
        assert!(
            refused.contains("production changed after Assembly preview")
                && refused.contains("httpd-vhosts.conf"),
            "{refused}"
        );
        let _ = std::fs::remove_dir_all(&session.production_root);
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    /// Current display rules must not rebase the assembly's drift evidence.
    #[test]
    fn refreshing_the_display_preserves_the_saved_assembly_report() {
        let session = temp_session("refresh-report");
        assert!(
            refresh_config_differences(&session).unwrap().is_none(),
            "no preview yet"
        );
        let preview = session
            .work_root
            .join("cutover-wizard")
            .join("promotion-preview")
            .join(&session.staged_version);
        for root in [&session.production_root, &preview] {
            std::fs::create_dir_all(root.join("tomcat/webapps/ROOT")).unwrap();
        }
        // Production's stock Tomcat file differs from the new one: vendor, not lost.
        std::fs::write(
            session
                .production_root
                .join("tomcat/webapps/ROOT/tomcat.css"),
            "old",
        )
        .unwrap();
        std::fs::write(preview.join("tomcat/webapps/ROOT/tomcat.css"), "new").unwrap();
        let stale = crate::config_diff::ConfigDifferences {
            files_differing: vec!["tomcat/webapps/ROOT/tomcat.css".into()],
            ..Default::default()
        };
        crate::config_diff::save(&stale, &config_differences_path(&session)).unwrap();
        let fresh = refresh_config_differences(&session).unwrap().unwrap();
        assert!(fresh.files_differing.is_empty(), "{fresh:?}");
        let saved: crate::config_diff::ConfigDifferences =
            serde_json::from_slice(&std::fs::read(config_differences_path(&session)).unwrap())
                .unwrap();
        assert_eq!(saved.files_differing, stale.files_differing);
        let displayed: crate::config_diff::ConfigDifferences = serde_json::from_slice(
            &std::fs::read(
                session
                    .work_root
                    .join("cutover-wizard/config-differences-current.json"),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(displayed.files_differing.is_empty());
        let _ = std::fs::remove_dir_all(&session.production_root);
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    #[test]
    fn opening_the_display_report_never_accepts_new_mail_in_an_omitted_folder() {
        let mut session = temp_session("immutable-review");
        session.history.push(completed(
            WizardStepId::AssemblyPreview,
            StepOutcome::Completed,
        ));
        let preview = session
            .work_root
            .join("cutover-wizard/promotion-preview")
            .join(&session.staged_version);
        for root in [&session.production_root, &preview] {
            std::fs::create_dir_all(root.join("MercuryMail")).unwrap();
            std::fs::write(root.join("MercuryMail/mercury.ini"), "stock").unwrap();
        }
        let mail = session.production_root.join("MercuryMail/MAIL/user");
        std::fs::create_dir_all(&mail).unwrap();
        std::fs::write(mail.join("old.msg"), "old mail").unwrap();
        let report = crate::config_diff::compare(&session.production_root, &preview);
        crate::config_diff::save(&report, &config_differences_path(&session)).unwrap();
        let baseline = std::fs::read(config_differences_path(&session)).unwrap();
        let fingerprint =
            crate::config_diff::production_fingerprint(&session.production_root).unwrap();
        crate::safety_io::atomic_write(
            &preview_fingerprint_path(&session),
            &serde_json::to_vec(&fingerprint).unwrap(),
        )
        .unwrap();
        run_review_config_differences(&session).unwrap();
        std::fs::write(mail.join("new.msg"), "new mail").unwrap();
        for _ in 0..2 {
            refresh_config_differences(&session).unwrap();
            assert_eq!(
                std::fs::read(config_differences_path(&session)).unwrap(),
                baseline
            );
            let refused = run_review_config_differences(&session)
                .unwrap_err()
                .to_string();
            assert!(refused.contains("contents changed"), "{refused}");
        }
        let _ = std::fs::remove_dir_all(&session.production_root);
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    /// Mail arriving in a folder both trees have after the preview was
    /// built isn't in the reviewed report: refused before review and stop.
    #[test]
    fn content_production_gains_after_the_preview_is_refused() {
        let mut session = temp_session("review-new-content");
        session.history.push(completed(
            WizardStepId::AssemblyPreview,
            StepOutcome::Completed,
        ));
        let preview = session
            .work_root
            .join("cutover-wizard")
            .join("promotion-preview")
            .join(&session.staged_version);
        for root in [&session.production_root, &preview] {
            std::fs::create_dir_all(root.join("MercuryMail/MAIL/admin")).unwrap();
            std::fs::write(root.join("MercuryMail/MAIL/admin/welcome.cnm"), "stock").unwrap();
        }
        let diff = crate::config_diff::compare(&session.production_root, &preview);
        assert_eq!(diff.not_carried_over_count(), 0);
        crate::config_diff::save(&diff, &config_differences_path(&session)).unwrap();
        let fingerprint =
            crate::config_diff::production_fingerprint(&session.production_root).unwrap();
        crate::safety_io::atomic_write(
            &preview_fingerprint_path(&session),
            &serde_json::to_vec(&fingerprint).unwrap(),
        )
        .unwrap();
        run_review_config_differences(&session).unwrap();

        std::fs::write(
            session
                .production_root
                .join("MercuryMail/MAIL/admin/new.cnm"),
            "mail after the preview",
        )
        .unwrap();
        let refused = run_review_config_differences(&session)
            .unwrap_err()
            .to_string();
        assert!(
            refused.contains("MercuryMail/MAIL/admin/new.cnm")
                && refused.contains("Run Assembly preview"),
            "{refused}"
        );
        let _ = std::fs::remove_dir_all(&session.production_root);
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    /// A file carried into the preview by choice leaves the report; if it
    /// changes in production afterwards the stale copy must not be promoted.
    #[test]
    fn carried_content_that_changes_after_the_preview_is_refused() {
        let mut session = temp_session("review-stale-carried");
        session.history.push(completed(
            WizardStepId::AssemblyPreview,
            StepOutcome::Completed,
        ));
        let preview = session
            .work_root
            .join("cutover-wizard")
            .join("promotion-preview")
            .join(&session.staged_version);
        for root in [&session.production_root, &preview] {
            std::fs::create_dir_all(root).unwrap();
            std::fs::write(root.join("tenon-bulk.zip"), "zip bytes").unwrap();
        }
        let applied = crate::carry_forward::ApplyReport {
            carried: vec!["content|tenon-bulk.zip".into()],
            skipped: Vec::new(),
        };
        crate::safety_io::atomic_write(
            &session
                .work_root
                .join("cutover-wizard")
                .join("carry-applied.json"),
            &serde_json::to_vec(&applied).unwrap(),
        )
        .unwrap();
        let diff = crate::config_diff::compare(&session.production_root, &preview);
        crate::config_diff::save(&diff, &config_differences_path(&session)).unwrap();
        let fingerprint =
            crate::config_diff::production_fingerprint(&session.production_root).unwrap();
        crate::safety_io::atomic_write(
            &preview_fingerprint_path(&session),
            &serde_json::to_vec(&fingerprint).unwrap(),
        )
        .unwrap();
        run_review_config_differences(&session).unwrap();

        std::fs::write(session.production_root.join("tenon-bulk.zip"), "newer zip").unwrap();
        let refused = run_review_config_differences(&session)
            .unwrap_err()
            .to_string();
        assert!(
            refused.contains("tenon-bulk.zip (changed since it was carried)")
                && refused.contains("Run Assembly preview"),
            "{refused}"
        );
        let _ = std::fs::remove_dir_all(&session.production_root);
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
        assert!(
            ensure_not_promote_incomplete(&session).is_err(),
            "must still block Start"
        );
        let report = run_rollback_production(&mut session, true, false).unwrap();
        assert!(!report.skipped, "rollback must be offered, not skipped");
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    #[test]
    fn only_a_marker_with_a_rename_behind_it_counts_as_production_changed() {
        let mut stale = temp_session("changed-stale");
        stale.production_root = stale.work_root.join("prod");
        stale.rollback_root = stale.work_root.join("rollback-absent");
        std::fs::create_dir_all(&stale.production_root).unwrap();
        write_marker(&stale);
        assert!(
            !promote_changed_production(&stale),
            "the promote never reached its rename"
        );
        clear_stale_promote_marker(&stale).unwrap();
        assert!(!marker_path(&stale).exists());
        let _ = std::fs::remove_dir_all(&stale.work_root);

        let mut crashed = temp_session("changed-crash");
        crashed.production_root = crashed.work_root.join("prod-gone");
        crashed.rollback_root = crashed.work_root.join("rollback");
        std::fs::create_dir_all(&crashed.rollback_root).unwrap();
        write_marker(&crashed);
        assert!(promote_changed_production(&crashed));
        clear_stale_promote_marker(&crashed).unwrap();
        assert!(marker_path(&crashed).exists(), "a real one is kept");
        let _ = std::fs::remove_dir_all(&crashed.work_root);
    }

    #[test]
    fn an_accepted_upgrade_can_no_longer_be_rolled_back() {
        let mut session = temp_session("accepted");
        session.promote_live_completed = true;
        accept_promoted_install(&mut session).unwrap();
        let accepted = session.accepted_at.expect("accepted");
        let err = run_rollback_production(&mut session, true, false)
            .unwrap_err()
            .to_string();
        assert!(err.contains("accepted"), "{err}");
        // Accepting again keeps the first time.
        accept_promoted_install(&mut session).unwrap();
        assert_eq!(session.accepted_at, Some(accepted));
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    #[test]
    fn nothing_is_accepted_without_a_live_promote() {
        let mut session = temp_session("accept-nothing");
        accept_promoted_install(&mut session).unwrap();
        assert!(session.accepted_at.is_none());
    }

    #[test]
    fn a_finished_promote_that_wasnt_recorded_is_recorded_not_wedged() {
        let mut session = temp_session("promote-unrecorded");
        session.production_root = session.work_root.join("prod");
        session.rollback_root = session.work_root.join("rollback");
        std::fs::create_dir_all(&session.production_root).unwrap();
        std::fs::create_dir_all(&session.rollback_root).unwrap();
        session.promote_live_completed = true;
        // Copies still running or failed: the marker is there, so no.
        write_marker(&session);
        assert!(!promote_finished_unrecorded(&session));
        std::fs::remove_file(marker_path(&session)).unwrap();
        assert!(promote_finished_unrecorded(&session));
        let report = run_promote_tree(&mut session, false, true).unwrap();
        assert!(
            report.summary.contains("already finished") && !report.dry_run,
            "{}",
            report.summary
        );
        assert!(
            session.production_root.is_dir() && session.rollback_root.is_dir(),
            "nothing moved"
        );
        // Never after a rollback (the flag is cleared) or without the rename.
        session.promote_live_completed = false;
        assert!(!promote_finished_unrecorded(&session));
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
        assert!(promote_after_rename(&mut session, &preview, &snapshot, &[], vec![]).is_err());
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
        let report = run_health_check(&session, false, true).unwrap();
        assert!(report.skipped);
    }

    #[test]
    fn health_check_blocks_without_a_baseline() {
        let mut session = temp_session("health-no-baseline");
        session.history.push(completed(
            WizardStepId::StartProductionServices,
            StepOutcome::Completed,
        ));
        let err = run_health_check(&session, false, true).unwrap_err();
        assert!(err.to_string().contains("no health baseline"), "{err}");
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    #[test]
    fn health_check_passes_when_nothing_that_worked_broke() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let mut session = temp_session("health-pass");
        session.history.push(completed(
            WizardStepId::StartProductionServices,
            StepOutcome::Completed,
        ));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for _ in 0..12 {
                if let Ok((mut s, _)) = listener.accept() {
                    let mut buf = [0u8; 1024];
                    let _ = s.read(&mut buf);
                    let _ = s.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK",
                    );
                }
            }
        });
        let url = format!("http://127.0.0.1:{port}/");
        // Weak baseline (nothing answered at capture time); recheck should
        // see the test server answering so post-cutover health still passes.
        let baseline = crate::health::HealthSnapshot {
            taken_at: Utc::now(),
            http: vec![crate::health::HttpProbe {
                url: url.clone(),
                host_header: None,
                status: None,
                error: Some("refused".into()),
                required_body_contains: None,
                body_contains_match: None,
                redirect_to: None,
                redirect_status: None,
                php_error: None,
                certificate_sha256: None,
            }],
            db: crate::health::DbProbe {
                host: None,
                port: closed_port(),
                responding: false,
                detail: String::new(),
            },
            weak_http_baseline: true,
            apache_listen_endpoints: Vec::new(),
            mariadb_endpoint_note: None,
        };
        save_session_baseline(&session, &baseline).unwrap();
        let report = run_health_check(&session, false, true).unwrap();
        assert!(!report.skipped && !report.dry_run);
        assert!(
            report.summary.contains("No regressions"),
            "{}",
            report.summary
        );
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    fn quiet_snapshot(taken_at: chrono::DateTime<Utc>) -> crate::health::HealthSnapshot {
        crate::health::HealthSnapshot {
            taken_at,
            http: Vec::new(),
            db: crate::health::DbProbe {
                host: None,
                port: closed_port(),
                responding: false,
                detail: String::new(),
            },
            weak_http_baseline: false,
            apache_listen_endpoints: Vec::new(),
            mariadb_endpoint_note: None,
        }
    }

    fn record_at(
        step: WizardStepId,
        at: chrono::DateTime<Utc>,
    ) -> crate::cutover_wizard::session::StepRecord {
        let mut record = completed(step, StepOutcome::Completed);
        record.at = at;
        record
    }

    #[test]
    fn stop_refuses_without_a_live_baseline_from_this_session() {
        let mut session = temp_session("stop-baseline");
        session.rollback_root = session.work_root.join("rollback");
        let ctx = WizardContext {
            allow_production_writes: true,
            allow_production_reads: true,
            authorization: None,
            db_password: None,
        };
        let refused = |session: &CutoverWizardSession| {
            let error = check_before_stop(session, &ctx).unwrap_err().to_string();
            assert!(error.contains("Nothing was stopped"), "{error}");
            error
        };
        assert!(refused(&session).contains("hasn't run live"));
        // A dry run moves the wizard on but is no baseline.
        session.history.push(completed(
            WizardStepId::CaptureHealthBaseline,
            StepOutcome::DryRun,
        ));
        assert!(refused(&session).contains("hasn't run live"));
        session.history.push(completed(
            WizardStepId::CaptureHealthBaseline,
            StepOutcome::Completed,
        ));
        assert!(refused(&session).contains("no health baseline"));
        // A file another session (or an older version) left behind.
        let mut other = session.clone();
        other.created_at = session.created_at - chrono::Duration::days(3);
        save_session_baseline(&other, &quiet_snapshot(other.created_at)).unwrap();
        assert!(refused(&session).contains("earlier wizard session"));
        crate::health::save(&quiet_snapshot(Utc::now()), &health_baseline_path(&session)).unwrap();
        let old = refused(&session);
        assert!(
            old.contains("older version") && old.contains("Capture health baseline again"),
            "{old}"
        );
        save_session_baseline(&session, &quiet_snapshot(Utc::now())).unwrap();
        // Promote's own refusals are checked before the stop too (L1).
        assert!(refused(&session).contains("haven't been reviewed"));
        session.history.extend([
            completed(WizardStepId::AssemblyPreview, StepOutcome::Completed),
            completed(
                WizardStepId::ReviewConfigDifferences,
                StepOutcome::Completed,
            ),
        ]);
        std::fs::create_dir_all(&session.rollback_root).unwrap();
        assert!(refused(&session).contains("rollback folder"));
        std::fs::remove_dir_all(&session.rollback_root).unwrap();
        check_before_stop_session(&session).unwrap();
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    #[test]
    fn health_check_refuses_a_baseline_from_another_session_or_after_the_stop() {
        let mut session = temp_session("health-foreign-baseline");
        let now = Utc::now();
        session.history.extend([
            record_at(
                WizardStepId::StopProductionServices,
                now - chrono::Duration::minutes(1),
            ),
            record_at(WizardStepId::StartProductionServices, now),
        ]);
        let refused = |session: &CutoverWizardSession| {
            run_health_check(session, false, true)
                .unwrap_err()
                .to_string()
        };
        crate::health::save(
            &quiet_snapshot(now - chrono::Duration::minutes(5)),
            &health_baseline_path(&session),
        )
        .unwrap();
        assert!(refused(&session).contains("older version"));
        let mut other = session.clone();
        other.created_at = session.created_at - chrono::Duration::days(3);
        save_session_baseline(&other, &quiet_snapshot(now - chrono::Duration::minutes(5))).unwrap();
        let foreign = refused(&session);
        assert!(
            foreign.contains("earlier wizard session") && foreign.contains("roll back"),
            "{foreign}"
        );
        save_session_baseline(&session, &quiet_snapshot(now)).unwrap();
        assert!(refused(&session).contains("after production was last stopped"));
        save_session_baseline(
            &session,
            &quiet_snapshot(now - chrono::Duration::minutes(5)),
        )
        .unwrap();
        let report = run_health_check(&session, false, true).unwrap();
        assert!(
            report.summary.contains("No regressions"),
            "{}",
            report.summary
        );
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    #[test]
    fn health_check_needs_a_start_since_the_promote() {
        let mut session = temp_session("health-start-before-promote");
        let now = Utc::now();
        session.promote_live_completed = true;
        session.history.extend([
            record_at(
                WizardStepId::StartProductionServices,
                now - chrono::Duration::minutes(2),
            ),
            record_at(
                WizardStepId::PromoteTree,
                now - chrono::Duration::minutes(1),
            ),
        ]);
        let error = run_health_check(&session, false, true)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("since the new install was promoted"),
            "{error}"
        );
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    #[test]
    fn capturing_a_baseline_after_the_promote_is_refused() {
        let mut session = temp_session("capture-after-promote");
        std::fs::create_dir_all(&session.work_root).unwrap();
        session.promote_live_completed = true;
        for (dry_run, reads_ok) in [(true, false), (false, true)] {
            let error = run_capture_health_baseline(&mut session, dry_run, reads_ok)
                .unwrap_err()
                .to_string();
            assert!(error.contains("already replaced production"), "{error}");
        }
        assert!(!health_baseline_path(&session).exists());
        // Stopped for the upgrade but not promoted yet: still refused.
        session.promote_live_completed = false;
        let now = Utc::now();
        session.history.push(record_at(
            WizardStepId::StopProductionServices,
            now - chrono::Duration::minutes(2),
        ));
        let error = run_capture_health_baseline(&mut session, true, false)
            .unwrap_err()
            .to_string();
        assert!(error.contains("stopped for the upgrade"), "{error}");
        // Once the original install is running again, it can be captured.
        session.history.push(record_at(
            WizardStepId::StartProductionServices,
            now - chrono::Duration::minutes(1),
        ));
        assert!(
            run_capture_health_baseline(&mut session, true, false)
                .unwrap()
                .dry_run
        );
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    #[test]
    fn health_steps_sit_around_the_maintenance_window() {
        let order = WizardStepId::all_in_order();
        let pos = |s| order.iter().position(|x| *x == s).unwrap();
        assert!(
            pos(WizardStepId::CaptureHealthBaseline) < pos(WizardStepId::StopProductionServices)
        );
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

    #[test]
    fn a_database_that_was_not_responding_at_baseline_is_refused_unless_acknowledged() {
        let mut session = temp_session("db-baseline");
        // Not captured yet: nothing to judge.
        assert_eq!(weak_baseline_blocker(&session), None);
        session.history.push(super::super::session::StepRecord {
            step: WizardStepId::CaptureHealthBaseline,
            outcome: super::super::session::StepOutcome::Completed,
            at: chrono::Utc::now(),
            summary: "fixture".into(),
            report_path: None,
        });
        session.health_baseline_weak = false;
        session.health_baseline_db_ok = false;
        let refused = weak_baseline_blocker(&session).unwrap();
        assert!(
            refused.contains("MariaDB was not responding")
                && refused.contains("can't be checked automatically"),
            "{refused}"
        );
        session.weak_baseline_acknowledged = true;
        assert_eq!(weak_baseline_blocker(&session), None);
        session.weak_baseline_acknowledged = false;
        session.health_baseline_db_ok = true;
        assert_eq!(
            weak_baseline_blocker(&session),
            None,
            "a responding database is fine"
        );
    }

    #[test]
    fn settings_the_database_files_depend_on_must_match_the_new_install() {
        let base =
            std::env::temp_dir().join(format!("xampp-data-format-{:016x}", rand::random::<u64>()));
        let (prod, preview) = (base.join("prod"), base.join("preview"));
        for root in [&prod, &preview] {
            std::fs::create_dir_all(root.join("mysql/bin")).unwrap();
        }
        let write = |root: &std::path::Path, text: &str| {
            std::fs::write(root.join("mysql/bin/my.ini"), text).unwrap()
        };
        // Same values spelled differently, and unrelated differences, agree.
        write(&prod, "[mysqld]\ninnodb_log_file_size=5M\nmax_allowed_packet=64M\ninnodb_data_file_path = ibdata1:10M:autoextend\n");
        write(&preview, "[mysqld]\ninnodb_log_file_size=5242880\nmax_allowed_packet=1M\ninnodb_data_file_path=IBDATA1:10M:autoextend\n");
        assert_eq!(data_format_mismatch(&prod, &preview), None);
        // A data-binding option production sets and the new install doesn't.
        write(
            &prod,
            "[mysqld]\ninnodb_page_size=32K\ninnodb_log_file_size=512M\n",
        );
        write(&preview, "[mysqld]\ninnodb_log_file_size=5M\n");
        let refused = data_format_mismatch(&prod, &preview).unwrap();
        assert!(
            refused.contains("innodb_page_size (yours 32768, new install not set)")
                && refused.contains("innodb_log_file_size (yours 536870912, new install 5242880)"),
            "{refused}"
        );
        // No my.ini on either side: nothing differs.
        std::fs::remove_file(prod.join("mysql/bin/my.ini")).unwrap();
        std::fs::remove_file(preview.join("mysql/bin/my.ini")).unwrap();
        assert_eq!(data_format_mismatch(&prod, &preview), None);
        std::fs::remove_dir_all(base).unwrap();
    }
}
