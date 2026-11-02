//! Preparing a MariaDB update (plan §5.3–5.4, M3). The install's files are
//! only read; its database is read once, by its own `mariabackup`.
//!
//! 1. Build `mariadb-prepared\mariadb-<v>` from the pinned release (without
//!    debug symbols), carry over the install's own items, and make its
//!    `my.ini` acceptable to the new server (`ini.rs`).
//! 2. Rehearse on a copy of the real data: back the running server up with
//!    its own `mariabackup`, have the old server check every table on the
//!    copy (the baseline), then start the new server on it, run
//!    `mariadb-upgrade`, restart, and check the result: version, every table
//!    still there, no new table errors, a clean log, root and each WordPress
//!    site's database login.
//! 3. Record the result with a hash of every prepared file, the install's
//!    version and a hash of its `my.ini`, so the switch can refuse anything
//!    that changed since.
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::ini::{self, IniChange};
use super::{release, MariaDbVersion};
use crate::error::{MigrateError, Result};
use crate::file_inventory::FileInventory;
use crate::phpmyadmin_update::inventory::{Finding, Level};
use crate::production_endpoints::MysqlClientDefaults;

const PREPARED_DIR: &str = "mariadb-prepared";
const REHEARSAL_DIR: &str = "mariadb-rehearsal";
pub const DEFAULT_REHEARSAL_PORT: u16 = 3307;
const START_TIMEOUT: Duration = Duration::from_secs(300);
const STOP_TIMEOUT: Duration = Duration::from_secs(600);
/// MariaDB's own schemas, left out of the "every table is still there" check
/// (`sys` is added by the upgrade).
const SERVER_SCHEMAS: &[&str] = &["mysql", "performance_schema", "information_schema", "sys"];

pub struct PrepareOptions<'a> {
    pub xampp_root: Option<&'a Path>,
    pub work_root: &'a Path,
    /// A pinned version or line.
    pub version: &'a str,
    pub rehearsal_port: u16,
    /// Keep the rehearsal's copy of the data (it's a full copy of every database).
    pub keep_rehearsal: bool,
    /// The install's MariaDB root password, if it has one. Used for this run only.
    pub root_password: Option<&'a str>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Timings {
    pub backup_ms: u64,
    pub baseline_check_ms: u64,
    pub first_start_ms: u64,
    pub upgrade_ms: u64,
    pub restart_ms: u64,
    pub final_stop_ms: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Rehearsal {
    pub passed: bool,
    pub data_bytes: u64,
    pub server_version: Option<String>,
    pub schemas_checked: usize,
    pub tables_checked: usize,
    /// Tables the old server already reported as damaged on the copy.
    pub baseline_table_errors: Vec<String>,
    /// Tables with errors after the upgrade that the old server didn't report.
    pub new_table_errors: Vec<String>,
    pub missing_tables: Vec<String>,
    pub log_errors: Vec<String>,
    pub logins_checked: Vec<String>,
    pub login_failures: Vec<String>,
    pub timings: Timings,
    pub kept_copy: Option<PathBuf>,
}

#[derive(Serialize, Deserialize)]
pub struct PreparedMarker {
    pub version: String,
    pub from_version: String,
    pub install_root: PathBuf,
    pub prepared_dir: PathBuf,
    pub source_my_ini_sha256: String,
    pub inventory_file: PathBuf,
    pub ini_changes: Vec<IniChange>,
    pub carried_over: Vec<String>,
    pub rehearsal: Rehearsal,
    /// Estimated database downtime for the switch, from the rehearsal.
    pub estimated_downtime_seconds: u64,
    pub ready: bool,
    pub findings: Vec<Finding>,
    pub prepared_at: DateTime<Utc>,
}

pub fn prepared_dir(work_root: &Path, version: &str) -> PathBuf {
    work_root.join(PREPARED_DIR).join(format!("mariadb-{version}"))
}

pub fn marker_path(work_root: &Path, version: &str) -> PathBuf {
    work_root.join(PREPARED_DIR).join(format!("mariadb-{version}.json"))
}

/// Named explicitly: `with_extension` would treat a version's last number
/// as an extension (`mariadb-10.11.19` → `mariadb-10.11.inventory.json`).
pub fn inventory_path(work_root: &Path, version: &str) -> PathBuf {
    work_root.join(PREPARED_DIR).join(format!("mariadb-{version}.inventory.json"))
}

pub fn load_marker(work_root: &Path, version: &str) -> Option<PreparedMarker> {
    serde_json::from_slice(&std::fs::read(marker_path(work_root, version)).ok()?).ok()
}

