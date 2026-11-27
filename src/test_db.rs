use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::error::{MigrateError, Result};
use crate::jobs::robocopy_mirror_scoped;
use crate::manifest::WorkspaceLayout;
use crate::ports::{assert_ports_free, is_port_free};
use crate::stage::staged_xampp_root;

pub const TEST_DB_PORT: u16 = 3307;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestDbInitReport {
    pub data_dir: PathBuf,
    pub config_file: PathBuf,
    pub port: u16,
}

pub fn init_test_database(
    work_root: &Path,
    staged_version: &str,
    production_root: &Path,
) -> Result<TestDbInitReport> {
    crate::safety_io::separate(production_root, work_root)?;
    let _operation = crate::safety_io::operation_lock(work_root)?;
    let stage = staged_xampp_root(work_root, staged_version);
    let live_data = production_root.join("mysql").join("data");
    let seed = stage.join("mysql").join("backup");
    let root = WorkspaceLayout::new(work_root.to_path_buf())
        .work_root
        .join("isolated-mariadb");
    let target = root.join("data");
    let config = root.join("my-test.ini");

    let seed_marker = root.join("seed-owned");
    if !crate::safety_io::normalized(&root)?.starts_with(crate::safety_io::normalized(work_root)?) {
        return Err(MigrateError::GateBlocked(
            "isolated database root leaves work folder".into(),
        ));
    }
    if target.exists()
        && seed_marker.exists()
        && !isolated_test_db_is_running(work_root)
        && crate::ports::port_holder(TEST_DB_PORT).is_none()
    {
        if !crate::safety_io::normalized(&target)?.starts_with(crate::safety_io::normalized(&root)?)
        {
            return Err(MigrateError::GateBlocked(
                "isolated datadir leaves owned scratch folder".into(),
            ));
        }
        std::fs::remove_dir_all(&target)?;
    }
    if target.exists() {
        return Err(MigrateError::GateBlocked(format!(
            "isolated data dir already exists: {}",
            target.display()
        )));
    }
    if !seed.join("mysql").is_dir() {
        return Err(MigrateError::Other(format!(
            "packaged MariaDB template missing: {}",
            seed.display()
        )));
    }

    let live_canon = std::fs::canonicalize(&live_data).ok();
    let target_parent = target.parent().unwrap();
    // It's loaded from the backup's SQL export: as private as the backup.
    crate::safety_io::create_private_dir(target_parent, "the isolated test MariaDB's folder")?;

    if let Some(live) = live_canon {
        if let Ok(t) = std::fs::canonicalize(target_parent) {
            if t == live || t.starts_with(&live) {
                return Err(MigrateError::GateBlocked(
                    "refusing to use live MariaDB data directory".into(),
                ));
            }
        }
    }

    assert_ports_free(&[TEST_DB_PORT]).map_err(MigrateError::Other)?;

    let log = root.join("init-robocopy.log");
    crate::safety_io::atomic_write(&seed_marker, b"owned disposable database")?;
    robocopy_mirror_scoped(&seed, &target, &log, Some(work_root))?;

    if !target.join("mysql").is_dir() {
        return Err(MigrateError::Other(
            "system tables missing after template copy".into(),
        ));
    }

    let base_fwd = stage.join("mysql").to_string_lossy().replace('\\', "/");
    let data_fwd = target.to_string_lossy().replace('\\', "/");
    let ini = format!(
        "[client]\r\nhost=127.0.0.1\r\nprotocol=tcp\r\nport={TEST_DB_PORT}\r\n\r\n[mysqld]\r\nbasedir=\"{base_fwd}\"\r\ndatadir=\"{data_fwd}\"\r\nport={TEST_DB_PORT}\r\nbind-address=127.0.0.1\r\nskip-name-resolve\r\nlog-error=isolated-mariadb.err\r\ncharacter-set-server=utf8mb4\r\n"
    );
    crate::safety_io::atomic_write(&config, ini.as_bytes())?;
    crate::test_secret::create(work_root)?;
    crate::safety_io::atomic_write(&root.join("admin-pending"), b"bootstrap")?;

    let report = TestDbInitReport {
        data_dir: target,
        config_file: config,
        port: TEST_DB_PORT,
    };
    let stamp = Utc::now().format("%Y%m%d-%H%M%S");
    let path = WorkspaceLayout::new(work_root.to_path_buf())
        .reports
        .join(format!("InitTestDb-{stamp}"))
        .join("init-report.json");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, serde_json::to_string_pretty(&report)?)?;
    Ok(report)
}

