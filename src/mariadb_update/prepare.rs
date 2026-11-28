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
pub(crate) const REHEARSAL_SAFETY_VERSION: u32 = 1;
const START_TIMEOUT: Duration = Duration::from_secs(300);
const STOP_TIMEOUT: Duration = Duration::from_secs(600);
const PREPARE_SPACE_MARGIN: u64 = 1 << 30;
const MAX_REHEARSAL_LOG_BYTES: u64 = 16 << 20;
/// MariaDB's own schemas, left out of the "every table is still there" check
/// (`sys` is added by the upgrade).
const SERVER_SCHEMAS: &[&str] = &["mysql", "performance_schema", "information_schema", "sys"];

#[derive(Clone, Copy)]
pub struct PrepareOptions<'a> {
    pub xampp_root: Option<&'a Path>,
    pub work_root: &'a Path,
    /// A pinned version or line.
    pub version: &'a str,
    /// `None`: [`DEFAULT_REHEARSAL_PORT`], or the next free port when this
    /// install's MariaDB itself uses that one (see [`choose_rehearsal_port`]).
    pub rehearsal_port: Option<u16>,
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
    /// `[ERROR]` lines the current server already writes (on start, or while
    /// checking the tables), as `log_error_key`s: the same error from the
    /// upgraded server says nothing about the upgrade.
    #[serde(default)]
    pub baseline_log_errors: Vec<String>,
    pub logins_checked: Vec<String>,
    /// Logins that worked on the current server and fail after the upgrade.
    pub login_failures: Vec<String>,
    /// Logins that already fail on the current server, so they weren't
    /// checked after the upgrade.
    #[serde(default)]
    pub baseline_login_failures: Vec<String>,
    pub timings: Timings,
    pub kept_copy: Option<PathBuf>,
}

#[derive(Serialize, Deserialize)]
pub struct PreparedMarker {
    /// Older preparations did not isolate all output paths or require log evidence.
    #[serde(default)]
    pub rehearsal_safety_version: u32,
    pub version: String,
    pub from_version: String,
    pub install_root: PathBuf,
    pub prepared_dir: PathBuf,
    pub source_my_ini_sha256: String,
    pub inventory_file: PathBuf,
    pub ini_changes: Vec<IniChange>,
    pub carried_over: Vec<String>,
    #[serde(default)]
    pub carried_source_hashes: Option<std::collections::BTreeMap<PathBuf, String>>,
    pub rehearsal: Rehearsal,
    /// Estimated database downtime for the switch, from the rehearsal.
    pub estimated_downtime_seconds: u64,
    pub ready: bool,
    pub findings: Vec<Finding>,
    pub prepared_at: DateTime<Utc>,
}

pub fn prepared_dir(work_root: &Path, version: &str) -> PathBuf {
    work_root
        .join(PREPARED_DIR)
        .join(format!("mariadb-{version}"))
}

pub fn marker_path(work_root: &Path, version: &str) -> PathBuf {
    work_root
        .join(PREPARED_DIR)
        .join(format!("mariadb-{version}.json"))
}

/// Named explicitly: `with_extension` would treat a version's last number
/// as an extension (`mariadb-10.11.19` → `mariadb-10.11.inventory.json`).
pub fn inventory_path(work_root: &Path, version: &str) -> PathBuf {
    work_root
        .join(PREPARED_DIR)
        .join(format!("mariadb-{version}.inventory.json"))
}

pub fn load_marker(work_root: &Path, version: &str) -> Option<PreparedMarker> {
    serde_json::from_slice(&std::fs::read(marker_path(work_root, version)).ok()?).ok()
}

pub fn prepare(options: &PrepareOptions) -> Result<PreparedMarker> {
    let root = crate::php_update::inventory::resolve_xampp_root(options.xampp_root)?;
    let root = std::path::absolute(&root)?;
    let work = std::path::absolute(options.work_root)?;
    crate::safety_io::separate(&root, &work)?;
    crate::safety_io::require_supported_paths(&root, &work)?;
    let _operation = crate::work_root_guard::assert_independent_work_root_access(
        &work,
        "prepare a MariaDB update",
    )?;

    progress("Checking the current MariaDB");
    let check = super::inventory::check(Some(&root), &work)?;
    if !check.update_supported {
        let blockers: Vec<_> = check
            .findings
            .iter()
            .filter(|f| matches!(f.level, Level::Blocker))
            .map(|f| f.message.as_str())
            .collect();
        return Err(MigrateError::GateBlocked(format!(
            "the MariaDB check has blockers: {}",
            blockers.join(" ")
        )));
    }
    let from = check
        .installed_version
        .as_deref()
        .and_then(MariaDbVersion::parse_release)
        .ok_or_else(|| {
            MigrateError::GateBlocked("the installed MariaDB version couldn't be read".into())
        })?;
    let pin = release::find_pinned(&work, options.version).ok_or_else(|| {
        MigrateError::GateBlocked(format!(
            "no pinned MariaDB release matches {}; pin one first",
            options.version
        ))
    })?;
    let to = pin
        .mariadb_version()
        .ok_or_else(|| MigrateError::Other(format!("unreadable pinned version {}", pin.version)))?;
    if to <= from || (to.major, to.minor) < (from.major, from.minor) {
        return Err(MigrateError::GateBlocked(format!(
            "MariaDB {to} isn't newer than the installed {from}; downgrades and moves to an older line aren't supported"
        )));
    }
    recover_rehearsal(&root, &work, &to.to_string())?;
    let production_port = check.port.unwrap_or(3306);
    let rehearsal_port = options.rehearsal_port.unwrap_or_else(|| {
        choose_rehearsal_port(production_port, &|port| {
            crate::ports::is_port_free(port) && crate::ports::port_holder(port).is_none()
        })
    });
    let resolved = PrepareOptions {
        rehearsal_port: Some(rehearsal_port),
        ..*options
    };
    let options = &resolved;
    if let Some(reason) = rehearsal_port_problem(rehearsal_port, production_port, true) {
        return Err(MigrateError::GateBlocked(reason));
    }
    if let Some(holder) = crate::ports::port_holder(rehearsal_port) {
        return Err(MigrateError::GateBlocked(format!(
            "{}. Choose another rehearsal port; nothing was copied.",
            crate::ports::port_in_use_message(rehearsal_port, &holder)
        )));
    }

    if let Some(reason) = rehearsal_port_problem(
        rehearsal_port,
        production_port,
        crate::ports::is_port_free(rehearsal_port),
    ) {
        return Err(MigrateError::GateBlocked(reason));
    }

    require_prepare_space(&root, &work, pin.zip_size_bytes.unwrap_or(0))?;

    progress(&format!("Extracting MariaDB {to}"));
    let staged = release::download_and_extract(&work, &pin)?;
    require_prepare_space(&root, &work, crate::disk::checked_dir_size(&staged)?)?;
    let mut findings = Vec::new();

    // 1. The prepared folder.
    let dest = prepared_dir(&work, &pin.version);
    let partial = work
        .join(PREPARED_DIR)
        .join(format!("mariadb-{}.partial", pin.version));
    for dir in [&partial, &dest] {
        if dir.exists() {
            std::fs::remove_dir_all(dir)?;
        }
    }
    let _ = std::fs::remove_file(marker_path(&work, &pin.version));
    progress("Building the prepared MariaDB folder");
    copy_filtered(&staged, &partial, &|rel| !is_debug_symbols(rel))?;
    let mysql = root.join("mysql");
    let (carried_over, carried_source_hashes) = carry_over(&mysql, &partial)?;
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
    let rehearsal = rehearse(
        &root,
        &work,
        &dest,
        &prepared_ini.text,
        options,
        &to.to_string(),
        &mut findings,
    );
    let rehearsal = match rehearsal {
        Ok(r) => r,
        Err(e) => {
            findings.push(Finding {
                level: Level::Blocker,
                message: format!("The rehearsal didn't finish: {e}"),
            });
            Rehearsal::default()
        }
    };
    if inventory.verify(&dest).is_err() {
        findings.push(Finding {
            level: Level::Blocker,
            message: "Files in the prepared folder changed during the rehearsal. Prepare again."
                .into(),
        });
    }

    for change in &prepared_ini.changes {
        findings.push(Finding {
            level: Level::Info,
            message: format!(
                "my.ini {}: {} ({})",
                match change.kind {
                    ini::ChangeKind::Removed => "option commented out",
                    ini::ChangeKind::Renamed => "option renamed",
                    ini::ChangeKind::Pinned => "previous default kept",
                    ini::ChangeKind::Deprecated => "deprecated option kept",
                },
                change.option,
                change.detail
            ),
        });
    }
    if !carried_over.is_empty() {
        findings.push(Finding {
            level: Level::Info,
            message: format!(
                "Carried over from the current MariaDB folder: {}.",
                carried_over.join(", ")
            ),
        });
    }
    let t = &rehearsal.timings;
    // Stop, copy the data at a conservative 50 MB/s, start, upgrade, restart.
    let copy_seconds = rehearsal.data_bytes / (50 * 1024 * 1024);
    let estimated_downtime_seconds =
        (t.final_stop_ms + t.first_start_ms + t.upgrade_ms + t.restart_ms) / 1000
            + copy_seconds
            + 5;
    let ready = rehearsal.passed && !findings.iter().any(|f| matches!(f.level, Level::Blocker));
    findings.push(Finding {
        level: Level::Info,
        message: if ready {
            format!(
                "Ready to switch. The databases would be unavailable for about {estimated_downtime_seconds} seconds. \
                 mariadb-upgrade took {} s on the copy, so the switch gives it up to {} minutes before rolling back.",
                t.upgrade_ms / 1000,
                live_upgrade_timeout(t.upgrade_ms).as_secs().div_ceil(60)
            )
        } else {
            "Not ready to switch: resolve the items marked Needs attention and prepare again.".into()
        },
    });
    let marker = PreparedMarker {
        rehearsal_safety_version: REHEARSAL_SAFETY_VERSION,
        version: pin.version.clone(),
        from_version: from.to_string(),
        install_root: root,
        prepared_dir: dest,
        source_my_ini_sha256,
        inventory_file,
        ini_changes: prepared_ini.changes,
        carried_over,
        carried_source_hashes: Some(carried_source_hashes),
        rehearsal,
        estimated_downtime_seconds,
        ready,
        findings,
        prepared_at: Utc::now(),
    };
    crate::safety_io::atomic_write(
        &marker_path(&work, &pin.version),
        &serde_json::to_vec_pretty(&marker)?,
    )?;
    Ok(marker)
}

