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
}

pub fn run_stage(opts: StageOptions) -> Result<StageReport> {
    let release = by_version(&opts.version).ok_or_else(|| {
        MigrateError::Other(format!(
            "unsupported XAMPP version {}; only 8.2.12 is configured",
            opts.version
        ))
    })?;

    let layout = WorkspaceLayout::new(opts.work_root.clone());
    layout.ensure_dirs().map_err(MigrateError::from)?;

    let stage_parent = layout.staged.join(format!("xampp-{}", release.version));
    if stage_parent.exists() {
        return Err(MigrateError::Other(format!(
            "staging directory already exists: {}",
            stage_parent.display()
        )));
    }

    let mut warnings = Vec::new();
    let mut verify_summary = None;
    let backup_dir = if opts.skip_backup_check {
        None
    } else {
        let dir = opts
            .backup_path
            .or_else(|| crate::backup::latest_backup_dir(&opts.work_root))
            .ok_or_else(|| {
                MigrateError::GateBlocked(
                    "no backup folder found; run backup first or pass --skip-backup-check"
                        .into(),
                )
            })?;
        let report = verify_backup(&dir);
        verify_summary = Some(report.summary.clone());
        if !report.errors.is_empty() && !opts.allow_partial_backup {
            return Err(MigrateError::GateBlocked(format!(
                "backup verification failed: {}",
                report.errors.join("; ")
            )));
        }
        if report.summary.contains("PARTIAL") {
            warnings.push(
                "Backup is partial; staging does not fix missing database exports.".into(),
            );
        }
        Some(dir)
    };

    let cold = layout.work_root.join("mysql-data-recovery").join("ibdata1");
    if !cold.is_file() {
        warnings.push(
            "Cold MariaDB snapshot (mysql-data-recovery/ibdata1) not detected; do not cut over."
                .into(),
        );
    }

    let user_supplied_archive = opts.archive_path.is_some();
    let archive = opts
        .archive_path
        .unwrap_or_else(|| layout.work_root.join(release.zip_name));

    if !archive.is_file() {
        if user_supplied_archive {
            return Err(MigrateError::Other(format!(
                "archive not found: {}",
                archive.display()
            )));
        }
        download_release(&release, &archive)?;
    }

    let archive_bytes = std::fs::metadata(&archive)?.len();
    let header = read_header(&archive, 8)?;
    if !is_zip_magic(&header) {
        return Err(MigrateError::Other(format!(
            "file is not a ZIP archive: {}",
            archive.display()
        )));
    }

    let archive_sha256 = sha256_file(&archive)?;
    if !archive_sha256.eq_ignore_ascii_case(release.expected_sha256) {
        return Err(MigrateError::Other(format!(
            "ZIP SHA256 mismatch. Expected {} but got {}. Do not extract.",
            release.expected_sha256,
            archive_sha256
        )));
    }
    warnings.push(
        "expected_sha256 for this XAMPP release was hand-recorded, not sourced from a \
         vendor-published checksum (apachefriends only publishes MD5/SHA1 for this build). \
         Independently verify it once (e.g. Get-FileHash -Algorithm SHA256) if you haven't."
            .into(),
    );

    std::fs::create_dir_all(&stage_parent)?;
    extract_zip(&archive, &stage_parent)?;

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

fn download_release(release: &crate::release::XamppRelease, dest: &Path) -> Result<()> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let client = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::limited(10))
        .timeout(std::time::Duration::from_secs(3600))
        .build()
        .map_err(|e| MigrateError::Other(e.to_string()))?;

    let response = client
        .get(release.download_url)
        .send()
        .map_err(|e| MigrateError::Other(format!("download failed: {e}")))?;

    if !response.status().is_success() {
        return Err(MigrateError::Other(format!(
            "download HTTP {}",
            response.status()
        )));
    }

    let mut reader = response;
    let mut file = File::create(dest)?;
    copy(&mut reader, &mut file).map_err(MigrateError::from)?;
    Ok(())
}

fn read_header(path: &Path, len: usize) -> std::io::Result<Vec<u8>> {
    let mut file = File::open(path)?;
    let mut buf = vec![0u8; len];
    let n = file.read(&mut buf)?;
    buf.truncate(n);
    Ok(buf)
}

fn extract_zip(archive: &Path, dest: &Path) -> Result<()> {
    let file = File::open(archive).map_err(MigrateError::from)?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| MigrateError::Other(e.to_string()))?;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| MigrateError::Other(e.to_string()))?;
        let raw_name = entry.name().to_string();
        let name = raw_name.replace('/', std::path::MAIN_SEPARATOR_STR);
        let rel = Path::new(&name);
        if rel.is_absolute() || rel.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
            return Err(MigrateError::Other(format!(
                "unsafe ZIP entry path: {raw_name}"
            )));
        }
        let out = dest.join(rel);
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
    let json = serde_json::to_string_pretty(report)?;
    std::fs::write(path, json)?;
    Ok(())
}

pub fn staged_xampp_root(work_root: &Path, version: &str) -> PathBuf {
    WorkspaceLayout::new(work_root.to_path_buf())
        .staged
        .join(format!("xampp-{version}"))
        .join("xampp")
}
