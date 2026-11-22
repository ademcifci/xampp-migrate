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
/// mysqldump 1932 (damaged) or 1707 (needs a rebuild) signature. Read-only:
/// nothing here changes anything.
#[derive(Debug, Clone, serde::Serialize)]
pub struct RepairCandidate {
    pub name: String,
    pub detail: String,
    /// `rebuild`, `crashed` or `repair`; never `none` here.
    pub fix: ExportFix,
}

/// Whether a mysqldump failure message carries the server's error 1932 (or
/// its "doesn't exist in engine" text). Only ever applied to the error the
/// dump itself recorded: a bare "1932" elsewhere (a byte count, a hash, a
/// database or path name) is not a diagnosis, so the code must follow the
/// word "error" with no other number in between.
pub(crate) fn is_corruption_signature(error: &str) -> bool {
    static CODE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let code = CODE.get_or_init(|| {
        regex::Regex::new(r"(?i)\berror\b[^0-9\r\n]{0,20}\b1932\b").expect("static regex")
    });
    code.is_match(error)
        || error
            .to_ascii_lowercase()
            .contains("doesn't exist in engine")
}

/// Whether a mysqldump failure carries the server's error 1707
/// (`ER_TABLE_NEEDS_REBUILD`): a table whose definition an older server wrote
/// in a format this one won't describe. The data is intact and
/// `ALTER TABLE … FORCE` rewrites it. The code must follow the word "error"
/// with no other number between (mysqldump's `Got error: 1707:`) or close the
/// message in brackets (`… fix it! (1707)`); a bare 1707 in a size, hash, path
/// or name is not a diagnosis. The server's own text counts too.
pub(crate) fn is_rebuild_signature(error: &str) -> bool {
    static CODE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let code = CODE.get_or_init(|| {
        regex::Regex::new(r"(?i)\berror\b[^0-9\r\n]{0,20}\b1707\b|\(1707\)\s*$")
            .expect("static regex")
    });
    code.is_match(error.trim_end())
        || error
            .to_ascii_lowercase()
            .contains("table rebuild required")
}

/// Whether the dump recorded server error `code`: after the word "error"
/// with no other number between (`Got error: 1194:`, `Error 2013:`), or in
/// brackets closing the message (`… repair it (1034)`). A bare number in a
/// size, hash, path or name doesn't count.
fn has_error_code(error: &str, code: u32) -> bool {
    regex::Regex::new(&format!(
        r"(?i)\berror\b[^0-9\r\n]{{0,20}}\b{code}\b|\({code}\)\s*$"
    ))
    .expect("code regex")
    .is_match(error.trim_end())
}

/// A storage-engine error number inside error 1030 (`Got error 145 "…" from
/// storage engine MyISAM`): 126 index corrupted, 127 record file crashed,
/// 134 record deleted or crashed, 145 marked as crashed.
fn has_crashed_engine_error(error: &str) -> bool {
    static CODE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    CODE.get_or_init(|| {
        regex::Regex::new(r#"(?i)\bgot error (126|127|134|145)\b[^\r\n]*\bfrom storage engine\b"#)
            .expect("static regex")
    })
    .is_match(error)
}

/// Error 1195: marked as crashed, and an automatic repair already failed.
fn is_crashed_after_failed_repair(error: &str) -> bool {
    has_error_code(error, 1195)
        || error
            .to_ascii_lowercase()
            .contains("marked as crashed and last")
}

/// A MyISAM or Aria table marked as crashed or with a corrupt index: errors
/// 1194 and 1034, or engine errors 126, 127, 134 and 145. Common after
/// MariaDB was stopped uncleanly, and a repair normally fixes it.
pub(crate) fn is_crashed_signature(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    has_error_code(error, 1194)
        || has_error_code(error, 1034)
        || has_crashed_engine_error(error)
        || lower.contains("marked as crashed and should be repaired")
        || lower.contains("is corrupt; try to repair it")
        || lower.contains("incorrect key file for table")
}

/// What can be done about one failed export, decided from the error the dump
/// recorded and nothing else.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ExportFix {
    /// Error 1707: tables in an old format. Rebuilding them keeps the data.
    Rebuild,
    /// MyISAM/Aria tables marked as crashed (1194, 1034, engine 126/127/134/145).
    /// A repair normally fixes them.
    Crashed,
    /// Error 1932, or a crashed table whose automatic repair already failed
    /// (1195). A repair may help, but often doesn't.
    Repair,
    /// Anything else: fix the cause.
    None,
}

