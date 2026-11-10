//! Repair-or-exclude handling for databases that fail backup verification
//! with real table-level corruption (mysqldump error 1932, "doesn't exist
//! in engine" — a MyISAM/InnoDB dictionary mismatch, not a transient
//! failure). Exposed as the cutover wizard's `HandleCorruptDatabases` step.
//!
//! Repair tries `mariadb-check`/`mysqlcheck --auto-repair` against
//! production (best-effort: this reliably fixes MyISAM/Aria corruption but
//! often cannot fix the InnoDB dictionary-mismatch case, which normally
//! needs DISCARD/IMPORT TABLESPACE or a known-good source). Exclude leaves
//! a database out of the backup with an explicit, confirmed exclusion
//! (`BackupScope::FullExceptConfirmedCorrupt`) — it does NOT exclude that
//! database from the live upgrade, which still touches the whole data
//! directory; if the upgrade damages an excluded database further, there is
//! no backup to recover it from. Both choices leave the gate check itself
//! (`cutover::run_gates`'s "Backup verify") untouched: they just change what
//! the fresh backup it reads contains.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use crate::backup::{BackupOptions, LatestBackupPolicy};
use crate::cutover_wizard::session::{
    save_session, CorruptDbAction, CorruptDbActionEntry, CutoverWizardSession, WizardStepId,
};
use crate::cutover_wizard::steps::{StepRunReport, WizardContext};
use crate::error::{MigrateError, Result};

/// A database from the latest backup's verify report that failed with the
/// mysqldump 1932 signature. Read-only — nothing here mutates anything.
#[derive(Debug, Clone, serde::Serialize)]
pub struct RepairCandidate {
    pub name: String,
    pub detail: String,
}

fn is_corruption_signature(detail: &str) -> bool {
    detail.contains("1932") || detail.to_ascii_lowercase().contains("doesn't exist in engine")
}

/// Databases the latest backup's verify report flags with the corruption
/// signature this step knows how to help with. Empty when there's no
/// backup yet, or its failures are a different kind (left as an ordinary
/// "Backup verify" blocker for the operator to investigate by hand).
pub fn repair_candidates(session: &CutoverWizardSession) -> Result<Vec<RepairCandidate>> {
    let dir = match crate::backup::resolve_latest_backup_migrate(
        &session.work_root,
        LatestBackupPolicy::PointerOnly,
    )? {
        Some(dir) => dir,
        None => return Ok(Vec::new()),
    };
    let report = crate::verify::verify_backup(&dir);
    Ok(report
        .database_checks
        .into_iter()
        .filter(|c| !c.ok && is_corruption_signature(&c.detail))
        .map(|c| RepairCandidate {
            name: c.name,
            detail: c.detail,
        })
        .collect())
}

/// Stages per-database choices ahead of running `HandleCorruptDatabases`.
/// Mirrors `steps::confirm_service_registrations`'s shape: a standalone,
/// session-locked action outside the generic step dispatch, since it
/// carries a payload the dispatch match (keyed only on `WizardStepId`) has
/// no room for. The step itself validates the staged names against the
/// current candidate list rather than trusting this blindly.
pub fn stage_corrupt_db_actions(
    session: &mut CutoverWizardSession,
    actions: Vec<CorruptDbActionEntry>,
) -> Result<()> {
    let _lock = crate::cutover_wizard::lock::acquire_session_lock(&session.work_root)?;
    if let Some(current) = crate::cutover_wizard::session::load_session(&session.work_root) {
        if current.created_at != session.created_at || current.revision != session.revision {
            return Err(MigrateError::GateBlocked(
                "session changed; reload it before staging database actions".into(),
            ));
        }
    }
    session.staged_corrupt_db_actions = Some(actions);
    save_session(session)
}

struct RepairOutcome {
    repaired: bool,
    detail: String,
}

