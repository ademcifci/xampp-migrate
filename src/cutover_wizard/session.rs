use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::error::{MigrateError, Result};
use crate::manifest::WorkspaceLayout;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WizardStepId {
    Initialize,
    ReviewServiceRegistrations,
    HandleCorruptDatabases,
    RunGates,
    WriteCutoverPlan,
    BackupServices,
    ColdDbSnapshot,
    StopTestStack,
    AssemblyPreview,
    ReviewConfigDifferences,
    CaptureHealthBaseline,
    StopProductionServices,
    PromoteTree,
    ValidateProduction,
    StartProductionServices,
    HealthCheck,
    RollbackProduction,
    Complete,
}

impl WizardStepId {
    /// Normal forward sequence of the wizard. `RollbackProduction` is
    /// deliberately excluded: it must only ever be invoked explicitly (by
    /// name on the CLI, or via a dedicated confirm-gated action in the GUI),
    /// never auto-run as "the next step" after a successful cutover.
    ///
    /// `StopProductionServices` runs before `ColdDbSnapshot` and `PromoteTree`
    /// on purpose: the cold datadir copy requires MariaDB stopped, and
    /// promoting the tree resyncs htdocs from the now-quiesced production
    /// root, so both need production already stopped by the time they run.
    pub fn all_in_order() -> &'static [WizardStepId] {
        &[
            WizardStepId::Initialize,
            // Both run before RunGates: ReviewServiceRegistrations is a
            // cheap, local look at service registrations; HandleCorruptDatabases
            // can repair/exclude databases so the fresh backup it leaves
            // behind is what RunGates's "Backup verify" check actually sees.
            WizardStepId::ReviewServiceRegistrations,
            WizardStepId::HandleCorruptDatabases,
            WizardStepId::RunGates,
            WizardStepId::WriteCutoverPlan,
            WizardStepId::BackupServices,
            WizardStepId::StopTestStack,
            WizardStepId::AssemblyPreview,
            WizardStepId::ReviewConfigDifferences,
            // Last moment production is still live and untouched.
            WizardStepId::CaptureHealthBaseline,
            WizardStepId::StopProductionServices,
            WizardStepId::ColdDbSnapshot,
            WizardStepId::PromoteTree,
            WizardStepId::ValidateProduction,
            WizardStepId::StartProductionServices,
            WizardStepId::HealthCheck,
            WizardStepId::Complete,
        ]
    }

    pub fn title(self) -> &'static str {
        match self {
            WizardStepId::Initialize => "Initialize wizard session",
            WizardStepId::ReviewServiceRegistrations => {
                "Review Windows service registrations referencing production path"
            }
            WizardStepId::HandleCorruptDatabases => {
                "Repair or exclude databases that failed backup verification"
            }
            WizardStepId::RunGates => "Run cutover gates (read-only)",
            WizardStepId::WriteCutoverPlan => "Write cutover plan JSON",
            WizardStepId::BackupServices => "Backup Windows service configs (work root only)",
            WizardStepId::ColdDbSnapshot => {
                "Cold copy MariaDB datadir to work root (reads production; no writes there)"
            }
            WizardStepId::StopTestStack => "Stop isolated test MariaDB (work root only)",
            WizardStepId::AssemblyPreview => "Build promotion preview under work root",
            WizardStepId::ReviewConfigDifferences => {
                "Confirm the configuration differences have been reviewed"
            }
            WizardStepId::CaptureHealthBaseline => {
                "Capture production health baseline (HTTP + MariaDB, read-only)"
            }
            WizardStepId::HealthCheck => "Post-cutover health check against the baseline",
            WizardStepId::StopProductionServices => "Stop production Apache/MySQL",
            WizardStepId::PromoteTree => "Swap production and rollback trees",
            WizardStepId::ValidateProduction => "Validate production config (read-only)",
            WizardStepId::StartProductionServices => "Start production Apache/MySQL",
            WizardStepId::RollbackProduction => {
                "Rollback: restore previous tree from rollback path"
            }
            WizardStepId::Complete => {
                "Mark wizard complete (accepts the upgrade: no rollback afterwards)"
            }
        }
    }

    pub fn touches_production(self) -> bool {
        matches!(
            self,
            WizardStepId::HandleCorruptDatabases
                | WizardStepId::StopProductionServices
                | WizardStepId::PromoteTree
                | WizardStepId::ValidateProduction
                | WizardStepId::StartProductionServices
                | WizardStepId::RollbackProduction
        )
    }

    pub fn reads_production_files(self) -> bool {
        matches!(
            self,
            WizardStepId::ColdDbSnapshot | WizardStepId::ValidateProduction
        )
    }

    /// HTTP/TCP probes against production (no filesystem writes).
    pub fn reads_production_network(self) -> bool {
        matches!(
            self,
            WizardStepId::CaptureHealthBaseline | WizardStepId::HealthCheck
        )
    }

    pub fn reads_production(self) -> bool {
        self.reads_production_files() || self.reads_production_network()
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

/// What to do with one database that failed backup verification, chosen by
/// the operator in the `HandleCorruptDatabases` step before it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CorruptDbAction {
    /// Attempt `mysqlcheck`/`mariadb-check --auto-repair` against production.
    Repair,
    /// Rewrite every table that needs a rebuild (error 1707) with
    /// `ALTER TABLE … FORCE` on production. Keeps the data.
    Rebuild,
    /// Leave the database out of the backup, with an explicit, confirmed
    /// exclusion (see `BackupScope::FullExceptConfirmedCorrupt`). Does NOT
    /// exclude the database from the live upgrade itself.
    Exclude,
    /// Do neither; the database stays a backup-verify failure.
    LeaveFailing,
}

