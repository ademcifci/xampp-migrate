use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{copy, Read};
use std::path::{Path, PathBuf};

use crate::error::{MigrateError, Result};
use crate::hash::sha256_file;
use crate::manifest::WorkspaceLayout;
use crate::release::{by_version, is_zip_magic};
use crate::verify::verify_backup;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StageReport {
    pub created_at: chrono::DateTime<Utc>,
    pub version: String,
    pub archive_path: PathBuf,
    pub archive_bytes: u64,
    pub archive_sha256: String,
    pub stage_root: PathBuf,
    pub xampp_root: PathBuf,
    pub backup_dir: Option<PathBuf>,
    pub verify_summary: Option<String>,
    pub warnings: Vec<String>,
}

pub struct StageOptions {
    pub work_root: PathBuf,
    pub version: String,
    pub archive_path: Option<PathBuf>,
    pub backup_path: Option<PathBuf>,
    pub skip_backup_check: bool,
    pub allow_partial_backup: bool,
    /// Remove an existing `staged/xampp-{version}` directory and re-extract,
    /// instead of refusing. Operators previously had to delete it by hand.
    pub force: bool,
}

pub fn run_stage(opts: StageOptions) -> Result<StageReport> {
    let _operation = crate::work_root_guard::assert_independent_work_root_access(
        &opts.work_root,
        "stage a XAMPP build",
    )?;
    let release = by_version(&opts.work_root, &opts.version).ok_or_else(|| {
        MigrateError::Other(format!(
            "unsupported XAMPP version {}; run `release list` to see pinned versions, or `release pin {}` to pin a new one",
            opts.version, opts.version
        ))
    })?;
    if release.version.split('.').count() != 3
        || !release
            .version
            .split('.')
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(MigrateError::GateBlocked(
            "invalid pinned release version".into(),
        ));
    }

    let layout = WorkspaceLayout::new(opts.work_root.clone());
    layout.ensure_dirs().map_err(MigrateError::from)?;

    let stage_parent = layout.staged.join(format!("xampp-{}", release.version));
    if stage_parent.exists() && !opts.force {
        return Err(MigrateError::Other(format!(
            "staging directory already exists: {} (pass --force to remove and re-extract)",
            stage_parent.display()
        )));
    }
    // Any isolate backup for this version belongs to a tree that no longer
    // exists; isolate would otherwise restore it over the fresh extraction.
    let iso_backup = crate::isolate::isolation_backup_dir(&opts.work_root, &release.version);

    let mut warnings = Vec::new();
    let mut verify_summary = None;
    let backup_dir = if opts.skip_backup_check {
        None
    } else {
        let dir = crate::backup::explicit_or_latest_backup(
            opts.backup_path.clone(),
            &opts.work_root,
            crate::backup::LatestBackupPolicy::PointerOnly,
        )
        .map_err(|e| MigrateError::GateBlocked(e.to_string()))?
        .ok_or_else(|| {
            MigrateError::GateBlocked(
                "no backup folder found (latest-backup.json missing or stale); run backup first, \
                 pass --backup-path, or pass --skip-backup-check"
                    .into(),
            )
        })?;
        let report = verify_backup(&dir);
        verify_summary = Some(report.summary.clone());
        if !report.usable_for_full_upgrade(opts.allow_partial_backup) {
            return Err(MigrateError::GateBlocked(format!(
                "backup verification failed: {}",
                report.full_upgrade_refusal()
            )));
        }
        if report.summary.contains("PARTIAL") {
            warnings
                .push("Backup is partial; staging does not fix missing database exports.".into());
        }
        Some(dir)
    };

    let cold = layout.work_root.join("mysql-data-recovery").join("ibdata1");
    if !cold.is_file() {
        warnings.push(
            "Cold MariaDB snapshot (mysql-data-recovery/ibdata1) not detected. Staging is allowed, but \
             live cutover will block promote until you run the wizard Cold DB snapshot (SQL backups are \
             not a substitute for the datadir copy)."
                .into(),
        );
    }

    let user_supplied_archive = opts.archive_path.is_some();
    let archive = opts
        .archive_path
        .unwrap_or_else(|| layout.work_root.join(&release.zip_name));

    if !archive.is_file() {
        if user_supplied_archive {
            return Err(MigrateError::Other(format!(
                "archive not found: {}",
                archive.display()
            )));
        }
        crate::jobs::download_file(&release.download_url, &archive)?;
    }

    let archive_bytes = std::fs::metadata(&archive)?.len();
    let header = read_header(&archive, 8)?;
    if !is_zip_magic(&header) {
        return Err(MigrateError::Other(format!(
            "file is not a ZIP archive: {}",
            archive.display()
        )));
    }

    crate::jobs::report_progress("Verifying archive SHA256");
    let archive_sha256 = sha256_file(&archive)?;
    if !archive_sha256.eq_ignore_ascii_case(&release.expected_sha256) {
        return Err(MigrateError::Other(format!(
            "ZIP SHA256 mismatch. Expected {} but got {}. Do not extract.",
            release.expected_sha256, archive_sha256
        )));
    }

    // Do not discard usable staged output until its replacement archive
    // and prerequisite backup have both been verified.
    for path in [&stage_parent, &iso_backup] {
        if !crate::safety_io::normalized(path)?
            .starts_with(crate::safety_io::normalized(&opts.work_root)?)
        {
            return Err(MigrateError::GateBlocked(
                "staging destination leaves work folder".into(),
            ));
        }
        if path.exists() {
            std::fs::remove_dir_all(path)?;
        }
    }
    std::fs::create_dir_all(&stage_parent)?;
    if let Err(e) = extract_zip(&archive, &stage_parent) {
        // This run created stage_parent (it was absent or removed above),
        // so a partial extraction is ours to clean up rather than leaving
        // it to block the next attempt.
        let _ = std::fs::remove_dir_all(&stage_parent);
        return Err(e);
    }

    let xampp_root = stage_parent.join("xampp");
    if !xampp_root.join("php").join("php.exe").is_file() {
        return Err(MigrateError::Other(format!(
            "unexpected ZIP layout under {}; php/php.exe missing",
            stage_parent.display()
        )));
    }

    let report = StageReport {
        created_at: Utc::now(),
        version: release.version.to_string(),
        archive_path: archive,
        archive_bytes,
        archive_sha256,
        stage_root: stage_parent,
        xampp_root,
        backup_dir,
        verify_summary,
        warnings,
    };

    write_stage_report(&layout, &report)?;
    Ok(report)
}