impl ExportFix {
    /// Whether the repair path applies.
    pub fn repairable(self) -> bool {
        matches!(self, Self::Crashed | Self::Repair)
    }
}

pub fn classify_export_failure(error: &str) -> ExportFix {
    if is_rebuild_signature(error) {
        ExportFix::Rebuild
    } else if is_crashed_after_failed_repair(error) {
        ExportFix::Repair
    } else if is_crashed_signature(error) {
        ExportFix::Crashed
    } else if is_corruption_signature(error) {
        ExportFix::Repair
    } else {
        ExportFix::None
    }
}

/// What the failure means and what to do, in plain words, when the raw error
/// doesn't say it well. `None` when the error speaks for itself (a rebuild's
/// text is on the screen already, and causes like disk space are worded by
/// whoever recorded them).
pub fn export_hint(error: &str) -> Option<&'static str> {
    let lower = error.to_ascii_lowercase();
    Some(match classify_export_failure(error) {
        ExportFix::Rebuild => return None,
        ExportFix::Crashed => {
            "A table is marked as crashed (MyISAM or Aria), usually after MariaDB was stopped \
             without shutting down cleanly. A repair normally fixes this."
        }
        ExportFix::Repair if is_crashed_after_failed_repair(error) => {
            "A table is marked as crashed and an automatic repair already failed on it, so \
             another repair may not fix it."
        }
        ExportFix::Repair => {
            "A table's data is missing from its storage engine (usually InnoDB). A repair often \
             can't fix this kind of damage."
        }
        ExportFix::None
            if has_error_code(error, 1286) || lower.contains("unknown storage engine") =>
        {
            "A table uses a storage engine this MariaDB doesn't load. Turn that engine on in \
             mysql\\bin\\my.ini, or convert or drop the table, then try again."
        }
        ExportFix::None if has_error_code(error, 2013) || lower.contains("lost connection to") => {
            "The database server stopped while this database was being exported, often because a \
             table is damaged badly enough to crash it. Check MariaDB's error log in mysql\\data \
             (the .err file) for which table, make sure MariaDB is running again, then try again."
        }
        ExportFix::None
            if has_error_code(error, 1615)
                || lower.contains("prepared statement needs to be re-prepared") =>
        {
            "A temporary condition on the server, not damage. Trying the export again usually \
             works."
        }
        ExportFix::None => return None,
    })
}

/// Tables a 1707 message names, for display only (the rebuild finds its own
/// list). Reads the `ALTER TABLE … FORCE` hint (`` `db.t` `` or
/// `` `db`.`t` ``) and the `show create table` mysqldump was running.
pub fn tables_named_in_error(error: &str, database: &str) -> Vec<String> {
    static HINT: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static SHOW: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let hint = HINT.get_or_init(|| {
        regex::Regex::new(r"(?i)ALTER TABLE\s+`((?:[^`]|``)+)`(?:\.`((?:[^`]|``)+)`)?\s+FORCE")
            .expect("static regex")
    });
    let show = SHOW.get_or_init(|| {
        regex::Regex::new(r"(?i)show create table\s+`((?:[^`]|``)+)`").expect("static regex")
    });
    let unquote = |s: &str| s.replace("``", "`");
    let mut found: Vec<String> = Vec::new();
    let mut add = |name: String| {
        if !name.is_empty() && !found.iter().any(|f| f.eq_ignore_ascii_case(&name)) {
            found.push(name);
        }
    };
    for c in hint.captures_iter(error) {
        match c.get(2) {
            Some(table) => add(unquote(table.as_str())),
            None => {
                let whole = unquote(&c[1]);
                let prefix = format!("{database}.");
                let stripped = match (whole.get(..prefix.len()), whole.get(prefix.len()..)) {
                    (Some(head), Some(rest))
                        if !rest.is_empty() && head.eq_ignore_ascii_case(&prefix) =>
                    {
                        Some(rest.to_owned())
                    }
                    _ => None,
                };
                add(stripped.unwrap_or(whole));
            }
        }
    }
    for c in show.captures_iter(error) {
        add(unquote(&c[1]));
    }
    found
}

