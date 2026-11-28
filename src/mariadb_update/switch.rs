//! The MariaDB switch, rollback, recovery and finalize (plan §5.6, M4).
//!
//! The new server never opens the old data: the switch copies `mysql\data`
//! into the incoming folder while MariaDB is stopped, and the old `mysql`
//! folder, with the original data, is renamed aside untouched. Rolling back
//! is "put the old folder back": exact, but anything written after the
//! switch is lost (M0: 10.4 can't open upgraded data, so there is no other
//! way back). `rollback --dump-first` saves a dump from the new server first.
//!
//! Every step is journaled before and after, so an interrupted switch is
//! recovered by `rollback` from the journal plus what's on disk.
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::control::{DbControl, InstanceMariaDb, ServiceMariaDb};
use super::prepare::{self, PreparedMarker};
use crate::component_swap::{self, Component};
use crate::error::{MigrateError, Result};
use crate::file_inventory::FileInventory;
use crate::manifest::BackupManifest;
use crate::safety_io::OperationGuard;

pub const JOURNAL_FILE: &str = "mariadb-update-journal.json";
const PREVIOUS_PREFIX: &str = "mysql-previous-";
const FAILED_PREFIX: &str = "mysql-failed-";
const INCOMING_PREFIX: &str = "mysql-incoming-";
/// Kept on top of the data folder's size on the install's drive.
const FREE_SPACE_MARGIN: u64 = 1 << 30;
const RENAME_TIMEOUT: Duration = Duration::from_secs(30);
/// Pages are compared up to this many times after the new server starts
/// (its InnoDB buffer pool is cold, so a big site's first page can be slow),
/// as the PHP switch does: one slow answer mustn't roll back a good upgrade.
const POST_START_HTTP_ATTEMPTS: u32 = if cfg!(test) { 3 } else { 6 };
const POST_START_HTTP_DELAY: Duration = Duration::from_secs(if cfg!(test) { 0 } else { 2 });

/// The pages that loaded before the switch and still fail after up to
/// `attempts` checks, `delay` apart. Empty as soon as one check finds none.
fn http_regressions_after_restart(
    baseline: &[crate::health::HttpProbe],
    mut probe: impl FnMut() -> Vec<crate::health::HttpProbe>,
    attempts: u32,
    delay: Duration,
) -> Vec<String> {
    let mut regressions = Vec::new();
    for attempt in 1..=attempts.max(1) {
        if attempt > 1 {
            crate::jobs::report_progress(&format!(
                "Some pages didn't load yet; checking again ({attempt} of {attempts})"
            ));
            std::thread::sleep(delay);
        }
        regressions = crate::health::regressions_http_probes(baseline, &probe());
        if regressions.is_empty() {
            break;
        }
    }
    regressions
}
/// Plan Q5: a backup younger than this is reused.
const BACKUP_MAX_AGE: chrono::Duration = chrono::Duration::hours(1);

/// The switch's tasks (plan §4.1 page 5). Progress messages start with
/// `Step <n> of 8: `; the GUI's task list and its Cancel cut-off read that
/// prefix, so renumbering here must be matched in `ui/src/mariadb-update.ts`.
pub const SWITCH_TASKS: [&str; 8] = [
    "Copy the new MariaDB next to the current one",
    "Back up every database",
    "Record website pages before the switch",
    "Stop MariaDB cleanly",
    "Copy the data folder",
    "Swap in the new MariaDB",
    "Start, upgrade and restart",
    "Check the upgraded MariaDB",
];
/// Cancel is honoured up to and including this task; from the next one the
/// database is stopped and the switch runs to the end or rolls back.
pub const LAST_CANCELLABLE_TASK: usize = 3;

fn task(n: usize, message: &str) {
    crate::jobs::report_progress(&format!("Step {n} of {}: {message}", SWITCH_TASKS.len()));
}

fn mariadb_update_locks(root: &Path, work: &Path) -> Result<(OperationGuard, OperationGuard)> {
    Ok((
        crate::safety_io::operation_lock(root).map_err(MigrateError::from)?,
        crate::safety_io::operation_lock(work).map_err(MigrateError::from)?,
    ))
}

const BACKUP_WORK_MARGIN: u64 = 512 << 20;

/// As the server names them: with `lower_case_table_names` other than 1, a
/// lowercased name may not exist.
fn user_database_names(listed: &str) -> BTreeSet<String> {
    listed
        .lines()
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .filter(|d| {
            !["information_schema", "performance_schema", "sys"]
                .contains(&d.to_ascii_lowercase().as_str())
        })
        .map(str::to_owned)
        .collect()
}