fn read_header(path: &Path, len: usize) -> std::io::Result<Vec<u8>> {
    let mut file = File::open(path)?;
    let mut buf = vec![0u8; len];
    let n = file.read(&mut buf)?;
    buf.truncate(n);
    Ok(buf)
}

/// Defense-in-depth ceiling against a pathological compression ratio (zip
/// bomb) — well above any real XAMPP build (a few hundred MB uncompressed),
/// so this only ever fires on an adversarial archive. The SHA256 pin in
/// `release.rs` is the primary guard against a tampered download; this
/// backstops it in case that pin is ever repointed at an untrusted file.
const MAX_TOTAL_UNCOMPRESSED_BYTES: u64 = 8 * 1024 * 1024 * 1024; // 8 GiB
const MAX_ZIP_ENTRIES: usize = 100_000;

/// Checked against the archive's own declared metadata (entry count, total
/// uncompressed size) before any entry is extracted, so a failure here never
/// leaves a partially-extracted tree on disk.
fn check_zip_safety_limits(entry_count: usize, total_uncompressed: u64) -> Result<()> {
    if entry_count > MAX_ZIP_ENTRIES {
        return Err(MigrateError::Other(format!(
            "ZIP has {entry_count} entries, exceeding the {MAX_ZIP_ENTRIES} entry safety limit; refusing to extract"
        )));
    }
    if total_uncompressed > MAX_TOTAL_UNCOMPRESSED_BYTES {
        return Err(MigrateError::Other(format!(
            "ZIP declares {total_uncompressed} bytes uncompressed, exceeding the {MAX_TOTAL_UNCOMPRESSED_BYTES} byte safety limit; refusing to extract (possible zip bomb)"
        )));
    }
    Ok(())
}