fn progress(message: &str) {
    crate::jobs::report_progress(message);
}

fn require_prepare_space(root: &Path, work: &Path, extra: u64) -> Result<()> {
    let data = crate::disk::checked_dir_size(&root.join("mysql/data"))?;
    let all = crate::disk::checked_dir_size(&root.join("mysql"))?;
    let needed = data
        .saturating_add(data / 10)
        .saturating_add(all.saturating_sub(data))
        .saturating_add(extra)
        .saturating_add(PREPARE_SPACE_MARGIN);
    crate::disk::require_free_space(
        work,
        needed,
        "MariaDB preparation and its full rehearsal data copy",
    )
}

fn is_debug_symbols(rel: &Path) -> bool {
    rel.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("pdb"))
}

/// Copies `from` to `to` (which must not exist), keeping files `keep` accepts.
/// Links and junctions are refused.
fn copy_filtered(from: &Path, to: &Path, keep: &dyn Fn(&Path) -> bool) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in walkdir::WalkDir::new(from).min_depth(1) {
        crate::jobs::check_cancelled()?;
        let entry = entry.map_err(|e| MigrateError::Other(e.to_string()))?;
        if entry.path_is_symlink() {
            return Err(MigrateError::GateBlocked(format!(
                "{} is a link; refusing to copy it",
                entry.path().display()
            )));
        }
        let rel = entry
            .path()
            .strip_prefix(from)
            .map_err(|e| MigrateError::Other(e.to_string()))?;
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
fn carry_over(
    mysql: &Path,
    prepared: &Path,
) -> Result<(Vec<String>, std::collections::BTreeMap<PathBuf, String>)> {
    let release_items = |rel: &Path| -> bool {
        let mut parts = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase());
        let top = parts.next().unwrap_or_default();
        if matches!(top.as_str(), "data" | "lib" | "share" | "include") {
            return true;
        }
        top == "bin"
            && rel.extension().is_some_and(|e| {
                ["exe", "dll", "pdb", "pl", "lib"]
                    .contains(&e.to_string_lossy().to_ascii_lowercase().as_str())
            })
    };
    let mut carried = BTreeSet::new();
    let mut hashes = std::collections::BTreeMap::new();
    for entry in walkdir::WalkDir::new(mysql).min_depth(1) {
        crate::jobs::check_cancelled()?;
        let entry = entry.map_err(|e| MigrateError::Other(e.to_string()))?;
        let rel = entry
            .path()
            .strip_prefix(mysql)
            .map_err(|e| MigrateError::Other(e.to_string()))?;
        if release_items(rel) || entry.file_type().is_dir() {
            continue;
        }
        if entry.path_is_symlink() {
            return Err(MigrateError::GateBlocked(format!(
                "{} is a link; refusing to carry it over",
                entry.path().display()
            )));
        }
        let target = prepared.join(rel);
        if target.exists() {
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(entry.path(), &target)?;
        hashes.insert(rel.to_owned(), crate::hash::sha256_file(&target)?);
        if let Some(top) = rel.components().next() {
            let top = top.as_os_str().to_string_lossy().into_owned();
            if !top.eq_ignore_ascii_case("bin")
                || rel
                    .file_name()
                    .is_some_and(|n| !n.eq_ignore_ascii_case("my.ini"))
            {
                carried.insert(
                    if rel.components().count() > 1 && !top.eq_ignore_ascii_case("bin") {
                        format!("{top}\\")
                    } else {
                        rel.display().to_string()
                    },
                );
            }
        }
    }
    Ok((carried.into_iter().collect(), hashes))
}

/// A server this module starts on the rehearsal copy and stops again.
struct RehearsalServer {
    child: crate::owned_process::StartupChild,
    process: crate::owned_process::OwnedProcess,
    bin: PathBuf,
    port: u16,
}

impl RehearsalServer {
    fn start(bin: &Path, ini: &Path, port: u16, _log: &Path) -> Result<(Self, u64)> {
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
        // Ends with the app even if it crashes: an orphaned rehearsal server
        // would hold its port and, for the old one, run production's program.
        crate::owned_process::end_with_this_process(&child.child).map_err(|e| {
            MigrateError::GateBlocked(format!(
                "the rehearsal server couldn't be tied to this app ({e}); it was stopped"
            ))
        })?;
        let process = crate::owned_process::OwnedProcess::capture(child.child.id(), &mysqld, ini)?;
        process.save(&ini.with_extension("process.json"))?;
        while crate::ports::is_port_free(port) {
            crate::jobs::check_cancelled()?;
            if !process.matches() {
                return Err(MigrateError::GateBlocked(
                    "the server exited while starting".into(),
                ));
            }
            if started.elapsed() > START_TIMEOUT {
                return Err(MigrateError::GateBlocked(format!(
                    "the server didn't open port {port} in time"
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

/// The rehearsal port when none was given: 3307, unless this install's own
/// MariaDB uses it (a common setup when another MySQL holds 3306). Then the
/// first free port from 3308 that isn't production's, or 3308 if none is
/// free, so the usual "port in use" refusal names it.
pub fn choose_rehearsal_port(production_port: u16, is_free: &dyn Fn(u16) -> bool) -> u16 {
    if production_port != DEFAULT_REHEARSAL_PORT {
        return DEFAULT_REHEARSAL_PORT;
    }
    (DEFAULT_REHEARSAL_PORT + 1..=DEFAULT_REHEARSAL_PORT + 92)
        .find(|p| *p != production_port && is_free(*p))
        .unwrap_or(DEFAULT_REHEARSAL_PORT + 1)
}

/// A crash may leave a tracked rehearsal. Reconcile before reusing its port,
/// binaries or data. Never send SQL to an endpoint based only on its port.
/// The rehearsal needs a free loopback port of its own (the app uses 3307,
/// or the next free one when this install's MariaDB uses 3307; the CLI can
/// choose another). Refused before anything is copied, saying what usually
/// holds it.
fn rehearsal_port_problem(port: u16, production_port: u16, free: bool) -> Option<String> {
    if port < 1024 {
        return Some(format!(
            "rehearsal port {port} is below 1024; choose another with --rehearsal-port"
        ));
    }
    if port == production_port {
        return Some(format!(
            "this install's MariaDB uses port {port}, so the rehearsal can't use it; prepare with another free \
             rehearsal port (from the command line, --rehearsal-port). Nothing was copied"
        ));
    }
    (!free).then(|| {
        format!(
            "port {port} is in use, so the rehearsal server can't start. It's often the app's own isolated test \
             MariaDB (stop it on the staging page) or a MySQL/MariaDB that isn't this XAMPP's; stop that one, or \
             from the command line prepare with --rehearsal-port and another free port. Nothing was copied"
        )
    })
}

/// Stops rehearsal servers left by any earlier preparation (a crash before
/// they were stopped), by their recorded identity, for every version
/// prepared in this work folder. Before anything stops production: an old
/// rehearsal runs production's own `mysqld.exe`, so process checks that
/// allow that program would miss it. A record that doesn't match, or a
/// server that won't exit, refuses.
pub(crate) fn stop_leftover_rehearsals(root: &Path, work: &Path) -> Result<()> {
    let dir = work.join(REHEARSAL_DIR);
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(version) = name
            .strip_prefix("mariadb-")
            .filter(|_| entry.file_type().is_ok_and(|t| t.is_dir()))
        {
            recover_rehearsal(root, work, version)?;
        }
    }
    Ok(())
}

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
            if process.matches_checked()? {
                process.stop()?;
            }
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
        Some(c) => command.arg(format!(
            "--defaults-extra-file={}",
            c.path().display().to_string().replace('\\', "/")
        )),
        None => command.arg("--no-defaults"),
    };
    command
        .args([
            "--protocol=tcp",
            "--host=127.0.0.1",
            &format!("--port={port}"),
            "--user=root",
        ])
        .env_remove("MYSQL_PWD");
    command
}

/// Runs a client; stdout on success, a short error otherwise. Exit codes are
/// what count: 11.4+ clients warn on stderr for a passwordless root (M0).
pub(crate) fn run(command: &mut Command) -> Result<String> {
    run_with_timeout(command, CLIENT_TIMEOUT)
}

/// Wall-clock limit for the short clients (SELECT, SET, SHUTDOWN, mysqladmin).
pub(crate) const CLIENT_TIMEOUT: Duration = Duration::from_secs(120);
/// The least time mariadb-upgrade gets on the live server after the switch.
pub(crate) const UPGRADE_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// The limit for mariadb-upgrade on the live server: at least
/// [`UPGRADE_TIMEOUT`], and three times what the rehearsal on a full copy of
/// the same data took. A fixed limit would kill a large install's upgrade
/// part-way and roll back on every attempt, though the rehearsal had shown
/// how long it needs (pass 30 M3).
pub(crate) fn live_upgrade_timeout(rehearsal_upgrade_ms: u64) -> Duration {
    UPGRADE_TIMEOUT.max(Duration::from_millis(
        rehearsal_upgrade_ms.saturating_mul(3),
    ))
}

/// [`run`] with an explicit deadline: the child is killed when it passes and
/// the call fails, so a hung client can't freeze an uncancellable step.
/// Output is drained on threads so a chatty client can't block on a full pipe.
pub(crate) fn run_with_timeout(command: &mut Command, limit: Duration) -> Result<String> {
    run_with_timeout_bytes(command, limit, None)
        .map(|out| String::from_utf8_lossy(&out).into_owned())
}

/// [`run`] for a client whose reply holds names (databases, tables) that are
/// compared or used again: asked for UTF-8 with `--default-character-set`,
/// and decoded strictly, so a reply in another character set is an error
/// that says so rather than a name with `\u{FFFD}` in it.
pub(crate) fn run_utf8(command: &mut Command) -> Result<String> {
    let bytes = run_with_timeout_bytes(command, CLIENT_TIMEOUT, None)?;
    decode_utf8_reply(bytes)
}

/// [`run_utf8`] with `script` (UTF-8) on the client's standard input. Windows
/// hands a console program's arguments over in the ANSI code page, so a SQL
/// statement naming an accented database or table must not travel in `-e`.
pub(crate) fn run_utf8_stdin(command: &mut Command, script: &str) -> Result<String> {
    let bytes = run_with_timeout_bytes(command, CLIENT_TIMEOUT, Some(script.as_bytes()))?;
    decode_utf8_reply(bytes)
}

pub(crate) fn decode_utf8_reply(bytes: Vec<u8>) -> Result<String> {
    String::from_utf8(bytes).map_err(|e| {
        MigrateError::Other(format!(
            "the MariaDB client's reply isn't valid UTF-8 (first bad byte at offset {}), so the \
             database or table names in it can't be read reliably",
            e.utf8_error().valid_up_to()
        ))
    })
}

fn run_with_timeout_bytes(
    command: &mut Command,
    limit: Duration,
    input: Option<&[u8]>,
) -> Result<Vec<u8>> {
    let mut child = command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| MigrateError::ToolMissing(e.to_string()))?;
    if let (Some(bytes), Some(mut stdin)) = (input, child.stdin.take()) {
        use std::io::Write;
        let bytes = bytes.to_vec();
        // Written from its own thread so a full output pipe can't deadlock it;
        // dropping the handle at the end closes stdin and ends the script.
        std::thread::spawn(move || {
            let _ = stdin.write_all(&bytes);
        });
    }
    let stdout = crate::platform::drain_pipe(child.stdout.take());
    let stderr = crate::platform::drain_pipe(child.stderr.take());
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if started.elapsed() >= limit => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(MigrateError::Other(format!(
                    "the database tool did not finish within {} seconds and was stopped",
                    limit.as_secs()
                )));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(MigrateError::from(e));
            }
        }
    };
    let (stdout, stderr) = (
        crate::platform::collect_pipe(stdout),
        crate::platform::collect_pipe(stderr),
    );
    outcome_bytes(status?, stdout, &stderr)
}

fn outcome(status: std::process::ExitStatus, stdout: &[u8], stderr: &[u8]) -> Result<String> {
    outcome_bytes(status, stdout.to_vec(), stderr)
        .map(|out| String::from_utf8_lossy(&out).into_owned())
}

fn outcome_bytes(
    status: std::process::ExitStatus,
    stdout: Vec<u8>,
    stderr: &[u8],
) -> Result<Vec<u8>> {
    if status.success() {
        Ok(stdout)
    } else {
        let err = String::from_utf8_lossy(stderr);
        Err(MigrateError::Other(
            err.lines()
                .filter(|l| !l.starts_with("WARNING: option --ssl"))
                .collect::<Vec<_>>()
                .join(" ")
                .trim()
                .to_owned(),
        ))
    }
}

/// [`run`] for the rehearsal's tools on the disposable copy (mariabackup
/// --prepare, mysqlcheck, mariadb-upgrade, mariadb-check), which can run for
/// a long time on a large database: Cancel ends the tool (PREP F14). Only
/// for the copy; tools acting on production use [`run`].
pub(crate) fn run_cancellable(command: &mut Command) -> Result<String> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| MigrateError::ToolMissing(e.to_string()))?;
    let drain = |pipe: Option<Box<dyn std::io::Read + Send>>| {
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
            .map(|p| Box::new(p) as Box<dyn std::io::Read + Send>),
    );
    let stderr = drain(
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn std::io::Read + Send>),
    );
    let status = crate::jobs::wait_cancellable(&mut child);
    let (stdout, stderr) = (
        stdout.join().unwrap_or_default(),
        stderr.join().unwrap_or_default(),
    );
    outcome(status?, &stdout, &stderr)
}

