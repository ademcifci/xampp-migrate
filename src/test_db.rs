use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::error::{MigrateError, Result};
use crate::jobs::robocopy_mirror;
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
    let stage = staged_xampp_root(work_root, staged_version);
    let live_data = production_root.join("mysql").join("data");
    let seed = stage.join("mysql").join("backup");
    let root = WorkspaceLayout::new(work_root.to_path_buf()).work_root.join("isolated-mariadb");
    let target = root.join("data");
    let config = root.join("my-test.ini");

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
    std::fs::create_dir_all(target_parent)?;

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
    robocopy_mirror(&seed, &target, &log)?;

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
    std::fs::write(&config, ini)?;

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

pub fn start_test_database(work_root: &Path, staged_version: &str) -> Result<u32> {
    let paths = isolated_paths(work_root, staged_version)?;
    if !is_port_free(TEST_DB_PORT) {
        return Err(MigrateError::Other("port 3307 is in use".into()));
    }

    let child = Command::new(&paths.mysqld)
        .args([
            &format!("--defaults-file={}", paths.ini.display()),
            "--console",
        ])
        .current_dir(paths.mysqld.parent().unwrap())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| MigrateError::ToolMissing(e.to_string()))?;

    let pid = child.id();
    std::fs::write(&paths.pid_file, pid.to_string())?;
    wait_for_port(TEST_DB_PORT, Duration::from_secs(60))?;
    Ok(pid)
}

pub fn stop_test_database(work_root: &Path, staged_version: &str) -> Result<()> {
    let pid_file = WorkspaceLayout::new(work_root.to_path_buf())
        .work_root
        .join("isolated-mariadb")
        .join("mysqld.pid");
    if !pid_file.is_file() {
        return Ok(());
    }
    let pid = std::fs::read_to_string(&pid_file)?.trim().parse::<u32>().ok();

    // Try a clean shutdown first so the isolated datadir isn't left in a
    // crash-recovery state by a force-kill.
    if let Ok(paths) = isolated_paths(work_root, staged_version) {
        if let Some(bin_dir) = paths.mysqld.parent() {
            let mysqladmin = bin_dir.join("mysqladmin.exe");
            if mysqladmin.is_file() {
                let _ = Command::new(&mysqladmin)
                    .args([
                        "--no-defaults",
                        "--protocol=tcp",
                        "--host=127.0.0.1",
                        &format!("--port={}", TEST_DB_PORT),
                        "-uroot",
                        "shutdown",
                    ])
                    .status();
                for _ in 0..20 {
                    if is_port_free(TEST_DB_PORT) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }
            }
        }
    }

    // Fall back to a force-kill only if the port is still bound, and only
    // if the recorded PID still actually belongs to mysqld — guards
    // against killing an unrelated process that reused a stale PID.
    if !is_port_free(TEST_DB_PORT) {
        if let Some(id) = pid {
            if pid_belongs_to_mysqld(id) {
                let _ = Command::new("taskkill.exe").args(["/PID", &id.to_string(), "/F"]).status();
            }
        }
    }
    std::fs::remove_file(pid_file).ok();
    Ok(())
}

fn pid_belongs_to_mysqld(pid: u32) -> bool {
    pid_is_process(pid, "mysqld.exe")
}

/// True if `pid` is alive and is `exe` (a stale PID file can point at an
/// unrelated process that reused the number).
pub(crate) fn pid_is_process(pid: u32, exe: &str) -> bool {
    Command::new("tasklist.exe")
        .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_lowercase().contains(exe))
        .unwrap_or(false)
}

/// True if the isolated test MariaDB (port 3307) has a live mysqld.exe
/// process recorded in its PID file. Used to give a specific, actionable
/// message when `services::mysqld_process_running()` — which checks for
/// *any* mysqld.exe on the machine, not just production's — blocks a cold
/// snapshot or promote: "a forgotten test DB" is a far more likely cause
/// of that block than a second real XAMPP install, and the generic
/// message alone gave no hint which one it was.
pub fn isolated_test_db_is_running(work_root: &Path) -> bool {
    let pid_file = work_root.join("isolated-mariadb").join("mysqld.pid");
    let Ok(contents) = std::fs::read_to_string(&pid_file) else {
        return false;
    };
    let Ok(pid) = contents.trim().parse::<u32>() else {
        return false;
    };
    pid_belongs_to_mysqld(pid)
}

pub fn import_backup_sql(
    work_root: &Path,
    staged_version: &str,
    backup_dir: &Path,
    db_password: Option<&str>,
) -> Result<Vec<String>> {
    let paths = isolated_paths(work_root, staged_version)?;
    let manifest = crate::manifest::BackupManifest::load(backup_dir)
        .map_err(MigrateError::InvalidManifest)?;

    let mut imported = Vec::new();
    let mysql = paths.mysql_client;

    for rec in &manifest.databases {
        if !rec.success {
            continue;
        }
        let sql_path = backup_dir.join(&rec.sql_file);
        if !sql_path.is_file() {
            continue;
        }

        let mut cmd = Command::new(&mysql);
        cmd.args([
            "--no-defaults",
            "--protocol=tcp",
            "--host=127.0.0.1",
            &format!("--port={}", TEST_DB_PORT),
            "-uroot",
        ]);
        if let Some(pw) = db_password {
            cmd.env("MYSQL_PWD", pw);
        }
        cmd.arg(&rec.name);

        let sql = std::fs::read_to_string(&sql_path)?;
        cmd.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(|e| MigrateError::Other(e.to_string()))?;
        if let Some(mut stdin) = child.stdin.take() {
            use std::io::Write;
            stdin.write_all(sql.as_bytes())?;
        }
        let out = child.wait_with_output()?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(MigrateError::Other(format!(
                "import {} failed: {}",
                rec.name,
                err.trim()
            )));
        }
        imported.push(rec.name.clone());
    }
    Ok(imported)
}

struct IsolatedDbPaths {
    mysqld: PathBuf,
    mysql_client: PathBuf,
    ini: PathBuf,
    pid_file: PathBuf,
}

fn isolated_paths(work_root: &Path, staged_version: &str) -> Result<IsolatedDbPaths> {
    let stage = staged_xampp_root(work_root, staged_version);
    let root = WorkspaceLayout::new(work_root.to_path_buf()).work_root.join("isolated-mariadb");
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
    password: Option<&str>,
) -> Result<String> {
    let paths = isolated_paths(work_root, staged_version)?;
    let mut cmd = Command::new(&paths.mysql_client);
    cmd.args([
        "--no-defaults",
        "--protocol=tcp",
        "--host=127.0.0.1",
        &format!("--port={}", TEST_DB_PORT),
        "-uroot",
        "-N",
        "-B",
    ]);
    if let Some(pw) = password {
        cmd.env("MYSQL_PWD", pw);
    }
    // SQL is piped via stdin (not `-e`) so generated secrets (e.g. a fresh
    // CREATE USER ... IDENTIFIED BY password) never appear in the process
    // command line.
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| MigrateError::Other(e.to_string()))?;
    if let Some(mut stdin) = child.stdin.take() {
        use std::io::Write;
        stdin.write_all(sql.as_ref().as_bytes())?;
    }
    let out = child.wait_with_output()?;
    if !out.status.success() {
        return Err(MigrateError::Other(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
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
    use super::*;

    fn temp_work_root(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("xampp-migrate-test-testdb-{tag}-{nanos}"))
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
}
