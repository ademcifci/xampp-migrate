//! A way to read the data a rolled-back full upgrade left behind
//! (docs/OPERATOR.md, "Getting data back after a rollback"). Rollback moves
//! the new install aside instead of deleting it; this copies that install's
//! `mysql` folder into the work folder and starts it there, on a loopback
//! port, so its databases can be exported.
//!
//! The copy's `my.ini` is written from scratch, not rewritten: XAMPP's own
//! holds absolute paths that point at the live install after a rollback, and
//! a rewrite could miss one. Only settings the data files depend on are
//! carried over, and every path in the result is checked to be inside the
//! copy before the server starts. The moved-aside folder itself is only read.

use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use crate::error::{MigrateError, Result};

pub const DEFAULT_PORT: u16 = 3310;
const DIR: &str = "recovery-copy";
const EXPORTS_DIR: &str = "recovery-copy-exports";
const COPY_MARGIN: u64 = 512 << 20;
const START_TIMEOUT: Duration = Duration::from_secs(120);
const STOP_TIMEOUT: Duration = Duration::from_secs(60);
const SYSTEM_SCHEMAS: [&str; 4] = ["information_schema", "performance_schema", "sys", "mysql"];

/// Settings the existing data files were created with. A server started
/// without them can refuse the data or misread it. None of them is a path.
pub(crate) const DATA_FORMAT_OPTIONS: [&str; 6] = [
    "innodb_page_size",
    "innodb_log_file_size",
    "innodb_log_files_in_group",
    "innodb_data_file_path",
    "innodb_undo_tablespaces",
    "lower_case_table_names",
];

/// What was copied, kept next to the copy.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Source {
    pub from: PathBuf,
    pub port: u16,
    pub copied_at: chrono::DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Status {
    pub from: PathBuf,
    /// The copy, laid out like a XAMPP folder (`<root>\mysql`).
    pub root: PathBuf,
    pub port: u16,
    pub pid: u32,
    pub server_version: String,
    pub databases: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExportReport {
    pub dir: PathBuf,
    pub files: Vec<PathBuf>,
}

/// What there is to work with, without connecting: for the GUI's first view.
#[derive(Debug, Clone, Serialize)]
pub struct Overview {
    /// The folder the last Rollback production moved aside, if any.
    pub recorded_from: Option<PathBuf>,
    /// Set when the rollback record exists but can't be read: the moved-aside
    /// folder isn't known, though it may still hold the data.
    pub rollback_record_problem: Option<String>,
    /// The copy in the work folder, if one exists.
    pub copy: Option<Source>,
    pub running: bool,
    /// Why the copy folder in the work folder can't be used, when it exists
    /// without a readable record (an interrupted copy from an older version,
    /// or a damaged record). It can only be removed.
    pub unusable: Option<String>,
    /// Earlier exports, newest first.
    pub exports: Vec<ExportReport>,
}

pub struct StartOptions<'a> {
    pub work_root: &'a Path,
    /// Default: the folder the last Rollback production moved aside.
    pub from: Option<&'a Path>,
    /// The live install, when known; the source must not overlap it.
    pub production_root: Option<&'a Path>,
    pub port: u16,
}

/// Reads only; never connects.
pub fn overview(work: &Path) -> Overview {
    let (copy, unusable) = match recorded_source(work) {
        Ok(Some(source)) => (Some(source), None),
        Ok(None) => (None, unrecorded_copy(work)),
        Err(e) => (None, Some(e.to_string())),
    };
    let running = copy.is_some()
        && crate::owned_process::OwnedProcess::load(&identity_path(work)).is_some_and(|owned| {
            owned.belongs_to(work, &ini(work), "mysqld.exe") && owned.matches()
        });
    let (recorded_from, rollback_record_problem) =
        match crate::cutover_wizard::rolled_back_displaced_checked(work) {
            Ok(recorded) => (recorded.map(|(from, _)| from), None),
            Err(e) => (None, Some(e.to_string())),
        };
    Overview {
        recorded_from,
        rollback_record_problem,
        copy,
        running,
        unusable,
        exports: earlier_exports(work),
    }
}

/// A copy folder with no record: copies are published whole, with their
/// record, so this is one an older version didn't finish. Starting over
/// needs it gone, and only `remove` deletes it.
fn unrecorded_copy(work: &Path) -> Option<String> {
    root(work).try_exists().unwrap_or(true).then(|| {
        format!(
            "{} holds an unfinished recovery copy with no record of what it was copied from; remove it, then copy again",
            root(work).display()
        )
    })
}

/// Where exports go; nothing outside it is opened for the user.
pub fn exports_root(work: &Path) -> PathBuf {
    work.join(EXPORTS_DIR)
}

fn earlier_exports(work: &Path) -> Vec<ExportReport> {
    let Ok(entries) = std::fs::read_dir(exports_root(work)) else {
        return Vec::new();
    };
    let mut out: Vec<ExportReport> = entries
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| {
            let mut files: Vec<PathBuf> = std::fs::read_dir(e.path())
                .into_iter()
                .flatten()
                .flatten()
                .map(|f| f.path())
                .filter(|f| f.extension().is_some_and(|x| x.eq_ignore_ascii_case("sql")))
                .collect();
            files.sort();
            ExportReport {
                dir: e.path(),
                files,
            }
        })
        .collect();
    out.sort_by(|a, b| b.dir.cmp(&a.dir));
    out
}

fn root(work: &Path) -> PathBuf {
    work.join(DIR)
}

/// Where a copy is put together, complete with its my.ini and record, before
/// one rename publishes it as `root`.
fn building(work: &Path) -> PathBuf {
    work.join(format!("{DIR}.partial"))
}

fn ini(work: &Path) -> PathBuf {
    root(work).join("mysql").join("bin").join("my.ini")
}

fn mysqld(work: &Path) -> PathBuf {
    root(work).join("mysql").join("bin").join("mysqld.exe")
}

fn identity_path(work: &Path) -> PathBuf {
    root(work).join("mysqld.json")
}

fn source_path(work: &Path) -> PathBuf {
    root(work).join("source.json")
}

/// `None` when there is no copy. A record that exists but can't be read or
/// names no usable port is an error: every client call is bound to the port
/// it records, and guessing one could reach a different server (production's
/// 3306) with the same root password.
fn recorded_source(work: &Path) -> Result<Option<Source>> {
    let path = source_path(work);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(MigrateError::GateBlocked(format!(
                "the recovery copy's record {} can't be read ({e}); nothing was sent to any server",
                path.display()
            )))
        }
    };
    let source: Source = serde_json::from_slice(&bytes).map_err(|e| {
        MigrateError::GateBlocked(format!(
            "the recovery copy's record {} is damaged ({e}); nothing was sent to any server. Remove the copy \
             (recovery-copy remove) and start again",
            path.display()
        ))
    })?;
    if source.port == 0 {
        return Err(MigrateError::GateBlocked(format!(
            "the recovery copy's record {} names no port; nothing was sent to any server",
            path.display()
        )));
    }
    Ok(Some(source))
}