/// Bounds on the backup lock taken on live production. Before locking,
/// mariabackup waits at most this long for running queries to finish, and
/// gives up instead of locking behind one: a lock queued behind a long
/// query would make every write wait, so the sites would stall. Queries are
/// never killed. The copy is retried later, in a quieter moment.
const LIVE_BACKUP_LOCK_LIMITS: [&str; 2] = ["--ftwrl-wait-timeout=60", "--ftwrl-wait-threshold=10"];

/// Runs mariabackup. Its output is a long log, so a failure reports only its
/// error lines; the whole output goes to the diagnostic log.
/// Cancellable: a backup of live production can be stopped from the app.
fn run_mariabackup(command: &mut Command) -> Result<()> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| MigrateError::ToolMissing(e.to_string()))?;
    let mut stderr = child.stderr.take();
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(pipe) = stderr.as_mut() {
            let _ = std::io::Read::read_to_end(pipe, &mut bytes);
        }
        bytes
    });
    let status = crate::jobs::wait_cancellable(&mut child)?;
    let stderr = reader.join().unwrap_or_default();
    if status.success() {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&stderr);
    crate::diagnostics::record("mariabackup_failed", "mariadb_prepare", &text);
    Err(MigrateError::Other(mariabackup_errors(&text)))
}

/// `[ERROR]` and `FATAL ERROR` lines without their prefixes, else the last few lines.
fn mariabackup_errors(text: &str) -> String {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let errors: Vec<&str> = lines
        .iter()
        .filter_map(|l| {
            l.split_once("[ERROR] ")
                .or_else(|| l.split_once("FATAL ERROR: "))
                .map(|(_, rest)| rest.trim())
        })
        .collect();
    if errors.is_empty() {
        lines[lines.len().saturating_sub(4)..].join(" | ")
    } else {
        errors.join(" | ")
    }
}