pub fn prepare(options: &PrepareOptions) -> Result<PreparedMarker> {
    let root = crate::php_update::inventory::resolve_xampp_root(options.xampp_root)?;
    let root = std::path::absolute(&root)?;
    let work = std::path::absolute(options.work_root)?;
    crate::safety_io::separate(&root, &work)?;
    let _operation = crate::work_root_guard::assert_independent_work_root_access(&work, "prepare a MariaDB update")?;

    progress("Checking the current MariaDB");
    let check = super::inventory::check(Some(&root), &work)?;
    if !check.update_supported {
        let blockers: Vec<_> = check.findings.iter().filter(|f| matches!(f.level, Level::Blocker)).map(|f| f.message.as_str()).collect();
        return Err(MigrateError::GateBlocked(format!("the MariaDB check has blockers: {}", blockers.join(" "))));
    }
    let from = check
        .installed_version
        .as_deref()
        .and_then(MariaDbVersion::parse_release)
        .ok_or_else(|| MigrateError::GateBlocked("the installed MariaDB version couldn't be read".into()))?;
    let pin = release::find_pinned(&work, options.version).ok_or_else(|| {
        MigrateError::GateBlocked(format!("no pinned MariaDB release matches {}; pin one first", options.version))
    })?;
    let to = pin.mariadb_version().ok_or_else(|| MigrateError::Other(format!("unreadable pinned version {}", pin.version)))?;
    if to <= from || (to.major, to.minor) < (from.major, from.minor) {
        return Err(MigrateError::GateBlocked(format!(
            "MariaDB {to} isn't newer than the installed {from}; downgrades and moves to an older line aren't supported"
        )));
    }
    recover_rehearsal(&root, &work, &to.to_string())?;
    if options.rehearsal_port < 1024 || options.rehearsal_port == check.port.unwrap_or(3306) || !crate::ports::is_port_free(options.rehearsal_port) {
        return Err(MigrateError::GateBlocked(format!("rehearsal port {} isn't free; choose another with --rehearsal-port", options.rehearsal_port)));
    }

    progress(&format!("Extracting MariaDB {to}"));
    let staged = release::download_and_extract(&work, &pin)?;
    let mut findings = Vec::new();

    // 1. The prepared folder.
    let dest = prepared_dir(&work, &pin.version);
    let partial = work.join(PREPARED_DIR).join(format!("mariadb-{}.partial", pin.version));
    for dir in [&partial, &dest] {
        if dir.exists() {
            std::fs::remove_dir_all(dir)?;
        }
    }
    let _ = std::fs::remove_file(marker_path(&work, &pin.version));
    progress("Building the prepared MariaDB folder");
    copy_filtered(&staged, &partial, &|rel| !is_debug_symbols(rel))?;
    let mysql = root.join("mysql");
    let carried_over = carry_over(&mysql, &partial)?;
    let source_ini = mysql.join("bin").join("my.ini");
    let source_text = std::fs::read_to_string(&source_ini)?;
    let source_my_ini_sha256 = crate::hash::sha256_file(&source_ini)?;

    progress("Checking my.ini against the new server");
    let scratch = work.join(REHEARSAL_DIR).join("ini-check");
    if scratch.exists() {
        std::fs::remove_dir_all(&scratch)?;
    }
    let prepared_ini = ini::prepare(
        &source_text,
        &root,
        (&mysql.join("bin").join("mysqld.exe"), &mysql),
        (&partial.join("bin").join("mysqld.exe"), &partial),
        &pin.version,
        &scratch,
    )?;
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::write(partial.join("bin").join("my.ini"), &prepared_ini.text)?;
    std::fs::rename(&partial, &dest)?;
    let inventory = FileInventory::capture(&dest)?;
    let inventory_file = inventory_path(&work, &pin.version);
    inventory.save(&inventory_file)?;

    // 2. The rehearsal.
    let rehearsal = rehearse(&root, &work, &dest, &prepared_ini.text, options, &to.to_string(), &mut findings);
    let rehearsal = match rehearsal {
        Ok(r) => r,
        Err(e) => {
            findings.push(Finding { level: Level::Blocker, message: format!("The rehearsal didn't finish: {e}") });
            Rehearsal::default()
        }
    };
    if inventory.verify(&dest).is_err() {
        findings.push(Finding { level: Level::Blocker, message: "Files in the prepared folder changed during the rehearsal. Prepare again.".into() });
    }

    for change in &prepared_ini.changes {
        findings.push(Finding { level: Level::Info, message: format!("my.ini {}: {} ({})", match change.kind {
            ini::ChangeKind::Removed => "option commented out",
            ini::ChangeKind::Renamed => "option renamed",
            ini::ChangeKind::Pinned => "previous default kept",
        }, change.option, change.detail) });
    }
    if !carried_over.is_empty() {
        findings.push(Finding { level: Level::Info, message: format!("Carried over from the current MariaDB folder: {}.", carried_over.join(", ")) });
    }
    let t = &rehearsal.timings;
    // Stop, copy the data at a conservative 50 MB/s, start, upgrade, restart.
    let copy_seconds = rehearsal.data_bytes / (50 * 1024 * 1024);
    let estimated_downtime_seconds = (t.final_stop_ms + t.first_start_ms + t.upgrade_ms + t.restart_ms) / 1000 + copy_seconds + 5;
    let ready = rehearsal.passed && !findings.iter().any(|f| matches!(f.level, Level::Blocker));
    findings.push(Finding {
        level: Level::Info,
        message: if ready {
            format!("Ready to switch. The databases would be unavailable for about {estimated_downtime_seconds} seconds.")
        } else {
            "Not ready to switch: resolve the items marked Needs attention and prepare again.".into()
        },
    });
    let marker = PreparedMarker {
        version: pin.version.clone(),
        from_version: from.to_string(),
        install_root: root,
        prepared_dir: dest,
        source_my_ini_sha256,
        inventory_file,
        ini_changes: prepared_ini.changes,
        carried_over,
        rehearsal,
        estimated_downtime_seconds,
        ready,
        findings,
        prepared_at: Utc::now(),
    };
    crate::safety_io::atomic_write(&marker_path(&work, &pin.version), &serde_json::to_vec_pretty(&marker)?)?;
    Ok(marker)
}

fn progress(message: &str) {
    crate::jobs::report_progress(message);
}

fn is_debug_symbols(rel: &Path) -> bool {
    rel.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdb"))
}

