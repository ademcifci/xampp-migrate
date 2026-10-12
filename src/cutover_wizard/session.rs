use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::error::{MigrateError, Result};
use crate::manifest::WorkspaceLayout;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WizardStepId {
    Initialize,
    RunGates,
    WriteCutoverPlan,
    BackupServices,
    ColdDbSnapshot,
    StopTestStack,
    AssemblyPreview,
    StopProductionServices,
    PromoteTree,
    ValidateProduction,
    StartProductionServices,
    RollbackProduction,
    Complete,
}

impl WizardStepId {
    pub fn all_in_order() -> &'static [WizardStepId] {
        &[
            WizardStepId::Initialize,
            WizardStepId::RunGates,
            WizardStepId::WriteCutoverPlan,
            WizardStepId::BackupServices,
            WizardStepId::ColdDbSnapshot,
            WizardStepId::StopTestStack,
            WizardStepId::AssemblyPreview,
            WizardStepId::StopProductionServices,
            WizardStepId::PromoteTree,
            WizardStepId::ValidateProduction,
            WizardStepId::StartProductionServices,
            WizardStepId::RollbackProduction,
            WizardStepId::Complete,
        ]
    }

    pub fn title(self) -> &'static str {
        match self {
            WizardStepId::Initialize => "Initialize wizard session",
            WizardStepId::RunGates => "Run cutover gates (read-only)",
            WizardStepId::WriteCutoverPlan => "Write cutover plan JSON",
            WizardStepId::BackupServices => "Backup Windows service configs (work root only)",
            WizardStepId::ColdDbSnapshot => "Cold copy MariaDB datadir to work root (reads production; no writes there)",
            WizardStepId::StopTestStack => "Stop isolated test MariaDB (work root only)",
            WizardStepId::AssemblyPreview => "Build promotion preview under work root",
            WizardStepId::StopProductionServices => "Stop production Apache/MySQL",
            WizardStepId::PromoteTree => "Swap production and rollback trees",
            WizardStepId::ValidateProduction => "Validate production config (read-only)",
            WizardStepId::StartProductionServices => "Start production Apache/MySQL",
            WizardStepId::RollbackProduction => "Rollback: restore previous tree from rollback path",
            WizardStepId::Complete => "Mark wizard complete",
        }
    }

    pub fn touches_production(self) -> bool {
        matches!(
            self,
            WizardStepId::StopProductionServices
                | WizardStepId::PromoteTree
                | WizardStepId::ValidateProduction
                | WizardStepId::StartProductionServices
                | WizardStepId::RollbackProduction
        )
    }

    pub fn reads_production_files(self) -> bool {
        matches!(self, WizardStepId::ColdDbSnapshot | WizardStepId::ValidateProduction)
    }

    pub fn next(self) -> Option<WizardStepId> {
        let all = Self::all_in_order();
        let i = all.iter().position(|s| *s == self)?;
        all.get(i + 1).copied()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepOutcome {
    Completed,
    DryRun,
    Skipped,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StepRecord {
    pub step: WizardStepId,
    pub outcome: StepOutcome,
    pub at: DateTime<Utc>,
    pub summary: String,
    pub report_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CutoverWizardSession {
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub work_root: PathBuf,
    pub production_root: PathBuf,
    pub staged_version: String,
    pub rollback_root: PathBuf,
    pub current_step: WizardStepId,
    pub history: Vec<StepRecord>,
    /// Snapshot of whether production writes were allowed when session started.
    pub production_writes_enabled: bool,
    #[serde(default)]
    pub promote_live_completed: bool,
}

const SESSION_FILE: &str = "cutover-wizard-session.json";

pub fn session_path(work_root: &Path) -> PathBuf {
    work_root.join(SESSION_FILE)
}

pub fn load_session(work_root: &Path) -> Option<CutoverWizardSession> {
    let path = session_path(work_root);
    if !path.is_file() {
        return None;
    }
    let raw = std::fs::read_to_string(&path).ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn save_session(session: &CutoverWizardSession) -> Result<()> {
    let layout = WorkspaceLayout::new(session.work_root.clone());
    layout.ensure_dirs()?;
    let path = session_path(&session.work_root);
    let json = serde_json::to_string_pretty(session)?;
    std::fs::write(&path, json)?;
    Ok(())
}

pub fn start_session(
    work_root: PathBuf,
    production_root: PathBuf,
    staged_version: String,
    rollback_root: PathBuf,
    production_writes_enabled: bool,
) -> Result<CutoverWizardSession> {
    let session = CutoverWizardSession {
        created_at: Utc::now(),
        updated_at: Utc::now(),
        work_root,
        production_root,
        staged_version,
        rollback_root,
        current_step: WizardStepId::Initialize,
        history: Vec::new(),
        production_writes_enabled,
        promote_live_completed: false,
    };
    save_session(&session)?;
    Ok(session)
}

pub fn record_step(
    session: &mut CutoverWizardSession,
    step: WizardStepId,
    outcome: StepOutcome,
    summary: String,
    report_path: Option<PathBuf>,
) -> Result<()> {
    session.history.push(StepRecord {
        step,
        outcome,
        at: Utc::now(),
        summary,
        report_path,
    });
    session.updated_at = Utc::now();
    if let Some(next) = step.next() {
        session.current_step = next;
    }
    save_session(session)
}

pub fn parse_step_id(name: &str) -> Result<WizardStepId> {
    let key = name.trim().replace('-', "_");
    let json = format!("\"{}\"", key);
    serde_json::from_str(&json).map_err(|_| {
        MigrateError::Other(format!(
            "unknown wizard step '{name}'; use snake_case id (e.g. run_gates)"
        ))
    })
}

pub fn ensure_session(work_root: &Path) -> Result<CutoverWizardSession> {
    load_session(work_root).ok_or_else(|| {
        MigrateError::GateBlocked(
            "no cutover wizard session; run Initialize first".into(),
        )
    })
}