fn repair_binary(production_root: &Path) -> Result<PathBuf> {
    let bin = production_root.join("mysql").join("bin");
    for name in ["mariadb-check.exe", "mysqlcheck.exe"] {
        let candidate = bin.join(name);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    Err(MigrateError::ToolMissing(
        "mariadb-check.exe/mysqlcheck.exe".into(),
    ))
}

/// `schema.table` names whose check didn't end in OK. Mirrors
/// `mariadb_update::prepare::table_errors`'s line-scanning shape (that one
/// is private to its module, and this reads mysqlcheck/mariadb-check output
/// the same way).
fn table_errors(check_output: &str) -> std::collections::BTreeSet<String> {
    let mut errors = std::collections::BTreeSet::new();
    let mut current: Option<&str> = None;
    for line in check_output.lines() {
        let trimmed = line.trim_end();
        let first = trimmed.split_whitespace().next().unwrap_or("");
        let message = trimmed
            .split_once(':')
            .map(|(k, _)| k.trim().to_ascii_lowercase());
        if matches!(message.as_deref(), Some("error")) {
            if let Some(name) = current {
                errors.insert(name.to_owned());
            }
        } else if !matches!(
            message.as_deref(),
            Some("warning" | "note" | "status" | "info")
        ) && first.contains('.')
        {
            current = Some(first);
            let status = trimmed[first.len()..].trim();
            if !status.is_empty() && status != "OK" {
                errors.insert(first.to_owned());
            }
        }
    }
    errors
}

/// Runs `--auto-repair` against one database on production. Cancellable,
/// same as the rehearsal tools in `mariadb_update::prepare` — a repair pass
/// over a large database can run for a while.
fn repair_database(
    production_root: &Path,
    database: &str,
    password: Option<&str>,
) -> Result<RepairOutcome> {
    if database.starts_with('-') {
        return Err(MigrateError::GateBlocked(format!(
            "database name {database:?} starts with '-'; repair it by hand"
        )));
    }
    let exe = repair_binary(production_root)?;
    let mut cmd = crate::platform::command(&exe);
    let _client_defaults =
        crate::production_endpoints::configure_client(&mut cmd, production_root, password)?;
    cmd.args(["--auto-repair", "--databases", database]);
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| MigrateError::ToolMissing(e.to_string()))?;
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut bytes);
            }
            bytes
        })
    };
    let stdout = drain(
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let stderr = drain(
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let status = crate::jobs::wait_cancellable(&mut child)?;
    let stdout = String::from_utf8_lossy(&stdout.join().unwrap_or_default()).into_owned();
    let stderr = String::from_utf8_lossy(&stderr.join().unwrap_or_default()).into_owned();
    if !status.success() {
        return Err(MigrateError::Other(format!(
            "auto-repair {database} failed: {}",
            stderr.trim()
        )));
    }
    let broken = table_errors(&stdout);
    if broken.is_empty() {
        Ok(RepairOutcome {
            repaired: true,
            detail: "all tables OK after repair".into(),
        })
    } else {
        Ok(RepairOutcome {
            repaired: false,
            detail: format!(
                "still broken after repair: {}",
                broken.into_iter().collect::<Vec<_>>().join(", ")
            ),
        })
    }
}

/// Runs the staged repair/exclude/leave-failing choices, then always reruns
/// a full backup + verify (even if nothing was repaired) so the fresh
/// result is what `RunGates`'s "Backup verify" check sees next. Advances
/// past this step regardless of how many repairs succeeded — it never
/// touches the gate's own pass/fail decision, only the backup it reads.
pub(crate) fn run_handle_corrupt_databases_step(
    session: &mut CutoverWizardSession,
    ctx: &WizardContext,
    dry_run: bool,
    writes_ok: bool,
) -> Result<StepRunReport> {
    let candidates = repair_candidates(session)?;
    if candidates.is_empty() {
        return Ok(StepRunReport {
            step: WizardStepId::HandleCorruptDatabases,
            skipped: true,
            summary: "No corruption-signature database failures in the latest backup; nothing to repair or exclude".into(),
            dry_run: false,
            report_path: None,
            planned_commands: vec![],
        });
    }
    let candidate_names: Vec<&str> = candidates.iter().map(|c| c.name.as_str()).collect();
    let staged: Vec<CorruptDbActionEntry> = session
        .staged_corrupt_db_actions
        .clone()
        .unwrap_or_default()
        .into_iter()
        .filter(|a| candidate_names.iter().any(|n| n.eq_ignore_ascii_case(&a.name)))
        .collect();
    if staged.is_empty() {
        return Err(MigrateError::GateBlocked(format!(
            "{} database(s) failed backup verification with a repair-eligible signature ({}); \
             stage repair/exclude/leave-failing for each (cutover_wizard_stage_corrupt_db_actions) \
             before running this step",
            candidates.len(),
            candidate_names.join(", ")
        )));
    }
    let planned: Vec<String> = staged
        .iter()
        .map(|a| format!("{:?} {}", a.action, a.name))
        .collect();
    if dry_run {
        return Ok(StepRunReport {
            step: WizardStepId::HandleCorruptDatabases,
            skipped: false,
            summary: format!(
                "Dry run: would act on {} staged database(s) (no changes made)",
                staged.len()
            ),
            dry_run: true,
            report_path: None,
            planned_commands: planned,
        });
    }
    if !writes_ok {
        return Err(crate::cutover_wizard::safety::writes_blocked_error(
            "Repairing/excluding corrupt databases",
        ));
    }
    let password = ctx.db_password();
    let mut repaired = Vec::new();
    let mut still_broken = Vec::new();
    let mut excluded = Vec::new();
    let mut left_failing = Vec::new();
    for entry in &staged {
        crate::jobs::check_cancelled()?;
        match entry.action {
            CorruptDbAction::Repair => {
                crate::jobs::report_progress(&format!("Repairing database: {}", entry.name));
                match repair_database(&session.production_root, &entry.name, password.as_deref()) {
                    Ok(outcome) if outcome.repaired => repaired.push(entry.name.clone()),
                    Ok(outcome) => still_broken.push(format!("{} ({})", entry.name, outcome.detail)),
                    Err(e) => still_broken.push(format!("{} ({e})", entry.name)),
                }
            }
            CorruptDbAction::Exclude => excluded.push(entry.name.clone()),
            CorruptDbAction::LeaveFailing => left_failing.push(entry.name.clone()),
        }
    }
    crate::jobs::report_progress("Rerunning backup after corrupt-database handling");
    let backup_opts = BackupOptions {
        xampp_root: Some(session.production_root.clone()),
        work_root: session.work_root.clone(),
        databases: vec![],
        exclude_databases: excluded.clone(),
        skip_file_copy: false,
        db_password: password,
        allow_partial_exports: false,
        confirmed_corrupt_exclusions: excluded.clone(),
    };
    let (backup_dir, _manifest) = crate::backup::run_backup(backup_opts)
        .map_err(|e| MigrateError::Other(format!("rerunning backup: {e}")))?;
    let verify = crate::verify::verify_backup(&backup_dir);

    session.confirmed_corrupt_exclusions = excluded.clone();
    session.staged_corrupt_db_actions = None;
    save_session(session)?;

    let mut summary = format!("Fresh backup: {}.", verify.summary);
    if !repaired.is_empty() {
        summary.push_str(&format!(" Repaired: {}.", repaired.join(", ")));
    }
    if !still_broken.is_empty() {
        summary.push_str(&format!(" Still broken: {}.", still_broken.join("; ")));
    }
    if !excluded.is_empty() {
        summary.push_str(&format!(
            " Excluded (confirmed corrupt, no backup for these): {}.",
            excluded.join(", ")
        ));
    }
    if !left_failing.is_empty() {
        summary.push_str(&format!(
            " Left failing (backup verify will still block on these): {}.",
            left_failing.join(", ")
        ));
    }

    Ok(StepRunReport {
        step: WizardStepId::HandleCorruptDatabases,
        skipped: false,
        summary,
        dry_run: false,
        report_path: Some(backup_dir),
        planned_commands: planned,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corruption_signature_matches_error_1932_text() {
        assert!(is_corruption_signature(
            "Error: 1932 Table 'shop.orders' doesn't exist in engine"
        ));
        assert!(!is_corruption_signature("size mismatch: expected 10 got 0"));
        assert!(!is_corruption_signature("sha256 mismatch (got abc123)"));
    }

    #[test]
    fn table_errors_reports_only_tables_that_did_not_check_ok() {
        let output = "shop.orders\tOK\nshop.customers\tError\nshop.customers\terror    : Corrupt\nshop.products\tOK\n";
        let broken = table_errors(output);
        assert_eq!(broken.len(), 1);
        assert!(broken.contains("shop.customers"));
    }

    #[test]
    fn table_errors_is_empty_when_everything_checks_ok() {
        let output = "shop.orders\tOK\nshop.customers\tOK\n";
        assert!(table_errors(output).is_empty());
    }
}