/// Copies `from` to `to` (which must not exist), keeping files `keep` accepts.
/// Links and junctions are refused.
fn copy_filtered(from: &Path, to: &Path, keep: &dyn Fn(&Path) -> bool) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in walkdir::WalkDir::new(from).min_depth(1) {
        crate::jobs::check_cancelled()?;
        let entry = entry.map_err(|e| MigrateError::Other(e.to_string()))?;
        if entry.path_is_symlink() {
            return Err(MigrateError::GateBlocked(format!("{} is a link; refusing to copy it", entry.path().display())));
        }
        let rel = entry.path().strip_prefix(from).map_err(|e| MigrateError::Other(e.to_string()))?;
        if entry.file_type().is_dir() {
            std::fs::create_dir_all(to.join(rel))?;
        } else if keep(rel) {
            std::fs::copy(entry.path(), to.join(rel))?;
        }
    }
    Ok(())
}

/// Copies what's only in the install's `mysql` folder into the prepared one
/// (plan §3): never `data` (copied while stopped, at the switch), never the
/// old build's programs or its `lib`, `share` and `include`, and never over a
/// file from the release. Returns the top-level items copied.
fn carry_over(mysql: &Path, prepared: &Path) -> Result<Vec<String>> {
    let release_items = |rel: &Path| -> bool {
        let mut parts = rel.components().map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase());
        let top = parts.next().unwrap_or_default();
        if matches!(top.as_str(), "data" | "lib" | "share" | "include") {
            return true;
        }
        top == "bin"
            && rel.extension().is_some_and(|e| {
                ["exe", "dll", "pdb", "pl", "lib"].contains(&e.to_string_lossy().to_ascii_lowercase().as_str())
            })
    };
    let mut carried = BTreeSet::new();
    for entry in walkdir::WalkDir::new(mysql).min_depth(1) {
        crate::jobs::check_cancelled()?;
        let entry = entry.map_err(|e| MigrateError::Other(e.to_string()))?;
        let rel = entry.path().strip_prefix(mysql).map_err(|e| MigrateError::Other(e.to_string()))?;
        if release_items(rel) || entry.file_type().is_dir() {
            continue;
        }
        if entry.path_is_symlink() {
            return Err(MigrateError::GateBlocked(format!("{} is a link; refusing to carry it over", entry.path().display())));
        }
        let target = prepared.join(rel);
        if target.exists() {
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(entry.path(), &target)?;
        if let Some(top) = rel.components().next() {
            let top = top.as_os_str().to_string_lossy().into_owned();
            if !top.eq_ignore_ascii_case("bin") || rel.file_name().is_some_and(|n| !n.eq_ignore_ascii_case("my.ini")) {
                carried.insert(if rel.components().count() > 1 && !top.eq_ignore_ascii_case("bin") { format!("{top}\\") } else { rel.display().to_string() });
            }
        }
    }
    Ok(carried.into_iter().collect())
}

/// A server this module starts on the rehearsal copy and stops again.
struct RehearsalServer {
    child: crate::owned_process::StartupChild,
    process: crate::owned_process::OwnedProcess,
    bin: PathBuf,
    port: u16,
}

