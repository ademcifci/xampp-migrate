use regex::Regex;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::error::{MigrateError, Result};

pub struct RobocopyResult {
    pub exit_code: i32,
    pub log_path: PathBuf,
    pub dirs_copied: Option<u64>,
    pub files_copied: Option<u64>,
    pub files_skipped: Option<u64>,
    pub files_failed: Option<u64>,
}

/// File-tree copy excluding live MariaDB datadir (same policy as the PowerShell toolkit).
pub fn robocopy_xampp_files(
    xampp_root: &Path,
    destination: &Path,
    log_path: &Path,
) -> Result<RobocopyResult> {
    std::fs::create_dir_all(destination)?;

    let mut cmd = Command::new("robocopy.exe");
    cmd.arg(xampp_root)
        .arg(destination)
        .args(["/E", "/COPY:DAT", "/R:2", "/W:2", "/NFL", "/NDL", "/NP"])
        .args(["/XD"])
        .arg(xampp_root.join("mysql").join("data"))
        .args(["/LOG+"])
        .arg(log_path);

    let status = cmd.status().map_err(|e| MigrateError::ToolMissing(e.to_string()))?;
    let code = status.code().unwrap_or(8);
    let summary = parse_robocopy_log(log_path);

    // Robocopy: 0-7 success with copy info, >=8 failure
    if code >= 8 {
        return Err(MigrateError::Other(format!(
            "robocopy failed with exit code {code}; see {}",
            log_path.display()
        )));
    }

    Ok(RobocopyResult {
        exit_code: code,
        log_path: log_path.to_path_buf(),
        dirs_copied: summary.dirs,
        files_copied: summary.files,
        files_skipped: summary.skipped,
        files_failed: summary.failed,
    })
}

struct RobocopySummary {
    dirs: Option<u64>,
    files: Option<u64>,
    skipped: Option<u64>,
    failed: Option<u64>,
}

fn parse_robocopy_log(path: &Path) -> RobocopySummary {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let dirs_re = Regex::new(r"Dirs\s*:\s*(\d+)").ok();
    let files_re = Regex::new(r"Files\s*:\s*(\d+)").ok();
    let skip_re = Regex::new(r"Skipped\s*:\s*(\d+)").ok();
    let fail_re = Regex::new(r"Failed\s*:\s*(\d+)").ok();

    fn cap(re: &Option<Regex>, text: &str) -> Option<u64> {
        re.as_ref()
            .and_then(|r| r.captures(text))
            .and_then(|c| c.get(1))
            .and_then(|m| m.as_str().parse().ok())
    }

    RobocopySummary {
        dirs: cap(&dirs_re, &text),
        files: cap(&files_re, &text),
        skipped: cap(&skip_re, &text),
        failed: cap(&fail_re, &text),
    }
}

pub fn robocopy_mirror(source: &Path, destination: &Path, log_path: &Path) -> Result<RobocopyResult> {
    robocopy_xampp_files(source, destination, log_path)
}

pub fn mysqldump_database(
    xampp_root: &Path,
    database: &str,
    output_sql: &Path,
    password: Option<&str>,
) -> Result<()> {
    let mysqldump = xampp_root.join("mysql").join("bin").join("mysqldump.exe");
    if !mysqldump.is_file() {
        return Err(MigrateError::ToolMissing("mysqldump.exe".into()));
    }

    let mut cmd = Command::new(&mysqldump);
    cmd.args([
        "--single-transaction",
        "--routines",
        "--triggers",
        "--events",
        "--hex-blob",
        "--default-character-set=utf8mb4",
        "-h127.0.0.1",
        "-uroot",
    ]);
    if let Some(pw) = password {
        cmd.arg(format!("-p{}", pw));
    }
    cmd.arg(database);

    let output = cmd
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| MigrateError::ToolMissing(e.to_string()))?;

    let out = output.wait_with_output()?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(MigrateError::Other(format!(
            "mysqldump {} failed: {}",
            database,
            err.trim()
        )));
    }

    std::fs::write(output_sql, &out.stdout)?;
    Ok(())
}
