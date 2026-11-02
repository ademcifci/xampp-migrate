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
const DATA_FORMAT_OPTIONS: [&str; 6] = [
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
    /// The copy in the work folder, if one exists.
    pub copy: Option<Source>,
    pub running: bool,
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
    let copy = load_source(work);
    let running = copy.is_some()
        && crate::owned_process::OwnedProcess::load(&identity_path(work))
            .is_some_and(|owned| owned.belongs_to(work, &ini(work), "mysqld.exe") && owned.matches());
    Overview {
        recorded_from: crate::cutover_wizard::rolled_back_displaced(work).map(|(from, _)| from),
        copy,
        running,
        exports: earlier_exports(work),
    }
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
            ExportReport { dir: e.path(), files }
        })
        .collect();
    out.sort_by(|a, b| b.dir.cmp(&a.dir));
    out
}

fn root(work: &Path) -> PathBuf {
    work.join(DIR)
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

fn load_source(work: &Path) -> Option<Source> {
    serde_json::from_slice(&std::fs::read(source_path(work)).ok()?).ok()
}

/// Copies the moved-aside `mysql` folder (first time only), starts it and
/// checks the root login. A copy that is already running is reported as is.
pub fn start(opts: &StartOptions, password: Option<&str>) -> Result<Status> {
    let work = opts.work_root;
    let _operation = crate::work_root_guard::assert_independent_work_root_access(work, "start the recovery copy")?;
    let (from, production) = resolve_source(opts)?;
    match load_source(work) {
        Some(existing) if !same_path(&existing.from, &from) => {
            return Err(MigrateError::GateBlocked(format!(
                "a recovery copy of {} already exists; remove it (recovery-copy remove) before copying another folder",
                existing.from.display()
            )));
        }
        Some(_) => {}
        None => {
            check_source(&from, work, production.as_deref())?;
            copy(&from, work, opts.port)?;
        }
    }
    let source = load_source(work).ok_or_else(|| MigrateError::Other("the recovery copy's source record is missing".into()))?;
    let pid = match running(work, source.port)? {
        Some(pid) => pid,
        None => launch(work, source.port)?,
    };
    status_of(work, &source, pid, password)
}

/// Exports `databases` (default: every non-system database) to one SQL file
/// each, under `recovery-copy-exports\<time>` so removing the copy keeps them.
pub fn export(work: &Path, databases: &[String], password: Option<&str>) -> Result<ExportReport> {
    let _operation = crate::work_root_guard::assert_independent_work_root_access(work, "export from the recovery copy")?;
    let source = load_source(work).ok_or_else(|| MigrateError::GateBlocked("there's no recovery copy; run recovery-copy start first".into()))?;
    if running(work, source.port)?.is_none() {
        return Err(MigrateError::GateBlocked("the recovery copy isn't running; run recovery-copy start first".into()));
    }
    let available = list_databases(work, password)?;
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
    let dir = exports_root(work).join(chrono::Local::now().format("%Y%m%d-%H%M%S").to_string());
    std::fs::create_dir_all(&dir)?;
    let mut files = Vec::new();
    for (i, name) in chosen.iter().enumerate() {
        crate::jobs::check_cancelled()?;
        crate::jobs::report_progress(&format!("Exporting {name} from the recovery copy"));
        let file = dir.join(format!("{:02}-{}.sql", i + 1, file_stem(name)));
        crate::jobs::mysqldump_database(&root(work), name, &file, password)?;
        files.push(file);
    }
    Ok(ExportReport { dir, files })
}

/// Stops the copy's server. The copy stays for another start. Without the
/// right password the server is ended instead of shut down; it's a scratch copy.
pub fn stop(work: &Path, password: Option<&str>) -> Result<()> {
    let _operation = crate::work_root_guard::assert_independent_work_root_access(work, "stop the recovery copy")?;
    stop_locked(work, password)
}

/// Stops the server and deletes the copy. Exports are kept.
pub fn remove(work: &Path, password: Option<&str>) -> Result<()> {
    let _operation = crate::work_root_guard::assert_independent_work_root_access(work, "remove the recovery copy")?;
    stop_locked(work, password)?;
    let dir = root(work);
    if !dir.exists() {
        return Ok(());
    }
    if crate::safety_io::normalized(&dir)?.parent() != Some(crate::safety_io::normalized(work)?.as_path()) {
        return Err(MigrateError::GateBlocked("the recovery copy isn't directly in the work folder; delete it by hand".into()));
    }
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

fn resolve_source(opts: &StartOptions) -> Result<(PathBuf, Option<PathBuf>)> {
    let recorded = crate::cutover_wizard::rolled_back_displaced(opts.work_root);
    let production = opts
        .production_root
        .map(Path::to_path_buf)
        .or_else(|| recorded.as_ref().map(|(_, production)| production.clone()));
    let from = match (opts.from, recorded) {
        (Some(from), _) => from.to_path_buf(),
        (None, Some((displaced, _))) => displaced,
        (None, None) => {
            return Err(MigrateError::GateBlocked(
                "no rollback is recorded in this work folder; name the moved-aside folder with --from".into(),
            ))
        }
    };
    Ok((std::path::absolute(&from)?, production))
}

fn same_path(a: &Path, b: &Path) -> bool {
    match (crate::safety_io::normalized(a), crate::safety_io::normalized(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// The source must be a stopped XAMPP tree that is neither the live install
/// nor overlapping the work folder.
fn check_source(from: &Path, work: &Path, production: Option<&Path>) -> Result<()> {
    let bin = from.join("mysql").join("bin");
    if !bin.join("mysqld.exe").is_file() || !from.join("mysql").join("data").is_dir() {
        return Err(MigrateError::GateBlocked(format!(
            "{} doesn't look like a XAMPP folder (no mysql\\bin\\mysqld.exe or mysql\\data)",
            from.display()
        )));
    }
    crate::safety_io::paths_must_not_overlap(from, work)
        .map_err(|e| MigrateError::GateBlocked(format!("the source and the work folder overlap: {e}")))?;
    if let Some(production) = production {
        crate::safety_io::paths_must_not_overlap(from, production).map_err(|_| {
            MigrateError::GateBlocked(format!(
                "{} is (or overlaps) the live XAMPP; the recovery copy only reads a moved-aside install",
                from.display()
            ))
        })?;
    }
    let running = crate::services::processes_under(from)?;
    if !running.is_empty() {
        let names: Vec<String> = running
            .iter()
            .map(|(pid, path)| format!("{} (PID {pid})", Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()))
            .collect();
        return Err(MigrateError::GateBlocked(format!(
            "programs are running from {}: {}. It may be a live install; the recovery copy only reads a stopped one",
            from.display(),
            names.join(", ")
        )));
    }
    Ok(())
}

fn copy(from: &Path, work: &Path, port: u16) -> Result<()> {
    let original = std::fs::read_to_string(from.join("mysql").join("bin").join("my.ini")).unwrap_or_default();
    let carried = data_format_options(&original)?;
    let source_mysql = from.join("mysql");
    let needed = crate::disk::dir_size(&source_mysql) + COPY_MARGIN;
    if let Some(free) = crate::disk::free_space(work) {
        if free < needed {
            return Err(MigrateError::GateBlocked(format!(
                "not enough free space in the work folder for the recovery copy ({} MB needed, {} MB free)",
                needed >> 20,
                free >> 20
            )));
        }
    }
    let dir = root(work);
    let partial = dir.join("mysql.partial");
    if partial.exists() {
        std::fs::remove_dir_all(&partial)?;
    }
    std::fs::create_dir_all(&dir)?;
    crate::jobs::report_progress(&format!("Copying {} into the work folder", source_mysql.display()));
    crate::php_update::prepare::copy_tree(&source_mysql, &partial)?;
    // Option files MariaDB looks for by default; the copy must not read the
    // source's (bin\my.ini is replaced below).
    for name in ["my.ini", "my.cnf", "data/my.ini", "data/my.cnf"] {
        let _ = std::fs::remove_file(partial.join(name));
    }
    std::fs::rename(&partial, dir.join("mysql"))?;
    std::fs::create_dir_all(dir.join("tmp"))?;
    let text = generated_ini(&dir, port, &carried);
    check_generated_ini(&text, &dir)?;
    crate::safety_io::atomic_write(&ini(work), text.as_bytes())?;
    let source = Source { from: from.to_path_buf(), port, copied_at: Utc::now() };
    crate::safety_io::atomic_write(&source_path(work), &serde_json::to_vec_pretty(&source)?)?;
    Ok(())
}

/// The data-format settings of the source's `my.ini`. A value that is a
/// path (an absolute `innodb_data_file_path`, say) can't be carried safely.
fn data_format_options(text: &str) -> Result<Vec<(&'static str, String)>> {
    let mut out = Vec::new();
    for name in DATA_FORMAT_OPTIONS {
        let Some(value) = crate::mariadb_update::ini::server_option(text, name).filter(|v| !v.is_empty()) else {
            continue;
        };
        if !value.chars().all(|c| c.is_ascii_alphanumeric() || "_:;.+-".contains(c)) || value.contains(":/") {
            return Err(MigrateError::GateBlocked(format!(
                "the moved-aside my.ini sets {name} = {value}, which the recovery copy can't carry over; recover by hand (docs/OPERATOR.md)"
            )));
        }
        out.push((name, value));
    }
    Ok(out)
}

fn fwd(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_owned()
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
        let value = value.trim().trim_matches('"').replace('\\', "/").to_ascii_lowercase();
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
        return Err(MigrateError::GateBlocked("the recovery copy's my.ini doesn't bind to 127.0.0.1; not starting it".into()));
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
    check_generated_ini(&std::fs::read_to_string(ini(work))?, &root(work))?;
    crate::ports::assert_ports_free(&[port]).map_err(MigrateError::GateBlocked)?;
    crate::jobs::report_progress(&format!("Starting the recovery copy on 127.0.0.1:{port}"));
    let exe = mysqld(work);
    let log = root(work).join("mysql").join("data").join("recovery-copy.err");
    let log_from = std::fs::metadata(&log).map(|m| m.len()).unwrap_or(0);
    keep_console_handles_from_children();
    // --defaults-file must come first, and makes it the only option file read.
    let mut child = crate::platform::command(&exe)
        .args([&format!("--defaults-file={}", ini(work).display()), "--standalone"])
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
        use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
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
    let text = std::fs::read(log).ok().map(|b| String::from_utf8_lossy(&b[(from as usize).min(b.len())..]).into_owned()).unwrap_or_default();
    let errors: Vec<&str> = text.lines().filter(|l| l.contains("[ERROR]")).map(str::trim).collect();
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
    let version = crate::mariadb_update::switch::sql(&root(work), "mysql.exe", password, &["-N", "-e", "SELECT VERSION()"]).map_err(login)?;
    Ok(Status {
        from: source.from.clone(),
        root: root(work),
        port: source.port,
        pid,
        server_version: version.trim().to_owned(),
        databases: list_databases(work, password)?,
    })
}

fn list_databases(work: &Path, password: Option<&str>) -> Result<Vec<String>> {
    let listed = crate::mariadb_update::switch::sql(&root(work), "mysql.exe", password, &["-N", "-e", "SHOW DATABASES"])?;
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
        // It's a scratch copy: a clean shutdown is nice, not required.
        if load_source(work).is_some_and(|s| owned.owns_port(s.port)) {
            crate::jobs::report_progress("Stopping the recovery copy's MariaDB");
            let _ = crate::mariadb_update::switch::sql(&root(work), "mysql.exe", password, &["-e", "SHUTDOWN"]);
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
            return Err(MigrateError::GateBlocked("the recovery copy's MariaDB didn't stop; tracking kept".into()));
        }
    }
    let _ = std::fs::remove_file(identity_path(work));
    Ok(())
}

/// A file name for a database name: anything Windows won't accept becomes `_`.
fn file_stem(name: &str) -> String {
    let stem: String = name
        .chars()
        .map(|c| if c.is_control() || "\\/:*?\"<>|".contains(c) { '_' } else { c })
        .collect();
    let stem = stem.trim_end_matches(['.', ' ']).to_owned();
    if stem.is_empty() { "database".into() } else { stem }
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
                ("innodb_data_file_path", "ibdata1:10M:autoextend".to_string()),
            ]
        );
        assert!(data_format_options("[mysqld]\ninnodb_data_file_path=D:/xampp/mysql/data/ibdata1:10M\n").is_err());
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
        let outside = good.replace("tmpdir=\"C:/work/recovery-copy/tmp\"", "tmpdir=\"D:/xampp/tmp\"");
        assert!(check_generated_ini(&outside, dir).is_err());
        let sibling = good.replace("tmpdir=\"C:/work/recovery-copy/tmp\"", "tmpdir=\"C:/work/recovery-copy-other\"");
        assert!(check_generated_ini(&sibling, dir).is_err());
        let open = good.replace("bind-address=127.0.0.1", "bind-address=0.0.0.0");
        assert!(check_generated_ini(&open, dir).is_err());
    }

    #[test]
    fn export_file_names_are_valid_on_windows() {
        assert_eq!(file_stem("shop"), "shop");
        assert_eq!(file_stem("a/b:c?"), "a_b_c_");
        assert_eq!(file_stem("..."), "database");
    }

    #[test]
    fn the_source_must_be_a_stopped_xampp_tree_apart_from_production_and_work() {
        let base = std::env::temp_dir().join(format!("xampp-recovery-src-{:016x}", rand::random::<u64>()));
        let from = base.join("xampp-displaced-promoted-1");
        let work = base.join("work");
        std::fs::create_dir_all(from.join("mysql/bin")).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        assert!(check_source(&from, &work, None).is_err(), "no mysqld.exe or data yet");
        std::fs::write(from.join("mysql/bin/mysqld.exe"), b"").unwrap();
        std::fs::create_dir_all(from.join("mysql/data")).unwrap();
        check_source(&from, &work, Some(&base.join("xampp"))).unwrap();
        assert!(check_source(&from, &work, Some(&from)).is_err(), "the live install itself");
        assert!(check_source(&from, &from.join("work"), None).is_err(), "work inside the source");
        std::fs::remove_dir_all(base).unwrap();
    }
}