/// The only server recovery-copy clients talk to: the loopback port recorded
/// when the copy was made. The copy's `my.ini` is never consulted for this.
fn client_endpoint(source: &Source) -> crate::production_endpoints::Endpoint {
    crate::production_endpoints::Endpoint::loopback(source.port)
}

fn copy_sql(work: &Path, source: &Source, password: Option<&str>, args: &[&str]) -> Result<String> {
    crate::mariadb_update::switch::sql_at(
        &root(work),
        "mysql.exe",
        &client_endpoint(source),
        password,
        args,
    )
}

/// The server on the recorded port must be serving the copy's own data
/// folder. Checked before anything that reads or stops it.
fn confirm_copy_server(work: &Path, source: &Source, password: Option<&str>) -> Result<()> {
    let reported = copy_sql(
        work,
        source,
        password,
        &["-N", "--raw", "-e", "SELECT @@datadir"],
    )?;
    let expected = root(work).join("mysql").join("data");
    if !same_datadir(reported.trim(), &expected) {
        return Err(MigrateError::GateBlocked(format!(
            "the server on 127.0.0.1:{} serves {}, not the recovery copy ({}); nothing was exported or stopped",
            source.port,
            reported.trim(),
            expected.display()
        )));
    }
    Ok(())
}

fn same_datadir(reported: &str, expected: &Path) -> bool {
    use crate::mariadb_update::switch::datadir_key;
    !reported.is_empty() && datadir_key(reported) == datadir_key(&expected.to_string_lossy())
}

/// Copies the moved-aside `mysql` folder (first time only), starts it and
/// checks the root login. A copy that is already running is reported as is.
pub fn start(opts: &StartOptions, password: Option<&str>) -> Result<Status> {
    let work = opts.work_root;
    crate::safety_io::require_ascii_work_root(work)?;
    let _operation = crate::work_root_guard::assert_independent_work_root_access(
        work,
        "start the recovery copy",
    )?;
    let (from, production) = resolve_source(opts)?;
    match recorded_source(work)? {
        Some(existing) if !same_path(&existing.from, &from) => {
            return Err(MigrateError::GateBlocked(format!(
                "a recovery copy of {} already exists; remove it (recovery-copy remove) before copying another folder",
                existing.from.display()
            )));
        }
        Some(_) => {}
        None => {
            if let Some(problem) = unrecorded_copy(work) {
                return Err(MigrateError::GateBlocked(format!(
                    "{problem} (Remove the copy, or recovery-copy remove); nothing was copied or started"
                )));
            }
            check_source(&from, work, production.as_deref())?;
            copy(&from, work, opts.port)?;
        }
    }
    let source = recorded_source(work)?.ok_or_else(|| {
        MigrateError::Other("the recovery copy's source record is missing".into())
    })?;
    let pid = match running(work, source.port)? {
        Some(pid) => pid,
        None => launch(work, source.port)?,
    };
    status_of(work, &source, pid, password)
}

/// Exports `databases` (default: every non-system database) to one SQL file
/// each, under `recovery-copy-exports\<time>` so removing the copy keeps them.
pub fn export(work: &Path, databases: &[String], password: Option<&str>) -> Result<ExportReport> {
    let _operation = crate::work_root_guard::assert_independent_work_root_access(
        work,
        "export from the recovery copy",
    )?;
    let source = recorded_source(work)?.ok_or_else(|| {
        MigrateError::GateBlocked("there's no recovery copy; run recovery-copy start first".into())
    })?;
    if running(work, source.port)?.is_none() {
        return Err(MigrateError::GateBlocked(
            "the recovery copy isn't running; run recovery-copy start first".into(),
        ));
    }
    confirm_copy_server(work, &source, password)?;
    let available = list_databases(work, &source, password)?;
    let chosen: Vec<String> = if databases.is_empty() {
        available.clone()
    } else {
        for name in databases {
            if !available.contains(name) {
                return Err(MigrateError::GateBlocked(format!(
                    "the recovery copy has no database {name:?}; it has: {}",
                    available.join(", ")
                )));
            }
        }
        databases.to_vec()
    };
    let sizes = database_sizes(work, &source, password)?;
    let estimate = |name: &String| sizes.get(name).copied().unwrap_or(0);
    check_export_capacity(
        crate::disk::free_space(&exports_root(work)),
        chosen.iter().map(estimate).fold(0u64, u64::saturating_add),
    )?;
    let dir = crate::recovery_output::directory(
        &exports_root(work),
        &chrono::Local::now().format("%Y%m%d-%H%M%S").to_string(),
    )?;
    let mut files = Vec::new();
    for (i, name) in chosen.iter().enumerate() {
        crate::jobs::check_cancelled()?;
        // Again for each database: the drive is shared with whatever else
        // is writing to it, and the margin must survive the whole export.
        check_export_capacity(crate::disk::free_space(&dir), estimate(name))?;
        crate::jobs::report_progress(&format!("Exporting {name} from the recovery copy"));
        let file = dir.join(format!("{:02}-{}.sql", i + 1, file_stem(name)));
        crate::jobs::mysqldump_database_at(
            &root(work),
            &client_endpoint(&source),
            name,
            &file,
            password,
        )?;
        files.push(file);
    }
    Ok(ExportReport { dir, files })
}

/// The data and index size the copy's server reports for each database,
/// doubled: the estimate for its SQL export, which `--hex-blob` can make about
/// twice the data's size (the backup estimates the same way).
fn database_sizes(
    work: &Path,
    source: &Source,
    password: Option<&str>,
) -> Result<std::collections::HashMap<String, u64>> {
    let listed = copy_sql(
        work,
        source,
        password,
        &["-N", "-B", "-e", crate::backup::DATABASE_SIZES_SQL],
    )
    .map_err(|e| {
        MigrateError::GateBlocked(format!(
            "the recovery copy's database sizes can't be read ({e}), so an export could fill the drive; nothing was exported"
        ))
    })?;
    parse_database_sizes(&listed)
}

fn parse_database_sizes(listed: &str) -> Result<std::collections::HashMap<String, u64>> {
    let mut sizes = std::collections::HashMap::new();
    for line in listed.lines().filter(|l| !l.trim().is_empty()) {
        let parsed = line
            .rsplit_once('\t')
            // Trimmed like list_databases, so the names match its list.
            .and_then(|(name, bytes)| {
                Some((name.trim().to_owned(), bytes.trim().parse::<u64>().ok()?))
            });
        let Some((name, bytes)) = parsed else {
            return Err(MigrateError::GateBlocked(format!(
                "the recovery copy reported a database size that can't be read ({line:?}); nothing was exported"
            )));
        };
        sizes.insert(name, bytes.saturating_mul(2));
    }
    Ok(sizes)
}

/// Room kept free beyond an export's estimate: the exports share a drive
/// with the work folder, often the live install's.
const EXPORT_MARGIN: u64 = crate::recovery_output::RESERVE;