impl RehearsalServer {
    fn start(bin: &Path, ini: &Path, port: u16, log: &Path) -> Result<(Self, u64)> {
        let started = Instant::now();
        let mysqld = bin.join("mysqld.exe");
        let child = crate::platform::command(&mysqld)
            .arg(format!("--defaults-file={}", ini.display()))
            .current_dir(bin)
            .env_remove("MYSQL_PWD")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| MigrateError::ToolMissing(format!("{}: {e}", mysqld.display())))?;
        let child =
            crate::owned_process::StartupChild::new(child, ini.with_extension("process.json"));
        let process = crate::owned_process::OwnedProcess::capture(child.child.id(), &mysqld, ini)?;
        process.save(&ini.with_extension("process.json"))?;
        while crate::ports::is_port_free(port) {
            crate::jobs::check_cancelled()?;
            if !process.matches() {
                return Err(MigrateError::GateBlocked(format!(
                    "the server exited while starting: {}",
                    log_tail(log, 0)
                )));
            }
            if started.elapsed() > START_TIMEOUT {
                return Err(MigrateError::GateBlocked(format!(
                    "the server didn't open port {port} in time: {}",
                    log_tail(log, 0)
                )));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        if !process.owns_port(port) {
            return Err(MigrateError::GateBlocked(format!(
                "something else answered on port {port}"
            )));
        }
        Ok((
            Self {
                child,
                process,
                bin: bin.to_owned(),
                port,
            },
            started.elapsed().as_millis() as u64,
        ))
    }

    fn client(&self, exe: &str, creds: Option<&MysqlClientDefaults>) -> Command {
        client(&self.bin.join(exe), self.port, creds)
    }

    /// A clean shutdown: `innodb_fast_shutdown = 0` as the switch does, then
    /// `mysqladmin shutdown`. Forced only if the server doesn't go in time.
    fn stop(self, creds: Option<&MysqlClientDefaults>) -> Result<u64> {
        self.stop_with(creds, run)
    }

    fn stop_with(
        mut self,
        creds: Option<&MysqlClientDefaults>,
        mut run_client: impl FnMut(&mut Command) -> Result<String>,
    ) -> Result<u64> {
        let started = Instant::now();
        let result = (|| {
            run_client(
                self.client("mysql.exe", creds)
                    .args(["-e", "SET GLOBAL innodb_fast_shutdown = 0"]),
            )?;
            let mode = run_client(self.client("mysql.exe", creds).args([
                "-N",
                "-e",
                "SELECT @@innodb_fast_shutdown",
            ]))?;
            if mode.trim() != "0" {
                return Err(MigrateError::GateBlocked(
                "couldn't set innodb_fast_shutdown to 0 on the rehearsal server; the copy wasn't shut down".into(),
            ));
            }
            run_client(self.client("mysqladmin.exe", creds).arg("shutdown"))?;
            while self.process.matches() && started.elapsed() < STOP_TIMEOUT {
                std::thread::sleep(Duration::from_millis(200));
            }
            if self.process.matches() {
                return Err(MigrateError::GateBlocked(
                    "the rehearsal server didn't shut down cleanly and was stopped".into(),
                ));
            }
            Ok(started.elapsed().as_millis() as u64)
        })();
        // Even an early SQL/authentication failure must not abandon the owner.
        let cleanup = self.child.terminate();
        match (result, cleanup) {
            (Ok(ms), Ok(())) => Ok(ms),
            (Err(e), Ok(())) => Err(e),
            (result, Err(e)) => Err(MigrateError::Other(format!("{}; rehearsal cleanup could not be confirmed: {e}; its process record was retained, retry preparation before deleting its files",
                result.err().map(|e| e.to_string()).unwrap_or_else(|| "shutdown completed".into())))),
        }
    }
}

/// A crash may leave a tracked rehearsal. Reconcile before reusing its port,
/// binaries or data. Never send SQL to an endpoint based only on its port.
fn recover_rehearsal(root: &Path, work: &Path, version: &str) -> Result<()> {
    let dir = work.join(REHEARSAL_DIR).join(format!("mariadb-{version}"));
    for (name, bin) in [
        ("old", root.join("mysql/bin")),
        ("new", prepared_dir(work, version).join("bin")),
    ] {
        let ini = dir.join(format!("{name}.ini"));
        let tracking = ini.with_extension("process.json");
        let process: Option<crate::owned_process::OwnedProcess> =
            crate::safety_io::read_optional_json(&tracking)?;
        if let Some(process) = process {
            if process.executable != crate::safety_io::normalized(&bin.join("mysqld.exe"))?
                || process.config != crate::safety_io::normalized(&ini)?
            {
                return Err(MigrateError::GateBlocked(format!(
                    "rehearsal ownership record {} does not match; preserve its files",
                    tracking.display()
                )));
            }
            if process.matches_checked()? { process.stop()?; }
            let started = Instant::now();
            while process.matches_checked()? && started.elapsed() < Duration::from_secs(10) {
                std::thread::sleep(Duration::from_millis(50));
            }
            if process.matches_checked()? {
                return Err(MigrateError::GateBlocked(
                    "rehearsal process has not exited; data and tracking were retained".into(),
                ));
            }
            std::fs::remove_file(tracking)?;
        }
    }
    Ok(())
}

fn client(exe: &Path, port: u16, creds: Option<&MysqlClientDefaults>) -> Command {
    let mut command = crate::platform::command(exe);
    match creds {
        Some(c) => command.arg(format!("--defaults-extra-file={}", c.path().display().to_string().replace('\\', "/"))),
        None => command.arg("--no-defaults"),
    };
    command.args(["--protocol=tcp", "--host=127.0.0.1", &format!("--port={port}"), "--user=root"]).env_remove("MYSQL_PWD");
    command
}

/// Runs a client; stdout on success, a short error otherwise. Exit codes are
/// what count: 11.4+ clients warn on stderr for a passwordless root (M0).
pub(crate) fn run(command: &mut Command) -> Result<String> {
    let out = command.stdin(Stdio::null()).output().map_err(|e| MigrateError::ToolMissing(e.to_string()))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(MigrateError::Other(err.lines().filter(|l| !l.starts_with("WARNING: option --ssl")).collect::<Vec<_>>().join(" ").trim().to_owned()))
    }
}

/// Runs mariabackup. Its output is a long log, so a failure reports only its
/// error lines; the whole output goes to the diagnostic log.
fn run_mariabackup(command: &mut Command) -> Result<()> {
    let out = command.stdin(Stdio::null()).output().map_err(|e| MigrateError::ToolMissing(e.to_string()))?;
    if out.status.success() {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&out.stderr);
    crate::diagnostics::record("mariabackup_failed", "mariadb_prepare", &text);
    Err(MigrateError::Other(mariabackup_errors(&text)))
}

/// `[ERROR]` and `FATAL ERROR` lines without their prefixes, else the last few lines.
fn mariabackup_errors(text: &str) -> String {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let errors: Vec<&str> = lines
        .iter()
        .filter_map(|l| l.split_once("[ERROR] ").or_else(|| l.split_once("FATAL ERROR: ")).map(|(_, rest)| rest.trim()))
        .collect();
    if errors.is_empty() {
        lines[lines.len().saturating_sub(4)..].join(" | ")
    } else {
        errors.join(" | ")
    }
}

fn log_tail(log: &Path, from: u64) -> String {
    let text = std::fs::read(log).ok().map(|b| String::from_utf8_lossy(&b[(from as usize).min(b.len())..]).into_owned()).unwrap_or_default();
    let errors: Vec<&str> = text.lines().filter(|l| l.contains("[ERROR]")).collect();
    let lines = if errors.is_empty() { text.lines().collect::<Vec<_>>() } else { errors };
    lines[lines.len().saturating_sub(4)..].join(" | ")
}