fn identity_path(work: &Path) -> PathBuf {
    work.join("isolated-mariadb").join("process.json")
}

pub fn start_test_database(work_root: &Path, staged_version: &str) -> Result<u32> {
    let _operation = crate::safety_io::operation_lock(work_root)?;
    let paths = isolated_paths(work_root, staged_version)?;
    if let Some(owned) = crate::owned_process::OwnedProcess::load(&identity_path(work_root)) {
        if !owned.belongs_to(work_root, &paths.ini, "mysqld.exe") {
            return Err(MigrateError::GateBlocked(
                "tracked database belongs to a different work folder; no control command sent"
                    .into(),
            ));
        }
        if owned.matches() && owned.owns_port(TEST_DB_PORT) {
            ensure_admin(work_root, staged_version, &paths)?;
            return Ok(owned.pid);
        }
        if owned.matches() {
            return Err(MigrateError::GateBlocked(
                "owned test database is running but not ready; stop it before retrying".into(),
            ));
        }
    }
    assert_ports_free(&[TEST_DB_PORT]).map_err(MigrateError::GateBlocked)?;
    let mut child = crate::platform::command(&paths.mysqld)
        .args([
            &format!("--defaults-file={}", paths.ini.display()),
            "--console",
        ])
        .current_dir(paths.mysqld.parent().unwrap())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let pid = child.id();
    let result = (|| {
        let owned = crate::owned_process::OwnedProcess::capture(pid, &paths.mysqld, &paths.ini)?;
        owned.save(&identity_path(work_root))?;
        crate::safety_io::atomic_write(&paths.pid_file, pid.to_string().as_bytes())?;
        wait_for_port(TEST_DB_PORT, Duration::from_secs(60))?;
        if !owned.owns_port(TEST_DB_PORT) {
            return Err(MigrateError::GateBlocked(
                "the listener does not belong to our test database".into(),
            ));
        }
        ensure_admin(work_root, staged_version, &paths)?;
        Ok(pid)
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

fn ensure_admin(work_root: &Path, staged_version: &str, paths: &IsolatedDbPaths) -> Result<()> {
    let pending = work_root.join("isolated-mariadb").join("admin-pending");
    if pending.exists() {
        let password = crate::test_secret::load(work_root)?;
        let sql = format!("CREATE USER IF NOT EXISTS 'xampp_toolbox_admin'@'127.0.0.1' IDENTIFIED BY {pw}; ALTER USER 'xampp_toolbox_admin'@'127.0.0.1' IDENTIFIED BY {pw}; GRANT ALL PRIVILEGES ON *.* TO 'xampp_toolbox_admin'@'127.0.0.1' WITH GRANT OPTION;", pw = crate::wp_config::sql_literal(&password));
        let mut command = client_command(&paths.mysql_client);
        command.arg("--user=root"); // vendor bootstrap account, never production credentials
        crate::jobs::run_streaming(
            &mut command,
            Box::new(std::io::Cursor::new(sql.into_bytes())),
        )
        .map_err(|e| MigrateError::Other(e.to_string().replace(&password, "<redacted>")))?;
        mysql_query(work_root, staged_version, "SELECT 1;", None)?;
        std::fs::remove_file(pending)?;
    } else {
        mysql_query(work_root, staged_version, "SELECT 1;", None)?;
    }
    Ok(())
}

pub fn stop_test_database(work_root: &Path, _staged_version: &str) -> Result<()> {
    let _operation = crate::safety_io::operation_lock(work_root)?;
    let identity_file = identity_path(work_root);
    let pid_file = work_root.join("isolated-mariadb").join("mysqld.pid");
    let Some(owned) = crate::owned_process::OwnedProcess::load(&identity_file) else {
        if !is_port_free(TEST_DB_PORT) && pid_file.exists() {
            return Err(MigrateError::GateBlocked("legacy/stale PID has no verified process identity; no shutdown sent; stop the old test database manually".into()));
        }
        return Ok(());
    };
    if !owned.belongs_to(
        work_root,
        &work_root.join("isolated-mariadb/my-test.ini"),
        "mysqld.exe",
    ) {
        return Err(MigrateError::GateBlocked("tracked database does not belong to this work folder; tracking retained and no shutdown sent".into()));
    }
    if owned.matches() {
        if owned.owns_port(TEST_DB_PORT) {
            if let Some(bin) = owned.executable.parent() {
                let mut admin = client_command(&bin.join("mysqladmin.exe"));
                if configure_admin(&mut admin, work_root).is_ok() {
                    admin.arg("shutdown");
                    let _ = crate::jobs::run_streaming(&mut admin, Box::new(std::io::empty()));
                }
            }
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while owned.matches() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
        }
        if owned.matches() {
            owned.stop()?;
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while owned.matches() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
        }
        if owned.matches() {
            return Err(MigrateError::GateBlocked(
                "test database did not stop; tracking retained".into(),
            ));
        }
    }
    let _ = std::fs::remove_file(identity_file);
    let _ = std::fs::remove_file(pid_file);
    Ok(())
}

/// True if `pid` is alive and is `exe` (a stale PID file can point at an
/// unrelated process that reused the number).
pub(crate) fn pid_is_process(pid: u32, exe: &str) -> bool {
    crate::platform::output_with_timeout(
        crate::platform::command("tasklist.exe").args([
            "/FI",
            &format!("PID eq {pid}"),
            "/FO",
            "CSV",
            "/NH",
        ]),
        crate::platform::SHORT_TIMEOUT,
    )
    .map(|o| {
        String::from_utf8_lossy(&o.stdout)
            .to_lowercase()
            .contains(exe)
    })
    .unwrap_or(false)
}

/// True if the isolated test MariaDB (port 3307) has a live mysqld.exe
/// process recorded in its PID file. Used to give a specific, actionable
/// message when `services::cutover_mysqld_block_reason` — which counts a
/// MariaDB server under the work folder as well as production's — blocks a cold
/// snapshot or promote: "a forgotten test DB" is a far more likely cause
/// of that block than a second real XAMPP install, and the generic
/// message alone gave no hint which one it was.
pub fn isolated_test_db_is_running(work_root: &Path) -> bool {
    crate::owned_process::OwnedProcess::load(&identity_path(work_root)).is_some_and(|owned| {
        owned.belongs_to(
            work_root,
            &work_root.join("isolated-mariadb/my-test.ini"),
            "mysqld.exe",
        ) && owned.matches()
    })
}

/// Passes bytes through while hashing exactly what was read.
struct HashingReader<R> {
    inner: R,
    hasher: std::sync::Arc<std::sync::Mutex<sha2::Sha256>>,
}

struct Digest(std::sync::Arc<std::sync::Mutex<sha2::Sha256>>);

impl<R: std::io::Read> HashingReader<R> {
    fn new(inner: R) -> (Self, Digest) {
        use sha2::Digest as _;
        let hasher = std::sync::Arc::new(std::sync::Mutex::new(sha2::Sha256::new()));
        (
            Self {
                inner,
                hasher: hasher.clone(),
            },
            Digest(hasher),
        )
    }
}

impl<R: std::io::Read> std::io::Read for HashingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        use sha2::Digest as _;
        let n = self.inner.read(buf)?;
        if let Ok(mut h) = self.hasher.lock() {
            h.update(&buf[..n]);
        }
        Ok(n)
    }
}

impl Digest {
    fn finish(&self) -> String {
        use sha2::Digest as _;
        match self.0.lock() {
            Ok(h) => hex::encode(h.clone().finalize()),
            Err(_) => String::new(),
        }
    }
}

pub fn import_backup_sql(
    work_root: &Path,
    staged_version: &str,
    backup_dir: &Path,
    _db_password: Option<&str>,
    allow_partial_exports: bool,
) -> Result<Vec<String>> {
    let _operation = crate::safety_io::operation_lock(work_root)?;
    let paths = isolated_paths(work_root, staged_version)?;
    // Before anything changes, the completion record included: the server
    // on 3307 must be this work folder's own.
    require_owned_server(work_root, &paths, true)?;
    let manifest =
        crate::manifest::BackupManifest::load(backup_dir).map_err(MigrateError::InvalidManifest)?;
    if manifest.schema_version < 2 {
        return Err(MigrateError::GateBlocked("legacy exports do not record schema creation metadata; create a fresh backup before automatic import".into()));
    }
    let verified = crate::verify::verify_backup(backup_dir);
    if !verified.integrity_ok {
        return Err(MigrateError::GateBlocked(verified.errors.join("; ")));
    }
    // A rehearsal on a subset would pass without the missing data.
    let failed: Vec<&str> = manifest
        .databases
        .iter()
        .filter(|r| !r.success)
        .map(|r| r.name.as_str())
        .collect();
    if !failed.is_empty() && !allow_partial_exports {
        return Err(MigrateError::GateBlocked(format!(
            "this backup's export of {} failed, so the test server would be missing it; take a backup whose exports all succeed, or allow partial backups",
            failed.join(", ")
        )));
    }
    let mut imported = Vec::new();
    let completion_marker = work_root.join("isolated-mariadb/import-complete.json");
    if completion_marker.exists() {
        std::fs::remove_file(&completion_marker)?;
    }
    let to_import = manifest
        .databases
        .iter()
        .filter(|r| {
            r.success
                && !r.name.eq_ignore_ascii_case("mysql")
                && !r.name.is_empty()
                && !r.name.contains(['/', '\\', '\0'])
        })
        .count();
    let mut imported_index = 0usize;
    for rec in &manifest.databases {
        crate::jobs::check_cancelled()?;
        if !rec.success {
            continue;
        }
        // The test server keeps its own accounts (the admin login this tool
        // uses); production's `mysql` schema is never replayed into it.
        if rec.name.eq_ignore_ascii_case("mysql") {
            continue;
        }
        if rec.name.is_empty() || rec.name.contains(['/', '\\', '\0']) {
            return Err(MigrateError::InvalidManifest(
                "unsafe database identifier".into(),
            ));
        }
        imported_index += 1;
        crate::jobs::report_progress(&format!(
            "Importing database {imported_index} of {to_import}: {}",
            rec.name
        ));
        // Own disposable schemas only. Remove a partial prior import before
        // replaying the self-contained --databases dump (charset included).
        run_sql(
            work_root,
            &paths,
            &format!("DROP DATABASE IF EXISTS `{}`;", rec.name.replace('`', "``")),
        )?;
        let path = backup_dir.join(&rec.sql_file);
        if !crate::safety_io::normalized(&path)?
            .starts_with(crate::safety_io::normalized(backup_dir)?)
        {
            return Err(MigrateError::InvalidManifest(
                "SQL path leaves backup".into(),
            ));
        }
        let mut command = client_command(&paths.mysql_client);
        configure_admin(&mut command, work_root)?;
        // Hash the dump as the client reads it: the check above can't see a
        // change made after it ran, and a mismatch must not count as imported.
        let (reader, digest) = HashingReader::new(std::fs::File::open(path)?);
        crate::jobs::run_streaming(&mut command, Box::new(reader))?;
        let actual = digest.finish();
        if !actual.eq_ignore_ascii_case(&rec.sha256) {
            let _ = run_sql(
                work_root,
                &paths,
                &format!("DROP DATABASE IF EXISTS `{}`;", rec.name.replace('`', "``")),
            );
            return Err(MigrateError::GateBlocked(format!(
                "the backup's export of {} changed while it was being imported (read {actual}, recorded {}); the partial import was dropped. Take a fresh backup",
                rec.name, rec.sha256
            )));
        }
        imported.push(rec.name.clone());
    }
    let backup_hash =
        crate::hash::sha256_file(&crate::manifest::BackupManifest::path_in(backup_dir))?;
    let generation =
        crate::hash::sha256_file(&work_root.join("isolated-mariadb").join("admin.dpapi"))?;
    crate::safety_io::atomic_write(
        &work_root
            .join("isolated-mariadb")
            .join("import-complete.json"),
        &serde_json::to_vec(
            &serde_json::json!({"backup": backup_hash, "generation": generation, "databases": imported}),
        )?,
    )?;
    Ok(imported)
}

fn client_command(executable: &Path) -> Command {
    let mut command = crate::platform::command(executable);
    command.args([
        "--no-defaults",
        "--protocol=tcp",
        "--host=127.0.0.1",
        &format!("--port={TEST_DB_PORT}"),
    ]);
    command.env_remove("MYSQL_PWD");
    command
}

fn configure_admin(command: &mut Command, work: &Path) -> Result<()> {
    command
        .arg("--user=xampp_toolbox_admin")
        .env("MYSQL_PWD", crate::test_secret::load(work)?);
    Ok(())
}

pub fn initialization_valid(work: &Path) -> bool {
    let db = work.join("isolated-mariadb");
    db.join("data/mysql").is_dir()
        && db.join("my-test.ini").is_file()
        && crate::test_secret::load(work).is_ok()
}

pub fn import_valid(work: &Path, backup: &Path) -> bool {
    let check = || -> Result<bool> {
        let marker: serde_json::Value = serde_json::from_slice(&std::fs::read(
            work.join("isolated-mariadb/import-complete.json"),
        )?)?;
        Ok(initialization_valid(work)
            && marker["backup"].as_str()
                == Some(
                    crate::hash::sha256_file(&crate::manifest::BackupManifest::path_in(backup))?
                        .as_str(),
                )
            && marker["generation"].as_str()
                == Some(
                    crate::hash::sha256_file(&work.join("isolated-mariadb/admin.dpapi"))?.as_str(),
                ))
    };
    check().unwrap_or(false)
}

struct IsolatedDbPaths {
    mysqld: PathBuf,
    mysql_client: PathBuf,
    ini: PathBuf,
    pid_file: PathBuf,
}

fn isolated_paths(work_root: &Path, staged_version: &str) -> Result<IsolatedDbPaths> {
    let stage = staged_xampp_root(work_root, staged_version);
    let root = WorkspaceLayout::new(work_root.to_path_buf())
        .work_root
        .join("isolated-mariadb");
    let data = root.join("data");
    let ini = root.join("my-test.ini");
    if !data.join("mysql").is_dir() {
        return Err(MigrateError::Other(
            "run test db-init before starting MariaDB".into(),
        ));
    }
    if !ini.is_file() {
        return Err(MigrateError::Other("missing my-test.ini".into()));
    }
    Ok(IsolatedDbPaths {
        mysqld: stage.join("mysql").join("bin").join("mysqld.exe"),
        mysql_client: stage.join("mysql").join("bin").join("mysql.exe"),
        ini,
        pid_file: root.join("mysqld.pid"),
    })
}

pub fn mysql_query(
    work_root: &Path,
    staged_version: &str,
    sql: impl AsRef<str>,
    _password: Option<&str>,
) -> Result<String> {
    let _operation = crate::safety_io::operation_lock(work_root)?;
    let paths = isolated_paths(work_root, staged_version)?;
    require_owned_server(work_root, &paths, false)?;
    run_sql(work_root, &paths, sql.as_ref())
}

fn run_sql(work_root: &Path, paths: &IsolatedDbPaths, sql: &str) -> Result<String> {
    let mut command = client_command(&paths.mysql_client);
    configure_admin(&mut command, work_root)?;
    command.args(["-N", "-B"]);
    crate::jobs::run_streaming(
        &mut command,
        Box::new(std::io::Cursor::new(sql.as_bytes().to_vec())),
    )
}

/// The client logs in with this work folder's admin secret, which a copied
/// work folder shares: only a running server this work folder started (its
/// record, its config, the same process) may be sent SQL. `check_port` also
/// asks Windows who listens on 3307, which takes a moment: once per import.
fn require_owned_server(work_root: &Path, paths: &IsolatedDbPaths, check_port: bool) -> Result<()> {
    let refuse = |why: &str| {
        Err(MigrateError::GateBlocked(format!(
            "{why}; no SQL was sent. Start this work folder's test database first"
        )))
    };
    let Some(owned) = crate::owned_process::OwnedProcess::load(&identity_path(work_root)) else {
        return refuse("this work folder's test database isn't running (no record of starting it)");
    };
    if !owned.belongs_to(work_root, &paths.ini, "mysqld.exe") {
        return refuse("the recorded test database belongs to a different work folder");
    }
    if !owned.matches() {
        return refuse("this work folder's test database isn't running");
    }
    if check_port && !owned.owns_port(TEST_DB_PORT) {
        return refuse(&format!(
            "port {TEST_DB_PORT} isn't served by this work folder's test database"
        ));
    }
    Ok(())
}

fn wait_for_port(port: u16, timeout: Duration) -> Result<()> {
    let start = std::time::Instant::now();
    while start.elapsed() < timeout {
        if !is_port_free(port) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Err(MigrateError::Other(format!(
        "timed out waiting for port {}",
        port
    )))
}

#[cfg(test)]
mod tests {
    #[test]
    fn hashing_reader_digest_matches_what_was_read() {
        use std::io::Read;
        let data = b"CREATE DATABASE x;".to_vec();
        let (mut r, digest) = HashingReader::new(std::io::Cursor::new(data.clone()));
        let mut out = Vec::new();
        r.read_to_end(&mut out).unwrap();
        assert_eq!(out, data);
        assert_eq!(digest.finish(), crate::hash::sha256_bytes(&data));
    }

    use super::*;

    fn temp_work_root(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("xampp-toolbox-test-testdb-{tag}-{nanos}"))
    }

    #[test]
    fn isolated_test_db_is_running_false_when_no_pid_file() {
        let work_root = temp_work_root("no-pid-file");
        assert!(!isolated_test_db_is_running(&work_root));
    }

    #[test]
    fn isolated_test_db_is_running_false_for_garbage_pid_file_contents() {
        let work_root = temp_work_root("garbage-pid");
        let dir = work_root.join("isolated-mariadb");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("mysqld.pid"), "not-a-pid").unwrap();
        assert!(!isolated_test_db_is_running(&work_root));
        let _ = std::fs::remove_dir_all(&work_root);
    }

    #[test]
    fn isolated_test_db_is_running_false_for_a_pid_that_is_not_mysqld() {
        // This test process's own PID is definitely not mysqld.exe.
        let work_root = temp_work_root("not-mysqld-pid");
        let dir = work_root.join("isolated-mariadb");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("mysqld.pid"), std::process::id().to_string()).unwrap();
        assert!(!isolated_test_db_is_running(&work_root));
        let _ = std::fs::remove_dir_all(&work_root);
    }

    /// An initialized isolated database folder (no server, no client).
    fn initialized(tag: &str) -> PathBuf {
        let work = temp_work_root(tag);
        let db = work.join("isolated-mariadb");
        std::fs::create_dir_all(db.join("data").join("mysql")).unwrap();
        std::fs::write(db.join("my-test.ini"), "[mysqld]\n").unwrap();
        std::fs::write(db.join("import-complete.json"), "{}").unwrap();
        work
    }

    fn assert_refused_before_sql(work: &Path) {
        let import = import_backup_sql(work, "8.2.0", &work.join("no-backup"), None, false)
            .unwrap_err()
            .to_string();
        assert!(import.contains("no SQL was sent"), "{import}");
        assert!(
            work.join("isolated-mariadb/import-complete.json").is_file(),
            "the completion record is untouched"
        );
        let query = mysql_query(work, "8.2.0", "SELECT 1;", None)
            .unwrap_err()
            .to_string();
        assert!(query.contains("no SQL was sent"), "{query}");
    }

    #[test]
    fn sql_is_sent_only_to_a_test_database_this_work_folder_started() {
        // Never started here.
        let b = initialized("unstarted");
        assert_refused_before_sql(&b);

        // A copy of another work folder, record included.
        let a = initialized("original");
        let a_ini = a.join("isolated-mariadb/my-test.ini");
        let a_exe = a.join("stage/mysql/bin/mysqld.exe");
        let record = crate::owned_process::OwnedProcess {
            pid: std::process::id(),
            executable: crate::safety_io::normalized(&a_exe).unwrap(),
            created: 0,
            config: crate::safety_io::normalized(&a_ini).unwrap(),
        };
        record.save(&identity_path(&b)).unwrap();
        assert_refused_before_sql(&b);

        // Its own record, but that process isn't running any more.
        let own = crate::owned_process::OwnedProcess {
            executable: crate::safety_io::normalized(&b.join("stage/mysql/bin/mysqld.exe"))
                .unwrap(),
            config: crate::safety_io::normalized(&b.join("isolated-mariadb/my-test.ini")).unwrap(),
            ..record
        };
        own.save(&identity_path(&b)).unwrap();
        assert_refused_before_sql(&b);

        let _ = std::fs::remove_dir_all(&a);
        let _ = std::fs::remove_dir_all(&b);
    }
}