fn check_export_capacity(free: Option<u64>, estimate: u64) -> Result<()> {
    let needed = estimate.saturating_add(EXPORT_MARGIN);
    let free = free.ok_or_else(|| {
        MigrateError::GateBlocked(
            "the work folder's free space can't be read, so an export could fill its drive; export stopped".into(),
        )
    })?;
    if free < needed {
        return Err(MigrateError::GateBlocked(format!(
            "not enough free space in the work folder to export ({} MB needed, {} MB free); export stopped. \
             Exports already finished are kept; free some space or export fewer databases",
            needed >> 20,
            free >> 20
        )));
    }
    Ok(())
}

/// Stops the copy's server. The copy stays for another start. Without the
/// right password the server is ended instead of shut down; it's a scratch copy.
pub fn stop(work: &Path, password: Option<&str>) -> Result<()> {
    let _operation = crate::work_root_guard::assert_independent_work_root_access(
        work,
        "stop the recovery copy",
    )?;
    stop_locked(work, password)
}

/// Stops the server and deletes the copy. Exports are kept.
pub fn remove(work: &Path, password: Option<&str>) -> Result<()> {
    let _operation = crate::work_root_guard::assert_independent_work_root_access(
        work,
        "remove the recovery copy",
    )?;
    stop_locked(work, password)?;
    // An interrupted copy's construction folder goes too.
    for dir in [root(work), building(work)] {
        if !dir.exists() {
            continue;
        }
        if crate::safety_io::normalized(&dir)?.parent()
            != Some(crate::safety_io::normalized(work)?.as_path())
        {
            return Err(MigrateError::GateBlocked(
                "the recovery copy isn't directly in the work folder; delete it by hand".into(),
            ));
        }
        std::fs::remove_dir_all(dir)?;
    }
    Ok(())
}

fn resolve_source(opts: &StartOptions) -> Result<(PathBuf, Option<PathBuf>)> {
    // A damaged record only matters when it would have supplied the folder.
    let recorded = match (
        crate::cutover_wizard::rolled_back_displaced_checked(opts.work_root),
        opts.from,
    ) {
        (Ok(recorded), _) => recorded,
        (Err(e), None) => return Err(e),
        (Err(_), Some(_)) => None,
    };
    let production = opts
        .production_root
        .map(Path::to_path_buf)
        .or_else(|| recorded.as_ref().map(|(_, production)| production.clone()));
    let from = match (opts.from, recorded) {
        (Some(from), _) => from.to_path_buf(),
        (None, Some((displaced, _))) => displaced,
        (None, None) => return Err(MigrateError::GateBlocked(
            "no rollback is recorded in this work folder; name the moved-aside folder with --from"
                .into(),
        )),
    };
    Ok((std::path::absolute(&from)?, production))
}

fn same_path(a: &Path, b: &Path) -> bool {
    match (
        crate::safety_io::normalized(a),
        crate::safety_io::normalized(b),
    ) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// The source's MariaDB folder (the one holding `bin` and `data`). A source
/// is either a XAMPP tree (`<from>\mysql`), such as the install a full-upgrade
/// rollback moved aside, or a bare MariaDB folder (`<from>` itself), such as
/// the `mysql-failed-*` folder a MariaDB switch rollback keeps (pass 30 M4).
fn source_mysql(from: &Path) -> PathBuf {
    if is_bare_mariadb_folder(from) {
        from.to_path_buf()
    } else {
        from.join("mysql")
    }
}

fn is_bare_mariadb_folder(from: &Path) -> bool {
    !from.join("mysql").join("bin").join("mysqld.exe").is_file()
        && from.join("bin").join("mysqld.exe").is_file()
        && from.join("data").is_dir()
}

/// A folder a MariaDB switch rollback kept beside the live one: a bare
/// MariaDB folder named `mysql-failed-*` directly inside the live install.
/// It is no part of the running install, and the recovery copy only reads it
/// (it must also be stopped), so it may be copied from there.
fn is_kept_failed_mariadb(from: &Path, production: &Path) -> bool {
    let named = from
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.to_ascii_lowercase().starts_with("mysql-failed-"));
    named
        && is_bare_mariadb_folder(from)
        && from
            .parent()
            .is_some_and(|parent| same_path(parent, production))
}

/// The source must be a stopped XAMPP tree (or kept MariaDB folder) that is
/// neither the live install nor overlapping the work folder.
fn check_source(from: &Path, work: &Path, production: Option<&Path>) -> Result<()> {
    check_source_layout(from, work, production)?;
    check_source_stopped(from)?;
    check_source_datadir(&source_ini_text(from)?, from, production)?;
    check_data_confined(&source_mysql(from))
}

/// Every table must live inside the MariaDB folder's `data`. An `.isl` pointer
/// (DATA DIRECTORY), a `.sym` database link or a linked folder keeps files
/// elsewhere; a copy carries only the pointer, so a server started on the
/// copy would open, and could write to, the original files. Checked before
/// copying and again before every start of an existing copy.
fn check_data_confined(mysql: &Path) -> Result<()> {
    let Some(problem) =
        crate::mariadb_update::inventory::external_tablespace_blocker_in(&mysql.join("data"))
    else {
        return Ok(());
    };
    // Its first sentence says what was found; the rest is about upgrades.
    let found = problem
        .split_once(". ")
        .map_or(problem.as_str(), |(f, _)| f);
    Err(MigrateError::GateBlocked(format!(
        "{found}. A recovery copy would still use those files where they are, not copies of them, so it isn't \
         made or started; recover by hand (docs/OPERATOR.md)"
    )))
}

fn check_source_layout(from: &Path, work: &Path, production: Option<&Path>) -> Result<()> {
    let mysql = source_mysql(from);
    if !mysql.join("bin").join("mysqld.exe").is_file() || !mysql.join("data").is_dir() {
        return Err(MigrateError::GateBlocked(format!(
            "{} doesn't look like a XAMPP folder or a MariaDB folder (no mysql\\bin\\mysqld.exe and mysql\\data, \
             or bin\\mysqld.exe and data)",
            from.display()
        )));
    }
    crate::safety_io::paths_must_not_overlap(from, work).map_err(|e| {
        MigrateError::GateBlocked(format!("the source and the work folder overlap: {e}"))
    })?;
    if let Some(production) = production.filter(|p| !is_kept_failed_mariadb(from, p)) {
        crate::safety_io::paths_must_not_overlap(from, production).map_err(|_| {
            MigrateError::GateBlocked(format!(
                "{} is (or overlaps) the live XAMPP; the recovery copy only reads a moved-aside install",
                from.display()
            ))
        })?;
    }
    Ok(())
}

