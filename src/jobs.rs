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

/// Shared robocopy invocation: `/MIR` mirror with a configurable `/COPY:`
/// flag set, optionally excluding one directory (`/XD`) from the source
/// tree. `robocopy_xampp_files`, `robocopy_mirror`, and
/// `robocopy_mirror_preserving_acls` all go through this so they differ
/// only in copy flags / exclusion — never in the rest of the invocation or
/// exit-code/log handling.
fn run_robocopy(
    source: &Path,
    destination: &Path,
    log_path: &Path,
    exclude_dir: Option<&Path>,
    copy_flags: &str,
) -> Result<RobocopyResult> {
    std::fs::create_dir_all(destination)?;

    let mut cmd = Command::new("robocopy.exe");
    cmd.arg(source)
        .arg(destination)
        .args(["/MIR", &format!("/COPY:{copy_flags}"), "/R:2", "/W:2", "/NFL", "/NDL", "/NP"]);
    if let Some(xd) = exclude_dir {
        cmd.args(["/XD"]).arg(xd);
    }
    // Must be one argument, not `/LOG+` and the path as two separate argv
    // entries — robocopy rejects that as an invalid parameter (verified
    // against the real binary). `/LOG+:` specifically (not `/LOG:`) to
    // append rather than overwrite, matching this function's doc comment.
    cmd.arg(format!("/LOG+:{}", log_path.display()));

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
    run_robocopy(
        xampp_root,
        destination,
        log_path,
        Some(&xampp_root.join("mysql").join("data")),
        "DAT",
    )
}

struct RobocopySummary {
    dirs: Option<u64>,
    files: Option<u64>,
    skipped: Option<u64>,
    failed: Option<u64>,
}

/// Robocopy's summary block has two rows shaped like:
/// `  Dirs :   Total   Copied   Skipped  Mismatch    FAILED    Extras`
/// `  Files :  Total   Copied   Skipped  Mismatch    FAILED    Extras`
/// — six numbers per row, not a separately labeled "Skipped:"/"Failed:"
/// line. Previous versions of this parser grabbed the first number after
/// the label (Total, not Copied) for dirs/files, and looked for
/// "Skipped:"/"Failed:" lines that robocopy's actual output never
/// produces — meaning `files_failed` was *always* `None`, which made
/// `require_complete_copy`'s partial-copy safety check (used to block a
/// production promote) permanently inert. Fixed and verified against real
/// robocopy.exe output — see tests below and the fixture in
/// `backup_verify_integration.rs`.
fn parse_robocopy_log(path: &Path) -> RobocopySummary {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let dirs_row = capture_summary_row(&text, "Dirs");
    let files_row = capture_summary_row(&text, "Files");

    RobocopySummary {
        dirs: dirs_row.map(|r| r.copied),
        files: files_row.map(|r| r.copied),
        skipped: files_row.map(|r| r.skipped),
        failed: files_row.map(|r| r.failed),
    }
}

#[derive(Clone, Copy)]
struct SummaryRow {
    copied: u64,
    skipped: u64,
    failed: u64,
}

fn capture_summary_row(text: &str, label: &str) -> Option<SummaryRow> {
    let re = Regex::new(&format!(
        r"{label}\s*:\s*(\d+)\s+(\d+)\s+(\d+)\s+(\d+)\s+(\d+)\s+(\d+)"
    ))
    .ok()?;
    let caps = re.captures(text)?;
    let num = |i: usize| caps.get(i)?.as_str().parse::<u64>().ok();
    Some(SummaryRow {
        copied: num(2)?,
        skipped: num(3)?,
        failed: num(5)?,
    })
}

/// Plain generic mirror, no exclusions. Do not use this when `source` could
/// be a full XAMPP tree carrying its own `mysql/data` (live install or a
/// freshly-extracted vendor ZIP) — use `robocopy_xampp_files` there instead,
/// so that data is never silently copied alongside everything else.
pub fn robocopy_mirror(source: &Path, destination: &Path, log_path: &Path) -> Result<RobocopyResult> {
    run_robocopy(source, destination, log_path, None, "DAT")
}

