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

pub fn stop_test_database(work_root: &Path) -> Result<()> {
    let pid_file = WorkspaceLayout::new(work_root.to_path_buf())
        .work_root
        .join("isolated-mariadb")
        .join("mysqld.pid");
    if !pid_file.is_file() {
        return Ok(());
    }
    let pid = std::fs::read_to_string(&pid_file)?.trim().parse::<u32>().ok();
    if let Some(id) = pid {
        let _ = Command::new("taskkill.exe").args(["/PID", &id.to_string(), "/F"]).status();
    }
    std::fs::remove_file(pid_file).ok();
    Ok(())
}

pub fn import_backup_sql(
    work_root: &Path,
    staged_version: &str,
    backup_dir: &Path,
    db_password: Option<&str>,
) -> Result<Vec<String>> {
    let paths = isolated_paths(work_root, staged_version)?;
    let manifest = crate::manifest::BackupManifest::load(backup_dir)
        .map_err(|e| MigrateError::InvalidManifest(e))?;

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
            cmd.arg(format!("-p{}", pw));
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
        "-e",
        sql.as_ref(),
    ]);
    if let Some(pw) = password {
        cmd.env("MYSQL_PWD", pw);
    }
    let out = cmd.output().map_err(|e| MigrateError::Other(e.to_string()))?;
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