fn check_source_stopped(from: &Path) -> Result<()> {
    let running = crate::services::processes_under(from)?;
    if !running.is_empty() {
        let names: Vec<String> = running
            .iter()
            .map(|(pid, path)| {
                format!(
                    "{} (PID {pid})",
                    Path::new(path)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default()
                )
            })
            .collect();
        return Err(MigrateError::GateBlocked(format!(
            "programs are running from {}: {}. It may be a live install; the recovery copy only reads a stopped one",
            from.display(),
            names.join(", ")
        )));
    }
    // A server whose program Windows won't name (a service seen without
    // administrator rights, say) can't be ruled out as this tree's.
    let unidentified = crate::services::database_processes_under(from)?;
    if !unidentified.is_empty() {
        let pids: Vec<String> = unidentified.iter().map(u32::to_string).collect();
        return Err(MigrateError::GateBlocked(format!(
            "a MariaDB server is running that may be the one in {} (PID {}); Windows didn't report where its program is. \
             Run XAMPP Toolbox as administrator so it can be identified, or stop it, then try again",
            from.display(),
            pids.join(", ")
        )));
    }
    Ok(())
}

/// The moved-aside `my.ini`; absent means MariaDB's defaults. One that exists
/// but can't be read would hide a data folder or format setting.
fn source_ini_text(from: &Path) -> Result<String> {
    let path = source_mysql(from).join("bin").join("my.ini");
    match std::fs::read(&path) {
        Ok(bytes) => String::from_utf8(bytes).map_err(|_| {
            MigrateError::GateBlocked(format!(
                "{} isn't UTF-8 text; recover by hand (docs/OPERATOR.md)",
                path.display()
            ))
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(MigrateError::GateBlocked(format!(
            "{} can't be read ({e}); nothing was copied",
            path.display()
        ))),
    }
}

/// Only `mysql\data` is copied, so the source's server must keep its data
/// there. After a rollback the moved-aside `my.ini` still names the place the
/// install was promoted to (the live root), which stands for its own
/// `mysql\data`. Anything else is data the copy would silently miss.
fn check_source_datadir(ini_text: &str, from: &Path, production: Option<&Path>) -> Result<()> {
    let Some(datadir) =
        crate::mariadb_update::ini::server_option(ini_text, "datadir").filter(|d| !d.is_empty())
    else {
        return Ok(());
    };
    let mysql = source_mysql(from);
    let named = Path::new(&datadir);
    let resolved = if named.is_absolute() {
        named.to_path_buf()
    } else {
        mysql.join(named)
    };
    let standard = |root: &Path| {
        same_datadir(
            &fwd(&lexically_clean(&resolved)),
            &root.join("mysql").join("data"),
        )
    };
    // A bare MariaDB folder ran as `<install>\mysql` before it was set aside,
    // so its my.ini names that install's `mysql\data`, which stands for its
    // own `data` (as the live root does for a moved-aside install).
    let ran_as = is_bare_mariadb_folder(from)
        .then(|| from.parent())
        .flatten();
    if same_datadir(&fwd(&lexically_clean(&resolved)), &mysql.join("data"))
        || production.is_some_and(standard)
        || ran_as.is_some_and(standard)
    {
        return Ok(());
    }
    Err(MigrateError::GateBlocked(format!(
        "the moved-aside my.ini keeps its data in {datadir}, not {}; the recovery copy only copies that \
         folder. Recover by hand (docs/OPERATOR.md){}",
        mysql.join("data").display(),
        if production.is_none() { ", or name the live install with --xampp-root if that's where it pointed" } else { "" }
    )))
}

/// `a/b/../c` as `a/c`, without touching the disk.
fn lexically_clean(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn copy(from: &Path, work: &Path, port: u16) -> Result<()> {
    let original = source_ini_text(from)?;
    let carried = data_format_options(&original)?;
    let source_mysql = source_mysql(from);
    let needed = crate::disk::checked_dir_size(&source_mysql).map_err(|e| {
        MigrateError::GateBlocked(format!(
            "{} can't be measured ({e}); nothing was copied",
            source_mysql.display()
        ))
    })? + COPY_MARGIN;
    let free = crate::disk::free_space(work).ok_or_else(|| {
        MigrateError::GateBlocked(
            "the work folder's free space can't be read; nothing was copied".into(),
        )
    })?;
    if free < needed {
        return Err(MigrateError::GateBlocked(format!(
            "not enough free space in the work folder for the recovery copy ({} MB needed, {} MB free)",
            needed >> 20,
            free >> 20
        )));
    }
    // Left over from an interrupted copy: never published, so ours to clear.
    let partial = building(work);
    if partial.exists() {
        std::fs::remove_dir_all(&partial)?;
    }
    let result = build_copy(from, work, port, &carried, &partial)
        .and_then(|()| Ok(std::fs::rename(&partial, root(work))?));
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&partial);
    }
    result
}

/// The whole copy (mysql tree, tmp, generated my.ini, record) inside
/// `partial`; its paths already name the published folder.
fn build_copy(
    from: &Path,
    work: &Path,
    port: u16,
    carried: &[(&str, String)],
    partial: &Path,
) -> Result<()> {
    let source_mysql = source_mysql(from);
    std::fs::create_dir_all(partial)?;
    crate::jobs::report_progress(&format!(
        "Copying {} into the work folder",
        source_mysql.display()
    ));
    let mysql = partial.join("mysql");
    crate::php_update::prepare::copy_tree(&source_mysql, &mysql)?;
    // Option files MariaDB looks for by default; the copy must not read the
    // source's (bin\my.ini is replaced below).
    for name in ["my.ini", "my.cnf", "data/my.ini", "data/my.cnf"] {
        let _ = std::fs::remove_file(mysql.join(name));
    }
    std::fs::create_dir_all(partial.join("tmp"))?;
    let dir = root(work);
    let text = generated_ini(&dir, port, carried);
    check_generated_ini(&text, &dir)?;
    std::fs::create_dir_all(mysql.join("bin"))?;
    crate::safety_io::atomic_write(&mysql.join("bin").join("my.ini"), text.as_bytes())?;
    let source = Source {
        from: from.to_path_buf(),
        port,
        copied_at: Utc::now(),
    };
    crate::safety_io::atomic_write(
        &partial.join("source.json"),
        &serde_json::to_vec_pretty(&source)?,
    )?;
    Ok(())
}

/// The data-format settings of the source's `my.ini`. A value that is a
/// path (an absolute `innodb_data_file_path`, say) can't be carried safely.
fn data_format_options(text: &str) -> Result<Vec<(&'static str, String)>> {
    let mut out = Vec::new();
    for name in DATA_FORMAT_OPTIONS {
        let Some(value) =
            crate::mariadb_update::ini::server_option(text, name).filter(|v| !v.is_empty())
        else {
            continue;
        };
        if !value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_:;.+-".contains(c))
            || value.contains(":/")
        {
            return Err(MigrateError::GateBlocked(format!(
                "the moved-aside my.ini sets {name} = {value}, which the recovery copy can't carry over; recover by hand (docs/OPERATOR.md)"
            )));
        }
        out.push((name, value));
    }
    Ok(out)
}

fn fwd(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_owned()
}

fn generated_ini(dir: &Path, port: u16, carried: &[(&str, String)]) -> String {
    let root = fwd(dir);
    let mysql = format!("{root}/mysql");
    let data = format!("{mysql}/data");
    let mut text = format!(
        "# Written by XAMPP Toolbox for the recovery copy; every path is inside it.\n\
         [mysqld]\n\
         basedir=\"{mysql}\"\n\
         datadir=\"{data}\"\n\
         innodb_data_home_dir=\"{data}\"\n\
         innodb_log_group_home_dir=\"{data}\"\n\
         plugin_dir=\"{mysql}/lib/plugin\"\n\
         tmpdir=\"{root}/tmp\"\n\
         log_error=\"{data}/recovery-copy.err\"\n\
         pid_file=\"{data}/recovery-copy.pid\"\n\
         port={port}\n\
         bind-address=127.0.0.1\n\
         skip-log-bin\n\
         skip-slave-start\n\
         event_scheduler=OFF\n"
    );
    for (name, value) in carried {
        text.push_str(&format!("{name}={value}\n"));
    }
    text.push_str(&format!("[client]\nport={port}\n"));
    text
}

/// Every path-valued line must be inside the copy, and the server must only
/// listen on loopback.
fn check_generated_ini(text: &str, dir: &Path) -> Result<()> {
    let root = fwd(dir).to_ascii_lowercase();
    let mut bind_ok = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('#') || line.starts_with('[') || line.is_empty() {
            continue;
        }
        let (key, value) = line.split_once('=').unwrap_or((line, ""));
        let value = value
            .trim()
            .trim_matches('"')
            .replace('\\', "/")
            .to_ascii_lowercase();
        if key.trim().eq_ignore_ascii_case("bind-address") {
            bind_ok = value == "127.0.0.1";
        }
        if value.contains('/') && !(value == root || value.starts_with(&format!("{root}/"))) {
            return Err(MigrateError::GateBlocked(format!(
                "the recovery copy's my.ini would point outside the copy ({line}); not starting it"
            )));
        }
    }
    if !bind_ok {
        return Err(MigrateError::GateBlocked(
            "the recovery copy's my.ini doesn't bind to 127.0.0.1; not starting it".into(),
        ));
    }
    Ok(())
}