/// Databases whose export failed at backup time with the corruption
/// signature this step knows how to help with. Empty when there's no
/// backup yet, or its failures are a different kind (left as an ordinary
/// "Backup verify" blocker for the operator to investigate by hand).
/// Classified from the recorded export failure only, never from the text of
/// a later verification result (size or hash mismatches are not server
/// diagnoses).
pub fn repair_candidates(session: &CutoverWizardSession) -> Result<Vec<RepairCandidate>> {
    let dir = match crate::backup::resolve_latest_backup_migrate(
        &session.work_root,
        LatestBackupPolicy::PointerOnly,
    )? {
        Some(dir) => dir,
        None => return Ok(Vec::new()),
    };
    let manifest = match crate::manifest::BackupManifest::load(&dir) {
        Ok(m) => m,
        Err(_) => return Ok(Vec::new()),
    };
    Ok(candidates_from_records(&manifest.databases))
}

fn candidates_from_records(
    records: &[crate::manifest::DatabaseExportRecord],
) -> Vec<RepairCandidate> {
    records
        .iter()
        .filter(|r| !r.success)
        .filter_map(|r| {
            let error = r.error.as_deref()?;
            let fix = classify_export_failure(error);
            (fix != ExportFix::None).then(|| RepairCandidate {
                name: r.name.clone(),
                detail: error.to_owned(),
                fix,
            })
        })
        .collect()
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

pub(crate) struct RepairOutcome {
    pub(crate) repaired: bool,
    pub(crate) detail: String,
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

/// What the checks say about the server on the install's configured port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TargetIdentity {
    /// Listener, data folder and port all belong to the selected install.
    Verified,
    /// Positive evidence that another server answers there. Never overridable.
    Mismatch(String),
    /// Couldn't tell. Refused unless the operator overrides.
    Unverifiable(String),
}

/// Evidence gathered about the server on the configured port.
pub(crate) struct TargetEvidence {
    /// Listening PIDs (`Err`: the lookup failed) and each one's executable.
    pub listeners: std::result::Result<Vec<(u32, Option<PathBuf>)>, String>,
    /// `@@datadir` and `@@port` as the server itself reported them on one
    /// connection (`Err`: not readable).
    pub reported: std::result::Result<(String, u16), String>,
}

fn clean_dir(s: &str) -> String {
    crate::mariadb_update::switch::datadir_key(s)
}

/// Decides from the evidence alone. Positive evidence of another server
/// beats every inconclusive result, whatever order it was found in.
pub(crate) fn judge_target(
    production_root: &Path,
    expected_data_dir: &str,
    expected_port: u16,
    evidence: &TargetEvidence,
) -> TargetIdentity {
    let mut mismatch = Vec::new();
    let mut unknown = Vec::new();
    let program_dir = production_root.join("mysql");
    match &evidence.listeners {
        Err(e) => unknown.push(format!("the listener on port {expected_port} can't be looked up ({e})")),
        Ok(l) if l.is_empty() => unknown.push(format!("nothing was found listening on port {expected_port}")),
        Ok(l) if l.len() > 1 => unknown.push(format!(
            "{} processes listen on port {expected_port}, so which one repair would reach is ambiguous",
            l.len()
        )),
        Ok(l) => match &l[0].1 {
            None => unknown.push(format!(
                "the program listening on port {expected_port} (process {}) can't be identified",
                l[0].0
            )),
            Some(exe) => {
                if !crate::services::path_is_strictly_under_root(exe, &program_dir).unwrap_or(false) {
                    mismatch.push(format!(
                        "port {expected_port} is served by {}, not by a program of {}",
                        exe.display(),
                        production_root.display()
                    ));
                }
            }
        },
    }
    match &evidence.reported {
        Err(e) => unknown.push(format!(
            "the server's data folder and port weren't readable ({e})"
        )),
        Ok((dir, port)) => {
            if clean_dir(dir) != clean_dir(expected_data_dir) {
                mismatch.push(format!(
                    "the server on port {expected_port} serves {dir}, not {expected_data_dir}"
                ));
            }
            if *port != expected_port {
                mismatch.push(format!(
                    "the server reports port {port}, not the configured {expected_port}"
                ));
            }
        }
    }
    if !mismatch.is_empty() {
        TargetIdentity::Mismatch(mismatch.join("; "))
    } else if !unknown.is_empty() {
        TargetIdentity::Unverifiable(unknown.join("; "))
    } else {
        TargetIdentity::Verified
    }
}

fn gather_listeners(port: u16) -> std::result::Result<Vec<(u32, Option<PathBuf>)>, String> {
    crate::owned_process::listening_pids(port)
        .map(|pids| {
            pids.into_iter()
                .map(|p| (p, crate::owned_process::executable_path_for_pid(p)))
                .collect()
        })
        .map_err(|e| e.to_string())
}

/// Checks that the server the repair client would reach is the selected
/// install's. The listener is read before and again after the metadata query
/// so a server swapped in between is noticed; `repair_database` then checks
/// once more immediately before launching.
pub(crate) fn check_repair_target(
    production_root: &Path,
    password: Option<&str>,
) -> TargetIdentity {
    let endpoint = crate::production_endpoints::parse_mariadb_endpoint(production_root);
    let expected_dir = crate::phpmyadmin_update::schema::expected_data_dir(production_root);
    let before = gather_listeners(endpoint.port);
    let reported = crate::mariadb_update::switch::sql_at(
        production_root,
        "mysql.exe",
        &endpoint,
        password,
        &["-N", "-B", "--raw", "-e", "SELECT @@datadir, @@port"],
    )
    .map_err(|e| e.to_string())
    .and_then(|out| {
        let line = out.lines().next().unwrap_or("").trim_end_matches('\r');
        let (dir, port) = line.rsplit_once('\t').ok_or("unexpected reply")?;
        Ok((
            dir.to_owned(),
            port.trim().parse().map_err(|_| "unexpected port")?,
        ))
    });
    let after = gather_listeners(endpoint.port);
    let mut evidence = TargetEvidence {
        listeners: before.clone(),
        reported,
    };
    if before != after {
        // Another process took the port during the check.
        evidence.listeners = Err("the listener changed while it was being checked".into());
    }
    judge_target(production_root, &expected_dir, endpoint.port, &evidence)
}

/// What the server-identity check found, for the UI to show before it stages
/// a repair. `status` is `verified`, `mismatch` or `unverifiable`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct RepairTargetStatus {
    pub status: &'static str,
    pub detail: String,
}

