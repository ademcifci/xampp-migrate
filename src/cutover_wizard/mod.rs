mod assembly;
pub(crate) mod lock;
mod safety;
mod session;
mod steps;

pub use assembly::{
    load_profile, profile_path, write_default_profile, AssemblyProfile,
};
pub use safety::{
    assert_target_not_production, path_is_under_production, production_reads_allowed,
    production_writes_allowed, require_production_reads, require_production_writes,
    ProductionAuthorization,
};
pub use session::{
    CutoverWizardSession, StepOutcome, StepRecord, WizardStepId, ensure_session, load_session,
    parse_step_id, save_session, session_path, start_session, step_completed,
};
pub use steps::{
    StepDescription, StepRunReport, WizardContext, list_step_descriptions, run_step,
};
pub(crate) use steps::run_step_locked;