/// The PID of the copy's server, when one this work folder started is up.
fn running(work: &Path, port: u16) -> Result<Option<u32>> {
    let Some(owned) = crate::owned_process::OwnedProcess::load(&identity_path(work)) else {
        return Ok(None);
    };
    if !owned.belongs_to(work, &ini(work), "mysqld.exe") {
        return Err(MigrateError::GateBlocked("the tracked recovery server doesn't belong to this work folder; nothing was sent to it".into()));
    }
    if !owned.matches() {
        let _ = std::fs::remove_file(identity_path(work));
        return Ok(None);
    }
    if !owned.owns_port(port) {
        return Err(MigrateError::GateBlocked(format!(
            "the recovery server is running but isn't listening on port {port}; stop it (recovery-copy stop) and start again"
        )));
    }
    Ok(Some(owned.pid))
}

fn launch(work: &Path, port: u16) -> Result<u32> {
    check_data_confined(&root(work).join("mysql"))?;
    check_generated_ini(&std::fs::read_to_string(ini(work))?, &root(work))?;
    crate::ports::assert_ports_free(&[port]).map_err(MigrateError::GateBlocked)?;
    crate::jobs::report_progress(&format!("Starting the recovery copy on 127.0.0.1:{port}"));
    let exe = mysqld(work);
    let log = root(work)
        .join("mysql")
        .join("data")
        .join("recovery-copy.err");
    let log_from = std::fs::metadata(&log).map(|m| m.len()).unwrap_or(0);
    keep_console_handles_from_children();
    // --defaults-file must come first, and makes it the only option file read.
    let mut child = crate::platform::command(&exe)
        .args([
            &format!("--defaults-file={}", ini(work).display()),
            "--standalone",
        ])
        .current_dir(exe.parent().unwrap_or(work))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let pid = child.id();
    let result = (|| {
        let owned = crate::owned_process::OwnedProcess::capture(pid, &exe, &ini(work))?;
        owned.save(&identity_path(work))?;
        let deadline = Instant::now() + START_TIMEOUT;
        loop {
            if child.try_wait()?.is_some() {
                return Err(MigrateError::GateBlocked(format!(
                    "the recovery copy's MariaDB exited while starting: {}",
                    log_errors(&log, log_from)
                )));
            }
            if owned.owns_port(port) {
                return Ok(pid);
            }
            if Instant::now() >= deadline {
                return Err(MigrateError::GateBlocked(format!(
                    "the recovery copy's MariaDB didn't start listening within {}s: {}",
                    START_TIMEOUT.as_secs(),
                    log_errors(&log, log_from)
                )));
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_file(identity_path(work));
    }
    result
}

/// The server outlives this process. Windows children inherit every
/// inheritable handle, so without this it would hold the caller's output pipe
/// open and `recovery-copy start | more` (or a script reading the output)
/// would wait until the server stopped. Children given explicit stdio still
/// get their own copies.
fn keep_console_handles_from_children() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};
        use windows_sys::Win32::System::Console::{
            GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
        };
        for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            unsafe {
                let handle = GetStdHandle(which);
                if !handle.is_null() {
                    SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
                }
            }
        }
    }
}

fn log_errors(log: &Path, from: u64) -> String {
    let text = std::fs::read(log)
        .ok()
        .map(|b| String::from_utf8_lossy(&b[(from as usize).min(b.len())..]).into_owned())
        .unwrap_or_default();
    let errors: Vec<&str> = text
        .lines()
        .filter(|l| l.contains("[ERROR]"))
        .map(str::trim)
        .collect();
    if errors.is_empty() {
        format!("see {}", log.display())
    } else {
        errors.join(" | ")
    }
}

fn status_of(work: &Path, source: &Source, pid: u32, password: Option<&str>) -> Result<Status> {
    let login = |e: MigrateError| {
        MigrateError::GateBlocked(format!(
            "the recovery copy is running on 127.0.0.1:{}, but the root login failed ({e}). It has the moved-aside \
             install's accounts: set XAMPP_TOOLBOX_DB_PASSWORD to that install's root password and run recovery-copy \
             start again, or stop it with recovery-copy stop",
            source.port
        ))
    };
    let version =
        copy_sql(work, source, password, &["-N", "-e", "SELECT VERSION()"]).map_err(login)?;
    confirm_copy_server(work, source, password)?;
    Ok(Status {
        from: source.from.clone(),
        root: root(work),
        port: source.port,
        pid,
        server_version: version.trim().to_owned(),
        databases: list_databases(work, source, password)?,
    })
}

fn list_databases(work: &Path, source: &Source, password: Option<&str>) -> Result<Vec<String>> {
    let listed = copy_sql(work, source, password, &["-N", "-e", "SHOW DATABASES"])?;
    Ok(listed
        .lines()
        .map(str::trim)
        .filter(|d| !d.is_empty() && !SYSTEM_SCHEMAS.contains(&d.to_ascii_lowercase().as_str()))
        .map(str::to_owned)
        .collect())
}

