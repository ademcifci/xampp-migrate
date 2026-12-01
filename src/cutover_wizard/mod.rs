mod assembly;
mod cert_refs;
pub(crate) mod lock;
mod maintenance;
pub(crate) mod rebuild;
pub mod repair;
mod safety;
pub(crate) mod safety_copy;
mod session;
mod steps;
pub(crate) mod table_sql;

pub use assembly::{load_profile, profile_path, write_default_profile, AssemblyProfile};
pub use repair::{
    classify_export_failure, export_hint, repair_candidates, repair_target_status,
    stage_corrupt_db_actions, tables_named_in_error, ExportFix, RepairCandidate,
    RepairTargetStatus,
};
pub(crate) use safety::normalize_typed_path;
pub use safety::{
    assert_target_not_production, path_is_under_production, production_path_relation,
    production_reads_allowed, production_writes_allowed, require_production_reads,
    require_production_writes, ProductionAuthorization, ProductionPathRelation,
};
pub use safety_copy::Attempt;
pub use session::{
    acknowledge_weak_health_baseline, checked_session, ensure_session, load_session, parse_step_id,
    save_session, session_path, session_status, start_session, step_completed, CorruptDbAction,
    CorruptDbActionEntry, CutoverWizardSession, StepOutcome, StepRecord, WizardStepId,
};
pub use steps::production_rolled_back;
pub use steps::promote_progress;
pub use steps::refresh_config_differences;
pub(crate) use steps::restart_original_production;
pub(crate) use steps::run_step_locked;
pub use steps::{
    accept_promoted_install, clear_stale_promote_marker, confirm_service_registrations,
    list_step_descriptions, promote_changed_production, recovery_pending, rollback_restart_pending,
    rolled_back_displaced, rolled_back_displaced_checked, run_step, run_step_with_options,
    RunStepOptions, StepDescription, StepRunReport, WizardContext,
};
pub(crate) use steps::{data_format_mismatch, ensure_production_matches_preview};
