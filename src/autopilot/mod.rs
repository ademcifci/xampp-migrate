//! Automatic (installer-style) upgrade: runs the whole preparation phase
//! unattended, persisting progress so it can resume after a failure,
//! cancel, or crash, then the cutover phase (production changes) once the
//! operator authorizes it. See docs/AUTOMATED_MODE_PLAN.md.

mod cutover;
mod executor;
pub(crate) mod failed_exports;
mod preflight;
mod prepare;
mod run;

use std::path::Path;

use crate::cutover_wizard::ProductionAuthorization;

pub use cutover::{
    accept_site_regressions_with, acknowledge_weak_baseline_if_chosen, finalize_notice,
    finalize_with, recover_with, set_upgrade_preferences, start_cutover_with, CutoverExecutor,
    CutoverOutcome, CutoverTask, FinalizeNotice, RealCutoverExecutor, RecoverOutcome,
    ROLLBACK_HEALTH_TITLE, ROLLBACK_TITLE,
};
pub use executor::RealExecutor;
pub use failed_exports::{
    failed_exports, resolve_failed_exports_with, FailedExport, FailedExportsView, RealRepairer,
    Repairer, ResolveReport,
};
pub use preflight::{
    component_support_notes, run_preflight, standing_blockers, CheckStatus, PreflightCheck,
    PreflightReport,
};
pub use prepare::{
    continue_after_tests_with, resume_prepare_with, run_belongs_elsewhere, skip_tests_with,
    start_prepare_with, start_test_site_with, tasks_to_redo_before_tests_with, validate_inputs,
    PrepareExecutor, PrepareOutcome, PrepareTask, TaskResult,
};
pub use run::{
    assembled_wordpress_sites, load_run, load_run_view, run_in_progress, run_path, AutopilotInputs,
    AutopilotRun, CutoverRecord, CutoverRun, CutoverState, DowntimeEstimate, RollbackRecord,
    RunState, Secrets, TaskRecord, TaskStatus,
};

use crate::error::Result;

pub fn start_prepare(inputs: AutopilotInputs, secrets: &Secrets) -> Result<PrepareOutcome> {
    start_prepare_with(inputs, secrets, &RealExecutor)
}

/// Applies the choices for database exports that failed (repair on
/// production, or exclude), leaving the preparation ready to resume.
pub fn resolve_failed_exports(
    work_root: &Path,
    actions: Vec<crate::cutover_wizard::CorruptDbActionEntry>,
    authorization: Option<&ProductionAuthorization>,
    secrets: &Secrets,
) -> Result<ResolveReport> {
    resolve_failed_exports_with(work_root, actions, authorization, secrets, &RealRepairer)
}

pub fn resume_prepare(work_root: &Path, secrets: &Secrets) -> Result<PrepareOutcome> {
    resume_prepare_with(work_root, secrets, &RealExecutor)
}

pub fn start_test_site(work_root: &Path) -> Result<String> {
    start_test_site_with(work_root, &RealExecutor)
}

pub fn continue_after_tests(work_root: &Path, secrets: &Secrets) -> Result<PrepareOutcome> {
    continue_after_tests_with(work_root, secrets, &RealExecutor)
}

/// Goes on without trying the sites on the test copy (recorded as skipped).
pub fn skip_tests(work_root: &Path, secrets: &Secrets) -> Result<PrepareOutcome> {
    skip_tests_with(work_root, secrets, &RealExecutor)
}

/// Read-only: what continuing from the test pause would run again first.
pub fn tasks_to_redo_before_tests(work_root: &Path) -> Result<Vec<PrepareTask>> {
    tasks_to_redo_before_tests_with(work_root, &RealExecutor)
}

/// `None` rehearses (every production step dry-runs); `Some` upgrades.
pub fn start_cutover(
    work_root: &Path,
    authorization: Option<ProductionAuthorization>,
    secrets: &Secrets,
    auto_rollback: bool,
    rollback_on_http_regression: bool,
) -> Result<CutoverOutcome> {
    start_cutover_with(
        work_root,
        authorization,
        secrets.db_password.clone(),
        auto_rollback,
        rollback_on_http_regression,
        &RealCutoverExecutor,
    )
}

pub fn recover(work_root: &Path, authorization: ProductionAuthorization) -> Result<RecoverOutcome> {
    recover_with(work_root, authorization, &RealCutoverExecutor)
}

/// Keeps a new version whose only problem was the site check after it.
pub fn accept_site_regressions(work_root: &Path) -> Result<()> {
    accept_site_regressions_with(work_root, &RealCutoverExecutor)
}

/// Deleting the old install ends the rollback window for good: besides the
/// typed folder (checked inside), it needs an elevated process here in the
/// library, not only in the app's command layer. The feature is app-only;
/// any new entry point gets the same checks by calling this.
pub fn finalize(
    work_root: &Path,
    delete_old_install: bool,
    typed_production_path: Option<&str>,
) -> Result<()> {
    if delete_old_install {
        crate::elevation::require_elevated("Deleting the old install")?;
    }
    finalize_with(work_root, delete_old_install, typed_production_path)
}