/// Read-only: the same check `repair_database` makes just before it launches.
pub fn repair_target_status(production_root: &Path, password: Option<&str>) -> RepairTargetStatus {
    match check_repair_target(production_root, password) {
        TargetIdentity::Verified => RepairTargetStatus {
            status: "verified",
            detail: String::new(),
        },
        TargetIdentity::Mismatch(detail) => RepairTargetStatus {
            status: "mismatch",
            detail,
        },
        TargetIdentity::Unverifiable(detail) => RepairTargetStatus {
            status: "unverifiable",
            detail,
        },
    }
}

/// Refuses (before any mutating command) unless the target is the selected
/// install's server, or is merely unverifiable and the operator overrode that.
pub(crate) fn require_repair_target(
    production_root: &Path,
    password: Option<&str>,
    allow_unverified: bool,
) -> Result<()> {
    match check_repair_target(production_root, password) {
        TargetIdentity::Verified => Ok(()),
        TargetIdentity::Mismatch(why) => Err(MigrateError::GateBlocked(format!(
            "repair refused: another database server answers on the configured port ({why}); nothing was sent"
        ))),
        TargetIdentity::Unverifiable(why) if allow_unverified => {
            crate::diagnostics::record(
                "repair_unverified_server_allowed",
                "repair",
                &format!("operator override: {why}"),
            );
            Ok(())
        }
        TargetIdentity::Unverifiable(why) => Err(MigrateError::GateBlocked(format!(
            "repair refused: couldn't confirm the server on the configured port belongs to {} ({why}); \
             nothing was sent. Start that install's MariaDB and retry, or, if you are sure, stage the repair \
             with the unverified-server override",
            production_root.display()
        ))),
    }
}