/// Same as `robocopy_mirror` but with `/COPY:DATSO` — also preserves NTFS
/// ACLs (S) and ownership (O), not just data/attributes/timestamps. Requires
/// the invoking process to hold the privileges needed to set ACLs/ownership
/// on the destination (effectively: running elevated); without that,
/// robocopy reports per-file failures for the ACL/owner writes, which
/// `require_complete_copy` (the caller's responsibility, not this
/// function's) will then correctly block on rather than silently
/// proceeding with a partially-secured copy.
///
/// Opt-in — see the cutover wizard's `--preserve-acls` flag — because the
/// default `/COPY:DAT` always works without elevation, and this should
/// never become the silent default for a tool whose whole design
/// philosophy is "don't require elevation you didn't ask for."
pub fn robocopy_mirror_preserving_acls(
    source: &Path,
    destination: &Path,
    log_path: &Path,
) -> Result<RobocopyResult> {
    run_robocopy(source, destination, log_path, None, "DATSO")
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

#[cfg(test)]
mod tests {
    use super::*;

    // Captured verbatim from a real `robocopy.exe` run against a fixture
    // tree (Dirs: 6 total, 4 copied, 2 skipped because they already
    // existed at the destination; Files: 1 total, 1 copied).
    const REAL_SUCCESS_LOG: &str = "\
-------------------------------------------------------------------------------
   ROBOCOPY     ::     Robust File Copy for Windows
-------------------------------------------------------------------------------

  Started : Wednesday, 14 October 2026 9:49:49 PM
   Source : C:\\fake\\src\\
     Dest : C:\\fake\\dst\\

    Files : *.*

 Exc Dirs : C:\\fake\\src\\mysql\\data

  Options : *.* /NDL /NFL /S /E /DCOPY:DA /COPY:DAT /PURGE /MIR /NP /R:2 /W:2

------------------------------------------------------------------------------


------------------------------------------------------------------------------

               Total    Copied   Skipped  Mismatch    FAILED    Extras
    Dirs :         6         4         2         0         0         0
   Files :         1         1         0         0         0         0
   Bytes :        16        16         0         0         0         0
   Times :   0:00:00   0:00:00                       0:00:00   0:00:00


   Speed :              16,000 Bytes/sec.
   Speed :               0.916 MegaBytes/min.
   Ended : Wednesday, 14 October 2026 9:49:49 PM
";

    #[test]
    fn parses_copied_column_not_total_from_real_robocopy_output() {
        let dirs = capture_summary_row(REAL_SUCCESS_LOG, "Dirs").unwrap();
        assert_eq!(dirs.copied, 4, "must be the Copied column (4), not Total (6)");
        assert_eq!(dirs.skipped, 2);
        assert_eq!(dirs.failed, 0);

        let files = capture_summary_row(REAL_SUCCESS_LOG, "Files").unwrap();
        assert_eq!(files.copied, 1);
        assert_eq!(files.skipped, 0);
        assert_eq!(files.failed, 0);
    }

    #[test]
    fn parse_robocopy_log_populates_all_four_fields_not_just_dirs_and_files() {
        let dir = std::env::temp_dir().join(format!(
            "xampp-migrate-test-robocopy-log-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let log_path = dir.join("robocopy.log");
        std::fs::write(&log_path, REAL_SUCCESS_LOG).unwrap();

        let summary = parse_robocopy_log(&log_path);
        assert_eq!(summary.dirs, Some(4));
        assert_eq!(summary.files, Some(1));
        // Previously always None: the old regex looked for standalone
        // "Skipped:"/"Failed:" lines robocopy never actually produces.
        assert_eq!(summary.skipped, Some(0));
        assert_eq!(summary.failed, Some(0));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detects_a_nonzero_failed_count_in_the_files_row() {
        // Same verified shape as REAL_SUCCESS_LOG with the Files row's
        // FAILED column (5th number) changed from 0 to 2.
        let log_with_failures = REAL_SUCCESS_LOG.replace(
            "   Files :         1         1         0         0         0         0",
            "   Files :         3         1         0         0         2         0",
        );
        let files = capture_summary_row(&log_with_failures, "Files").unwrap();
        assert_eq!(files.failed, 2, "require_complete_copy depends on this being nonzero");
    }
}