impl CorruptDbAction {
    /// Whether the choice sends a change to the live database, and so needs
    /// administrator rights and the XAMPP folder typed to confirm.
    pub fn changes_production(self) -> bool {
        matches!(self, Self::Repair | Self::Rebuild)
    }

    /// Whether the choice fits a failure of this kind: a rebuild only for
    /// 1707, a repair only for damaged or crashed tables, leaving it out for
    /// any of those, and leaving it failing always.
    pub fn allowed_for(self, fix: crate::cutover_wizard::repair::ExportFix) -> bool {
        use crate::cutover_wizard::repair::ExportFix;
        match self {
            Self::LeaveFailing => true,
            Self::Exclude => fix != ExportFix::None,
            Self::Repair => fix.repairable(),
            Self::Rebuild => fix == ExportFix::Rebuild,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CorruptDbActionEntry {
    pub name: String,
    pub action: CorruptDbAction,
    /// Operator override for `Repair` only: go ahead when the server on the
    /// configured port can't be positively identified as the selected
    /// install's (no listener found, ambiguous listeners, metadata not
    /// readable). It never overrides positive evidence of a different server.
    #[serde(default)]
    pub allow_unverified_server: bool,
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
    /// If true, PromoteTree's htdocs-resync and preview-to-production
    /// copies use `/COPY:DATSO` (preserves NTFS ACLs/ownership) instead of
    /// the default `/COPY:DAT`. Requires running elevated; see
    /// `jobs::robocopy_mirror_preserving_acls`. Default false — matches
    /// pre-existing behavior for anyone not opting in.
    #[serde(default)]
    pub preserve_promote_acls: bool,
    /// Set when the health baseline had no working HTTP URLs.
    #[serde(default)]
    pub health_baseline_weak: bool,
    /// Whether MariaDB responded during the health baseline capture.
    #[serde(default)]
    pub health_baseline_db_ok: bool,
    /// Operator accepted promoting with a weak HTTP baseline (HTTP regressions may not fail the run).
    #[serde(default)]
    pub weak_baseline_acknowledged: bool,
    /// Incremented on every `save_session`; used to detect stale in-memory copies.
    #[serde(default)]
    pub revision: u64,
    /// When the swapped-in install was accepted (wizard Complete, or the
    /// automatic upgrade finalized). Rollback production refuses after it:
    /// later changes to the install would be silently undone.
    #[serde(default)]
    pub accepted_at: Option<DateTime<Utc>>,
    /// Service registration names the operator confirmed are the expected
    /// production services, via `ReviewServiceRegistrations`. Any
    /// registration listed at the time but left out of this is named in
    /// that step's summary rather than silently dropped.
    #[serde(default)]
    pub confirmed_service_registrations: Vec<String>,
    /// Per-database choices staged for `HandleCorruptDatabases` before it
    /// runs (set by a dedicated command, not by running the step itself —
    /// the step consumes and clears this). `None` means nothing staged yet.
    #[serde(default)]
    pub staged_corrupt_db_actions: Option<Vec<CorruptDbActionEntry>>,
    /// Databases `HandleCorruptDatabases` actually excluded (with
    /// confirmation) in the backup it left behind, kept for audit/UI
    /// display after the step completes.
    #[serde(default)]
    pub confirmed_corrupt_exclusions: Vec<String>,
}

const SESSION_FILE: &str = "cutover-wizard-session.json";

pub fn session_path(work_root: &Path) -> PathBuf {
    work_root.join(SESSION_FILE)
}

pub fn load_session(work_root: &Path) -> Option<CutoverWizardSession> {
    let path = session_path(work_root);
    let read = |p: &Path| -> Option<serde_json::Value> {
        serde_json::from_slice(&std::fs::read(p).ok()?).ok()
    };
    let parse = |raw: serde_json::Value| -> Option<CutoverWizardSession> {
        if !(1..=2).contains(
            &raw.get("schema_version")
                .and_then(|v| v.as_u64())
                .unwrap_or(1),
        ) {
            return None;
        }
        let session: CutoverWizardSession = serde_json::from_value(raw).ok()?;
        (crate::safety_io::normalized(&session.work_root).ok()?
            == crate::safety_io::normalized(work_root).ok()?)
        .then_some(session)
    };
    if let Some(raw) = read(&path) {
        if raw
            .get("schema_version")
            .and_then(|v| v.as_u64())
            .is_some_and(|v| v > 2)
        {
            return None;
        }
        if let Some(session) = parse(raw) {
            return Some(session);
        }
    }
    let mut candidates = Vec::new();
    if let Some(session) = read(&path.with_extension("json.previous")).and_then(parse) {
        candidates.push(session);
    }
    for journal in ["promote-incomplete.json", "rollback-recovery.json"] {
        if let Some(raw) = read(&work_root.join("cutover-wizard").join(journal)) {
            if let Some(session) = raw.get("session").cloned().and_then(parse) {
                candidates.push(session);
            }
        }
    }
    candidates
        .into_iter()
        .max_by_key(|session| (session.created_at, session.updated_at))
}

pub fn save_session(session: &mut CutoverWizardSession) -> Result<()> {
    session.revision += 1;
    session.updated_at = Utc::now();
    let layout = WorkspaceLayout::new(session.work_root.clone());
    layout.ensure_dirs()?;
    let path = session_path(&session.work_root);
    let mut value = serde_json::to_value(session)?;
    value["schema_version"] = serde_json::json!(2);
    let json = serde_json::to_string_pretty(&value)?;
    // Retain only a parseable prior session, never a corrupt file.
    if let Ok(raw) = std::fs::read(&path) {
        if serde_json::from_slice::<CutoverWizardSession>(&raw).is_ok() {
            crate::safety_io::atomic_write(&path.with_extension("json.previous"), &raw)?;
        }
    }
    crate::safety_io::atomic_write(&path, json.as_bytes())?;
    Ok(())
}

/// Missing state is distinct from unreadable recovery evidence. A usable
/// previous copy/journal remains a valid recovery source, as in load_session.
pub fn checked_session(work: &Path) -> Result<Option<CutoverWizardSession>> {
    let session = load_session(work);
    let evidence = [
        session_path(work),
        session_path(work).with_extension("json.previous"),
        work.join("cutover-wizard/promote-incomplete.json"),
        work.join("cutover-wizard/rollback-recovery.json"),
    ];
    let stop_evidence = work.join("cutover-wizard/stopped-production.json");
    if session.is_none()
        && evidence
            .iter()
            .chain(std::iter::once(&stop_evidence))
            .any(|p| p.try_exists().unwrap_or(true))
    {
        return Err(MigrateError::GateBlocked("cutover recovery state is unreadable or unsupported; preserve it and recover the upgrade before changing this installation".into()));
    }
    Ok(session)
}

/// Read-only CLI/desktop status includes recovery that outlives the file swap.
pub fn session_status(work: &Path) -> Result<Option<serde_json::Value>> {
    checked_session(work)?
        .map(|session| {
            let mut value = serde_json::to_value(&session)?;
            value["rollback_restart_pending"] =
                serde_json::json!(super::rollback_restart_pending(&session)?);
            value["recovery_pending"] = serde_json::json!(super::recovery_pending(&session)?);
            value["production_stop_pending"] =
                serde_json::json!(super::steps::production_stop_pending(&session)?);
            Ok(value)
        })
        .transpose()
}

pub fn start_session(
    work_root: PathBuf,
    production_root: PathBuf,
    staged_version: String,
    rollback_root: PathBuf,
    preserve_promote_acls: bool,
) -> Result<CutoverWizardSession> {
    crate::safety_io::separate(&production_root, &work_root)?;
    crate::safety_io::separate(&production_root, &rollback_root)?;
    crate::safety_io::separate(&work_root, &rollback_root)?;
    crate::safety_io::require_supported_paths(&production_root, &work_root)?;
    let _production = crate::safety_io::operation_lock(&production_root)?;
    let _work = crate::safety_io::operation_lock(&work_root)?;
    crate::component_swap::ensure_no_full_upgrade_open_for(
        &work_root,
        "resetting the cutover session",
    )?;
    if let Some(previous) = checked_session(&work_root)? {
        crate::cutover_wizard::clear_stale_promote_marker(&previous)?;
    }
    if work_root
        .join("cutover-wizard")
        .join("promote-incomplete.json")
        .exists()
    {
        return Err(MigrateError::GateBlocked(
            "recover the unfinished promotion before resetting its session".into(),
        ));
    }
    let _operation = crate::work_root_guard::assert_independent_work_root_access(
        &work_root,
        "start a cutover wizard session",
    )?;
    let mut decisions = crate::carry_forward::load_decisions(&work_root)?;
    crate::component_swap::archive_history(&work_root, &session_path(&work_root))?;
    if decisions.carry_mailpit_messages {
        decisions.carry_mailpit_messages = false;
        crate::carry_forward::save_decisions(&work_root, &decisions)?;
    }
    let mut session = CutoverWizardSession {
        created_at: Utc::now(),
        updated_at: Utc::now(),
        revision: 0,
        work_root,
        production_root,
        staged_version,
        rollback_root,
        current_step: WizardStepId::Initialize,
        history: Vec::new(),
        production_writes_enabled: false,
        promote_live_completed: false,
        preserve_promote_acls,
        health_baseline_weak: false,
        health_baseline_db_ok: false,
        weak_baseline_acknowledged: false,
        accepted_at: None,
        confirmed_service_registrations: Vec::new(),
        staged_corrupt_db_actions: None,
        confirmed_corrupt_exclusions: Vec::new(),
    };
    save_session(&mut session)?;
    Ok(session)
}

pub fn record_step(
    session: &mut CutoverWizardSession,
    step: WizardStepId,
    outcome: StepOutcome,
    summary: String,
    report_path: Option<PathBuf>,
) -> Result<()> {
    // A failed step must stay "current" rather than advancing past it, so
    // step_completed() keeps reporting it as not done and the operator (or a
    // later gate like PromoteTree) is forced to retry it rather than silently
    // proceeding as if it had succeeded.
    let advance = !matches!(outcome, StepOutcome::Failed);
    session.history.push(StepRecord {
        step,
        outcome,
        at: Utc::now(),
        summary,
        report_path,
    });
    if advance {
        if let Some(next) = step.next() {
            session.current_step = next;
        }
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

pub fn acknowledge_weak_health_baseline(session: &mut CutoverWizardSession) -> Result<()> {
    let _lock = super::lock::acquire_session_lock(&session.work_root)?;
    if let Some(current) = checked_session(&session.work_root)? {
        if current.created_at != session.created_at || current.revision != session.revision {
            return Err(MigrateError::GateBlocked(
                "session changed; reload it before acknowledging the baseline".into(),
            ));
        }
    }
    crate::health::require_readable_probe_file(&session.work_root)?;
    let database_only = !session.health_baseline_weak
        && !session.health_baseline_db_ok
        && step_completed(session, WizardStepId::CaptureHealthBaseline);
    if !session.health_baseline_weak && !database_only {
        return Err(MigrateError::GateBlocked(
            "the health baseline is not weak; nothing to acknowledge".into(),
        ));
    }
    if session.health_baseline_weak && !session.health_baseline_db_ok {
        return Err(MigrateError::GateBlocked(
            "MariaDB was not responding in the baseline; fix production or capture a new baseline instead"
                .into(),
        ));
    }
    // Sites answered but MariaDB didn't: the person vouches that MariaDB is
    // up where the probe can't reach it; no site URLs are needed.
    if !database_only {
        let probes = crate::health::configured_health_probe_urls(&session.work_root);
        if probes.is_empty() {
            return Err(MigrateError::GateBlocked(
                "add at least one site URL to cutover-wizard/health-probes.json (or the GUI health probe list) \
                 before acknowledging a weak baseline — post-cutover health will require every listed URL to answer 2xx/3xx"
                    .into(),
            ));
        }
    }
    session.weak_baseline_acknowledged = true;
    session.updated_at = Utc::now();
    save_session(session)
}

pub fn ensure_session(work_root: &Path) -> Result<CutoverWizardSession> {
    checked_session(work_root)?.ok_or_else(|| {
        MigrateError::GateBlocked("no cutover wizard session; run Initialize first".into())
    })
}

/// True only if the most recent record of `step` in this session actually
/// completed (not a dry run, not skipped, not failed). Used to guard
/// production-touching steps against being invoked out of order via
/// `--step`, which bypasses the normal `current_step` sequencing.
pub fn step_completed(session: &CutoverWizardSession, step: WizardStepId) -> bool {
    session
        .history
        .iter()
        .rev()
        .find(|r| r.step == step)
        .map(|r| matches!(r.outcome, StepOutcome::Completed))
        .unwrap_or(false)
}

/// Timestamp of the most recent *completed* record of `step`, if any (not a
/// dry run, not skipped, not failed). Used to detect production having been
/// stopped again more recently than a dependent step (e.g. the cold DB
/// snapshot) last completed, which signals that step needs to be re-run.
pub fn last_completed_at(
    session: &CutoverWizardSession,
    step: WizardStepId,
) -> Option<DateTime<Utc>> {
    session
        .history
        .iter()
        .rev()
        .find(|r| r.step == step && matches!(r.outcome, StepOutcome::Completed))
        .map(|r| r.at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_session_resets_mailpit_opt_in_and_preserves_other_choices() {
        let base =
            std::env::temp_dir().join(format!("xt-new-session-{:016x}", rand::random::<u64>()));
        let work = base.join("work");
        let prod = base.join("prod");
        let rollback = base.join("rollback");
        std::fs::create_dir_all(&prod).unwrap();
        let mut decisions = crate::carry_forward::Decisions {
            carry_mailpit_messages: true,
            ..Default::default()
        };
        decisions
            .choices
            .insert("some choice".into(), crate::carry_forward::Choice::Leave);
        crate::carry_forward::save_decisions(&work, &decisions).unwrap();
        start_session(work.clone(), prod, "8.2.12".into(), rollback, false).unwrap();
        let loaded = crate::carry_forward::load_decisions(&work).unwrap();
        assert!(!loaded.carry_mailpit_messages);
        assert_eq!(
            loaded.choices.get("some choice"),
            Some(&crate::carry_forward::Choice::Leave)
        );
        let legacy: crate::carry_forward::Decisions =
            serde_json::from_str(r#"{"choices":{}}"#).unwrap();
        assert!(!legacy.carry_mailpit_messages);
        let _ = std::fs::remove_dir_all(base);
    }

    fn session_with_history(history: Vec<StepRecord>) -> CutoverWizardSession {
        CutoverWizardSession {
            created_at: Utc::now(),
            updated_at: Utc::now(),
            revision: 0,
            work_root: PathBuf::from("W"),
            production_root: PathBuf::from("P"),
            staged_version: "8.2.12".into(),
            rollback_root: PathBuf::from("R"),
            current_step: WizardStepId::Complete,
            history,
            production_writes_enabled: false,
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

    fn record(step: WizardStepId, outcome: StepOutcome) -> StepRecord {
        StepRecord {
            step,
            outcome,
            at: Utc::now(),
            summary: String::new(),
            report_path: None,
        }
    }

    #[test]
    fn ensure_session_reports_unreadable_state_not_missing() {
        let work = std::env::temp_dir().join(format!(
            "xampp-wizard-session-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&work).unwrap();
        let missing = ensure_session(&work).unwrap_err().to_string();
        assert!(missing.contains("run Initialize first"), "{missing}");
        std::fs::write(session_path(&work), "corrupt").unwrap();
        let corrupt = ensure_session(&work).unwrap_err().to_string();
        assert!(corrupt.contains("unreadable"), "{corrupt}");
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn step_never_run_is_not_completed() {
        let session = session_with_history(vec![]);
        assert!(!step_completed(
            &session,
            WizardStepId::StopProductionServices
        ));
    }

    #[test]
    fn dry_run_skipped_or_failed_is_not_completed() {
        for outcome in [
            StepOutcome::DryRun,
            StepOutcome::Skipped,
            StepOutcome::Failed,
        ] {
            let session =
                session_with_history(vec![record(WizardStepId::StopProductionServices, outcome)]);
            assert!(!step_completed(
                &session,
                WizardStepId::StopProductionServices
            ));
        }
    }

    #[test]
    fn completed_outcome_is_completed() {
        let session = session_with_history(vec![record(
            WizardStepId::StopProductionServices,
            StepOutcome::Completed,
        )]);
        assert!(step_completed(
            &session,
            WizardStepId::StopProductionServices
        ));
    }

    #[test]
    fn most_recent_record_wins_when_step_ran_more_than_once() {
        let session = session_with_history(vec![
            record(WizardStepId::StopProductionServices, StepOutcome::Completed),
            record(WizardStepId::StopProductionServices, StepOutcome::Failed),
        ]);
        assert!(!step_completed(
            &session,
            WizardStepId::StopProductionServices
        ));
    }

    fn record_at(step: WizardStepId, outcome: StepOutcome, at: DateTime<Utc>) -> StepRecord {
        StepRecord {
            step,
            outcome,
            at,
            summary: String::new(),
            report_path: None,
        }
    }

    #[test]
    fn last_completed_at_is_none_when_step_never_completed() {
        let session = session_with_history(vec![]);
        assert!(last_completed_at(&session, WizardStepId::ColdDbSnapshot).is_none());

        let session = session_with_history(vec![record(
            WizardStepId::ColdDbSnapshot,
            StepOutcome::DryRun,
        )]);
        assert!(last_completed_at(&session, WizardStepId::ColdDbSnapshot).is_none());
    }

    #[test]
    fn last_completed_at_returns_timestamp_of_most_recent_completion() {
        let t1 = Utc::now();
        let t2 = t1 + chrono::Duration::seconds(60);
        let session = session_with_history(vec![
            record_at(WizardStepId::ColdDbSnapshot, StepOutcome::Completed, t1),
            record_at(WizardStepId::ColdDbSnapshot, StepOutcome::Completed, t2),
        ]);
        assert_eq!(
            last_completed_at(&session, WizardStepId::ColdDbSnapshot),
            Some(t2)
        );
    }

    /// Session with a unique scratch `work_root` under the OS temp dir, so
    /// `record_step`'s `save_session` call has somewhere real to write
    /// without colliding with other tests or a real work-root. Callers are
    /// responsible for cleaning it up.
    fn temp_session(tag: &str, current_step: WizardStepId) -> CutoverWizardSession {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let work_root =
            std::env::temp_dir().join(format!("xampp-toolbox-test-session-{tag}-{nanos}"));
        CutoverWizardSession {
            created_at: Utc::now(),
            updated_at: Utc::now(),
            revision: 0,
            work_root,
            production_root: PathBuf::from("P"),
            staged_version: "8.2.12".into(),
            rollback_root: PathBuf::from("R"),
            current_step,
            history: Vec::new(),
            production_writes_enabled: false,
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

    #[test]
    fn weak_baseline_acknowledge_requires_configured_probe_urls() {
        let mut session = temp_session("weak-ack", WizardStepId::CaptureHealthBaseline);
        session.health_baseline_weak = true;
        session.health_baseline_db_ok = true;
        std::fs::create_dir_all(session.work_root.join("cutover-wizard")).unwrap();
        let err = acknowledge_weak_health_baseline(&mut session).unwrap_err();
        assert!(err.to_string().contains("health-probes.json"), "{err}");
        crate::health::save_extra_health_urls(&session.work_root, &["http://127.0.0.1/".into()])
            .unwrap();
        acknowledge_weak_health_baseline(&mut session).unwrap();
        assert!(session.weak_baseline_acknowledged);
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    #[test]
    fn save_session_bumps_revision() {
        let mut session = temp_session("revision", WizardStepId::Initialize);
        assert_eq!(session.revision, 0);
        save_session(&mut session).unwrap();
        assert_eq!(session.revision, 1);
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    #[test]
    fn baseline_acknowledgement_cannot_overwrite_a_newer_session_revision() {
        let mut session = temp_session("stale-ack", WizardStepId::CaptureHealthBaseline);
        session.health_baseline_weak = true;
        session.health_baseline_db_ok = true;
        save_session(&mut session).unwrap();
        let mut stale = session.clone();
        session.promote_live_completed = true;
        save_session(&mut session).unwrap();
        let error = acknowledge_weak_health_baseline(&mut stale)
            .unwrap_err()
            .to_string();
        assert!(error.contains("session changed"), "{error}");
        let saved = checked_session(&session.work_root).unwrap().unwrap();
        assert!(saved.promote_live_completed);
        assert_eq!(saved.revision, session.revision);
        std::fs::remove_dir_all(session.work_root).unwrap();
    }

    #[test]
    fn record_step_does_not_advance_current_step_on_failure() {
        let mut session = temp_session("failed", WizardStepId::StopProductionServices);
        record_step(
            &mut session,
            WizardStepId::StopProductionServices,
            StepOutcome::Failed,
            "sc.exe stop did not take effect".into(),
            None,
        )
        .unwrap();
        assert_eq!(session.current_step, WizardStepId::StopProductionServices);
        assert!(matches!(
            session.history.last().unwrap().outcome,
            StepOutcome::Failed
        ));
        let _ = std::fs::remove_dir_all(&session.work_root);
    }

    #[test]
    fn record_step_advances_current_step_on_completion() {
        let mut session = temp_session("completed", WizardStepId::StopProductionServices);
        record_step(
            &mut session,
            WizardStepId::StopProductionServices,
            StepOutcome::Completed,
            "stopped".into(),
            None,
        )
        .unwrap();
        assert_eq!(
            session.current_step,
            WizardStepId::StopProductionServices.next().unwrap()
        );
        let _ = std::fs::remove_dir_all(&session.work_root);
    }
}
