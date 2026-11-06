mod assembly;
mod maintenance;
pub(crate) mod lock;
mod safety;
mod session;
mod steps;

pub use assembly::{
    load_profile, profile_path, write_default_profile, AssemblyProfile,
};
pub use safety::{
    assert_target_not_production, path_is_under_production, production_path_relation,
    production_reads_allowed, ProductionPathRelation,
    production_writes_allowed, require_production_reads, require_production_writes,
    ProductionAuthorization,
};
pub(crate) use safety::normalize_typed_path;
pub use session::{
    acknowledge_weak_health_baseline, CutoverWizardSession, StepOutcome, StepRecord, WizardStepId,
    checked_session, ensure_session, load_session, parse_step_id, save_session, session_path, session_status, start_session,
    step_completed,
};
pub use steps::{
    RunStepOptions, StepDescription, StepRunReport, WizardContext, accept_promoted_install,
    clear_stale_promote_marker, list_step_descriptions, promote_changed_production, recovery_pending, rollback_restart_pending, rolled_back_displaced, run_step,
    run_step_with_options,
};
pub(crate) use steps::run_step_locked;
pub(crate) use steps::ensure_production_matches_preview;
pub(crate) use steps::restart_original_production;
pub use steps::production_rolled_back;
