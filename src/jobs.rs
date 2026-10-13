use regex::Regex;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::error::{MigrateError, Result};

#[derive(Debug)]
pub struct RobocopyResult {
    pub exit_code: i32,
    pub log_path: PathBuf,
    pub dirs_copied: Option<u64>,
    pub files_copied: Option<u64>,
    pub files_skipped: Option<u64>,
    pub files_failed: Option<u64>,
}

/// Shared robocopy invocation: `/MIR` mirror with `/COPY:DAT`, optionally
/// excluding one directory (`/XD`) from the source tree. Both
/// `robocopy_xampp_files` and `robocopy_mirror` go through this so the two
/// differ only in whether they pass an exclusion — never in the rest of the
/// invocation or exit-code/log handling.
fn run_robocopy(
    source: &Path,
    destination: &Path,
    log_path: &Path,
    exclude_dir: Option<&Path>,
) -> Result<RobocopyResult> {
    std::fs::create_dir_all(destination)?;

    let mut cmd = Command::new("robocopy.exe");
    cmd.arg(source)
        .arg(destination)
        .args(["/MIR", "/COPY:DAT", "/R:2", "/W:2", "/NFL", "/NDL", "/NP"]);
    if let Some(xd) = exclude_dir {
        cmd.args(["/XD"]).arg(xd);
    }
    cmd.args(["/LOG+"]).arg(log_path);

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

/// File-tree copy excluding live MariaDB datadir (same policy as the PowerShell toolkit).
/// Use this specifically when `xampp_root` is (or may be) a full XAMPP tree
/// that could itself contain a `mysql/data` — e.g. a live install, or a
/// freshly-extracted vendor ZIP that ships its own stock datadir — and that
/// data must never be copied alongside it. For a plain, no-exclusion copy
/// (isolated test-DB seeding, cold-snapshot copies, where the source *is*
/// already just a datadir or has no `mysql/data` under it), use
/// `robocopy_mirror` instead.
pub fn robocopy_xampp_files(
    xampp_root: &Path,
    destination: &Path,
    log_path: &Path,
) -> Result<RobocopyResult> {
    run_robocopy(xampp_root, destination, log_path, Some(&xampp_root.join("mysql").join("data")))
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

/// Plain generic mirror, no exclusions. Do not use this when `source` could
/// be a full XAMPP tree carrying its own `mysql/data` (live install or a
/// freshly-extracted vendor ZIP) — use `robocopy_xampp_files` there instead,
/// so that data is never silently copied alongside everything else.
pub fn robocopy_mirror(source: &Path, destination: &Path, log_path: &Path) -> Result<RobocopyResult> {
    run_robocopy(source, destination, log_path, None)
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
        cmd.env("MYSQL_PWD", pw);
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
