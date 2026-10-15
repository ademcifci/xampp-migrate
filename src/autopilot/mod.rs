//! Automatic (installer-style) upgrade: runs the whole preparation phase
//! unattended, persisting progress so it can resume after a failure,
//! cancel, or crash. See docs/AUTOMATED_MODE_PLAN.md. The cutover phase
//! (production changes) is not here yet.

mod executor;
mod preflight;
mod prepare;
mod run;

use std::path::Path;

pub use executor::RealExecutor;
pub use preflight::{run_preflight, CheckStatus, PreflightCheck, PreflightReport};
pub use prepare::{
    continue_after_tests_with, resume_prepare_with, start_prepare_with, validate_inputs,
    PrepareExecutor, PrepareOutcome, PrepareTask, TaskResult,
};
pub use run::{
    load_run, run_path, AutopilotInputs, AutopilotRun, DowntimeEstimate, RunState, Secrets,
    TaskRecord, TaskStatus,
};

use crate::error::Result;

pub fn start_prepare(inputs: AutopilotInputs, secrets: &Secrets) -> Result<PrepareOutcome> {
    start_prepare_with(inputs, secrets, &RealExecutor)
}

pub fn resume_prepare(work_root: &Path, secrets: &Secrets) -> Result<PrepareOutcome> {
    resume_prepare_with(work_root, secrets, &RealExecutor)
}

pub fn continue_after_tests(work_root: &Path, secrets: &Secrets) -> Result<PrepareOutcome> {
    continue_after_tests_with(work_root, secrets, &RealExecutor)
}