/// Tables per schema on the copy, from its `.frm` files (tables and views).
fn table_files(data: &Path) -> BTreeMap<String, BTreeSet<String>> {
    let mut out = BTreeMap::new();
    for schema in std::fs::read_dir(data).into_iter().flatten().flatten() {
        let name = schema.file_name().to_string_lossy().into_owned();
        if !schema.path().is_dir() || name.starts_with('#') || SERVER_SCHEMAS.contains(&name.to_ascii_lowercase().as_str()) {
            continue;
        }
        let tables = std::fs::read_dir(schema.path())
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|f| {
                let p = f.path();
                p.extension().is_some_and(|e| e.eq_ignore_ascii_case("frm")).then(|| p.file_stem().unwrap().to_string_lossy().into_owned())
            })
            // Leftovers of interrupted ALTERs, not tables.
            .filter(|t: &String| !t.starts_with("#sql"))
            .collect();
        out.insert(name, tables);
    }
    out
}

/// `schema.table` names whose check didn't end in OK.
fn table_errors(check_output: &str) -> BTreeSet<String> {
    let mut errors = BTreeSet::new();
    let mut current: Option<&str> = None;
    for line in check_output.lines() {
        let trimmed = line.trim_end();
        let first = trimmed.split_whitespace().next().unwrap_or("");
        // Message lines under a table: `error    : ...`, `warning  : ...`, `note     : ...`.
        let message = trimmed.split_once(':').map(|(k, _)| k.trim().to_ascii_lowercase());
        if matches!(message.as_deref(), Some("error")) {
            if let Some(name) = current {
                errors.insert(name.to_owned());
            }
        } else if !matches!(message.as_deref(), Some("warning" | "note" | "status" | "info")) && first.contains('.') {
            // `schema.table   OK`, `schema.table   <problem>`, or the name on its
            // own line with messages below it.
            current = Some(first);
            let status = trimmed[first.len()..].trim();
            if !status.is_empty() && status != "OK" {
                errors.insert(first.to_owned());
            }
        }
    }
    errors
}

/// A server log line about one of `tables` (`schema.table`), as the server
/// writes file names (`.\shop\orders.MYI`) or quoted names (`` `shop`.`orders` ``).
pub(crate) fn names_any_table(line: &str, tables: &BTreeSet<String>) -> bool {
    let lower = line.to_ascii_lowercase().replace('/', "\\");
    tables.iter().filter_map(|t| t.split_once('.')).any(|(schema, table)| {
        let (s, t) = (schema.to_ascii_lowercase(), table.to_ascii_lowercase());
        lower.contains(&format!("\\{s}\\{t}.")) || lower.contains(&format!("`{s}`.`{t}`"))
    })
}