/// SQL identifiers from the old server, not MariaDB's encoded filenames.
fn table_inventory(listed: &str) -> Result<BTreeMap<String, BTreeSet<String>>> {
    let mut out = BTreeMap::new();
    for line in listed.lines().filter(|l| !l.trim().is_empty()) {
        let (schema, table) = line
            .split_once('\t')
            .filter(|(s, t)| !s.is_empty() && !t.is_empty())
            .ok_or_else(|| {
                MigrateError::GateBlocked(
                    "the rehearsal server returned an unreadable table inventory".into(),
                )
            })?;
        if SERVER_SCHEMAS.contains(&schema.to_ascii_lowercase().as_str()) {
            continue;
        }
        out.entry(schema.to_owned())
            .or_insert_with(BTreeSet::new)
            .insert(table.to_owned());
    }
    Ok(out)
}

fn log_checkpoint(log: &Path) -> Result<u64> {
    match std::fs::metadata(log) {
        Ok(metadata) => Ok(metadata.len()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(e) => Err(e.into()),
    }
}

/// The named server log must exist and contain new output for this start.
/// Refuse an unreadable/truncated log instead of calling it clean.
fn read_log_from(log: &Path, from: u64) -> Result<String> {
    use std::io::{Read, Seek};
    let mut file = std::fs::File::open(log).map_err(|e| {
        MigrateError::GateBlocked(format!(
            "couldn't read the rehearsal error log {} ({e}); log verification did not run",
            log.display()
        ))
    })?;
    if file.metadata()?.len() <= from {
        return Err(MigrateError::GateBlocked("the rehearsal error log was truncated or contains no new server output; log verification did not run".into()));
    }
    file.seek(std::io::SeekFrom::Start(from))?;
    let mut bytes = Vec::new();
    file.take(MAX_REHEARSAL_LOG_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_REHEARSAL_LOG_BYTES {
        return Err(MigrateError::GateBlocked("the rehearsal error log exceeded the verification limit; inspect it before preparing again".into()));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// An `[ERROR]` line without what changes between runs: the timestamp and
/// thread, numbers, and the data folder's own path.
pub(crate) fn log_error_key(line: &str, data_dir: &Path) -> Option<String> {
    let (_, message) = line.split_once("[ERROR]")?;
    let mut text = message.trim().to_ascii_lowercase().replace('\\', "/");
    let data = data_dir
        .display()
        .to_string()
        .to_ascii_lowercase()
        .replace('\\', "/");
    if !data.is_empty() {
        text = text.replace(&data, "<data>");
    }
    let mut out = String::with_capacity(text.len());
    let mut in_number = false;
    for c in text.chars() {
        if c.is_ascii_digit() {
            if !in_number {
                out.push('#');
            }
            in_number = true;
        } else {
            in_number = false;
            out.push(c);
        }
    }
    Some(out)
}

fn log_error_keys(text: &str, data_dir: &Path) -> Vec<String> {
    let mut keys: Vec<String> = text
        .lines()
        .filter_map(|l| log_error_key(l, data_dir))
        .collect();
    keys.sort();
    keys.dedup();
    keys
}

/// `[ERROR]` lines in `text` that are new: not about a table the baseline
/// found damaged, and not an error the current server also logs.
pub(crate) fn new_log_errors(
    text: &str,
    damaged: &BTreeSet<String>,
    baseline_keys: &[String],
    data_dir: &Path,
) -> Vec<String> {
    text.lines()
        .filter(|l| l.contains("[ERROR]") && !names_any_table(l, damaged))
        .filter(|l| log_error_key(l, data_dir).is_none_or(|k| !baseline_keys.contains(&k)))
        .map(|l| l.trim().to_owned())
        .collect()
}

/// `schema.table` names whose check didn't end in OK.
fn table_errors(check_output: &str) -> BTreeSet<String> {
    let mut errors = BTreeSet::new();
    let mut current: Option<&str> = None;
    for line in check_output.lines() {
        let trimmed = line.trim_end();
        let first = trimmed.split_whitespace().next().unwrap_or("");
        // Message lines under a table: `error    : ...`, `warning  : ...`, `note     : ...`.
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
    tables
        .iter()
        .filter_map(|t| t.split_once('.'))
        .any(|(schema, table)| {
            let (s, t) = (schema.to_ascii_lowercase(), table.to_ascii_lowercase());
            // `.\shop\orders.MYI`, `Table '.\shop\orders' is marked as crashed`,
            // or `` `shop`.`orders` ``.
            lower.contains(&format!("\\{s}\\{t}."))
                || lower.contains(&format!("\\{s}\\{t}'"))
                || lower.contains(&format!("`{s}`.`{t}`"))
        })
}

fn rehearse(
    root: &Path,
    work: &Path,
    prepared: &Path,
    prepared_ini: &str,
    options: &PrepareOptions,
    version: &str,
    findings: &mut Vec<Finding>,
) -> Result<Rehearsal> {
    if let Some(secret) = options.root_password {
        crate::diagnostics::register_secrets(&[secret.to_owned()]);
    }
    let mut r = Rehearsal::default();
    let install_db = super::control::for_install(root)?;
    if !install_db.running_state()? {
        return Err(MigrateError::GateBlocked(format!("MariaDB isn't running ({}); the rehearsal copies its data with mariabackup while it runs. Start it and prepare again.", install_db.describe())));
    }
    let dir = work.join(REHEARSAL_DIR).join(format!("mariadb-{version}"));
    recover_rehearsal(root, work, version)?;
    require_prepare_space(root, work, 0)?;
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
    }
    let data = dir.join("data");
    let tmp = dir.join("tmp");
    // mariabackup copies every database here, and a failed rehearsal keeps it.
    crate::safety_io::create_private_dir(&dir, "the rehearsal's copy folder")?;
    std::fs::create_dir_all(&tmp)?;
    let creds = options
        .root_password
        .map(MysqlClientDefaults::write)
        .transpose()?;
    let old_bin = root.join("mysql").join("bin");
    let port = options.rehearsal_port.unwrap_or(DEFAULT_REHEARSAL_PORT);
    let result = (|| -> Result<()> {
        // a. The copy, by the running server's own mariabackup.
        progress("Copying your databases with mariabackup (writes to MyISAM/Aria tables pause briefly; it gives up rather than wait behind a long query)");
        let source_ini = root.join("mysql").join("bin").join("my.ini");
        // mariabackup reads one --defaults-file, so a password goes in a temp
        // copy of my.ini (removed on drop, never in the work folder).
        let with_password = options
            .root_password
            .map(|password| {
                MysqlClientDefaults::write_group(
                    &std::fs::read_to_string(&source_ini)?,
                    "mariabackup",
                    password,
                )
            })
            .transpose()?;
        let backup_ini = with_password
            .as_ref()
            .map_or(source_ini.as_path(), |f| f.path());
        let started = Instant::now();
        let source_port = crate::production_endpoints::parse_mariadb_endpoint(root).port;
        let backup = run_mariabackup(
            crate::platform::command(old_bin.join("mariabackup.exe"))
                .arg(format!("--defaults-file={}", backup_ini.display()))
                .args([
                    "--backup",
                    &format!("--target-dir={}", data.display()),
                    "--protocol=tcp",
                    "--host=127.0.0.1",
                    &format!("--port={source_port}"),
                    "--user=root",
                ])
                .args(LIVE_BACKUP_LOCK_LIMITS),
        );
        drop(with_password);
        backup.map_err(|e| {
            MigrateError::GateBlocked(format!("mariabackup couldn't copy the data: {e}"))
        })?;
        progress("Preparing the copy");
        run_cancellable(
            crate::platform::command(old_bin.join("mariabackup.exe"))
                .args(["--prepare", &format!("--target-dir={}", data.display())]),
        )
        .map_err(|e| {
            MigrateError::GateBlocked(format!("mariabackup couldn't prepare the copy: {e}"))
        })?;
        r.timings.backup_ms = started.elapsed().as_millis() as u64;
        r.data_bytes = crate::disk::dir_size(&data);
        let source_text = std::fs::read_to_string(&source_ini)?;
        let log = data.join("mysql_error.log");

        // b. The baseline: the old server checks every table on the copy.
        progress("Checking every table with the current MariaDB (baseline)");
        let old_ini = dir.join("old.ini");
        std::fs::write(
            &old_ini,
            ini::retarget(
                &source_text,
                root,
                &ini::Target {
                    mysql_dir: &root.join("mysql"),
                    data_dir: &data,
                    tmp_dir: &tmp,
                    port,
                },
            )?,
        )?;
        let started = Instant::now();
        let old_log_from = log_checkpoint(&log)?;
        let (old_server, _) = RehearsalServer::start(&old_bin, &old_ini, port, &log)?;
        let expected = table_inventory(&run_cancellable(
            old_server.client("mysql.exe", creds.as_ref()).args([
                "-N",
                "-e",
                "SELECT table_schema, table_name FROM information_schema.tables",
            ]),
        )?)?;
        r.schemas_checked = expected.len();
        let check = run_cancellable(
            old_server
                .client("mysqlcheck.exe", creds.as_ref())
                .args(["--all-databases", "--check"]),
        );
        // Which site logins work before the upgrade; only those must work after.
        let (logins, unreadable) = site_logins(root);
        let (working_logins, mut already_failing) = baseline_logins(logins, |login| {
            try_site_login(&old_bin.join("mysql.exe"), port, login)
        });
        already_failing.extend(unreadable);
        r.baseline_login_failures = already_failing;
        old_server.stop(creds.as_ref())?;
        r.baseline_log_errors = log_error_keys(&read_log_from(&log, old_log_from)?, &data);
        let baseline = table_errors(&check.map_err(|e| {
            MigrateError::GateBlocked(format!(
                "the current server couldn't check the copy's tables: {e}"
            ))
        })?);
        r.timings.baseline_check_ms = started.elapsed().as_millis() as u64;
        r.baseline_table_errors = baseline.iter().cloned().collect();

        // c. The new server on the copy, mariadb-upgrade, restart.
        progress(&format!("Starting MariaDB {version} on the copy"));
        let new_bin = prepared.join("bin");
        let new_ini = dir.join("new.ini");
        let new_ini_text = ini::pin_rehearsal_log_error(
            &ini::retarget(
                prepared_ini,
                root,
                &ini::Target {
                    mysql_dir: prepared,
                    data_dir: &data,
                    tmp_dir: &tmp,
                    port,
                },
            )?,
            &data,
        );
        std::fs::write(&new_ini, new_ini_text)?;
        let (server, ms) = RehearsalServer::start(&new_bin, &new_ini, port, &log)?;
        r.timings.first_start_ms = ms;
        progress("Running mariadb-upgrade on the copy");
        let started = Instant::now();
        let upgrade = run_cancellable(&mut client(
            &new_bin.join("mariadb-upgrade.exe"),
            port,
            creds.as_ref(),
        ));
        r.timings.upgrade_ms = started.elapsed().as_millis() as u64;
        if let Err(e) = upgrade {
            let _ = server.stop(creds.as_ref());
            return Err(MigrateError::GateBlocked(format!(
                "mariadb-upgrade failed on the copy: {e}"
            )));
        }
        // The first start always logs errors about old system tables (M0), so
        // only the log after this restart is checked.
        progress("Restarting the upgraded copy");
        let started = Instant::now();
        server.stop(creds.as_ref())?;
        let log_from = log_checkpoint(&log)?;
        let (server, _) = RehearsalServer::start(&new_bin, &new_ini, port, &log)?;
        r.timings.restart_ms = started.elapsed().as_millis() as u64;

        // d. Checks.
        progress("Checking the upgraded copy");
        let outcome = (|| -> Result<()> {
            let version_now = run_cancellable(server.client("mysql.exe", creds.as_ref()).args([
                "-N",
                "-e",
                "SELECT VERSION()",
            ]))?;
            r.server_version = Some(version_now.trim().to_owned());
            if !super::version_reported_matches_target(version, &version_now) {
                r.log_errors
                    .push(format!("the copy reports version {}", version_now.trim()));
            }
            let listed = run_cancellable(server.client("mysql.exe", creds.as_ref()).args([
                "-N",
                "-e",
                "SELECT table_schema, table_name FROM information_schema.tables",
            ]))?;
            let present: BTreeSet<(String, String)> = table_inventory(&listed)?
                .into_iter()
                .flat_map(|(schema, tables)| {
                    tables
                        .into_iter()
                        .map(move |t| (schema.to_ascii_lowercase(), t.to_ascii_lowercase()))
                })
                .collect();
            for (schema, tables) in &expected {
                for table in tables {
                    r.tables_checked += 1;
                    if !present.contains(&(schema.to_ascii_lowercase(), table.to_ascii_lowercase()))
                    {
                        r.missing_tables.push(format!("{schema}.{table}"));
                    }
                }
            }
            let check = run_cancellable(
                server
                    .client("mariadb-check.exe", creds.as_ref())
                    .args(["--all-databases", "--check"]),
            )?;
            for table in table_errors(&check) {
                if !baseline.contains(&table) {
                    r.new_table_errors.push(table);
                }
            }
            r.logins_checked.push("root".into());
            for login in &working_logins {
                match try_site_login(&new_bin.join("mysql.exe"), port, login) {
                    Ok(()) => r.logins_checked.push(login.site.clone()),
                    Err(e) => r.login_failures.push(format!("{}: {e}", login.label())),
                }
            }
            Ok(())
        })();
        r.timings.final_stop_ms = server.stop(creds.as_ref())?;
        let text = read_log_from(&log, log_from)?;
        // Checking a table the old server already reported as damaged logs
        // errors about it too, and the old server may log some errors every
        // time: those are reported with the baseline instead.
        r.log_errors.extend(new_log_errors(
            &text,
            &baseline,
            &r.baseline_log_errors,
            &data,
        ));
        outcome
    })();
    if let Err(e) = result {
        // A failed destructor may have retained an owner. Reconcile it first;
        // never partially delete a directory still in use by a server.
        if let Err(cleanup) = recover_rehearsal(root, work, version) {
            return Err(MigrateError::Other(format!("{e}; {cleanup}")));
        }
        progress(&format!(
            "Rehearsal stopped; its data and logs are retained for inspection in {}",
            dir.display()
        ));
        return match e {
            MigrateError::Cancelled => Err(e),
            _ => Err(MigrateError::Other(crate::failure_logs::append_paths(
                &format!("{e}; rehearsal data and logs retained in {}", dir.display()),
                &[data.join("mysql_error.log")],
            ))),
        };
    }

    for (items, level, what) in [
        (&r.missing_tables, Level::Blocker, "Tables missing after the upgrade"),
        (&r.new_table_errors, Level::Blocker, "Tables with errors after the upgrade that the current server doesn't report"),
        (&r.log_errors, Level::Blocker, "Errors in the upgraded server's log after its restart"),
        (&r.login_failures, Level::Blocker, "Database logins that work on the current server but failed on the upgraded copy"),
        (&r.baseline_login_failures, Level::Warning, "Database logins that already fail on the current server, so they weren't checked after the upgrade (fix or remove those sites if they're still used)"),
        (&r.baseline_table_errors, Level::Warning, "Tables the current server already reports as damaged (repair them before switching)"),
    ] {
        if !items.is_empty() {
            findings.push(Finding { level, message: format!("{what}: {}.", items.join(", ")) });
        }
    }
    r.passed = r.missing_tables.is_empty()
        && r.new_table_errors.is_empty()
        && r.log_errors.is_empty()
        && r.login_failures.is_empty();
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
pub(crate) fn wordpress_logins(root: &Path) -> Vec<SiteLogin> {
    site_logins(root).0
}

/// The logins to check, and the local sites whose `DB_USER` or `DB_NAME`
/// couldn't be read from `wp-config.php` (constants, `getenv()`...), so
/// the report can say they weren't checked rather than leave them out.
pub(crate) fn site_logins(root: &Path) -> (Vec<SiteLogin>, Vec<String>) {
    let mut unreadable = Vec::new();
    let logins = local_site_configs(root)
        .into_iter()
        .filter_map(|(folder, login)| match login {
            Ok(login) => Some(login),
            Err(why) => {
                unreadable.push(format!("{folder}: {why}"));
                None
            }
        })
        .collect();
    (logins, unreadable)
}

/// Where a site's `DB_HOST` points, as MariaDB's client would read it.
#[derive(Debug, PartialEq, Eq)]
enum DbHost {
    /// This install's server.
    Local,
    /// Another server (or another port): not this install's to check.
    Elsewhere,
    /// A form this check can't read (a named pipe or socket path, an
    /// unparsable port): reported as not checked, never silently skipped.
    Unsupported(String),
}

fn classify_db_host(raw: &str, port: u16) -> DbHost {
    // `p:` asks mysqli for a persistent connection; the host follows.
    let host = raw.trim();
    let host = host.strip_prefix("p:").unwrap_or(host);
    let (name, rest) = if let Some(inner) = host.strip_prefix('[') {
        match inner.split_once(']') {
            Some((name, rest)) => (name, rest.strip_prefix(':')),
            None => return DbHost::Unsupported(format!("DB_HOST {raw:?} has an unclosed [")),
        }
    } else if host.matches(':').count() > 1 {
        (host, None) // A bare IPv6 address.
    } else {
        match host.split_once(':') {
            Some((name, rest)) => (name, Some(rest)),
            None => (host, None),
        }
    };
    let host_port = match rest.filter(|r| !r.is_empty()) {
        None => None,
        Some(r) => match r.parse::<u16>() {
            Ok(p) => Some(p),
            Err(_) => {
                return DbHost::Unsupported(format!(
                    "DB_HOST {raw:?} names a socket or pipe, which this check can't use"
                ))
            }
        },
    };
    let local = matches!(
        name.to_ascii_lowercase().as_str(),
        "localhost" | "127.0.0.1" | "::1" | ""
    );
    if local && host_port.is_none_or(|p| p == port) {
        DbHost::Local
    } else {
        DbHost::Elsewhere
    }
}

/// Each local WordPress site's folder and its login, or why its login
/// couldn't be read. A `wp-config.php` that can't be read, and a folder that
/// couldn't be searched, are reported too: either may hide a local site.
fn local_site_configs(root: &Path) -> Vec<(String, std::result::Result<SiteLogin, String>)> {
    let htdocs = root.join("htdocs");
    let port = crate::production_endpoints::parse_mariadb_endpoint(root).port;
    let (configs, scan_errors) = crate::discover::find_wp_config_paths(&htdocs);
    site_configs(&htdocs, port, configs, scan_errors)
}

/// [`local_site_configs`] for the `wp-config.php` files and scan errors
/// found under `htdocs`.
fn site_configs(
    htdocs: &Path,
    port: u16,
    configs: Vec<PathBuf>,
    scan_errors: Vec<String>,
) -> Vec<(String, std::result::Result<SiteLogin, String>)> {
    let mut sites: Vec<_> = configs
        .into_iter()
        .filter_map(|config| {
            let site = config.parent()?;
            let folder = site
                .strip_prefix(htdocs)
                .unwrap_or(site)
                .display()
                .to_string();
            let text = match std::fs::read(&config) {
                Ok(bytes) => match String::from_utf8(bytes) {
                    Ok(text) => text,
                    Err(_) => {
                        return Some((
                            folder,
                            Err(
                                "wp-config.php isn't UTF-8 text, so its login wasn't checked"
                                    .to_string(),
                            ),
                        ))
                    }
                },
                Err(e) => {
                    return Some((
                        folder,
                        Err(format!(
                            "wp-config.php couldn't be read ({e}), so its login wasn't checked"
                        )),
                    ))
                }
            };
            let get = |name: &str| crate::wp_config::wp_define(&text, name).map(|m| m.value);
            let host = get("DB_HOST").unwrap_or_else(|| "localhost".into());
            match classify_db_host(&host, port) {
                DbHost::Local => {}
                DbHost::Elsewhere => return None,
                DbHost::Unsupported(why) => return Some((folder, Err(why))),
            }
            let login = (|| {
                Some(SiteLogin {
                    site: folder.clone(),
                    user: get("DB_USER").filter(|u| !u.is_empty())?,
                    // Unreadable (a constant, getenv()...) is tried as empty and
                    // then fails on the current server too: reported, not blocking.
                    password: get("DB_PASSWORD").unwrap_or_default(),
                    database: get("DB_NAME").filter(|d| !d.is_empty())?,
                })
            })()
            .ok_or_else(|| "DB_USER or DB_NAME couldn't be read from wp-config.php".to_string());
            Some((folder, login))
        })
        .collect();
    sites.extend(scan_errors.into_iter().map(|e| {
        (
            "htdocs".to_string(),
            Err(format!(
                "a folder couldn't be searched for WordPress sites, so any site in it wasn't checked ({e})"
            )),
        )
    }));
    sites
}

/// A WordPress site's database login, as its `wp-config.php` gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SiteLogin {
    pub site: String,
    pub user: String,
    pub password: String,
    pub database: String,
}

impl SiteLogin {
    /// How the login appears in reports, never with its password.
    pub fn label(&self) -> String {
        format!("{} ({})", self.site, self.user)
    }
}

/// Tries `login` with `mysql_exe` against 127.0.0.1:`port`.
pub(crate) fn try_site_login(mysql_exe: &Path, port: u16, login: &SiteLogin) -> Result<()> {
    let defaults = MysqlClientDefaults::write(&login.password)?;
    let mut command = crate::platform::command(mysql_exe);
    command
        .arg(format!(
            "--defaults-extra-file={}",
            defaults.path().display().to_string().replace('\\', "/")
        ))
        .args([
            "--protocol=tcp",
            "--host=127.0.0.1",
            &format!("--port={port}"),
            &format!("--user={}", login.user),
            &format!("--database={}", login.database),
            "-N",
            "-e",
            "SELECT 1",
        ]);
    run(&mut command).map(|_| ())
}

/// Splits `logins` by whether they work on the current server: only those
/// that do are checked after the upgrade. A login that already fails (a
/// stale site, a dropped database, a password this can't read) says nothing
/// about the upgrade, so it's reported, not blocking.
pub(crate) fn baseline_logins(
    logins: Vec<SiteLogin>,
    mut try_login: impl FnMut(&SiteLogin) -> Result<()>,
) -> (Vec<SiteLogin>, Vec<String>) {
    let mut working = Vec::new();
    let mut already_failing = Vec::new();
    for login in logins {
        match try_login(&login) {
            Ok(()) => working.push(login),
            Err(e) => already_failing.push(format!("{}: {e}", login.label())),
        }
    }
    (working, already_failing)
}

#[cfg(test)]
mod tests {
    /// Pass 30 M3.
    #[test]
    fn the_live_upgrade_limit_grows_with_the_rehearsal() {
        use super::{live_upgrade_timeout, UPGRADE_TIMEOUT};
        use std::time::Duration;
        assert_eq!(live_upgrade_timeout(0), UPGRADE_TIMEOUT);
        assert_eq!(live_upgrade_timeout(5 * 60 * 1000), UPGRADE_TIMEOUT);
        // A 40-minute rehearsal gets two hours, not the 30-minute floor.
        assert_eq!(
            live_upgrade_timeout(40 * 60 * 1000),
            Duration::from_secs(120 * 60)
        );
        assert_eq!(
            live_upgrade_timeout(u64::MAX),
            Duration::from_millis(u64::MAX)
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_hung_client_is_killed_at_the_deadline() {
        let started = std::time::Instant::now();
        let err = run_with_timeout(
            crate::platform::command("ping.exe").args(["-n", "30", "127.0.0.1"]),
            Duration::from_millis(500),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("did not finish"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(10));
        let out = run_with_timeout(
            crate::platform::command("cmd.exe").args(["/c", "echo ok"]),
            Duration::from_secs(30),
        )
        .unwrap();
        assert_eq!(out.trim(), "ok");
    }

    #[test]
    fn a_rehearsal_tool_ends_on_cancel_and_otherwise_returns_its_output() {
        use std::sync::atomic::Ordering;
        let out =
            run_cancellable(crate::platform::command("cmd.exe").args(["/c", "echo rehearsal"]))
                .unwrap();
        assert_eq!(out.trim(), "rehearsal");
        let failed = run_cancellable(
            crate::platform::command("cmd.exe").args(["/c", "echo boom 1>&2 & exit 3"]),
        )
        .unwrap_err()
        .to_string();
        assert!(failed.contains("boom"), "{failed}");
        let ctrl = crate::jobs::JobControl::new(None);
        let flag = ctrl.cancel_flag();
        let canceller = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            flag.store(true, Ordering::SeqCst);
        });
        let started = std::time::Instant::now();
        let result = crate::jobs::with_job(ctrl, || {
            run_cancellable(crate::platform::command("ping.exe").args(["-n", "30", "127.0.0.1"]))
        });
        canceller.join().unwrap();
        assert!(matches!(result, Err(MigrateError::Cancelled)), "{result:?}");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "the tool is ended, not waited out"
        );
    }

    use super::*;

    #[test]
    fn the_live_backup_never_queues_its_lock_behind_long_queries_or_kills_them() {
        assert!(LIVE_BACKUP_LOCK_LIMITS
            .iter()
            .any(|a| a.starts_with("--ftwrl-wait-timeout=") && !a.ends_with("=0")));
        assert!(
            !LIVE_BACKUP_LOCK_LIMITS
                .iter()
                .any(|a| a.contains("kill-long-queries")),
            "production queries are never killed"
        );
    }

    #[test]
    fn the_rehearsal_moves_off_3307_only_when_production_uses_it() {
        let all_free = |_: u16| true;
        assert_eq!(choose_rehearsal_port(3306, &all_free), 3307);
        assert_eq!(choose_rehearsal_port(3310, &all_free), 3307);
        assert_eq!(choose_rehearsal_port(3307, &all_free), 3308);
        let busy_3308 = |p: u16| p != 3308;
        assert_eq!(choose_rehearsal_port(3307, &busy_3308), 3309);
        let none_free = |_: u16| false;
        assert_eq!(choose_rehearsal_port(3307, &none_free), 3308);
        // The chosen port passes the check the prepare runs next.
        assert_eq!(
            rehearsal_port_problem(choose_rehearsal_port(3307, &all_free), 3307, true),
            None
        );
    }

    #[test]
    fn the_rehearsal_port_must_be_free_and_not_productions() {
        assert_eq!(rehearsal_port_problem(3307, 3306, true), None);
        let own = rehearsal_port_problem(3307, 3307, true).unwrap();
        assert!(own.contains("uses port 3307"), "{own}");
        assert!(!own.contains("stop"), "{own}");
        assert!(rehearsal_port_problem(3307, 3306, false)
            .unwrap()
            .contains("isolated test"));
        assert!(rehearsal_port_problem(80, 3306, true).is_some());
    }

    #[test]
    fn leftover_rehearsals_of_every_version_are_swept_by_their_records() {
        let base = std::env::temp_dir().join(format!(
            "xampp-rehearsal-sweep-{:016x}",
            rand::random::<u64>()
        ));
        let (root, work) = (base.join("xampp"), base.join("work"));
        std::fs::create_dir_all(root.join("mysql/bin")).unwrap();
        stop_leftover_rehearsals(&root, &work).unwrap();
        for version in ["10.6.20", "10.11.9"] {
            let dir = work.join(REHEARSAL_DIR).join(format!("mariadb-{version}"));
            std::fs::create_dir_all(&dir).unwrap();
            // A server that has since exited: its record is cleared.
            let gone = crate::owned_process::OwnedProcess {
                pid: u32::MAX - 7,
                executable: crate::safety_io::normalized(&root.join("mysql/bin/mysqld.exe"))
                    .unwrap(),
                created: 1,
                config: crate::safety_io::normalized(&dir.join("old.ini")).unwrap(),
            };
            gone.save(&dir.join("old.process.json")).unwrap();
        }
        stop_leftover_rehearsals(&root, &work).unwrap();
        assert!(!work
            .join(REHEARSAL_DIR)
            .join("mariadb-10.6.20/old.process.json")
            .exists());
        assert!(!work
            .join(REHEARSAL_DIR)
            .join("mariadb-10.11.9/old.process.json")
            .exists());
        // A record naming another program is refused and kept.
        let dir = work.join(REHEARSAL_DIR).join("mariadb-10.11.9");
        let foreign = crate::owned_process::OwnedProcess {
            pid: u32::MAX - 7,
            executable: crate::safety_io::normalized(&base.join("elsewhere/mysqld.exe")).unwrap(),
            created: 1,
            config: crate::safety_io::normalized(&dir.join("old.ini")).unwrap(),
        };
        foreign.save(&dir.join("old.process.json")).unwrap();
        assert!(stop_leftover_rehearsals(&root, &work)
            .unwrap_err()
            .to_string()
            .contains("does not match"));
        assert!(dir.join("old.process.json").exists());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn log_verification_requires_readable_new_output_from_the_rehearsal() {
        let dir = std::env::temp_dir().join(format!(
            "xampp-rehearsal-log-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("mysql_error.log");
        assert_eq!(log_checkpoint(&log).unwrap(), 0);
        assert!(read_log_from(&log, 0).is_err());
        std::fs::write(&log, b"").unwrap();
        assert!(read_log_from(&log, 0).is_err());
        std::fs::write(&log, b"old errors\n").unwrap();
        let before = log_checkpoint(&log).unwrap();
        assert!(read_log_from(&log, before).is_err());
        std::fs::write(&log, b"short").unwrap();
        assert!(read_log_from(&log, before).is_err());
        std::fs::write(&log, b"old errors\n[Note] ready\n").unwrap();
        assert_eq!(read_log_from(&log, before).unwrap(), "[Note] ready\n");
        std::fs::remove_file(&log).unwrap();
        std::fs::create_dir(&log).unwrap();
        assert!(log_checkpoint(&log).is_err() || read_log_from(&log, 0).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn errors_the_current_server_also_logs_or_about_damaged_tables_are_not_new() {
        let data = Path::new(r"C:\work\rehearsal\data");
        let old = r"2026-11-05 10:00:01 0 [ERROR] InnoDB: Cannot open C:\work\rehearsal\data\ib_buffer_pool for reading";
        let keys = log_error_keys(old, data);
        let damaged: BTreeSet<String> = ["shop.orders".to_string()].into();
        let new = [
            r"2026-11-05 10:05:44 7 [ERROR] InnoDB: Cannot open D:\xampp\mysql\data\ib_buffer_pool for reading",
            r"2026-11-05 10:05:45 9 [ERROR] mysqld.exe: Table '.\shop\orders' is marked as crashed and should be repaired",
            r"2026-11-05 10:05:46 9 [ERROR] Incorrect definition of table mysql.proc",
        ]
        .join("\n");
        let new = new.as_str();
        let found = new_log_errors(new, &damaged, &keys, Path::new(r"D:\xampp\mysql\data"));
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("mysql.proc"));
    }

    #[test]
    fn only_logins_that_work_on_the_current_server_are_checked_after_the_upgrade() {
        let login = |site: &str| SiteLogin {
            site: site.into(),
            user: format!("{site}_user"),
            password: "secret".into(),
            database: format!("{site}_db"),
        };
        let (working, already_failing) =
            baseline_logins(vec![login("live"), login("stale")], |l| {
                if l.site == "stale" {
                    Err(MigrateError::Other("Unknown database 'stale_db'".into()))
                } else {
                    Ok(())
                }
            });
        assert_eq!(working, vec![login("live")]);
        assert_eq!(already_failing.len(), 1);
        assert!(
            already_failing[0].starts_with("stale (stale_user): ")
                && already_failing[0].contains("Unknown database")
        );
        assert!(!already_failing[0].contains("secret"), "never the password");
    }

    #[test]
    fn a_site_whose_login_cannot_be_read_is_reported_not_left_out() {
        let root = std::env::temp_dir().join(format!(
            "xampp-wp-unreadable-{:016x}",
            rand::random::<u64>()
        ));
        let dir = root.join("htdocs").join("env-site");
        std::fs::create_dir_all(dir.join("wp-includes")).unwrap();
        std::fs::write(
            dir.join("wp-includes").join("version.php"),
            "<?php $wp_version = '6.4';",
        )
        .unwrap();
        std::fs::write(dir.join("wp-config.php"), "<?php\ndefine('DB_NAME', getenv('DB'));\ndefine('DB_USER', 'u');\ndefine('DB_HOST', 'localhost');\n").unwrap();
        let (logins, unreadable) = site_logins(&root);
        let _ = std::fs::remove_dir_all(&root);
        assert!(logins.is_empty());
        assert_eq!(unreadable.len(), 1);
        assert!(unreadable[0].starts_with("env-site: "), "{unreadable:?}");
    }

    #[test]
    fn unreadable_site_files_and_unsearched_folders_are_reported_not_left_out() {
        let root =
            std::env::temp_dir().join(format!("xampp-wp-unread-{:016x}", rand::random::<u64>()));
        let htdocs = root.join("htdocs");
        let config = |name: &str, body: &[u8]| {
            let dir = htdocs.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("wp-config.php"), body).unwrap();
            dir.join("wp-config.php")
        };
        // ANSI, with a non-UTF-8 byte in a comment.
        let ansi = config(
            "ansi-site",
            b"<?php\n// caf\xe9\ndefine('DB_NAME', 'a');\ndefine('DB_USER', 'u');\n",
        );
        let missing = htdocs.join("gone-site").join("wp-config.php");
        let (logins, unreadable) = {
            let configs = site_configs(
                &htdocs,
                3306,
                vec![ansi, missing],
                vec![format!(
                    "{}: Access is denied.",
                    htdocs.join("private").display()
                )],
            );
            let _ = std::fs::remove_dir_all(&root);
            configs
                .into_iter()
                .partition::<Vec<_>, _>(|(_, l)| l.is_ok())
        };
        assert!(logins.is_empty(), "{logins:?}");
        let messages: Vec<String> = unreadable
            .into_iter()
            .map(|(folder, why)| format!("{folder}: {}", why.unwrap_err()))
            .collect();
        assert_eq!(messages.len(), 3, "{messages:?}");
        assert!(
            messages[0].starts_with("ansi-site: ") && messages[0].contains("UTF-8"),
            "{messages:?}"
        );
        assert!(
            messages[1].starts_with("gone-site: ") && messages[1].contains("couldn't be read"),
            "{messages:?}"
        );
        assert!(
            messages[2].contains("couldn't be searched") && messages[2].contains("private"),
            "{messages:?}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_wp_config_the_toolbox_cannot_open_is_reported() {
        use std::os::windows::fs::OpenOptionsExt;
        let root =
            std::env::temp_dir().join(format!("xampp-wp-locked-{:016x}", rand::random::<u64>()));
        let dir = root.join("htdocs").join("locked-site");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("wp-config.php"),
            "<?php\ndefine('DB_NAME', 'a');\ndefine('DB_USER', 'u');\n",
        )
        .unwrap();
        // No sharing: every other open fails, as an ACL denial would.
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(dir.join("wp-config.php"))
            .unwrap();
        let (logins, unreadable) = site_logins(&root);
        drop(lock);
        let _ = std::fs::remove_dir_all(&root);
        assert!(logins.is_empty());
        assert_eq!(unreadable.len(), 1, "{unreadable:?}");
        assert!(
            unreadable[0].starts_with("locked-site: ") && unreadable[0].contains("wasn't checked"),
            "{unreadable:?}"
        );
    }

    #[test]
    fn site_logins_come_from_wp_config_and_skip_sites_on_other_servers() {
        let root =
            std::env::temp_dir().join(format!("xampp-wp-logins-{:016x}", rand::random::<u64>()));
        let site = |name: &str, body: &str| {
            let dir = root.join("htdocs").join(name);
            std::fs::create_dir_all(dir.join("wp-includes")).unwrap();
            std::fs::write(
                dir.join("wp-includes").join("version.php"),
                "<?php $wp_version = '6.4';",
            )
            .unwrap();
            // One define per line, as in a real wp-config.php.
            std::fs::write(
                dir.join("wp-config.php"),
                format!("<?php\n{}\n", body.replace("; ", ";\n")),
            )
            .unwrap();
        };
        site(
            "quoted",
            r"define('DB_NAME', 'q'); define('DB_USER', 'qu'); define('DB_PASSWORD', 'ab\'cd'); define('DB_HOST', 'localhost');",
        );
        site("remote", "define('DB_NAME', 'r'); define('DB_USER', 'ru'); define('DB_PASSWORD', 'x'); define('DB_HOST', 'db.example.com');");
        let logins = wordpress_logins(&root);
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(logins.len(), 1, "{logins:?}");
        assert_eq!(
            (logins[0].user.as_str(), logins[0].password.as_str()),
            ("qu", "ab'cd")
        );
    }

    #[test]
    fn db_host_forms_are_read_like_the_client_or_reported() {
        assert_eq!(classify_db_host("localhost", 3306), DbHost::Local);
        assert_eq!(classify_db_host("p:localhost", 3306), DbHost::Local);
        assert_eq!(classify_db_host("[::1]:3306", 3306), DbHost::Local);
        assert_eq!(classify_db_host("::1", 3306), DbHost::Local);
        assert_eq!(classify_db_host("127.0.0.1:3307", 3306), DbHost::Elsewhere);
        assert_eq!(classify_db_host("db.example.com", 3306), DbHost::Elsewhere);
        assert!(matches!(
            classify_db_host("localhost:/tmp/mysql.sock", 3306),
            DbHost::Unsupported(_)
        ));
        assert!(matches!(
            classify_db_host("[::1", 3306),
            DbHost::Unsupported(_)
        ));
    }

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
            let dir = std::env::temp_dir()
                .join(format!("rehearsal-lifetime-{:016x}", rand::random::<u64>()));
            std::fs::create_dir_all(&dir).unwrap();
            let exe = std::env::current_exe().unwrap();
            let ini = dir.join("new.ini");
            let tracking = ini.with_extension("process.json");
            std::fs::write(&ini, "fixture").unwrap();
            let ready = dir.join("ready");
            let child = Command::new(&exe)
                .args([
                    "--exact",
                    "mariadb_update::prepare::tests::rehearsal_child_helper",
                    "--nocapture",
                ])
                .env("XAMPP_REHEARSAL_TEST_CHILD", &ready)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let child = crate::owned_process::StartupChild::new(child, tracking.clone());
            let process =
                crate::owned_process::OwnedProcess::capture(child.child.id(), &exe, &ini).unwrap();
            let observer =
                crate::owned_process::OwnedProcess::capture(child.child.id(), &exe, &ini).unwrap();
            process.save(&tracking).unwrap();
            for _ in 0..250 {
                if ready.exists() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            let port: u16 = std::fs::read_to_string(&ready).unwrap().parse().unwrap();
            let server = RehearsalServer {
                child,
                process,
                bin: dir.clone(),
                port,
            };
            if fail == 0 {
                drop(server); // Cancellation/error after startup, before explicit stop.
            } else {
                let mut calls = 0;
                let result = server.stop_with(None, |_| {
                    calls += 1;
                    if calls == fail {
                        return Err(MigrateError::Other("injected SQL failure".into()));
                    }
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
            2026-11-01  0:20:22 0 [ERROR] InnoDB: Attempted to open a previously opened tablespace. Previous tablespace blogdb2017/blog_options at filepath: .\\blogdb2017\\blog_options.ibd uses space ID: 475. Cannot open filepath: .\\crm\\assessments.ibd which uses the same space ID.\n\
            [00] FATAL ERROR: 2026-11-01 00:20:22 Failed to not validate first page of the file crm/assessments, error 42\n";
        assert_eq!(
            mariabackup_errors(out),
            "InnoDB: Attempted to open a previously opened tablespace. Previous tablespace blogdb2017/blog_options at filepath: .\\blogdb2017\\blog_options.ibd uses space ID: 475. Cannot open filepath: .\\crm\\assessments.ibd which uses the same space ID. | 2026-11-01 00:20:22 Failed to not validate first page of the file crm/assessments, error 42"
        );
        assert_eq!(mariabackup_errors("a\nb\n\nc\nd\ne\n"), "b | c | d | e");
    }

    #[test]
    fn log_lines_about_already_damaged_tables_are_recognised() {
        let baseline: BTreeSet<String> = ["app3.t2".to_owned()].into();
        // Verbatim from the M3 test-instance run.
        assert!(names_any_table(
            r"2026-10-31 23:38:18 5 [ERROR] mysqld.exe: Index for table '.\app3\t2.MYI' is corrupt; try to repair it",
            &baseline
        ));
        assert!(names_any_table(
            "[ERROR] Table `app3`.`t2` is marked as crashed",
            &baseline
        ));
        assert!(!names_any_table(
            r"[ERROR] mysqld.exe: Index for table '.\app3\t20.MYI' is corrupt",
            &baseline
        ));
        assert!(!names_any_table(
            "[ERROR] InnoDB: something else",
            &baseline
        ));
    }

    #[test]
    fn carry_over_keeps_user_items_and_never_old_programs_or_data() {
        let base = std::env::temp_dir().join(format!(
            "xampp-mariadb-carry-{:016x}",
            rand::random::<u64>()
        ));
        let old = base.join("old");
        let new = base.join("new");
        for (path, body) in [
            ("bin/mysqld.exe", "old"),
            ("bin/libold.dll", "old"),
            ("bin/mysqlhotcopy.pl", "old"),
            ("bin/my.ini", "ini"),
            ("data/ibdata1", "data"),
            ("lib/plugin/x.dll", "old"),
            ("share/english/errmsg.sys", "old"),
            ("backup/mysql/user.frm", "t"),
            ("data-staging-backup/x", "s"),
            ("resetroot.bat", "b"),
            ("README.md", "old readme"),
        ] {
            std::fs::create_dir_all(old.join(path).parent().unwrap()).unwrap();
            std::fs::write(old.join(path), body).unwrap();
        }
        for path in ["bin/mysqld.exe", "README.md"] {
            std::fs::create_dir_all(new.join(path).parent().unwrap()).unwrap();
            std::fs::write(new.join(path), "new").unwrap();
        }
        let (carried, _) = carry_over(&old, &new).unwrap();
        assert_eq!(
            carried,
            ["backup\\", "data-staging-backup\\", "resetroot.bat"]
        );
        assert_eq!(
            std::fs::read_to_string(new.join("bin/mysqld.exe")).unwrap(),
            "new"
        );
        assert_eq!(
            std::fs::read_to_string(new.join("README.md")).unwrap(),
            "new",
            "never over a release file"
        );
        assert!(
            new.join("bin/my.ini").is_file(),
            "my.ini is carried (then rewritten)"
        );
        for absent in [
            "data",
            "lib",
            "share",
            "bin/libold.dll",
            "bin/mysqlhotcopy.pl",
        ] {
            assert!(!new.join(absent).exists(), "{absent}");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn table_inventory_uses_sql_names_and_skips_server_schemas() {
        let tables =
            table_inventory("shop\torders\nlegacy\tc\nmysql\tuser\nsys\tsys_config\n").unwrap();
        assert_eq!(tables.keys().collect::<Vec<_>>(), ["legacy", "shop"]);
        assert_eq!(tables["shop"].iter().collect::<Vec<_>>(), ["orders"]);
        let encoded_names = table_inventory("my-shop\torder-items\nmy@shop\ta@b\n").unwrap();
        assert!(encoded_names["my-shop"].contains("order-items"));
        assert!(encoded_names["my@shop"].contains("a@b"));
        assert!(!encoded_names.contains_key("my@002dshop"));
        assert!(table_inventory("unparseable output").is_err());
    }
}