pub(crate) fn backup_covers_install(
    manifest: &BackupManifest,
    expected: &BTreeSet<String>,
) -> bool {
    if !manifest.excluded_databases.is_empty() {
        return false;
    }
    let backed: BTreeSet<String> = manifest
        .databases
        .iter()
        .filter(|d| d.success)
        .map(|d| d.name.to_ascii_lowercase())
        .collect();
    backed == expected.iter().map(|d| d.to_ascii_lowercase()).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwitchStep {
    Started,
    DbStopped,
    DataCopied,
    OldMovedAside,
    NewInPlace,
    DbStarted,
    Upgraded,
    Switched,
    RolledBack,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwitchJournal {
    pub xampp_root: PathBuf,
    pub test_instance: bool,
    pub from_version: String,
    pub to_version: String,
    pub previous_dir: PathBuf,
    pub incoming_dir: PathBuf,
    pub failed_dir: Option<PathBuf>,
    pub backup_dir: Option<PathBuf>,
    pub step: SwitchStep,
    pub message: Option<String>,
    pub started_at: DateTime<Utc>,
    /// When the new server took over; rolling back loses writes after this.
    pub switched_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
    /// The new server was started, so sites may have written to it. `None`
    /// is unknown, treated as possible once the swap happened: it is saved
    /// before the first start (a crash after the start but before `true` is
    /// saved must not read as "never ran"), and older journals lack it.
    #[serde(default)]
    pub new_server_ran: Option<bool>,
    /// How many user and system tables the old server held just before it was
    /// stopped. Finalize compares the live server against it before deleting
    /// the only rollback copy. Older journals lack it.
    #[serde(default)]
    pub baseline_table_count: Option<usize>,
}

impl SwitchJournal {
    pub fn is_open(&self) -> bool {
        self.step != SwitchStep::RolledBack
    }

    /// The new server is in place and ran, or might have: sites may have
    /// written to it.
    fn new_server_may_have_run(&self) -> bool {
        self.step >= SwitchStep::DbStarted
            || (self.step >= SwitchStep::NewInPlace && self.new_server_ran != Some(false))
    }

    /// After a rollback, the failed copy may hold writes the restored server
    /// doesn't have: the new server ran (or might have) before the rollback.
    pub fn failed_copy_may_hold_newer_writes(&self) -> bool {
        self.switched_at.is_some() && self.new_server_ran != Some(false)
    }

    fn set(&mut self, work: &Path, step: SwitchStep) -> Result<()> {
        self.step = step;
        self.save(work)
    }

    fn save(&mut self, work: &Path) -> Result<()> {
        self.updated_at = Utc::now();
        component_swap::save_journal(&journal_path(work), self)
    }
}

pub fn journal_path(work: &Path) -> PathBuf {
    work.join(JOURNAL_FILE)
}

/// Missing is `None`; present but unreadable is an error, never "no update".
pub fn load_journal(work: &Path) -> Result<Option<SwitchJournal>> {
    match std::fs::read(journal_path(work)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|_| {
            MigrateError::GateBlocked(format!(
                "the MariaDB recovery journal ({JOURNAL_FILE}) is unreadable; preserve it and restore a readable copy \
                 before rolling back, finalizing or starting another MariaDB update"
            ))
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// A test instance's MariaDB process, or (with the explicit production opt-in
/// and administrator rights) the install's Windows service.
/// `typed_root` is the install folder typed again by the person; a real
/// install needs it to match, whichever caller (app or CLI) asked.
pub fn db_control(
    root: &Path,
    typed_root: &str,
    allow_production_writes: bool,
    root_password: Option<&str>,
) -> Result<Box<dyn DbControl>> {
    if let Some(mut instance) = InstanceMariaDb::for_root(root) {
        crate::php_update::test_instance::require_genuine(root)?;
        instance.root_password = root_password.map(str::to_owned);
        return Ok(Box::new(instance));
    }
    if !allow_production_writes {
        return Err(MigrateError::GateBlocked(format!(
            "{} is a real install, not a test instance. Changing its MariaDB needs production-write \
             authorization (CLI: allow flag + XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1, cutover \
             wizard authorization, or typing the production folder when switching, elevated).",
            root.display()
        )));
    }
    component_swap::confirm_typed_root(typed_root, root)?;
    crate::elevation::require_elevated("Updating MariaDB")?;
    let services = crate::discover::list_services_via_sc()?;
    let name = crate::services::find_owned_service(&services, root, "mysql\\bin\\mysqld.exe")?;
    Ok(Box::new(ServiceMariaDb { name }))
}

pub struct SwitchOptions<'a> {
    pub xampp_root: Option<&'a Path>,
    pub work_root: &'a Path,
    pub version: &'a str,
    /// Roll back straight away if anything fails after the swap (plan §7: on
    /// by default).
    pub auto_rollback: bool,
    /// The install folder typed again to confirm (checked for a real install).
    pub typed_root: &'a str,
    pub allow_production_writes: bool,
    pub root_password: Option<&'a str>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum SwitchOutcome {
    Switched,
    /// Failed, and the previous MariaDB with its original data is back.
    RolledBack {
        reason: String,
    },
    /// Failed and not rolled back: run `mariadb rollback`.
    NeedsRollback {
        reason: String,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct SwitchReport {
    pub from_version: String,
    pub to_version: String,
    pub server: String,
    pub outcome: SwitchOutcome,
    pub version_after: Option<String>,
    pub backup_dir: Option<PathBuf>,
    pub regressions: Vec<String>,
    pub journal: SwitchJournal,
}

/// Asks the client for UTF-8 replies. 10.4's client otherwise answers in
/// latin1, so `café` would read back as something no other listing (the
/// backup's, which asks for utf8mb4) matches.
pub(crate) const UTF8_CLIENT: &str = "--default-character-set=utf8mb4";

/// Runs a client from `<root>\mysql\bin` against the install's own endpoint.
/// The reply is UTF-8, decoded strictly (see [`prepare::run_utf8`]).
pub(crate) fn sql(root: &Path, exe: &str, password: Option<&str>, args: &[&str]) -> Result<String> {
    let mut command = crate::platform::command(root.join("mysql").join("bin").join(exe));
    let _defaults = crate::production_endpoints::configure_client(&mut command, root, password)?;
    command.arg(UTF8_CLIENT);
    command.args(args);
    prepare::run_utf8(&mut command)
}

/// [`sql`] with the statements on standard input instead of `-e`, for any
/// statement that names a database or table: an accented name in `args` would
/// reach the server in the ANSI code page. `args` holds only options.
pub(crate) fn sql_stdin(
    root: &Path,
    exe: &str,
    password: Option<&str>,
    args: &[&str],
    script: &str,
) -> Result<String> {
    let (mut command, _defaults) = stdin_command(root, exe, password, args)?;
    prepare::run_utf8_stdin(&mut command, script)
}

/// The command [`sql_stdin`] runs, and the guard that keeps its credentials
/// file alive until it has. Split out so a test can see that the arguments
/// carry no statement.
fn stdin_command(
    root: &Path,
    exe: &str,
    password: Option<&str>,
    args: &[&str],
) -> Result<(
    std::process::Command,
    Option<crate::production_endpoints::MysqlClientDefaults>,
)> {
    let mut command = crate::platform::command(root.join("mysql").join("bin").join(exe));
    let defaults = crate::production_endpoints::configure_client(&mut command, root, password)?;
    command.arg(UTF8_CLIENT);
    command.args(args);
    Ok((command, defaults))
}

/// A data folder as a comparison key: slash style, case, a trailing
/// separator and doubled backslashes don't matter. The mysql client's batch
/// output escapes every backslash, so a reply read without `--raw` must
/// still equal the same folder spelled normally.
pub(crate) fn datadir_key(path: &str) -> String {
    let single = "\\"; // one backslash
    let double = "\\\\"; // two backslashes
    let mut text = path.trim().replace('/', single);
    while text.contains(double) {
        text = text.replace(double, single);
    }
    text.trim_end_matches('\\').to_ascii_lowercase()
}

/// [`sql`] against one explicit server; no option file picks where it goes.
pub(crate) fn sql_at(
    root: &Path,
    exe: &str,
    endpoint: &crate::production_endpoints::Endpoint,
    password: Option<&str>,
    args: &[&str],
) -> Result<String> {
    let (mut command, _defaults) = client_at(root, exe, endpoint, password)?;
    command.arg(UTF8_CLIENT);
    command.args(args);
    prepare::run_utf8(&mut command)
}

/// `root`'s client program, set up for `endpoint` only. Keep the guard until
/// the command has run.
pub(crate) fn client_at(
    root: &Path,
    exe: &str,
    endpoint: &crate::production_endpoints::Endpoint,
    password: Option<&str>,
) -> Result<(
    std::process::Command,
    Option<crate::production_endpoints::MysqlClientDefaults>,
)> {
    let mut command = crate::platform::command(root.join("mysql").join("bin").join(exe));
    let defaults =
        crate::production_endpoints::configure_client_for(&mut command, endpoint, password)?;
    Ok((command, defaults))
}

fn tables(root: &Path, password: Option<&str>) -> Result<BTreeSet<String>> {
    let listed = sql(root, "mysql.exe", password, &["-N", "-e", "SELECT CONCAT(table_schema, '.', table_name) FROM information_schema.tables WHERE table_schema NOT IN ('information_schema','performance_schema','sys')"])?;
    Ok(listed
        .lines()
        .map(|l| l.trim().to_ascii_lowercase())
        .filter(|l| !l.is_empty())
        .collect())
}

/// The server's error log, as `my.ini` names it (relative names are in the
/// data folder).
fn error_log(root: &Path) -> PathBuf {
    let data = root.join("mysql").join("data");
    let text =
        std::fs::read_to_string(root.join("mysql").join("bin").join("my.ini")).unwrap_or_default();
    match super::ini::server_option(&text, "log_error").filter(|l| !l.is_empty()) {
        Some(l) if Path::new(&l).is_absolute() => PathBuf::from(l),
        Some(l) => data.join(l),
        None => data.join("mysql_error.log"),
    }
}

fn log_len(log: &Path) -> u64 {
    std::fs::metadata(log).map(|m| m.len()).unwrap_or(0)
}

/// What the log gained since `from`, read from there (a long-lived log can
/// be gigabytes) and capped: one restart writes far less than this. A log
/// that can't be read, or that gained nothing (a restarted server always
/// writes to it), is an error: an empty string would pass the log check
/// without anything having been checked.
fn log_since(log: &Path, from: u64) -> Result<String> {
    use std::io::{Read, Seek, SeekFrom};
    const LIMIT: u64 = 16 << 20;
    let mut bytes = Vec::new();
    let read = std::fs::File::open(log).and_then(|mut file| {
        let len = file.metadata()?.len();
        if len <= from {
            return Err(std::io::Error::other(
                "it has no new server output since the restart (truncated or rotated?)",
            ));
        }
        file.seek(SeekFrom::Start(from))?;
        file.take(LIMIT).read_to_end(&mut bytes)
    });
    match read {
        Ok(_) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
        Err(e) => Err(MigrateError::GateBlocked(format!(
            "couldn't check MariaDB's error log {} after the upgrade ({e}), so the switch isn't accepted",
            log.display()
        ))),
    }
}

/// Before anything stops: the post-switch log check needs the log my.ini
/// names (or XAMPP's default) to be there and readable.
fn require_readable_error_log(root: &Path) -> Result<()> {
    let log = error_log(root);
    std::fs::File::open(&log).map(drop).map_err(|e| {
        MigrateError::GateBlocked(format!(
            "MariaDB's error log {} can't be read ({e}); the upgrade checks it after the switch. Set log_error in \
             my.ini's [mysqld] section to a readable file, restart MariaDB, and try again; nothing was stopped",
            log.display()
        ))
    })
}

/// The prepared build must have passed prepare, be for this install, and have
/// been prepared from the MariaDB and `my.ini` the install has now; its files
/// must match their hashes.
fn check_prepared(
    work: &Path,
    root: &Path,
    version: &str,
) -> Result<(PreparedMarker, FileInventory)> {
    let marker = check_prepared_for_install(work, root, version)?;
    let raw = std::fs::read(&marker.inventory_file).map_err(|_| {
        MigrateError::GateBlocked(
            "the prepared folder's file list is missing; prepare again".into(),
        )
    })?;
    let inventory: FileInventory = serde_json::from_slice(&raw)?;
    inventory.verify(&marker.prepared_dir).map_err(|e| {
        MigrateError::GateBlocked(format!(
            "the prepared MariaDB folder changed since it was prepared ({e}); prepare again"
        ))
    })?;
    Ok((marker, inventory))
}

/// `check_prepared` without hashing the prepared files: cheap enough for the
/// status the app reads on every visit. The switch still runs the full check.
fn check_prepared_for_install(work: &Path, root: &Path, version: &str) -> Result<PreparedMarker> {
    let pin = super::release::find_pinned(work, version).ok_or_else(|| {
        MigrateError::GateBlocked(format!("no pinned MariaDB release matches {version}"))
    })?;
    let marker = prepare::load_marker(work, &pin.version).ok_or_else(|| {
        MigrateError::GateBlocked(format!(
            "MariaDB {} hasn't been prepared; run prepare first",
            pin.version
        ))
    })?;
    if marker.rehearsal_safety_version != prepare::REHEARSAL_SAFETY_VERSION {
        return Err(MigrateError::GateBlocked("this MariaDB preparation predates rehearsal isolation and log verification; prepare it again".into()));
    }
    if !marker.ready {
        return Err(MigrateError::GateBlocked(format!(
            "MariaDB {}'s preparation didn't pass; resolve its findings and prepare again",
            pin.version
        )));
    }
    verify_carried_source(&marker, root)?;
    if crate::safety_io::normalized(&marker.install_root)? != crate::safety_io::normalized(root)? {
        return Err(MigrateError::GateBlocked(format!(
            "MariaDB {} was prepared for {}, not this install",
            pin.version,
            marker.install_root.display()
        )));
    }
    let installed = super::installed_version(root)
        .map(|v| v.to_string())
        .unwrap_or_default();
    if installed != marker.from_version {
        return Err(MigrateError::GateBlocked(format!(
            "MariaDB was {} when prepared and is {installed} now; prepare again",
            marker.from_version
        )));
    }
    if crate::hash::sha256_file(&root.join("mysql").join("bin").join("my.ini"))?
        != marker.source_my_ini_sha256
    {
        return Err(MigrateError::GateBlocked(
            "my.ini changed since MariaDB was prepared; prepare again".into(),
        ));
    }
    if !marker.inventory_file.is_file() || !marker.prepared_dir.is_dir() {
        return Err(MigrateError::GateBlocked(
            "the prepared MariaDB folder or its file list is missing; prepare again".into(),
        ));
    }
    Ok(marker)
}

fn verify_carried_source(marker: &PreparedMarker, root: &Path) -> Result<()> {
    let hashes = marker.carried_source_hashes.as_ref().ok_or_else(|| {
        MigrateError::GateBlocked(
            "MariaDB preparation has no carried-file hashes; prepare again".into(),
        )
    })?;
    for (rel, expected) in hashes {
        if rel.is_absolute()
            || !rel
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
            || crate::hash::sha256_file(&root.join("mysql").join(rel))
                .ok()
                .as_ref()
                != Some(expected)
        {
            return Err(MigrateError::GateBlocked(format!(
                "MariaDB carried file {} changed or is missing; prepare again",
                rel.display()
            )));
        }
    }
    Ok(())
}

/// Plan §5.5: an SQL backup of every database (including `phpmyadmin`) from
/// the running server, unless a complete one of this install is under an hour
/// old.
fn ensure_backup(
    root: &Path,
    work: &Path,
    password: Option<&str>,
    marker: &PreparedMarker,
) -> Result<PathBuf> {
    let listed = sql(root, "mysql.exe", password, &["-N", "-e", "SHOW DATABASES"])?;
    let expected = user_database_names(&listed);
    let decisions = super::failed_exports::load(work, marker)?;
    let excluded = decisions
        .as_ref()
        .map(|d| d.excluded.clone())
        .unwrap_or_default();
    if let Some(decisions) = &decisions {
        if reusable_backup_with_exclusions(&decisions.backup_dir, root, &expected, &excluded) {
            report_backup_reuse(&decisions.backup_dir);
            return Ok(decisions.backup_dir.clone());
        }
    }
    if let Some(latest) = super::inventory::latest_backup(work) {
        if reusable_backup_with_exclusions(&latest.path, root, &expected, &excluded) {
            report_backup_reuse(&latest.path);
            return Ok(latest.path);
        }
    }
    if let Some(free) = crate::disk::free_space(work) {
        if free < BACKUP_WORK_MARGIN {
            return Err(MigrateError::GateBlocked(format!(
                "not enough free space on the work folder's drive for the SQL backup ({} MB needed, {} MB free)",
                BACKUP_WORK_MARGIN >> 20,
                free >> 20
            )));
        }
    }
    // Empty selection: the backup lists every database itself. Only explicit
    // corruption decisions for this preparation may narrow that scope.
    let (backup_dir, manifest) = crate::backup::run_backup(crate::backup::BackupOptions {
        xampp_root: Some(root.to_owned()),
        work_root: work.to_owned(),
        databases: Vec::new(),
        exclude_databases: excluded.clone(),
        skip_file_copy: true,
        db_password: password.map(str::to_owned),
        allow_partial_exports: false,
        confirmed_corrupt_exclusions: excluded.clone(),
        include_mailpit_messages: false,
    })?;
    super::failed_exports::record(work, marker, backup_dir.clone(), excluded.clone())?;
    if !super::failed_exports::covers(&manifest, &expected, &excluded) {
        let failures = manifest
            .databases
            .iter()
            .filter(|d| !d.success)
            .map(|d| {
                format!(
                    "{}: {}",
                    d.name,
                    d.error.as_deref().unwrap_or("export failed")
                )
            })
            .collect::<Vec<_>>();
        return Err(MigrateError::GateBlocked(format!(
            "the SQL backup before the switch didn't complete; nothing was stopped. {}. Review the failed exports to repair or exclude corrupt databases, then retry. Details: {}",
            if failures.is_empty() { "The backup doesn't cover the expected databases".into() } else { failures.join("; ") },
            BackupManifest::failures_path(&backup_dir).display()
        )));
    }
    let verified = crate::verify::verify_backup(&backup_dir);
    if !verified.integrity_ok || !verified.errors.is_empty() {
        return Err(MigrateError::GateBlocked(format!(
            "the new SQL backup failed verification: {}",
            verified.errors.join("; ")
        )));
    }
    Ok(backup_dir)
}

/// A reused backup can be up to `BACKUP_MAX_AGE` older than the switch, so
/// writes since then are not in it: say how old it is.
fn backup_reuse_message(age: chrono::Duration) -> String {
    format!(
        "Reusing the SQL backup taken {} minutes ago; changes made to the databases since then are not in it",
        age.num_minutes().max(0)
    )
}

fn report_backup_reuse(path: &Path) {
    if let Ok(manifest) = BackupManifest::load(path) {
        crate::jobs::report_progress(&backup_reuse_message(Utc::now() - manifest.created_at));
    }
}

#[cfg(test)]
fn reusable_backup(path: &Path, root: &Path, expected: &BTreeSet<String>) -> bool {
    reusable_backup_with_exclusions(path, root, expected, &[])
}

fn reusable_backup_with_exclusions(
    path: &Path,
    root: &Path,
    expected: &BTreeSet<String>,
    excluded: &[String],
) -> bool {
    let Ok(manifest) = BackupManifest::load(path) else {
        return false;
    };
    let same_install = crate::safety_io::normalized(&manifest.xampp_root)
        .ok()
        .zip(crate::safety_io::normalized(root).ok())
        .is_some_and(|(a, b)| a == b);
    let age = Utc::now() - manifest.created_at;
    if !same_install
        || manifest.databases.is_empty()
        || !manifest.is_complete()
        || age < chrono::Duration::zero()
        || age >= BACKUP_MAX_AGE
        || !super::failed_exports::covers(&manifest, expected, excluded)
    {
        return false;
    }
    let verified = crate::verify::verify_backup(path);
    verified.integrity_ok && verified.errors.is_empty()
}

/// `needed` bytes plus the margin free on the install's drive, or refuse.
/// Free space that can't be read refuses too: the copy runs with MariaDB
/// stopped, so finding out then costs downtime.
fn require_copy_space(root: &Path, needed: u64) -> Result<()> {
    space_problem(needed + FREE_SPACE_MARGIN, crate::disk::free_space(root))
        .map_or(Ok(()), |p| Err(MigrateError::GateBlocked(p)))
}

fn space_problem(needed: u64, free: Option<u64>) -> Option<String> {
    match free {
        None => Some("couldn't read the free space on the install's drive; nothing was stopped".into()),
        Some(free) if free < needed => Some(format!(
            "not enough free space for a copy of the data folder ({} MB needed, {} MB free); nothing was stopped",
            needed >> 20,
            free >> 20
        )),
        Some(_) => None,
    }
}

pub fn run_switch(opts: SwitchOptions) -> Result<SwitchReport> {
    if let Some(secret) = opts.root_password {
        crate::diagnostics::register_secrets(&[secret.to_owned()]);
    }
    let root = std::path::absolute(crate::php_update::inventory::resolve_xampp_root(
        opts.xampp_root,
    )?)?;
    let work = std::path::absolute(opts.work_root)?;
    crate::safety_io::separate(&root, &work)?;
    crate::safety_io::require_supported_paths(&root, &work)?;
    let control = db_control(
        &root,
        opts.typed_root,
        opts.allow_production_writes,
        opts.root_password,
    )?;
    let (_production, _work) = mariadb_update_locks(&root, &work)?;
    crate::work_root_guard::assert_independent_work_root_access(&work, "switch MariaDB")?;
    component_swap::ensure_no_other_update(&work, Component::MariaDb)?;
    component_swap::ensure_no_full_upgrade_open(&work)?;
    crate::install_registry::claim(&root, &work, crate::install_registry::Scope::Upgrade)?;
    if let Some(j) = load_journal(&work)?.filter(SwitchJournal::is_open) {
        return Err(MigrateError::GateBlocked(format!(
            "a MariaDB switch from {} to {} is {}; finalize, roll back or recover it first",
            j.from_version,
            j.to_version,
            if j.step == SwitchStep::Switched {
                "waiting to be finalized"
            } else {
                "unfinished"
            }
        )));
    }
    let leftovers = component_swap::previous_dirs(&root, PREVIOUS_PREFIX)?;
    if !leftovers.is_empty() {
        return Err(MigrateError::GateBlocked(format!(
            "{} is still here from an earlier MariaDB update that was finalized without deleting it. Only one \
             previous version is kept, so delete that folder by hand (once you're sure you won't switch back to \
             it) before updating MariaDB again",
            leftovers[0].display()
        )));
    }
    let (marker, inventory) = check_prepared(&work, &root, opts.version)?;
    if let Some(problem) = super::inventory::external_tablespace_blocker(&root) {
        return Err(MigrateError::GateBlocked(problem));
    }
    if !control.running_state()? {
        return Err(MigrateError::GateBlocked(format!(
            "MariaDB isn't running ({}); start it so it can be backed up and shut down cleanly",
            control.describe()
        )));
    }
    require_readable_error_log(&root)?;
    // A rehearsal server left by a crash runs production's mysqld.exe and
    // would pass the check below.
    super::prepare::stop_leftover_rehearsals(&root, &work)
        .map_err(|e| MigrateError::GateBlocked(format!("{e}; nothing was stopped")))?;
    let allowed = [
        root.join("mysql/bin/mysqld.exe"),
        root.join("mysql/bin/mariadbd.exe"),
    ];
    if let Some(reason) =
        crate::services::component_program_block_reason(&root.join("mysql"), &allowed)
    {
        return Err(MigrateError::GateBlocked(format!(
            "{reason}; nothing was stopped"
        )));
    }
    let data = root.join("mysql").join("data");
    // A space gate must not count an unreadable file as zero bytes, or the
    // copy runs out of disk while MariaDB is stopped (pass 30 L7).
    let measure_data = || {
        crate::disk::checked_dir_size(&data).map_err(|e| {
            MigrateError::GateBlocked(format!(
                "the data folder {} can't be measured ({e}), so it can't be told whether there's room to copy it; \
                 nothing was stopped",
                data.display()
            ))
        })
    };
    let data_bytes = measure_data()?;
    require_copy_space(&root, data_bytes + inventory.total_bytes)?;

    // Steps 3-4: incoming copy and backup while MariaDB keeps running.
    let incoming = root.join(format!("{INCOMING_PREFIX}{}", marker.version));
    if incoming.exists() {
        std::fs::remove_dir_all(&incoming)?;
    }
    // Until the journal is saved, the incoming copy is the only change to
    // the install; any failure up to there removes it again.
    let cleanup_incoming = |e: MigrateError| {
        let _ = std::fs::remove_dir_all(&incoming);
        e
    };
    task(
        1,
        "Copying the new MariaDB next to the current one (MariaDB keeps running)",
    );
    component_swap::copy_verified(&marker.prepared_dir, &incoming, &inventory)
        .map_err(cleanup_incoming)?;
    task(
        2,
        "Backing up every database (a complete backup under an hour old is reused)",
    );
    let backup_dir =
        ensure_backup(&root, &work, opts.root_password, &marker).map_err(cleanup_incoming)?;
    // Again after the backup: with the work folder on the install's drive,
    // the dumps use space the data copy (after the stop) needs.
    measure_data()
        .and_then(|bytes| require_copy_space(&root, bytes))
        .map_err(cleanup_incoming)?;
    task(3, "Recording website pages before the switch");
    let targets = crate::health::health_targets(&root, &work).map_err(cleanup_incoming)?;
    let baseline_http = crate::health::probe_http(&targets);
    // Site logins that work now, on the running server: only these must
    // work after the upgrade (one already failing says nothing about it).
    let db_port = crate::production_endpoints::parse_mariadb_endpoint(&root).port;
    let live_mysql = root.join("mysql").join("bin").join("mysql.exe");
    let (working_logins, _) = prepare::baseline_logins(prepare::wordpress_logins(&root), |login| {
        prepare::try_site_login(&live_mysql, db_port, login)
    });
    // Last point to cancel (plan §7).
    crate::jobs::check_cancelled().map_err(cleanup_incoming)?;

    let mut journal = SwitchJournal {
        xampp_root: root.clone(),
        test_instance: InstanceMariaDb::for_root(&root).is_some(),
        from_version: marker.from_version.clone(),
        to_version: marker.version.clone(),
        previous_dir: root.join(format!("{PREVIOUS_PREFIX}{}", marker.from_version)),
        incoming_dir: incoming.clone(),
        failed_dir: None,
        backup_dir: Some(backup_dir.clone()),
        step: SwitchStep::Started,
        message: None,
        started_at: Utc::now(),
        switched_at: None,
        updated_at: Utc::now(),
        new_server_ran: Some(false),
        baseline_table_count: None,
    };
    // A rolled-back switch that wasn't finalized: keep its record (and where
    // its failed copy is) instead of overwriting it.
    component_swap::archive_history(&work, &journal_path(&work)).map_err(cleanup_incoming)?;
    journal.save(&work).map_err(cleanup_incoming)?;

    let mut version_after = None;
    let mut regressions = Vec::new();
    let mut baseline_tables = BTreeSet::new();
    // Guarded: a panic after the stop becomes an error, so the rollback below runs.
    let result = crate::jobs::uncancellable_guarded(|| {
        // Step 4: slow shutdown, clean.
        task(4, &format!(
            "Stopping {} (websites show database errors until it's back); cancellation is now disabled",
            control.describe()
        ));
        let shutdown = super::shutdown::UpgradeShutdown::begin(&root, opts.root_password)?;
        let stopped = tables(&root, opts.root_password).and_then(|listed| {
            journal.baseline_table_count = Some(listed.len());
            baseline_tables = listed;
            control.stop()
        });
        if let Err(e) = stopped {
            if matches!(control.running_state(), Ok(true)) {
                shutdown.restore(&root, opts.root_password);
            }
            return Err(e);
        }
        journal.set(&work, SwitchStep::DbStopped)?;
        shutdown.verify()?;

        // Step 5: the data, copied while stopped and checked.
        task(5, "Copying the data folder");
        let snapshot = FileInventory::capture_for_cold_snapshot(&data)?;
        crate::php_update::prepare::copy_tree(&data, &incoming.join("data"))?;
        snapshot.verify(&incoming.join("data"))?;
        journal.set(&work, SwitchStep::DataCopied)?;

        // Step 6: the swap.
        verify_carried_source(&marker, &root)?;
        task(6, "Swapping in the new MariaDB");
        component_swap::rename_with_retry(
            &root.join("mysql"),
            &journal.previous_dir,
            RENAME_TIMEOUT,
        )?;
        journal.switched_at = Some(Utc::now());
        journal.new_server_ran = None;
        journal.set(&work, SwitchStep::OldMovedAside)?;
        component_swap::rename_with_retry(&incoming, &root.join("mysql"), RENAME_TIMEOUT)?;
        journal.set(&work, SwitchStep::NewInPlace)?;

        // Steps 7-8: start, upgrade, restart (the first start's log always
        // has errors about old system tables, M0).
        task(7, &format!("Starting MariaDB {}", journal.to_version));
        first_start(&mut journal, &work, control.as_ref())?;
        task(7, "Running mariadb-upgrade");
        let mut upgrade =
            crate::platform::command(root.join("mysql").join("bin").join("mariadb-upgrade.exe"));
        let _defaults =
            crate::production_endpoints::configure_client(&mut upgrade, &root, opts.root_password)?;
        let upgrade_limit = prepare::live_upgrade_timeout(marker.rehearsal.timings.upgrade_ms);
        prepare::run_with_timeout(&mut upgrade, upgrade_limit).map_err(|e| {
            MigrateError::GateBlocked(format!(
                "mariadb-upgrade failed (allowed {} minutes, from the rehearsal's {} s): {e}",
                upgrade_limit.as_secs().div_ceil(60),
                marker.rehearsal.timings.upgrade_ms / 1000
            ))
        })?;
        task(7, "Restarting MariaDB after the upgrade");
        control.stop()?;
        let log_from = log_len(&error_log(&root));
        control.start()?;
        journal.set(&work, SwitchStep::Upgraded)?;

        // Step 8: verify.
        task(8, "Checking the upgraded MariaDB");
        let version = sql(
            &root,
            "mysql.exe",
            opts.root_password,
            &["-N", "-e", "SELECT VERSION()"],
        )?;
        version_after = Some(version.trim().to_owned());
        if !super::version_reported_matches_target(&journal.to_version, version.trim()) {
            return Err(MigrateError::GateBlocked(format!(
                "the server reports {} instead of {}",
                version.trim(),
                journal.to_version
            )));
        }
        let now = tables(&root, opts.root_password)?;
        let missing: Vec<_> = baseline_tables.difference(&now).cloned().collect();
        if !missing.is_empty() {
            return Err(MigrateError::GateBlocked(format!(
                "tables missing after the upgrade: {}",
                missing.join(", ")
            )));
        }
        let damaged: BTreeSet<String> = marker
            .rehearsal
            .baseline_table_errors
            .iter()
            .cloned()
            .collect();
        let errors = prepare::new_log_errors(
            &log_since(&error_log(&root), log_from)?,
            &damaged,
            &marker.rehearsal.baseline_log_errors,
            &data,
        );
        if !errors.is_empty() {
            return Err(MigrateError::GateBlocked(format!(
                "errors in MariaDB's log after the upgrade: {}",
                errors.join(" | ")
            )));
        }
        for login in &working_logins {
            prepare::try_site_login(&live_mysql, db_port, login).map_err(|e| {
                MigrateError::GateBlocked(format!(
                    "{}'s database login worked before the switch and fails after the upgrade: {e}",
                    login.label()
                ))
            })?;
        }
        regressions = http_regressions_after_restart(
            &baseline_http,
            || crate::health::probe_http(&targets),
            POST_START_HTTP_ATTEMPTS,
            POST_START_HTTP_DELAY,
        );
        if !regressions.is_empty() {
            return Err(MigrateError::GateBlocked(format!(
                "pages that loaded before the switch fail now: {}",
                regressions.join("; ")
            )));
        }
        Ok(())
    });

    let outcome = match result {
        Ok(()) => {
            journal.message = None;
            let mut note = None;
            for _ in 0..3 {
                if journal.set(&work, SwitchStep::Switched).is_ok() {
                    note = None;
                    break;
                }
                note = Some(
                    "The switch succeeded but the journal couldn't be updated; run mariadb status before changing anything else."
                        .to_string(),
                );
            }
            if let Some(msg) = note {
                journal.message = Some(msg);
                let _ = journal.save(&work);
            }
            SwitchOutcome::Switched
        }
        Err(e) => {
            let reason = if !matches!(e, MigrateError::Cancelled)
                && journal.step >= SwitchStep::NewInPlace
            {
                crate::failure_logs::append(
                    &e.to_string(),
                    &root,
                    &[crate::failure_logs::Server::MariaDb],
                )
            } else {
                crate::diagnostics::sanitize(&e.to_string())
            };
            journal.message = Some(reason.clone());
            let _ = journal.save(&work);
            // Before the swap nothing has changed but the stop; always undo that.
            if opts.auto_rollback || journal.step <= SwitchStep::OldMovedAside {
                match rollback_journal(&mut journal, &work, control.as_ref()) {
                    Ok(()) => SwitchOutcome::RolledBack { reason },
                    Err(rollback_error) => SwitchOutcome::NeedsRollback {
                        reason: format!("{reason}; then the rollback failed: {rollback_error}"),
                    },
                }
            } else {
                // Not rolled back on purpose: say whether the sites are down.
                SwitchOutcome::NeedsRollback {
                    reason: format!("{reason}. {}", server_state_phrase(control.as_ref())),
                }
            }
        }
    };
    Ok(SwitchReport {
        from_version: journal.from_version.clone(),
        to_version: journal.to_version.clone(),
        server: control.describe(),
        outcome,
        version_after,
        backup_dir: Some(backup_dir),
        regressions,
        journal,
    })
}

/// The new server's first start. "May have run" is on disk before the start
/// is asked for: whatever happens after it (a crash, a failed save, a start
/// that errors once the server is already up), recovery and finalization
/// treat the new copy as possibly holding writes.
fn first_start(journal: &mut SwitchJournal, work: &Path, control: &dyn DbControl) -> Result<()> {
    journal.new_server_ran = None;
    journal.save(work)?;
    control.start()?;
    journal.new_server_ran = Some(true);
    journal.set(work, SwitchStep::DbStarted)
}

/// Puts the previous MariaDB, with its original data, back, whatever step the
/// journal reached. The new folder is kept as `mysql-failed-<time>`. Never
/// cancellable: stopping between its renames is worse than finishing.
fn rollback_journal(
    journal: &mut SwitchJournal,
    work: &Path,
    control: &dyn DbControl,
) -> Result<()> {
    crate::jobs::uncancellable(|| {
        rollback_with(journal, work, control, &|mysql| {
            super::folder_version(mysql).map(|v| v.to_string())
        })
    })
    .map_err(|e| with_server_state(e, control))
}

/// A failed rollback says whether MariaDB is running now: the operator has
/// to know if the sites are down before doing anything by hand.
fn with_server_state(e: MigrateError, control: &dyn DbControl) -> MigrateError {
    MigrateError::GateBlocked(format!("{e}. {}", server_state_phrase(control)))
}

/// Whether MariaDB runs now, in words, for every outcome that leaves the
/// previous folder to be put back by hand.
fn server_state_phrase(control: &dyn DbControl) -> String {
    match control.running_state() {
        Ok(true) => "MariaDB is running".to_string(),
        Ok(false) => "MariaDB is stopped, so sites that use it are down".to_string(),
        Err(state) => format!("whether MariaDB is running can't be told ({state})"),
    }
}

/// The folder a rollback will run: the retained copy, or (when it's already
/// back, or the swap never happened) the live one. Checked before anything
/// is stopped, so a rollback that can't finish leaves the server running.
fn verify_rollback_source(
    journal: &SwitchJournal,
    version_of: &dyn Fn(&Path) -> Option<String>,
) -> Result<()> {
    // A finalize that crashed after setting the folder aside but before
    // archiving the journal: put it back under its own name first.
    component_swap::restore_set_aside(&journal.previous_dir)?;
    let source = if journal.previous_dir.exists() {
        journal.previous_dir.clone()
    } else {
        journal.xampp_root.join("mysql")
    };
    if !source.join("bin").join("mysqld.exe").is_file() || !source.join("data").is_dir() {
        return Err(MigrateError::GateBlocked(format!(
            "{} has no mysqld.exe or data folder, so there's nothing safe to roll back to; nothing was stopped. \
             Put the previous MariaDB back by hand from {}",
            source.display(),
            journal.previous_dir.display()
        )));
    }
    match version_of(&source) {
        None => {
            return Err(MigrateError::GateBlocked(format!(
                "the version of {}\\bin\\mysqld.exe couldn't be read (it may have timed out while antivirus scans it); nothing was stopped. \
                 Wait a minute, then run the rollback again",
                source.display()
            )));
        }
        Some(version) if version != journal.from_version => {
            return Err(MigrateError::GateBlocked(format!(
                "{} reports MariaDB {version}, not {}; nothing was stopped. Check it by hand",
                source.display(),
                journal.from_version
            )));
        }
        Some(_) => {}
    }
    Ok(())
}

/// `rollback_journal` with the version check passed in (tests can't run
/// mysqld). `version_of` takes a MariaDB folder (`<dir>\bin\mysqld.exe`).
fn rollback_with(
    journal: &mut SwitchJournal,
    work: &Path,
    control: &dyn DbControl,
    version_of: &dyn Fn(&Path) -> Option<String>,
) -> Result<()> {
    let root = journal.xampp_root.clone();
    let mysql = root.join("mysql");
    verify_rollback_source(journal, version_of)?;
    if journal.step == SwitchStep::Started {
        // Nothing but the incoming copy changed: MariaDB isn't stopped and
        // restarted for nothing. It's started only if a crash came between
        // the stop and its journal write.
        if journal.incoming_dir.exists() {
            let _ = std::fs::remove_dir_all(&journal.incoming_dir);
        }
        if !control.running_state()? {
            crate::jobs::report_progress("Rolling back: starting MariaDB");
            control.start().map_err(|e| {
                crate::failure_logs::append_error(e, &root, &[crate::failure_logs::Server::MariaDb])
            })?;
        }
        return journal.set(work, SwitchStep::RolledBack);
    }
    crate::jobs::report_progress("Rolling back: stopping MariaDB");
    // Not running is fine: it may have failed to start.
    let _ = control.stop();
    // The second rename may have completed before its journal write.
    if mysql.exists() && journal.previous_dir.exists() {
        // Includes journals from older builds: Windows may have auto-started
        // the new server after a reboot before our first-start checkpoint.
        journal.new_server_ran = None;
        journal.switched_at.get_or_insert(Utc::now());
        let failed = root.join(format!(
            "{FAILED_PREFIX}{}-{}",
            journal.to_version,
            Utc::now().format("%Y%m%d-%H%M%S")
        ));
        journal.failed_dir = Some(failed.clone());
        journal.save(work)?;
        component_swap::rename_with_retry(&mysql, &failed, RENAME_TIMEOUT)?;
    }
    if !mysql.exists() && journal.previous_dir.exists() {
        component_swap::rename_with_retry(&journal.previous_dir, &mysql, RENAME_TIMEOUT)
            .map_err(|e| MigrateError::Other(format!("{e}. Manual recovery: rename {} to {}, then start MariaDB; do not create an empty mysql folder", journal.previous_dir.display(), mysql.display())))?;
    }
    if journal.incoming_dir.exists() {
        let _ = std::fs::remove_dir_all(&journal.incoming_dir);
    }
    if !mysql.join("bin").join("mysqld.exe").is_file() || !mysql.join("data").is_dir() {
        return Err(MigrateError::GateBlocked(format!(
            "after rolling back, {} has no mysqld.exe or data folder; put the previous MariaDB back by hand from {}",
            mysql.display(),
            journal.previous_dir.display()
        )));
    }
    match version_of(&mysql) {
        None => {
            return Err(MigrateError::GateBlocked(format!(
                "the previous MariaDB folder is back in {}, but the version of its mysqld.exe couldn't be read (it may have timed out while antivirus scans it), so it wasn't started. \
                 Run the rollback again (Restore or Recover previous MariaDB in the app, or `xampp-toolbox mariadb rollback --approve --confirm-root {}` in the CLI) to check it and start it",
                mysql.display(),
                root.display()
            )));
        }
        Some(back) if back != journal.from_version => {
            return Err(MigrateError::GateBlocked(format!(
                "after rolling back, mysqld reports {back}, not {}; check {} by hand",
                journal.from_version,
                mysql.display()
            )));
        }
        Some(_) => {}
    }
    crate::jobs::report_progress("Rolling back: starting MariaDB");
    control.start().map_err(|e| {
        crate::failure_logs::append_error(e, &root, &[crate::failure_logs::Server::MariaDb])
    })?;
    journal.set(work, SwitchStep::RolledBack)
}

#[derive(Debug, Clone, Serialize)]
pub struct RollbackReport {
    pub journal: SwitchJournal,
    /// Writes after this were lost.
    pub switched_at: Option<DateTime<Utc>>,
    pub dump: Option<PathBuf>,
    /// The user databases only, rewritten so the old version can import
    /// them. `None` when there was no dump or no user database.
    pub dump_for_old_version: Option<PathBuf>,
    /// Why there's no dump, when there isn't one: a sentence to follow
    /// "No dump was made."
    pub no_dump_reason: Option<String>,
}

/// What a rollback does about the dump, decided before anything stops.
#[derive(Debug, PartialEq, Eq)]
enum DumpPlan {
    Dump,
    Skip(String),
}

fn rollback_dump_plan(
    dump_first: bool,
    journal: &SwitchJournal,
    running: bool,
) -> Result<DumpPlan> {
    // A retry after the first rollback rename cannot start the new server:
    // its data is already preserved in failed_dir. Keep that folder and
    // finish restoring the old server instead of demanding an impossible dump.
    if journal.failed_dir.as_ref().is_some_and(|p| p.is_dir())
        && (!journal.xampp_root.join("mysql").exists() || !journal.previous_dir.exists())
    {
        return Ok(DumpPlan::Skip("Rollback had already moved the new server aside; its database files are retained in the recorded failed folder. Preserve that folder to recover writes made since the switch".into()));
    }
    plan_dump(
        dump_first,
        journal.step,
        journal.new_server_may_have_run(),
        running,
    )
}

/// With `dump_first`, a dump is made whenever the new server may have taken
/// writes. If it may have but isn't running, the rollback is refused rather
/// than going ahead without the dump that was asked for: rolling back loses
/// those writes for good. A first start whose outcome was never recorded
/// counts as "may have".
fn plan_dump(
    dump_first: bool,
    step: SwitchStep,
    may_have_run: bool,
    new_server_running: bool,
) -> Result<DumpPlan> {
    if !dump_first {
        return Ok(DumpPlan::Skip(
            "You rolled back without one, so anything written to the new MariaDB since the switch isn't in the restored \
             server. It stays in the new server's folder (kept as mysql-failed-...) until you finalize; start a recovery \
             copy of that folder to export it".into(),
        ));
    }
    // Before the swap the server running is still the old one, on the
    // original data: there's nothing of the new one's to keep.
    if step < SwitchStep::NewInPlace {
        return Ok(DumpPlan::Skip(
            "It wasn't needed: the switch stopped before the new MariaDB was swapped in".into(),
        ));
    }
    match (may_have_run, new_server_running) {
        (_, true) => Ok(DumpPlan::Dump),
        (false, false) => Ok(DumpPlan::Skip(
            "It wasn't needed: the new MariaDB never started, so nothing was written to it".into(),
        )),
        (true, false) => Err(MigrateError::GateBlocked(
            "you asked for a dump of the new MariaDB before rolling back, but it isn't running, so no dump \
             can be made. Nothing was rolled back. Start MariaDB (the XAMPP Control Panel or `sc start`) and \
             try again, or roll back without the dump; anything written since the switch is then lost"
                .into(),
        )),
    }
}

/// `mariadb rollback`: put the previous MariaDB back after a switch (finished
/// or not). Also how an interrupted switch is recovered. With `dump_first`,
/// every database is dumped to `reports\` first (see `plan_dump`).
pub fn rollback(
    xampp_root: Option<&Path>,
    work_root: &Path,
    typed_root: &str,
    allow_production_writes: bool,
    dump_first: bool,
    root_password: Option<&str>,
) -> Result<RollbackReport> {
    let root = component_swap::recovery_root(xampp_root, work_root, Component::MariaDb)?;
    let work = std::path::absolute(work_root)?;
    with_rollback_journal(&root, &work, |mut journal| {
        let control = db_control(&root, typed_root, allow_production_writes, root_password)?;
        let (mut dump, mut dump_for_old_version, mut no_dump_reason) = (None, None, None);
        match rollback_dump_plan(dump_first, &journal, control.running_state()?)? {
            DumpPlan::Dump => {
                crate::jobs::report_progress(
                    "Dumping every database from the new MariaDB before rolling back",
                );
                let (full, old) = dump_all(&root, &work, &journal, root_password)?;
                dump = Some(full);
                dump_for_old_version = old;
            }
            DumpPlan::Skip(reason) => no_dump_reason = Some(reason),
        }
        rollback_journal(&mut journal, &work, control.as_ref())?;
        Ok(RollbackReport {
            switched_at: journal.switched_at,
            journal,
            dump,
            dump_for_old_version,
            no_dump_reason,
        })
    })
}

/// The journal and the service controller must both be resolved under the
/// same ownership as finalization, never from a pre-lock snapshot.
fn with_rollback_journal<T>(
    root: &Path,
    work: &Path,
    action: impl FnOnce(SwitchJournal) -> Result<T>,
) -> Result<T> {
    crate::safety_io::separate(root, work)?;
    let (_production, _work) = mariadb_update_locks(root, work)?;
    let journal = load_journal(work)?
        .filter(SwitchJournal::is_open)
        .ok_or_else(|| {
            MigrateError::GateBlocked("there's no MariaDB switch to roll back".into())
        })?;
    if crate::safety_io::normalized(&journal.xampp_root)? != crate::safety_io::normalized(root)? {
        return Err(MigrateError::GateBlocked(format!(
            "the MariaDB switch in progress is for {}, not {}",
            journal.xampp_root.display(),
            root.display()
        )));
    }
    action(journal)
}

/// The databases a dump for the old version carries: the user databases,
/// never `mysql`. The new version's system tables have other definitions,
/// and importing them into the old server would replace its own.
pub(crate) fn old_version_databases(listed: &str) -> Vec<String> {
    user_database_names(listed)
        .into_iter()
        .filter(|d| !d.eq_ignore_ascii_case("mysql"))
        .collect()
}

/// mysqldump from the install's `mysql\bin` into `file`, refusing a dump
/// that didn't finish.
fn dump_to(root: &Path, password: Option<&str>, selection: &[String], file: &Path) -> Result<()> {
    let mut command =
        crate::platform::command(root.join("mysql").join("bin").join("mysqldump.exe"));
    let _defaults = crate::production_endpoints::configure_client(&mut command, root, password)?;
    command
        .args([
            "--comments",
            "--single-transaction",
            "--routines",
            "--triggers",
            "--events",
            "--hex-blob",
            "--default-character-set=utf8mb4",
        ])
        .args(selection);
    // No time limit, as for normal backups: a large install's dump can take
    // longer than any fixed limit, and one that ran out would refuse the
    // rollback the same way every time (pass 30 L1). Nothing has been rolled
    // back yet, so Cancel still stops it, and the disk reserve still applies.
    crate::jobs::dump_command_into(
        &mut command,
        crate::recovery_output::Output::new(file)?,
        None,
    )
}

/// Stream SQL through the capacity-limited writer, keeping stderr drained and
/// cancellation/timeout active even when the server stops producing output.
#[cfg(test)]
fn dump_command(command: &mut std::process::Command, file: &Path, timeout: Duration) -> Result<()> {
    dump_command_into(command, crate::recovery_output::Output::new(file)?, timeout)
}

#[cfg(test)]
fn dump_command_into(
    command: &mut std::process::Command,
    output: crate::recovery_output::Output,
    timeout: Duration,
) -> Result<()> {
    crate::jobs::dump_command_into(command, output, Some(timeout))
}

/// Two dumps from the running new server, before rolling back:
/// - every database, `mysql` included, as the new version wrote it (the
///   complete record, users and grants too);
/// - the user databases only, rewritten for the old version (M0: without
///   the sandbox-mode first line, `uca1400` collations rewritten), which is
///   what to import into the restored server to keep later writes. `None`
///   when there's no user database. Best effort, said so in the report.
fn dump_all(
    root: &Path,
    work: &Path,
    journal: &SwitchJournal,
    password: Option<&str>,
) -> Result<(PathBuf, Option<PathBuf>)> {
    let failed = |e: MigrateError| {
        MigrateError::GateBlocked(format!(
            "the dump before rolling back failed, so nothing was rolled back: {e}"
        ))
    };
    let estimate = crate::disk::checked_dir_size(&root.join("mysql/data"))
        .map_err(MigrateError::from)
        .map_err(failed)?
        .saturating_mul(2);
    crate::recovery_output::capacity(crate::disk::free_space(work), estimate.saturating_mul(3))
        .map_err(failed)?;
    let dir = crate::recovery_output::directory(
        &work.join("reports"),
        &format!("mariadb-rollback-{}", Utc::now().format("%Y%m%d-%H%M%S")),
    )
    .map_err(failed)?;
    let failed = |e: MigrateError| {
        MigrateError::GateBlocked(format!(
        "the dump before rolling back failed, so nothing was rolled back: {e}; completed recovery dumps were kept in {}",
        dir.display()
    ))
    };
    let full = dir.join(format!("all-databases-mariadb-{}.sql", journal.to_version));
    dump_to(root, password, &["--all-databases".into()], &full).map_err(failed)?;

    let listed =
        sql(root, "mysql.exe", password, &["-N", "-e", "SHOW DATABASES"]).map_err(failed)?;
    let databases = old_version_databases(&listed);
    if databases.is_empty() {
        return Ok((full, None));
    }
    // mysqldump would read such a name as an option, not a database.
    if let Some(odd) = databases.iter().find(|d| d.starts_with('-')) {
        return Err(failed(MigrateError::GateBlocked(format!(
            "database name {odd:?} starts with '-'; dump it by hand"
        ))));
    }
    let user = dir.join(format!("user-databases-mariadb-{}.sql", journal.to_version));
    let mut selection = vec!["--databases".to_string()];
    selection.extend(databases);
    // Actual dump size can exceed the estimate; budget the remaining pair
    // again before writing either one. The writer also enforces a reserve.
    let remaining = std::fs::metadata(&full)
        .map_err(MigrateError::from)
        .map_err(failed)?
        .len()
        .max(estimate)
        .saturating_mul(2);
    crate::recovery_output::capacity(crate::disk::free_space(&dir), remaining).map_err(failed)?;
    dump_to(root, password, &selection, &user).map_err(failed)?;
    let old = dir.join(format!(
        "user-databases-for-mariadb-{}.sql",
        journal.from_version
    ));
    write_dump_for_old_version(&user, &old).map_err(failed)?;
    let _ = std::fs::remove_file(&user);
    Ok((full, Some(old)))
}

#[derive(Default)]
struct SqlCollationRewriter {
    quote: Option<u8>,
    block_comment: bool,
    executable_comment: bool,
    after_collate: bool,
}

impl SqlCollationRewriter {
    /// Only an unquoted identifier following COLLATE [=] is syntax we
    /// convert. State spans lines; all literal/comment/identifier bytes stay
    /// intact, including non-UTF-8 dump data and existing line endings.
    fn rewrite(&mut self, line: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(line.len());
        let mut i = 0;
        while i < line.len() {
            let byte = line[i];
            let next = line.get(i + 1).copied();
            if let Some(quote) = self.quote {
                out.push(byte);
                i += 1;
                if byte == b'\\' && quote != b'`' && i < line.len() {
                    out.push(line[i]);
                    i += 1;
                } else if byte == quote {
                    if next == Some(quote) {
                        out.push(quote);
                        i += 1;
                    } else {
                        self.quote = None;
                    }
                }
                continue;
            }
            if self.block_comment {
                out.push(byte);
                i += 1;
                if byte == b'*' && next == Some(b'/') {
                    out.push(b'/');
                    i += 1;
                    self.block_comment = false;
                }
                continue;
            }
            // mysqldump puts database defaults in MySQL/MariaDB executable
            // comments. Their bodies are SQL, unlike ordinary comments.
            if self.executable_comment && byte == b'*' && next == Some(b'/') {
                out.extend_from_slice(b"*/");
                i += 2;
                self.executable_comment = false;
                self.after_collate = false;
                continue;
            }
            if byte == b'#'
                || (byte == b'-'
                    && next == Some(b'-')
                    && line.get(i + 2).is_none_or(|b| b.is_ascii_whitespace()))
            {
                out.extend_from_slice(&line[i..]);
                break;
            }
            if byte == b'/' && next == Some(b'*') {
                out.extend_from_slice(b"/*");
                i += 2;
                if line.get(i) == Some(&b'!') {
                    out.push(b'!');
                    i += 1;
                    self.executable_comment = true;
                } else if line.get(i..i + 2) == Some(b"M!") {
                    out.extend_from_slice(b"M!");
                    i += 2;
                    self.executable_comment = true;
                } else {
                    self.block_comment = true;
                }
                continue;
            }
            if b"'\"`".contains(&byte) {
                self.quote = Some(byte);
                self.after_collate = false;
            } else if byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80 {
                let start = i;
                while i < line.len()
                    && (line[i].is_ascii_alphanumeric() || line[i] == b'_' || line[i] >= 0x80)
                {
                    i += 1;
                }
                let token = &line[start..i];
                let lower = token.to_ascii_lowercase();
                if self.after_collate
                    && lower.len() > b"utf8mb4_uca1400_".len()
                    && (lower.starts_with(b"utf8mb4_uca1400_")
                        || lower.starts_with(b"utf8mb3_uca1400_"))
                    && lower
                        .iter()
                        .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
                {
                    out.extend_from_slice(&token[..7]);
                    out.extend_from_slice(b"_unicode_520_ci");
                } else {
                    out.extend_from_slice(token);
                }
                self.after_collate = token.eq_ignore_ascii_case(b"collate");
                continue;
            } else if !byte.is_ascii_whitespace() && byte != b'=' {
                self.after_collate = false;
            }
            out.push(byte);
            i += 1;
        }
        out
    }
}

pub(crate) fn write_dump_for_old_version(from: &Path, to: &Path) -> Result<()> {
    crate::recovery_output::capacity(
        crate::disk::free_space(to.parent().unwrap_or(to)),
        std::fs::metadata(from)?.len().saturating_mul(2),
    )?;
    let mut reader = std::io::BufReader::new(std::fs::File::open(from)?);
    let mut writer = std::io::BufWriter::new(crate::recovery_output::Output::new(to)?);
    let mut lexer = SqlCollationRewriter::default();
    let mut line = Vec::new();
    let mut first = true;
    while reader.read_until(b'\n', &mut line)? != 0 {
        if first && line.starts_with(b"/*M!999999") {
            first = false;
            line.clear();
            continue;
        }
        first = false;
        writer.write_all(&lexer.rewrite(&line))?;
        line.clear();
    }
    writer.flush()?;
    writer
        .into_inner()
        .map_err(|e| MigrateError::Other(e.to_string()))?
        .finish()
}

#[derive(Debug, Clone, Serialize)]
pub struct FinalizeReport {
    pub deleted: Vec<PathBuf>,
    pub kept: Vec<PathBuf>,
    pub journal_archived_to: PathBuf,
    /// What the live check before deleting the old MariaDB confirmed, in the
    /// words the app shows. `None` when nothing was checked (kept, not
    /// deleted, or a rolled-back update).
    pub server_check: Option<String>,
}

/// Ends an update (switched or rolled back): archives the journal to
/// `reports\` and, with `delete_old`, deletes the previous MariaDB (after a
/// switch: this ends the rollback window) or the failed one (after a rollback).
/// `typed_path` and `allow_production_writes` are only needed with
/// `delete_old` (see `component_swap::authorize_retained_delete`).
///
/// After a rollback in which the new server ran, its folder may hold writes
/// the restored server doesn't have; deleting it then also needs
/// `discard_newer_writes`, the operator's statement that they reviewed or
/// exported what they need from it.
pub fn finalize(
    xampp_root: Option<&Path>,
    work_root: &Path,
    delete_old: bool,
    typed_path: Option<&str>,
    allow_production_writes: bool,
    discard_newer_writes: bool,
    root_password: Option<&str>,
) -> Result<FinalizeReport> {
    let delete = delete_old.then_some((typed_path, allow_production_writes));
    let check = LiveCheck {
        version: &|root| {
            sql(
                root,
                "mysql.exe",
                root_password,
                &["-N", "-e", "SELECT VERSION()"],
            )
        },
        tables: &|root| tables(root, root_password).map(|t| t.len()),
        password_given: root_password.is_some(),
    };
    finalize_checked(
        xampp_root,
        work_root,
        delete,
        discard_newer_writes,
        &|root| super::installed_version(root).map(|v| v.to_string()),
        Some(&check),
    )
}

type ProbeFn<'a> = dyn Fn(&Path) -> Result<String> + 'a;
type CountFn<'a> = dyn Fn(&Path) -> Result<usize> + 'a;

/// What finalize asks the live server before it deletes the rollback copy.
struct LiveCheck<'a> {
    version: &'a ProbeFn<'a>,
    /// Every table outside the system schemas, counted with the same query
    /// the switch used for its baseline.
    tables: &'a CountFn<'a>,
    /// The operator typed a root password, so "Access denied" means it was
    /// wrong, not that none was given.
    password_given: bool,
}

/// The live server answers a trivial query with the finished version and
/// still holds every table the old server held. Without the root password an
/// "Access denied" reply only proves something answers, and a MariaDB process
/// running from this install must exist too; that weaker result says so and
/// is the only case where the data goes unchecked.
fn probe_new_server(
    root: &Path,
    to_version: &str,
    baseline_tables: Option<usize>,
    check: &LiveCheck,
) -> Result<String> {
    match (check.version)(root) {
        Ok(v) if super::version_reported_matches_target(to_version, v.trim()) => {
            let version = v.trim();
            let now = (check.tables)(root).map_err(|e| {
                MigrateError::GateBlocked(format!(
                    "the running MariaDB reported version {version} but its tables couldn't be counted ({e}); the previous MariaDB was not deleted and rollback is still available"
                ))
            })?;
            match baseline_tables {
                Some(before) if now < before => Err(MigrateError::GateBlocked(format!(
                    "the running MariaDB holds {now} tables but the old one held {before} when it was stopped; the previous MariaDB was not deleted and rollback is still available. If you dropped tables on purpose since the switch, finalize without deleting the old folder and remove it by hand"
                ))),
                Some(before) => Ok(format!(
                    "The running MariaDB answered, reported version {version} and holds {now} tables (the old one held {before} when it was stopped)."
                )),
                None => Ok(format!(
                    "The running MariaDB answered, reported version {version} and holds {now} tables. This update's journal didn't record the old table count, so the count could not be compared."
                )),
            }
        }
        Ok(v) => Err(MigrateError::GateBlocked(format!(
            "the running MariaDB reports {} instead of {to_version}; the previous MariaDB was not deleted and rollback is still available",
            v.trim()
        ))),
        Err(e) if e.to_string().contains("Access denied") && check.password_given => {
            Err(MigrateError::GateBlocked(
                "MariaDB refused the root password you typed; the previous MariaDB was not deleted and rollback is still available. Check the password and finalize again, or finalize without deleting the old folder".into(),
            ))
        }
        // Access denied with no password given: the server answered, so also
        // require a database process running from the new install, which an
        // old or foreign server on the port would not be.
        Err(e) if e.to_string().contains("Access denied") => {
            match crate::services::database_processes_under(root) {
                Ok(pids) if !pids.is_empty() => Ok(
                    "A MariaDB running from this install answered on its port, but it needs the root password, so its version and your data were not checked."
                        .to_string(),
                ),
                _ => Err(MigrateError::GateBlocked(format!(
                    "something answered on the database port, but no MariaDB from {} is running; the previous MariaDB was not deleted and rollback is still available. Start the new MariaDB and finalize again",
                    root.display()
                ))),
            }
        }
        Err(e) => Err(MigrateError::GateBlocked(format!(
            "the new MariaDB {to_version} isn't running and answering ({e}); the previous MariaDB was not deleted and rollback is still available. Start MariaDB and finalize again"
        ))),
    }
}

/// Tests: the same finalization without the live-server probe.
#[cfg(test)]
fn finalize_with_version(
    xampp_root: Option<&Path>,
    work_root: &Path,
    delete: Option<(Option<&str>, bool)>,
    discard_newer_writes: bool,
    version_of: &dyn Fn(&Path) -> Option<String>,
) -> Result<FinalizeReport> {
    finalize_checked(
        xampp_root,
        work_root,
        delete,
        discard_newer_writes,
        version_of,
        None,
    )
}

/// `delete`: the typed folder and production-write authorization, when the
/// old folder is to be deleted.
fn finalize_checked(
    xampp_root: Option<&Path>,
    work_root: &Path,
    delete: Option<(Option<&str>, bool)>,
    discard_newer_writes: bool,
    version_of: &dyn Fn(&Path) -> Option<String>,
    probe: Option<&LiveCheck>,
) -> Result<FinalizeReport> {
    let root = std::path::absolute(crate::php_update::inventory::resolve_xampp_root(
        xampp_root,
    )?)?;
    let work = std::path::absolute(work_root)?;
    crate::safety_io::separate(&root, &work)?;
    let (_production, _work) = mariadb_update_locks(&root, &work)?;
    let delete_old = delete.is_some();
    if let Some((typed, allow)) = delete {
        component_swap::authorize_retained_delete(&root, typed, allow, "MariaDB")?;
    }
    let journal = load_journal(&work)?
        .ok_or_else(|| MigrateError::GateBlocked("there's no MariaDB update to finalize".into()))?;
    if crate::safety_io::normalized(&journal.xampp_root)? != crate::safety_io::normalized(&root)? {
        return Err(MigrateError::GateBlocked(
            "the MariaDB journal belongs to a different XAMPP installation; nothing was finalized"
                .into(),
        ));
    }
    if !matches!(journal.step, SwitchStep::Switched | SwitchStep::RolledBack) {
        return Err(MigrateError::GateBlocked(
            "the MariaDB switch didn't finish; roll it back (`mariadb rollback`) before finalizing"
                .into(),
        ));
    }
    let expected = if journal.step == SwitchStep::Switched {
        &journal.to_version
    } else {
        &journal.from_version
    };
    if version_of(&root).as_deref() != Some(expected.as_str()) {
        return Err(MigrateError::GateBlocked(format!("live MariaDB does not match the finished journal ({expected}); recover before finalizing")));
    }
    let server_check = match (delete_old, journal.step, probe) {
        (true, SwitchStep::Switched, Some(probe)) => Some(probe_new_server(
            &root,
            &journal.to_version,
            journal.baseline_table_count,
            probe,
        )?),
        _ => None,
    };
    let old = match journal.step {
        SwitchStep::Switched => Some(journal.previous_dir.clone()),
        _ => journal.failed_dir.clone(),
    };
    let mut deleted = Vec::new();
    let mut kept = Vec::new();
    let mut set_aside = None;
    if let Some(dir) = old.filter(|d| d.exists()) {
        let inside = dir.parent().is_some_and(|p| {
            crate::safety_io::normalized(p).ok() == crate::safety_io::normalized(&root).ok()
        });
        let name = dir
            .file_name()
            .map(|n| n.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let ours = name.starts_with(PREVIOUS_PREFIX) || name.starts_with(FAILED_PREFIX);
        if delete_old
            && inside
            && ours
            && journal.step == SwitchStep::RolledBack
            && journal.failed_copy_may_hold_newer_writes()
            && !discard_newer_writes
        {
            return Err(MigrateError::GateBlocked(format!(
                "the new MariaDB ran (or may have) before the rollback, so {} may hold writes made after {} that the restored \
                 server doesn't have. Export what you need from it first: start a recovery copy of that folder (GUI: Start a \
                 recovery copy of this folder; CLI: recovery-copy start --from \"{}\"), then \
                 finalize again confirming you're discarding them, or finalize without deleting it; nothing was deleted",
                dir.display(),
                journal.switched_at.map(|t| t.to_rfc3339()).unwrap_or_else(|| "the swap".into()),
                dir.display()
            )));
        }
        if delete_old && inside && ours {
            set_aside = Some(component_swap::set_aside_for_deletion(&dir)?);
            deleted.push(dir);
        } else {
            kept.push(dir);
        }
    }
    let reports = work.join("reports");
    let archived = reports.join(format!(
        "mariadb-update-journal-{}-{:016x}.json",
        Utc::now().format("%Y%m%d-%H%M%S%.9f"),
        rand::random::<u64>()
    ));
    component_swap::close_then_delete(set_aside, || {
        std::fs::create_dir_all(&reports)?;
        component_swap::rename_with_retry(
            &journal_path(&work),
            &archived,
            component_swap::JOURNAL_CLOSE_TIMEOUT,
        )
    })?;
    Ok(FinalizeReport {
        deleted,
        kept,
        journal_archived_to: archived,
        server_check,
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateStatus {
    pub xampp_root: PathBuf,
    pub installed_version: Option<String>,
    pub journal: Option<SwitchJournal>,
    pub previous_dirs: Vec<PathBuf>,
    pub ready_versions: Vec<String>,
    /// Days since the switch, for the reminder that rolling back loses writes
    /// (plan Q4).
    pub days_since_switch: Option<i64>,
    /// A rolled-back switch not finalized yet, so the app can offer to
    /// finalize it (deleting or keeping its failed copy).
    pub rolled_back: Option<SwitchJournal>,
    /// A tablespace repair that stopped part-way: MariaDB may be stopped and
    /// files may be out of the data folder until it's recovered.
    pub tablespace_repair: Option<super::tablespaces::RepairJournal>,
    pub error: Option<String>,
}

pub fn status(xampp_root: Option<&Path>, work_root: &Path) -> UpdateStatus {
    let root = match component_swap::recovery_root(xampp_root, work_root, Component::MariaDb)
        .or_else(|_| crate::php_update::inventory::resolve_xampp_root(xampp_root))
    {
        Ok(r) => std::path::absolute(&r).unwrap_or(r),
        Err(e) => {
            return UpdateStatus {
                xampp_root: PathBuf::new(),
                installed_version: None,
                journal: None,
                previous_dirs: Vec::new(),
                ready_versions: Vec::new(),
                days_since_switch: None,
                rolled_back: None,
                tablespace_repair: None,
                error: Some(e.to_string()),
            };
        }
    };
    let (journal, rolled_back, mut error) = match load_journal(work_root) {
        Ok(Some(journal)) if journal.is_open() => (Some(journal), None, None),
        Ok(closed) => (None, closed, None),
        Err(e) => (None, None, Some(e.to_string())),
    };
    let tablespace_repair = match super::tablespaces::open_repair(work_root) {
        Ok(open) => open,
        Err(e) => {
            error.get_or_insert(e.to_string());
            None
        }
    };
    // The switch's own check: prepared for this install, from the MariaDB and
    // my.ini it has now, with the prepared files unchanged. Newest first.
    let mut ready_versions: Vec<String> = super::release::load_pinned(work_root)
        .into_iter()
        .filter(|p| check_prepared_for_install(work_root, &root, &p.version).is_ok())
        .map(|p| p.version)
        .collect();
    ready_versions
        .sort_by_key(|v| std::cmp::Reverse(crate::component_version::ComponentVersion::parse(v)));
    UpdateStatus {
        installed_version: super::installed_version(&root).map(|v| v.to_string()),
        days_since_switch: journal
            .as_ref()
            .and_then(|j| j.switched_at)
            .map(|t| (Utc::now() - t).num_days()),
        previous_dirs: component_swap::previous_dirs(&root, PREVIOUS_PREFIX).unwrap_or_default(),
        rolled_back,
        tablespace_repair,
        error,
        journal,
        ready_versions,
        xampp_root: root,
    }
}

#[cfg(test)]
#[path = "switch_tests.rs"]
mod tests;