fn rehearse(root: &Path, work: &Path, prepared: &Path, prepared_ini: &str, options: &PrepareOptions, version: &str, findings: &mut Vec<Finding>) -> Result<Rehearsal> {
    let mut r = Rehearsal::default();
    let install_db = super::control::for_install(root)?;
    if !install_db.is_running() {
        return Err(MigrateError::GateBlocked(format!("MariaDB isn't running ({}); the rehearsal copies its data with mariabackup while it runs. Start it and prepare again.", install_db.describe())));
    }
    let dir = work.join(REHEARSAL_DIR).join(format!("mariadb-{version}"));
    recover_rehearsal(root, work, version)?;
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
    }
    let data = dir.join("data");
    let tmp = dir.join("tmp");
    std::fs::create_dir_all(&tmp)?;
    let creds = options.root_password.map(MysqlClientDefaults::write).transpose()?;
    let old_bin = root.join("mysql").join("bin");
    let port = options.rehearsal_port;
    let result = (|| -> Result<()> {
        // a. The copy, by the running server's own mariabackup.
        progress("Copying your databases with mariabackup (writes to MyISAM/Aria tables pause briefly)");
        let source_ini = root.join("mysql").join("bin").join("my.ini");
        // mariabackup reads one --defaults-file, so a password goes in a temp
        // copy of my.ini (removed on drop, never in the work folder).
        let with_password = options
            .root_password
            .map(|password| MysqlClientDefaults::write_group(&std::fs::read_to_string(&source_ini)?, "mariabackup", password))
            .transpose()?;
        let backup_ini = with_password.as_ref().map_or(source_ini.as_path(), |f| f.path());
        let started = Instant::now();
        let source_port = crate::production_endpoints::parse_mariadb_endpoint(root).port;
        let backup = run_mariabackup(crate::platform::command(old_bin.join("mariabackup.exe"))
            .arg(format!("--defaults-file={}", backup_ini.display()))
            .args(["--backup", &format!("--target-dir={}", data.display()), "--protocol=tcp", "--host=127.0.0.1", &format!("--port={source_port}"), "--user=root"]));
        drop(with_password);
        backup.map_err(|e| MigrateError::GateBlocked(format!("mariabackup couldn't copy the data: {e}")))?;
        progress("Preparing the copy");
        run(crate::platform::command(old_bin.join("mariabackup.exe")).args(["--prepare", &format!("--target-dir={}", data.display())]))
            .map_err(|e| MigrateError::GateBlocked(format!("mariabackup couldn't prepare the copy: {e}")))?;
        r.timings.backup_ms = started.elapsed().as_millis() as u64;
        r.data_bytes = crate::disk::dir_size(&data);
        let expected = table_files(&data);
        r.schemas_checked = expected.len();

        let source_text = std::fs::read_to_string(&source_ini)?;
        let log = data.join(ini::server_option(&source_text, "log_error").filter(|l| !l.is_empty() && !Path::new(l).is_absolute()).unwrap_or_else(|| "mysql_error.log".into()));

        // b. The baseline: the old server checks every table on the copy.
        progress("Checking every table with the current MariaDB (baseline)");
        let old_ini = dir.join("old.ini");
        std::fs::write(&old_ini, ini::retarget(&source_text, root, &ini::Target { mysql_dir: &root.join("mysql"), data_dir: &data, tmp_dir: &tmp, port })?)?;
        let started = Instant::now();
        let (old_server, _) = RehearsalServer::start(&old_bin, &old_ini, port, &log)?;
        let check = run(old_server.client("mysqlcheck.exe", creds.as_ref()).args(["--all-databases", "--check"]));
        old_server.stop(creds.as_ref())?;
        let baseline = table_errors(&check.map_err(|e| MigrateError::GateBlocked(format!("the current server couldn't check the copy's tables: {e}")))?);
        r.timings.baseline_check_ms = started.elapsed().as_millis() as u64;
        r.baseline_table_errors = baseline.iter().cloned().collect();

        // c. The new server on the copy, mariadb-upgrade, restart.
        progress(&format!("Starting MariaDB {version} on the copy"));
        let new_bin = prepared.join("bin");
        let new_ini = dir.join("new.ini");
        let new_ini_text = ini::pin_rehearsal_log_error(
            &ini::retarget(prepared_ini, root, &ini::Target { mysql_dir: prepared, data_dir: &data, tmp_dir: &tmp, port })?,
            &data,
        );
        std::fs::write(&new_ini, new_ini_text)?;
        let (server, ms) = RehearsalServer::start(&new_bin, &new_ini, port, &log)?;
        r.timings.first_start_ms = ms;
        progress("Running mariadb-upgrade on the copy");
        let started = Instant::now();
        let upgrade = run(&mut client(&new_bin.join("mariadb-upgrade.exe"), port, creds.as_ref()));
        r.timings.upgrade_ms = started.elapsed().as_millis() as u64;
        if let Err(e) = upgrade {
            let _ = server.stop(creds.as_ref());
            return Err(MigrateError::GateBlocked(format!("mariadb-upgrade failed on the copy: {e}")));
        }
        // The first start always logs errors about old system tables (M0), so
        // only the log after this restart is checked.
        progress("Restarting the upgraded copy");
        let started = Instant::now();
        server.stop(creds.as_ref())?;
        let log_from = std::fs::metadata(&log).map(|m| m.len()).unwrap_or(0);
        let (server, _) = RehearsalServer::start(&new_bin, &new_ini, port, &log)?;
        r.timings.restart_ms = started.elapsed().as_millis() as u64;

        // d. Checks.
        progress("Checking the upgraded copy");
        let outcome = (|| -> Result<()> {
            let version_now = run(server.client("mysql.exe", creds.as_ref()).args(["-N", "-e", "SELECT VERSION()"]))?;
            r.server_version = Some(version_now.trim().to_owned());
            if !super::version_reported_matches_target(version, &version_now) {
                r.log_errors.push(format!("the copy reports version {}", version_now.trim()));
            }
            let listed = run(server.client("mysql.exe", creds.as_ref()).args(["-N", "-e", "SELECT table_schema, table_name FROM information_schema.tables"]))?;
            let present: BTreeSet<(String, String)> = listed
                .lines()
                .filter_map(|l| l.split_once('\t'))
                .map(|(s, t)| (s.to_ascii_lowercase(), t.to_ascii_lowercase()))
                .collect();
            for (schema, tables) in &expected {
                for table in tables {
                    r.tables_checked += 1;
                    // .frm names encode special characters; plain names are compared exactly.
                    if !table.contains('@') && !present.contains(&(schema.to_ascii_lowercase(), table.to_ascii_lowercase())) {
                        r.missing_tables.push(format!("{schema}.{table}"));
                    }
                }
            }
            let check = run(server.client("mariadb-check.exe", creds.as_ref()).args(["--all-databases", "--check"]))?;
            for table in table_errors(&check) {
                if !baseline.contains(&table) {
                    r.new_table_errors.push(table);
                }
            }
            r.logins_checked.push("root".into());
            for (site, user, password, database) in wordpress_logins(root) {
                let login = MysqlClientDefaults::write(&password)?;
                let mut command = crate::platform::command(new_bin.join("mysql.exe"));
                command
                    .arg(format!("--defaults-extra-file={}", login.path().display().to_string().replace('\\', "/")))
                    .args(["--protocol=tcp", "--host=127.0.0.1", &format!("--port={port}"), &format!("--user={user}"), &format!("--database={database}"), "-N", "-e", "SELECT 1"]);
                match run(&mut command) {
                    Ok(_) => r.logins_checked.push(site),
                    Err(e) => r.login_failures.push(format!("{site} ({user}): {e}")),
                }
            }
            Ok(())
        })();
        let text = std::fs::read(&log).ok().map(|b| String::from_utf8_lossy(&b[(log_from as usize).min(b.len())..]).into_owned()).unwrap_or_default();
        // Checking a table the old server already reported as damaged logs
        // errors about it too; those are reported with the baseline instead.
        r.log_errors.extend(
            text.lines()
                .filter(|l| l.contains("[ERROR]") && !names_any_table(l, &baseline))
                .map(|l| l.trim().to_owned()),
        );
        r.timings.final_stop_ms = server.stop(creds.as_ref())?;
        outcome
    })();
    if let Err(e) = result {
        // A failed destructor may have retained an owner. Reconcile it first;
        // never partially delete a directory still in use by a server.
        if let Err(cleanup) = recover_rehearsal(root, work, version) {
            return Err(MigrateError::Other(format!("{e}; {cleanup}")));
        }
        let _ = std::fs::remove_dir_all(&dir);
        return Err(e);
    }

    for (items, level, what) in [
        (&r.missing_tables, Level::Blocker, "Tables missing after the upgrade"),
        (&r.new_table_errors, Level::Blocker, "Tables with errors after the upgrade that the current server doesn't report"),
        (&r.log_errors, Level::Blocker, "Errors in the upgraded server's log after its restart"),
        (&r.login_failures, Level::Blocker, "Database logins that failed on the upgraded copy"),
        (&r.baseline_table_errors, Level::Warning, "Tables the current server already reports as damaged (repair them before switching)"),
    ] {
        if !items.is_empty() {
            findings.push(Finding { level, message: format!("{what}: {}.", items.join(", ")) });
        }
    }
    r.passed = r.missing_tables.is_empty() && r.new_table_errors.is_empty() && r.log_errors.is_empty() && r.login_failures.is_empty();
    findings.push(Finding {
        level: Level::Info,
        message: format!(
            "Rehearsal on a copy of your data: {} {} databases, {} tables checked, logins checked for {}. The copy took {} s; the upgrade {} s.",
            if r.passed { "passed for" } else { "failed for" },
            r.schemas_checked,
            r.tables_checked,
            r.logins_checked.join(", "),
            r.timings.backup_ms / 1000,
            r.timings.upgrade_ms / 1000
        ),
    });
    if options.keep_rehearsal {
        r.kept_copy = Some(dir);
    } else {
        std::fs::remove_dir_all(&dir)?;
    }
    Ok(r)
}