pub(crate) fn extract_zip(archive: &Path, dest: &Path) -> Result<()> {
    let file = File::open(archive).map_err(MigrateError::from)?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| MigrateError::Other(e.to_string()))?;

    let mut total_uncompressed: u64 = 0;
    for i in 0..zip.len() {
        let entry = zip
            .by_index(i)
            .map_err(|e| MigrateError::Other(e.to_string()))?;
        total_uncompressed = total_uncompressed.saturating_add(entry.size());
    }
    check_zip_safety_limits(zip.len(), total_uncompressed)?;

    let count = zip.len();
    for i in 0..count {
        if i % 500 == 0 {
            crate::jobs::check_cancelled()?;
            crate::jobs::report_progress(&format!("Extracting {i} of {count} files"));
        }
        let mut entry = zip
            .by_index(i)
            .map_err(|e| MigrateError::Other(e.to_string()))?;
        let raw_name = entry
            .name()
            .map_err(|e| MigrateError::Other(e.to_string()))?
            .into_owned();
        let name = raw_name.replace('/', std::path::MAIN_SEPARATOR_STR);
        let rel = Path::new(&name);
        if rel.is_absolute()
            || rel
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err(MigrateError::Other(format!(
                "unsafe ZIP entry path: {raw_name}"
            )));
        }
        let out = dest.join(rel);
        if !crate::safety_io::normalized(&out)?.starts_with(crate::safety_io::normalized(dest)?) {
            return Err(MigrateError::Other(format!(
                "unsafe ZIP entry path: {raw_name}"
            )));
        }
        if entry.is_dir() {
            std::fs::create_dir_all(&out)?;
        } else {
            if let Some(parent) = out.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mut outfile = File::create(&out).map_err(MigrateError::from)?;
            copy(&mut entry, &mut outfile).map_err(MigrateError::from)?;
        }
    }
    Ok(())
}

fn write_stage_report(layout: &WorkspaceLayout, report: &StageReport) -> std::io::Result<()> {
    let stamp = report.created_at.format("%Y%m%d-%H%M%S");
    let path = layout
        .reports
        .join(format!("Stage-{stamp}"))
        .join("stage-report.json");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    crate::safety_io::atomic_write(&path, serde_json::to_string_pretty(report)?.as_bytes())?;
    Ok(())
}

pub fn staged_xampp_root(work_root: &Path, version: &str) -> PathBuf {
    WorkspaceLayout::new(work_root.to_path_buf())
        .staged
        .join(format!("xampp-{version}"))
        .join("xampp")
}

/// Bytes to reserve for one staged XAMPP tree in disk estimates.
pub fn estimated_staged_tree_bytes(
    work_root: &Path,
    version: &str,
    archive_path: Option<&Path>,
) -> u64 {
    const FALLBACK: u64 = 1024 * 1024 * 1024;
    let stage_parent = WorkspaceLayout::new(work_root.to_path_buf())
        .staged
        .join(format!("xampp-{version}"));
    if stage_parent.is_dir() {
        return crate::disk::dir_size(&stage_parent);
    }
    if let Some(archive) = archive_path.filter(|p| p.is_file()) {
        if let Ok(meta) = std::fs::metadata(archive) {
            return meta.len();
        }
    }
    if let Some(release) = by_version(work_root, version) {
        if let Some(bytes) = release.zip_size_bytes {
            return bytes;
        }
    }
    FALLBACK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_too_many_entries() {
        let err = check_zip_safety_limits(MAX_ZIP_ENTRIES + 1, 0).expect_err("should reject");
        assert!(err.to_string().contains("entries"), "{err}");
    }

    #[test]
    fn rejects_oversized_uncompressed_total() {
        let err = check_zip_safety_limits(1, MAX_TOTAL_UNCOMPRESSED_BYTES + 1)
            .expect_err("should reject");
        assert!(err.to_string().contains("uncompressed"), "{err}");
    }

    #[test]
    fn accepts_ordinary_archive_sizes() {
        // Roughly the shape of a real XAMPP 8.2.12 build: tens of thousands
        // of files, a few hundred MB uncompressed.
        assert!(check_zip_safety_limits(40_000, 600 * 1024 * 1024).is_ok());
    }

    #[test]
    fn accepts_exactly_at_the_limits() {
        assert!(check_zip_safety_limits(MAX_ZIP_ENTRIES, MAX_TOTAL_UNCOMPRESSED_BYTES).is_ok());
    }
}