fn stop_locked(work: &Path, password: Option<&str>) -> Result<()> {
    let Some(owned) = crate::owned_process::OwnedProcess::load(&identity_path(work)) else {
        return Ok(());
    };
    if !owned.belongs_to(work, &ini(work), "mysqld.exe") {
        return Err(MigrateError::GateBlocked("the tracked recovery server doesn't belong to this work folder; nothing was sent to it".into()));
    }
    if owned.matches() {
        // It's a scratch copy: a clean shutdown is nice, not required. It is
        // only sent to the recorded port, once the tracked process owns it and
        // the server there reports the copy's data folder; otherwise the
        // tracked process is ended by its checked identity instead.
        if let Some(source) = recorded_source(work)
            .ok()
            .flatten()
            .filter(|s| owned.owns_port(s.port))
        {
            if confirm_copy_server(work, &source, password).is_ok() {
                crate::jobs::report_progress("Stopping the recovery copy's MariaDB");
                let _ = copy_sql(work, &source, password, &["-e", "SHUTDOWN"]);
            }
        }
        let deadline = Instant::now() + STOP_TIMEOUT;
        while owned.matches() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(200));
        }
        if owned.matches() {
            owned.stop()?;
            std::thread::sleep(Duration::from_millis(500));
        }
        if owned.matches() {
            return Err(MigrateError::GateBlocked(
                "the recovery copy's MariaDB didn't stop; tracking kept".into(),
            ));
        }
    }
    let _ = std::fs::remove_file(identity_path(work));
    Ok(())
}