/// Runs `--auto-repair` against one database on production. Cancellable,
/// same as the rehearsal tools in `mariadb_update::prepare` — a repair pass
/// over a large database can run for a while.
pub(crate) fn repair_database(
    production_root: &Path,
    database: &str,
    password: Option<&str>,
    allow_unverified_server: bool,
) -> Result<RepairOutcome> {
    if database.starts_with('-') {
        return Err(MigrateError::GateBlocked(format!(
            "database name {database:?} starts with '-'; repair it by hand"
        )));
    }
    let exe = repair_binary(production_root)?;
    // Last thing before the client is launched.
    require_repair_target(production_root, password, allow_unverified_server)?;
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
            summary: "No database in the latest backup failed with damaged tables or tables needing a rebuild; nothing to do".into(),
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
        .filter(|a| {
            candidate_names
                .iter()
                .any(|n| n.eq_ignore_ascii_case(&a.name))
        })
        .collect();
    if staged.is_empty() {
        return Err(MigrateError::GateBlocked(format!(
            "{} database(s) failed backup verification with a repair-eligible signature ({}); \
             stage rebuild/repair/exclude/leave-failing for each (cutover_wizard_stage_corrupt_db_actions) \
             before running this step",
            candidates.len(),
            candidate_names.join(", ")
        )));
    }
    // Every choice must fit its database's failure before anything runs.
    for entry in &staged {
        let fix = candidates
            .iter()
            .find(|c| c.name.eq_ignore_ascii_case(&entry.name))
            .map_or(ExportFix::None, |c| c.fix);
        if !entry.action.allowed_for(fix) {
            return Err(MigrateError::GateBlocked(format!(
                "{} can't be given {:?}: {}. Nothing was changed",
                entry.name,
                entry.action,
                match fix {
                    ExportFix::Rebuild => "its tables need a rebuild (error 1707), not a repair",
                    ExportFix::Repair | ExportFix::Crashed =>
                        "it has damaged or crashed tables; a rebuild doesn't apply",
                    ExportFix::None => "its failure isn't one this step can act on",
                }
            )));
        }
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
    let mut rebuilt = Vec::new();
    let mut still_need_rebuild = Vec::new();
    let mut excluded = Vec::new();
    let mut left_failing = Vec::new();
    for entry in &staged {
        crate::jobs::check_cancelled()?;
        match entry.action {
            CorruptDbAction::Repair => {
                crate::jobs::report_progress(&format!("Repairing database: {}", entry.name));
                match repair_database(
                    &session.production_root,
                    &entry.name,
                    password.as_deref(),
                    entry.allow_unverified_server,
                ) {
                    Ok(outcome) if outcome.repaired => repaired.push(entry.name.clone()),
                    Ok(outcome) => {
                        still_broken.push(format!("{} ({})", entry.name, outcome.detail))
                    }
                    Err(e) => still_broken.push(format!("{} ({e})", entry.name)),
                }
            }
            CorruptDbAction::Rebuild => {
                crate::jobs::report_progress(&format!("Rebuilding tables in: {}", entry.name));
                match crate::cutover_wizard::rebuild::rebuild_database(
                    &session.production_root,
                    &entry.name,
                    password.as_deref(),
                    entry.allow_unverified_server,
                ) {
                    Ok(outcome) if outcome.done() => {
                        rebuilt.push(format!("{} ({})", entry.name, outcome.detail()))
                    }
                    Ok(outcome) => {
                        still_need_rebuild.push(format!("{} ({})", entry.name, outcome.detail()))
                    }
                    Err(e) => still_need_rebuild.push(format!("{} ({e})", entry.name)),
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
    if !rebuilt.is_empty() {
        summary.push_str(&format!(" Rebuilt: {}.", rebuilt.join("; ")));
    }
    if !still_need_rebuild.is_empty() {
        summary.push_str(&format!(
            " Still need a rebuild: {}.",
            still_need_rebuild.join("; ")
        ));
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
    fn digits_1932_outside_a_dump_error_code_are_not_corruption() {
        for text in [
            "size mismatch: expected 1932 got 4",
            "sha256 mismatch (got 19321932abcdef)",
            "missing file D:\\backups\\1932\\database-0001.sql",
            "mysqldump: Got error: 1146: Table 'db1932.t' doesn't exist",
            "mysqldump: Got error: 1045: Access denied for user 'a1932'",
        ] {
            assert!(!is_corruption_signature(text), "{text}");
        }
        assert!(is_corruption_signature(
            "mysqldump: Got error: 1932: Table 'a.b' x"
        ));
    }

    /// mysqldump's two ways of reporting a failed query, as the incident's
    /// two databases would have recorded them.
    const JOOMLA_1707: &str = "mysqldump: Couldn't execute 'show create table `jos_categories`': \
        Table rebuild required. Please do \"ALTER TABLE `joomla15.jos_categories` FORCE\" or \
        dump/reload to fix it! (1707)";
    const WORK_1707: &str = "mysqldump: Got error: 1707: \"Table rebuild required. Please do \
        \"ALTER TABLE `work_db`.`trip_comments` FORCE\" or dump/reload to fix it!\" when using LOCK TABLES";

    #[test]
    fn rebuild_signature_matches_the_incident_and_only_a_real_1707() {
        assert!(is_rebuild_signature(JOOMLA_1707));
        assert!(is_rebuild_signature(WORK_1707));
        assert!(is_rebuild_signature("mysqldump: Got error: 1707"));
        assert!(is_rebuild_signature("Error 1707 while dumping"));
        for text in [
            "size mismatch: expected 1707 got 4",
            "sha256 mismatch (got 17071707abcdef)",
            "missing file D:\\backups\\1707\\database-0001.sql",
            "mysqldump: Got error: 1146: Table 'db1707.t' doesn't exist",
            "mysqldump: Got error: 1045: Access denied for user 'a1707'",
            "copied (1707) of 2000 files, then the drive was full",
        ] {
            assert!(!is_rebuild_signature(text), "{text}");
        }
    }

    #[test]
    fn failures_are_classified_by_what_fixes_them() {
        assert_eq!(classify_export_failure(JOOMLA_1707), ExportFix::Rebuild);
        assert_eq!(classify_export_failure(WORK_1707), ExportFix::Rebuild);
        assert_eq!(
            classify_export_failure(
                "mysqldump: Got error: 1932: Table 'a.b' doesn't exist in engine"
            ),
            ExportFix::Repair
        );
        assert_eq!(
            classify_export_failure("not enough free space is left on the work folder's drive"),
            ExportFix::None
        );
    }

    /// mysqldump's ways of reporting a crashed MyISAM/Aria table.
    const CRASHED: [&str; 6] = [
        "mysqldump: Got error: 1194: \"Table 'orders' is marked as crashed and should be repaired\" when using LOCK TABLES",
        "mysqldump: Couldn't execute 'SELECT /*!40001 SQL_NO_CACHE */ * FROM `orders`': Index for table 'orders' is corrupt; try to repair it (1034)",
        "mysqldump: Couldn't execute 'show create table `orders`': Incorrect key file for table 'orders'; try to repair it (1034)",
        "mysqldump: Error 1030: Got error 145 \"Table was marked as crashed and should be repaired\" from storage engine MyISAM when dumping table `orders` at row: 0",
        "mysqldump: Error 1030: Got error 126 \"Index is corrupted\" from storage engine Aria when dumping table `orders` at row: 12",
        "mysqldump: Error 1030: Got error 127 \"Record file is crashed\" from storage engine MyISAM when dumping table `orders` at row: 3",
    ];

    #[test]
    fn crashed_myisam_and_aria_tables_are_their_own_repairable_kind() {
        for text in CRASHED {
            assert_eq!(classify_export_failure(text), ExportFix::Crashed, "{text}");
            assert!(
                export_hint(text).unwrap().contains("normally fixes"),
                "{text}"
            );
        }
        // A repair already failed: still repairable, but said cautiously.
        let failed_before = "mysqldump: Got error: 1195: \"Table 'orders' is marked as crashed and last (automatic?) repair failed\" when using LOCK TABLES";
        assert_eq!(classify_export_failure(failed_before), ExportFix::Repair);
        assert!(export_hint(failed_before)
            .unwrap()
            .contains("already failed"));
        assert!(ExportFix::Crashed.repairable() && ExportFix::Repair.repairable());
        assert!(!ExportFix::Rebuild.repairable() && !ExportFix::None.repairable());
        for text in [
            "size mismatch: expected 1194 got 4",
            "missing file D:\\backups\\1034\\database-0001.sql",
            "mysqldump: Got error: 1045: Access denied for user 'a1194'",
            "copied 145 files from storage engine folder",
            "Got error 28 \"No space left on device\" from storage engine MyISAM",
        ] {
            assert_eq!(classify_export_failure(text), ExportFix::None, "{text}");
        }
    }

    #[test]
    fn other_table_failures_get_plain_words_but_no_action() {
        for (text, needle) in [
            (
                "mysqldump: Got error: 1286: \"Unknown storage engine 'TokuDB'\" when using LOCK TABLES",
                "storage engine this MariaDB doesn't load",
            ),
            (
                "mysqldump: Error 2013: Lost connection to MySQL server during query when dumping table `orders` at row: 1052",
                "error log",
            ),
            (
                "mysqldump: Couldn't execute 'show create table `x`': Prepared statement needs to be re-prepared (1615)",
                "Trying the export again usually works",
            ),
        ] {
            assert_eq!(classify_export_failure(text), ExportFix::None, "{text}");
            assert!(export_hint(text).unwrap().contains(needle), "{text}");
        }
        assert_eq!(export_hint("not enough free space on the drive"), None);
        assert_eq!(export_hint(JOOMLA_1707), None);
        assert!(export_hint("mysqldump: Got error: 1932: x")
            .unwrap()
            .contains("often can't"));
        // Digits alone are no diagnosis.
        assert_eq!(export_hint("exported 2013 rows, then 1615 more"), None);
    }

    #[test]
    fn tables_are_read_from_the_hint_and_the_query() {
        assert_eq!(
            tables_named_in_error(JOOMLA_1707, "joomla15"),
            ["jos_categories"]
        );
        assert_eq!(
            tables_named_in_error(WORK_1707, "work_db"),
            ["trip_comments"]
        );
        assert_eq!(
            tables_named_in_error("ALTER TABLE `a``b` FORCE", "db"),
            ["a`b"],
            "doubled backticks are one"
        );
        assert_eq!(
            tables_named_in_error("ALTER TABLE `café.tàble` FORCE", "CAFÉ"),
            ["café.tàble"],
            "only an ASCII-case prefix is stripped; nothing panics on accents"
        );
        assert!(tables_named_in_error("not enough free space", "db").is_empty());
    }

    #[test]
    fn rebuild_candidates_say_which_fix_applies() {
        let records = [
            record("joomla15", false, Some(JOOMLA_1707)),
            record("shop", false, Some("mysqldump: Got error: 1932: x")),
            record("big", false, Some("not enough free space")),
        ];
        let found: Vec<(String, ExportFix)> = candidates_from_records(&records)
            .into_iter()
            .map(|c| (c.name, c.fix))
            .collect();
        assert_eq!(
            found,
            [
                ("joomla15".to_owned(), ExportFix::Rebuild),
                ("shop".to_owned(), ExportFix::Repair)
            ]
        );
    }

    #[test]
    fn each_choice_fits_only_its_kind_of_failure() {
        use CorruptDbAction::*;
        for (action, rebuild, repair, none) in [
            (Rebuild, true, false, false),
            (Repair, false, true, false),
            (Exclude, true, true, false),
            (LeaveFailing, true, true, true),
        ] {
            assert_eq!(
                action.allowed_for(ExportFix::Rebuild),
                rebuild,
                "{action:?}"
            );
            assert_eq!(action.allowed_for(ExportFix::Repair), repair, "{action:?}");
            assert_eq!(action.allowed_for(ExportFix::Crashed), repair, "{action:?}");
            assert_eq!(action.allowed_for(ExportFix::None), none, "{action:?}");
        }
        assert!(Rebuild.changes_production() && Repair.changes_production());
        assert!(!Exclude.changes_production() && !LeaveFailing.changes_production());
    }

    fn record(
        name: &str,
        success: bool,
        error: Option<&str>,
    ) -> crate::manifest::DatabaseExportRecord {
        crate::manifest::DatabaseExportRecord {
            name: name.into(),
            sql_file: PathBuf::new(),
            bytes: 1932,
            sha256: "1932".into(),
            success,
            error: error.map(str::to_owned),
        }
    }

    const ROOT: &str = r"D:\audit-A\xampp";
    const DATA: &str = r"D:\audit-A\xampp\mysql\data";

    fn evidence(
        listeners: std::result::Result<Vec<(u32, Option<&str>)>, &str>,
        reported: std::result::Result<(&str, u16), &str>,
    ) -> TargetEvidence {
        TargetEvidence {
            listeners: listeners
                .map(|l| {
                    l.into_iter()
                        .map(|(p, e)| (p, e.map(PathBuf::from)))
                        .collect()
                })
                .map_err(str::to_owned),
            reported: reported
                .map(|(d, p)| (d.to_owned(), p))
                .map_err(str::to_owned),
        }
    }

    fn judge(e: &TargetEvidence) -> TargetIdentity {
        judge_target(Path::new(ROOT), DATA, 3306, e)
    }

    const OWN_EXE: &str = r"D:\audit-A\xampp\mysql\bin\mysqld.exe";

    #[test]
    fn the_selected_servers_own_listener_and_data_folder_verify() {
        let e = evidence(
            Ok(vec![(10, Some(OWN_EXE))]),
            Ok((r"d:/audit-A/xampp/mysql/data/", 3306)),
        );
        assert_eq!(judge(&e), TargetIdentity::Verified);
    }

    /// The mysql client's batch output doubles every backslash; a server
    /// reporting its own folder that way is still the selected server.
    #[test]
    fn a_data_folder_reported_with_escaped_backslashes_still_verifies() {
        let escaped = r"D:\\audit-A\\xampp\\mysql\\data\\";
        let e = evidence(Ok(vec![(10, Some(OWN_EXE))]), Ok((escaped, 3306)));
        assert_eq!(judge(&e), TargetIdentity::Verified);
        let other = evidence(
            Ok(vec![(10, Some(OWN_EXE))]),
            Ok((r"E:\\audit-B\\xampp\\mysql\\data\\", 3306)),
        );
        assert!(matches!(judge(&other), TargetIdentity::Mismatch(_)));
    }

    /// A is stopped, B listens on the same port with the same credentials and
    /// a same-named database: B's program and data folder are not A's.
    #[test]
    fn another_server_on_the_port_is_refused_without_any_override() {
        let other = r"E:\audit-B\xampp\mysql\bin\mysqld.exe";
        let by_listener = evidence(Ok(vec![(20, Some(other))]), Err("access denied"));
        assert!(matches!(judge(&by_listener), TargetIdentity::Mismatch(_)));
        let by_data = evidence(
            Ok(vec![(20, Some(OWN_EXE))]),
            Ok((r"E:\audit-B\xampp\mysql\data", 3306)),
        );
        assert!(matches!(judge(&by_data), TargetIdentity::Mismatch(_)));
        let by_port = evidence(Ok(vec![(20, Some(OWN_EXE))]), Ok((DATA, 3307)));
        assert!(matches!(judge(&by_port), TargetIdentity::Mismatch(_)));
        // Nothing listening for A, B's data answers: still a mismatch.
        let both = evidence(Ok(vec![]), Ok((r"E:\audit-B\data", 3306)));
        assert!(matches!(judge(&both), TargetIdentity::Mismatch(_)));
    }

    #[test]
    fn inconclusive_evidence_is_unverifiable_not_verified() {
        for e in [
            evidence(Ok(vec![(10, Some(OWN_EXE))]), Err("access denied")),
            evidence(Ok(vec![]), Ok((DATA, 3306))),
            evidence(
                Ok(vec![(10, Some(OWN_EXE)), (11, Some(OWN_EXE))]),
                Ok((DATA, 3306)),
            ),
            evidence(Ok(vec![(10, None)]), Ok((DATA, 3306))),
            evidence(Err("lookup failed"), Ok((DATA, 3306))),
        ] {
            assert!(
                matches!(judge(&e), TargetIdentity::Unverifiable(_)),
                "{:?}",
                judge(&e)
            );
        }
    }

    #[test]
    fn only_unverifiable_targets_can_be_overridden() {
        // No server runs for this root, so the real check can only come back
        // unverifiable (nothing to identify), never verified or mismatched.
        let root =
            std::env::temp_dir().join(format!("xampp-repair-id-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(root.join("mysql").join("bin")).unwrap();
        // A port nothing listens on, so no client or server is involved.
        std::fs::write(root.join("mysql/bin/my.ini"), "[mysqld]\nport=1\n").unwrap();
        let refused = require_repair_target(&root, None, false)
            .unwrap_err()
            .to_string();
        assert!(refused.contains("couldn't confirm"), "{refused}");
        assert!(refused.contains("override"), "{refused}");
        assert!(require_repair_target(&root, None, true).is_ok());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn candidates_come_only_from_failed_export_records() {
        let records = [
            // Exported fine; a later verification mismatch must not matter.
            record("mysql", true, None),
            record("1932", false, Some("export failed at backup time")),
            record(
                "shop",
                false,
                Some("mysqldump: Got error: 1932: Table 'shop.o' doesn't exist in engine"),
            ),
        ];
        let found = candidates_from_records(&records);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "shop");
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