/// (site folder, user, password, database) for each WordPress site whose
/// database is on this install's MariaDB.
pub(crate) fn wordpress_logins(root: &Path) -> Vec<(String, String, String, String)> {
    let htdocs = root.join("htdocs");
    let port = crate::production_endpoints::parse_mariadb_endpoint(root).port;
    crate::discover::scan_wordpress_sites(&htdocs)
        .into_iter()
        .filter_map(|site| {
            let text = std::fs::read_to_string(site.join("wp-config.php")).ok()?;
            let get = |name: &str| crate::wp_config::wp_define(&text, name).map(|m| m.value);
            let host = get("DB_HOST").unwrap_or_else(|| "localhost".into());
            let (host_name, host_port) = host.split_once(':').map(|(h, p)| (h.to_owned(), p.parse().ok())).unwrap_or((host.clone(), None));
            let local = matches!(host_name.to_ascii_lowercase().as_str(), "localhost" | "127.0.0.1" | "::1");
            if !local || host_port.is_some_and(|p: u16| p != port) {
                return None;
            }
            let folder = site.strip_prefix(&htdocs).unwrap_or(&site).display().to_string();
            Some((folder, get("DB_USER")?, get("DB_PASSWORD").unwrap_or_default(), get("DB_NAME")?))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rehearsal_child_helper() {
        if let Some(ready) = std::env::var_os("XAMPP_REHEARSAL_TEST_CHILD") {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            std::fs::write(ready, listener.local_addr().unwrap().port().to_string()).unwrap();
            std::thread::sleep(Duration::from_secs(30));
        }
    }

    #[test]
    fn rehearsal_sql_failures_and_early_returns_terminate_and_reap_the_child() {
        for fail in [0, 1, 2, 3, 4] {
            let dir = std::env::temp_dir().join(format!("rehearsal-lifetime-{:016x}", rand::random::<u64>()));
            std::fs::create_dir_all(&dir).unwrap();
            let exe = std::env::current_exe().unwrap();
            let ini = dir.join("new.ini");
            let tracking = ini.with_extension("process.json");
            std::fs::write(&ini, "fixture").unwrap();
            let ready = dir.join("ready");
            let child = Command::new(&exe)
                .args(["--exact", "mariadb_update::prepare::tests::rehearsal_child_helper", "--nocapture"])
                .env("XAMPP_REHEARSAL_TEST_CHILD", &ready)
                .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
            let child = crate::owned_process::StartupChild::new(child, tracking.clone());
            let process = crate::owned_process::OwnedProcess::capture(child.child.id(), &exe, &ini).unwrap();
            let observer = crate::owned_process::OwnedProcess::capture(child.child.id(), &exe, &ini).unwrap();
            process.save(&tracking).unwrap();
            for _ in 0..250 {
                if ready.exists() { break; }
                std::thread::sleep(Duration::from_millis(20));
            }
            let port: u16 = std::fs::read_to_string(&ready).unwrap().parse().unwrap();
            let server = RehearsalServer { child, process, bin: dir.clone(), port };
            if fail == 0 {
                drop(server); // Cancellation/error after startup, before explicit stop.
            } else {
                let mut calls = 0;
                let result = server.stop_with(None, |_| {
                    calls += 1;
                    if calls == fail { return Err(MigrateError::Other("injected SQL failure".into())); }
                    Ok(if calls == 2 && fail == 4 { "2" } else { "0" }.into())
                });
                assert!(result.is_err());
            }
            assert!(!observer.matches(), "failure {fail} left a live child");
            assert!(crate::ports::is_port_free(port));
            assert!(!tracking.exists());
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn check_output_errors_are_attributed_to_tables() {
        let out = "mysql.db                                           OK\n\
            shop.orders\n\
            error    : Table upgrade required. Please do \"REPAIR TABLE `orders`\" or dump/reload to fix it!\n\
            shop.customers                                     OK\n\
            legacy.broken                                      Table is marked as crashed\n\
            sys.sys_config                                     OK\n";
        let errors: Vec<_> = table_errors(out).into_iter().collect();
        assert_eq!(errors, ["legacy.broken", "shop.orders"]);
    }

    #[test]
    fn mariabackup_failures_report_only_their_error_lines() {
        // Verbatim (shortened) from a 10.4.11 run on 2026-10-31.
        let out = "[00] 2026-11-01 00:20:22 Connecting to MySQL server host: 127.0.0.1, user: root, password: set, port: 3306\n\
            [00] 2026-11-01 00:20:22 Using server version 10.4.11-MariaDB\n\
            2026-11-01  0:20:22 0 [Warning] InnoDB: Allocated tablespace ID 30 for 2020_recreateweb/wp_commentmeta, old maximum was 0\n\
            2026-11-01  0:20:22 0 [ERROR] InnoDB: Attempted to open a previously opened tablespace. Previous tablespace a11ybytes2017/bytes_options at filepath: .\\a11ybytes2017\\bytes_options.ibd uses space ID: 475. Cannot open filepath: .\\amm\\assessments.ibd which uses the same space ID.\n\
            [00] FATAL ERROR: 2026-11-01 00:20:22 Failed to not validate first page of the file amm/assessments, error 42\n";
        assert_eq!(
            mariabackup_errors(out),
            "InnoDB: Attempted to open a previously opened tablespace. Previous tablespace a11ybytes2017/bytes_options at filepath: .\\a11ybytes2017\\bytes_options.ibd uses space ID: 475. Cannot open filepath: .\\amm\\assessments.ibd which uses the same space ID. | 2026-11-01 00:20:22 Failed to not validate first page of the file amm/assessments, error 42"
        );
        assert_eq!(mariabackup_errors("a\nb\n\nc\nd\ne\n"), "b | c | d | e");
    }

    #[test]
    fn log_lines_about_already_damaged_tables_are_recognised() {
        let baseline: BTreeSet<String> = ["app3.t2".to_owned()].into();
        // Verbatim from the M3 test-instance run.
        assert!(names_any_table(r"2026-10-31 23:38:18 5 [ERROR] mysqld.exe: Index for table '.\app3\t2.MYI' is corrupt; try to repair it", &baseline));
        assert!(names_any_table("[ERROR] Table `app3`.`t2` is marked as crashed", &baseline));
        assert!(!names_any_table(r"[ERROR] mysqld.exe: Index for table '.\app3\t20.MYI' is corrupt", &baseline));
        assert!(!names_any_table("[ERROR] InnoDB: something else", &baseline));
    }

    #[test]
    fn carry_over_keeps_user_items_and_never_old_programs_or_data() {
        let base = std::env::temp_dir().join(format!("xampp-mariadb-carry-{:016x}", rand::random::<u64>()));
        let old = base.join("old");
        let new = base.join("new");
        for (path, body) in [
            ("bin/mysqld.exe", "old"), ("bin/libold.dll", "old"), ("bin/mysqlhotcopy.pl", "old"), ("bin/my.ini", "ini"),
            ("data/ibdata1", "data"), ("lib/plugin/x.dll", "old"), ("share/english/errmsg.sys", "old"),
            ("backup/mysql/user.frm", "t"), ("data-staging-backup/x", "s"), ("resetroot.bat", "b"), ("README.md", "old readme"),
        ] {
            std::fs::create_dir_all(old.join(path).parent().unwrap()).unwrap();
            std::fs::write(old.join(path), body).unwrap();
        }
        for path in ["bin/mysqld.exe", "README.md"] {
            std::fs::create_dir_all(new.join(path).parent().unwrap()).unwrap();
            std::fs::write(new.join(path), "new").unwrap();
        }
        let carried = carry_over(&old, &new).unwrap();
        assert_eq!(carried, ["backup\\", "data-staging-backup\\", "resetroot.bat"]);
        assert_eq!(std::fs::read_to_string(new.join("bin/mysqld.exe")).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(new.join("README.md")).unwrap(), "new", "never over a release file");
        assert!(new.join("bin/my.ini").is_file(), "my.ini is carried (then rewritten)");
        for absent in ["data", "lib", "share", "bin/libold.dll", "bin/mysqlhotcopy.pl"] {
            assert!(!new.join(absent).exists(), "{absent}");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn table_files_skip_server_schemas() {
        let base = std::env::temp_dir().join(format!("xampp-mariadb-frm-{:016x}", rand::random::<u64>()));
        for path in ["shop/orders.frm", "shop/#sql-1a2b_3.frm", "shop/orders.ibd", "shop/db.opt", "mysql/user.frm", "#innodb_temp/x", "legacy/c.frm"] {
            std::fs::create_dir_all(base.join(path).parent().unwrap()).unwrap();
            std::fs::write(base.join(path), "").unwrap();
        }
        let tables = table_files(&base);
        assert_eq!(tables.keys().collect::<Vec<_>>(), ["legacy", "shop"]);
        assert_eq!(tables["shop"].iter().collect::<Vec<_>>(), ["orders"]);
        let _ = std::fs::remove_dir_all(&base);
    }
}