/// A file name for a database name: anything Windows won't accept becomes `_`.
fn file_stem(name: &str) -> String {
    let stem: String = name
        .chars()
        .map(|c| {
            if c.is_control() || "\\/:*?\"<>|".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let stem = stem.trim_end_matches(['.', ' ']).to_owned();
    if stem.is_empty() {
        "database".into()
    } else {
        stem
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const XAMPP_INI: &str = "[client]\nport=3306\n[mysqld]\nport=3306\nbasedir=\"D:/xampp/mysql\"\n\
        datadir=\"D:/xampp/mysql/data\"\ninnodb_data_home_dir=\"D:/xampp/mysql/data\"\n\
        innodb_data_file_path=ibdata1:10M:autoextend\ninnodb_log_group_home_dir=\"D:/xampp/mysql/data\"\n\
        innodb_log_file_size=5M\ninnodb_page_size = 16k\nplugin_dir=\"D:/xampp/mysql/lib/plugin/\"\n";

    #[test]
    fn only_data_format_settings_are_carried_and_none_is_a_path() {
        let carried = data_format_options(XAMPP_INI).unwrap();
        assert_eq!(
            carried,
            vec![
                ("innodb_page_size", "16k".to_string()),
                ("innodb_log_file_size", "5M".to_string()),
                (
                    "innodb_data_file_path",
                    "ibdata1:10M:autoextend".to_string()
                ),
            ]
        );
        assert!(data_format_options(
            "[mysqld]\ninnodb_data_file_path=D:/xampp/mysql/data/ibdata1:10M\n"
        )
        .is_err());
        assert!(data_format_options("[mysqld]\ninnodb_data_file_path=..\\ibdata1:10M\n").is_err());
    }

    #[test]
    fn the_generated_ini_stays_inside_the_copy() {
        let dir = Path::new(r"C:\work\recovery-copy");
        let text = generated_ini(dir, 3310, &data_format_options(XAMPP_INI).unwrap());
        check_generated_ini(&text, dir).unwrap();
        assert!(!text.to_ascii_lowercase().contains("d:/xampp"), "{text}");
        assert!(text.contains("port=3310") && text.contains("bind-address=127.0.0.1"));
        assert!(text.contains("innodb_page_size=16k"));
    }

    #[test]
    fn a_path_outside_the_copy_or_an_open_bind_is_refused() {
        let dir = Path::new(r"C:\work\recovery-copy");
        let good = generated_ini(dir, 3310, &[]);
        let outside = good.replace(
            "tmpdir=\"C:/work/recovery-copy/tmp\"",
            "tmpdir=\"D:/xampp/tmp\"",
        );
        assert!(check_generated_ini(&outside, dir).is_err());
        let sibling = good.replace(
            "tmpdir=\"C:/work/recovery-copy/tmp\"",
            "tmpdir=\"C:/work/recovery-copy-other\"",
        );
        assert!(check_generated_ini(&sibling, dir).is_err());
        let open = good.replace("bind-address=127.0.0.1", "bind-address=0.0.0.0");
        assert!(check_generated_ini(&open, dir).is_err());
    }

    fn scratch_work(tag: &str) -> PathBuf {
        let work = std::env::temp_dir().join(format!(
            "xampp-recovery-{tag}-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(root(&work).join("mysql").join("bin")).unwrap();
        work
    }

    fn client_args(work: &Path, source: &Source) -> Vec<String> {
        let (command, _defaults) = crate::mariadb_update::switch::client_at(
            &root(work),
            "mysql.exe",
            &client_endpoint(source),
            Some("pw"),
        )
        .unwrap();
        command
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn copy_clients_use_the_recorded_port_whatever_the_copys_my_ini_says() {
        let work = scratch_work("bound");
        let source = Source {
            from: work.join("displaced"),
            port: 3310,
            copied_at: Utc::now(),
        };
        crate::safety_io::atomic_write(&source_path(&work), &serde_json::to_vec(&source).unwrap())
            .unwrap();
        let recorded = recorded_source(&work).unwrap().unwrap();
        // Edited to production's port, then deleted: neither moves the client.
        std::fs::write(
            ini(&work),
            "[client]\nport=3306\nhost=192.0.2.1\n[mysqld]\nport=3306\n",
        )
        .unwrap();
        for args in [client_args(&work, &recorded), {
            std::fs::remove_file(ini(&work)).unwrap();
            client_args(&work, &recorded)
        }] {
            assert!(args.contains(&"--port=3310".to_string()), "{args:?}");
            assert!(args.contains(&"--host=127.0.0.1".to_string()), "{args:?}");
            assert!(args.contains(&"--protocol=tcp".to_string()), "{args:?}");
            assert!(
                !args
                    .iter()
                    .any(|a| a.contains("3306") || a.contains("192.0.2.1")),
                "{args:?}"
            );
        }
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn a_missing_damaged_or_portless_record_never_falls_back_to_a_default_server() {
        let work = scratch_work("record");
        assert!(recorded_source(&work).unwrap().is_none(), "no copy yet");
        std::fs::write(source_path(&work), b"{\"from\":\"C:/x\",\"po").unwrap();
        assert!(recorded_source(&work).is_err(), "truncated record");
        let seen = overview(&work);
        assert!(
            seen.copy.is_none() && seen.unusable.is_some(),
            "the overview shows no usable copy, only one to remove"
        );
        let refused = export(&work, &[], None).unwrap_err().to_string();
        assert!(
            refused.contains("damaged") && refused.contains("nothing was sent"),
            "{refused}"
        );
        std::fs::write(
            source_path(&work),
            br#"{"from":"C:/x","port":0,"copied_at":"2026-11-06T00:00:00Z"}"#,
        )
        .unwrap();
        assert!(recorded_source(&work)
            .unwrap_err()
            .to_string()
            .contains("no port"));
        assert!(export(&work, &[], None).is_err());
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn a_source_keeping_its_data_outside_its_own_mysql_data_is_refused() {
        let from = Path::new(r"C:\old\xampp-displaced-promoted-1");
        let live = Path::new(r"D:\xampp");
        let ini = |datadir: &str| format!("[mysqld]\ndatadir=\"{datadir}\"\n");
        check_source_datadir("", from, None).unwrap();
        check_source_datadir("[mysqld]\nport=3306\n", from, None).unwrap();
        check_source_datadir(
            &ini("C:/old/xampp-displaced-promoted-1/mysql/data"),
            from,
            None,
        )
        .unwrap();
        check_source_datadir(&ini("data"), from, None).unwrap();
        check_source_datadir(&ini("bin/../data/"), from, None).unwrap();
        // Promoted to the live root and moved aside: the ini still names it.
        check_source_datadir(&ini("D:/xampp/mysql/data"), from, Some(live)).unwrap();
        let refused = check_source_datadir(&ini("D:/xampp/mysql/data"), from, None)
            .unwrap_err()
            .to_string();
        assert!(refused.contains("--xampp-root"), "{refused}");
        assert!(check_source_datadir(&ini("E:/databases/shop"), from, Some(live)).is_err());
        assert!(check_source_datadir(&ini("../data2"), from, Some(live)).is_err());
        assert!(check_source_datadir(
            &ini("D:/xampp/mysql/data/../../other/mysql/data"),
            from,
            Some(live)
        )
        .is_err());
    }

    #[test]
    fn only_the_copys_own_data_folder_counts_as_the_copy() {
        let expected = Path::new(r"C:\work\recovery-copy\mysql\data");
        assert!(same_datadir(r"C:\work\recovery-copy\mysql\data\", expected));
        assert!(same_datadir("c:/work/recovery-copy/mysql/data/", expected));
        assert!(
            !same_datadir(r"D:\xampp\mysql\data\", expected),
            "production"
        );
        assert!(!same_datadir(
            r"C:\work\recovery-copy\mysql\data-other\",
            expected
        ));
        assert!(!same_datadir("", expected));
        // The mysql client's batch output doubles every backslash.
        assert!(same_datadir(
            r"C:\\work\\recovery-copy\\mysql\\data\\",
            expected
        ));
    }

    fn fake_source(base: &Path) -> PathBuf {
        let from = base.join("xampp-displaced-promoted-1");
        std::fs::create_dir_all(from.join("mysql/bin")).unwrap();
        std::fs::create_dir_all(from.join("mysql/data/shop")).unwrap();
        std::fs::write(from.join("mysql/bin/mysqld.exe"), b"").unwrap();
        std::fs::write(from.join("mysql/bin/my.ini"), "[mysqld]\nport=3306\n").unwrap();
        std::fs::write(from.join("mysql/data/shop/orders.ibd"), b"rows").unwrap();
        from
    }

    #[test]
    fn a_copy_is_published_whole_with_its_record_or_not_at_all() {
        let base = std::env::temp_dir().join(format!(
            "xampp-recovery-publish-{:016x}",
            rand::random::<u64>()
        ));
        let from = fake_source(&base);
        let work = base.join("work");
        std::fs::create_dir_all(&work).unwrap();

        // The final rename fails (something is in the way): nothing half-made stays.
        std::fs::create_dir_all(root(&work).join("in-the-way")).unwrap();
        assert!(copy(&from, &work, DEFAULT_PORT).is_err());
        assert!(!building(&work).exists(), "the construction is cleared");
        assert!(!source_path(&work).exists());
        std::fs::remove_dir_all(root(&work)).unwrap();

        copy(&from, &work, DEFAULT_PORT).unwrap();
        assert!(!building(&work).exists());
        assert_eq!(recorded_source(&work).unwrap().unwrap().port, DEFAULT_PORT);
        check_generated_ini(&std::fs::read_to_string(ini(&work)).unwrap(), &root(&work)).unwrap();
        assert_eq!(
            std::fs::read(root(&work).join("mysql/data/shop/orders.ibd")).unwrap(),
            b"rows"
        );
        assert!(root(&work).join("tmp").is_dir());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn an_unfinished_copy_is_shown_as_removable_and_never_built_upon() {
        let base = std::env::temp_dir().join(format!(
            "xampp-recovery-unfinished-{:016x}",
            rand::random::<u64>()
        ));
        let from = fake_source(&base);
        let work = base.join("work");
        // What an older version left when interrupted after publishing mysql.
        std::fs::create_dir_all(root(&work).join("mysql/data")).unwrap();
        std::fs::create_dir_all(building(&work).join("mysql")).unwrap();
        let seen = overview(&work);
        assert!(seen.copy.is_none());
        let reason = seen.unusable.expect("the leftover is reported");
        assert!(reason.contains("remove it"), "{reason}");

        let refused = start(
            &StartOptions {
                work_root: &work,
                from: Some(&from),
                production_root: None,
                port: DEFAULT_PORT,
            },
            None,
        )
        .unwrap_err()
        .to_string();
        assert!(refused.contains("Remove the copy"), "{refused}");
        assert!(!source_path(&work).exists(), "nothing was copied over it");

        // A damaged record is also offered for removal, with why.
        std::fs::write(source_path(&work), b"{\"from\":").unwrap();
        assert!(overview(&work).unusable.unwrap().contains("damaged"));

        remove(&work, None).unwrap();
        assert!(!root(&work).exists() && !building(&work).exists());
        let seen = overview(&work);
        assert!(seen.copy.is_none() && seen.unusable.is_none());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn exports_are_budgeted_against_measured_free_space_before_they_start() {
        let sizes = parse_database_sizes("shop\t1048576\r\nmy db\t0\nmysql\t2048\n").unwrap();
        // Data plus indexes, doubled for --hex-blob.
        assert_eq!(sizes["shop"], 2 << 20);
        assert_eq!(sizes["my db"], 0);
        assert!(crate::backup::DATABASE_SIZES_SQL.contains("SUM(DATA_LENGTH + INDEX_LENGTH)"));
        assert!(parse_database_sizes("shop\tNULL\n").is_err());
        assert!(parse_database_sizes("garbled\n").is_err());
        assert!(parse_database_sizes("").unwrap().is_empty());

        let estimate = 1 << 20;
        check_export_capacity(Some(estimate + EXPORT_MARGIN), estimate).unwrap();
        let short = check_export_capacity(Some(estimate + EXPORT_MARGIN - 1), estimate)
            .unwrap_err()
            .to_string();
        assert!(short.contains("not enough free space"), "{short}");
        assert!(check_export_capacity(None, 0)
            .unwrap_err()
            .to_string()
            .contains("can't be read"));
    }

    #[test]
    fn export_file_names_are_valid_on_windows() {
        assert_eq!(file_stem("shop"), "shop");
        assert_eq!(file_stem("a/b:c?"), "a_b_c_");
        assert_eq!(file_stem("..."), "database");
    }

    #[test]
    fn tables_kept_outside_the_data_folder_are_never_copied_or_started() {
        let base =
            std::env::temp_dir().join(format!("xampp-recovery-isl-{:016x}", rand::random::<u64>()));
        let from = base.join("xampp-displaced-promoted-1");
        let work = base.join("work");
        let external = base.join("db-tables").join("shop").join("orders.ibd");
        std::fs::create_dir_all(from.join("mysql/bin")).unwrap();
        std::fs::create_dir_all(from.join("mysql/data/shop")).unwrap();
        std::fs::create_dir_all(external.parent().unwrap()).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(from.join("mysql/bin/mysqld.exe"), b"").unwrap();
        // A conventional data folder: its my.ini datadir passes.
        std::fs::write(
            from.join("mysql/bin/my.ini"),
            "[mysqld]\ndatadir=\"data\"\n",
        )
        .unwrap();
        std::fs::write(from.join("mysql/data/shop/customers.ibd"), b"inside").unwrap();
        check_source(&from, &work, None).unwrap();
        std::fs::write(&external, b"original external tablespace").unwrap();
        std::fs::write(
            from.join("mysql/data/shop/orders.isl"),
            fwd(&external).as_bytes(),
        )
        .unwrap();
        let refused = check_source(&from, &work, None).unwrap_err().to_string();
        assert!(
            refused.contains("orders.isl") && refused.contains("isn't made or started"),
            "{refused}"
        );
        assert!(!refused.contains("upgrade"), "{refused}");
        let refused = start(
            &StartOptions {
                work_root: &work,
                from: Some(&from),
                production_root: None,
                port: DEFAULT_PORT,
            },
            None,
        )
        .unwrap_err()
        .to_string();
        assert!(refused.contains("orders.isl"), "{refused}");
        assert!(!root(&work).exists(), "nothing was copied");

        // A copy made before this check, already in the work folder.
        let copied = root(&work).join("mysql/data/shop");
        std::fs::create_dir_all(&copied).unwrap();
        std::fs::write(copied.join("orders.isl"), fwd(&external).as_bytes()).unwrap();
        let refused = launch(&work, DEFAULT_PORT).unwrap_err().to_string();
        assert!(refused.contains("orders.isl"), "{refused}");
        assert!(!identity_path(&work).exists(), "no server was started");
        assert_eq!(
            std::fs::read(&external).unwrap(),
            b"original external tablespace"
        );
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn the_source_must_be_a_stopped_xampp_tree_apart_from_production_and_work() {
        let base =
            std::env::temp_dir().join(format!("xampp-recovery-src-{:016x}", rand::random::<u64>()));
        let from = base.join("xampp-displaced-promoted-1");
        let work = base.join("work");
        std::fs::create_dir_all(from.join("mysql/bin")).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        assert!(
            check_source_layout(&from, &work, None).is_err(),
            "no mysqld.exe or data yet"
        );
        std::fs::write(from.join("mysql/bin/mysqld.exe"), b"").unwrap();
        std::fs::create_dir_all(from.join("mysql/data")).unwrap();
        check_source_layout(&from, &work, Some(&base.join("xampp"))).unwrap();
        assert!(
            check_source_layout(&from, &work, Some(&from)).is_err(),
            "the live install itself"
        );
        assert!(
            check_source_layout(&from, &from.join("work"), None).is_err(),
            "work inside the source"
        );
        std::fs::remove_dir_all(base).unwrap();
    }

    /// Pass 30 M4: the folder a MariaDB switch rollback keeps beside the live
    /// one (bin and data at its top) is a source the copy accepts, even
    /// though it sits inside the live install; nothing else there is.
    #[test]
    fn the_failed_mariadb_folder_a_switch_rollback_kept_can_be_copied() {
        let base = std::env::temp_dir().join(format!(
            "xampp-recovery-failed-{:016x}",
            rand::random::<u64>()
        ));
        let live = base.join("xampp");
        let from = live.join("mysql-failed-11.4.5-20261121-120000");
        let work = base.join("work");
        std::fs::create_dir_all(from.join("bin")).unwrap();
        std::fs::create_dir_all(from.join("data/shop")).unwrap();
        std::fs::create_dir_all(live.join("mysql/bin")).unwrap();
        std::fs::create_dir_all(live.join("mysql/data")).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(from.join("bin/mysqld.exe"), b"").unwrap();
        std::fs::write(live.join("mysql/bin/mysqld.exe"), b"").unwrap();
        // It ran as the live install's mysql, so its my.ini names that.
        let live_data = fwd(&live.join("mysql/data"));
        std::fs::write(
            from.join("bin/my.ini"),
            format!("[mysqld]\ndatadir=\"{live_data}\"\n"),
        )
        .unwrap();
        std::fs::write(from.join("data/shop/orders.ibd"), b"newer rows").unwrap();

        check_source(&from, &work, Some(&live)).unwrap();
        check_source(&from, &work, None).unwrap();
        // Other folders inside the live install stay refused.
        let renamed = live.join("mysql-old");
        std::fs::create_dir_all(renamed.join("bin")).unwrap();
        std::fs::create_dir_all(renamed.join("data")).unwrap();
        std::fs::write(renamed.join("bin/mysqld.exe"), b"").unwrap();
        assert!(check_source_layout(&renamed, &work, Some(&live)).is_err());
        assert!(check_source_layout(&live.join("mysql"), &work, Some(&live)).is_err());

        copy(&from, &work, DEFAULT_PORT).unwrap();
        assert_eq!(
            std::fs::read(root(&work).join("mysql/data/shop/orders.ibd")).unwrap(),
            b"newer rows"
        );
        check_generated_ini(&std::fs::read_to_string(ini(&work)).unwrap(), &root(&work)).unwrap();
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn a_damaged_rollback_record_is_named_not_read_as_nothing_to_recover() {
        let work = std::env::temp_dir().join(format!(
            "xampp-recovery-record-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(work.join("cutover-wizard")).unwrap();
        assert!(
            overview(&work).rollback_record_problem.is_none(),
            "no record at all is fine"
        );
        std::fs::write(
            work.join("cutover-wizard/rollback-recovery.json"),
            "{ truncated",
        )
        .unwrap();
        let o = overview(&work);
        assert!(o.recorded_from.is_none());
        let problem = o.rollback_record_problem.expect("the damage is reported");
        assert!(
            problem.contains("is damaged") && problem.contains("name that folder"),
            "{problem}"
        );
        // Naming the folder explicitly still works.
        let opts = StartOptions {
            work_root: &work,
            from: Some(Path::new(r"D:\xampp-displaced-x")),
            production_root: None,
            port: DEFAULT_PORT,
        };
        assert!(resolve_source(&opts).is_ok());
        let without = StartOptions { from: None, ..opts };
        let refused = resolve_source(&without).unwrap_err().to_string();
        assert!(refused.contains("is damaged"), "{refused}");
        std::fs::remove_dir_all(work).unwrap();
    }
}
