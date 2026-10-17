use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::discover::XamppInstall;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceLayout {
    pub work_root: PathBuf,
    pub backups: PathBuf,
    pub reports: PathBuf,
    pub staged: PathBuf,
}

impl WorkspaceLayout {
    pub fn new(work_root: PathBuf) -> Self {
        Self {
            backups: work_root.join("backups"),
            reports: work_root.join("reports"),
            staged: work_root.join("staged"),
            work_root,
        }
    }

    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        for dir in [&self.work_root, &self.backups, &self.reports, &self.staged] {
            std::fs::create_dir_all(dir)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DatabaseExportRecord {
    pub name: String,
    pub sql_file: PathBuf,
    pub bytes: u64,
    pub sha256: String,
    pub success: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileCopySummary {
    pub tool: String,
    pub exit_code: i32,
    pub log_path: PathBuf,
    pub dirs_copied: Option<u64>,
    pub files_copied: Option<u64>,
    pub files_skipped: Option<u64>,
    pub files_failed: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupManifest {
    pub schema_version: u32,
    pub created_at: DateTime<Utc>,
    pub xampp_root: PathBuf,
    pub install_snapshot: XamppInstall,
    pub databases: Vec<DatabaseExportRecord>,
    pub excluded_databases: Vec<String>,
    pub file_copy: Option<FileCopySummary>,
    pub notes: Vec<String>,
}

impl BackupManifest {
    pub const SCHEMA_VERSION: u32 = 2;

    pub fn path_in(backup_dir: &Path) -> PathBuf {
        backup_dir.join("backup-manifest.json")
    }

    pub fn failures_path(backup_dir: &Path) -> PathBuf {
        backup_dir.join("database-failures.json")
    }

    pub fn save(&self, backup_dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(backup_dir)?;
        let json = serde_json::to_string_pretty(self)?;
        std::fs::write(Self::path_in(backup_dir), json)?;
        let failures = self
            .databases
            .iter()
            .filter(|d| !d.success)
            .collect::<Vec<_>>();
        let fail_json = serde_json::to_string_pretty(&failures)?;
        std::fs::write(Self::failures_path(backup_dir), fail_json)?;
        Ok(())
    }

    pub fn load(backup_dir: &Path) -> Result<Self, String> {
        let path = Self::path_in(backup_dir);
        let raw = std::fs::read_to_string(&path)
            .map_err(|e| format!("read {}: {}", path.display(), e))?;
        let manifest: Self = serde_json::from_str(&raw).map_err(|e| format!("parse manifest: {e}"))?;
        if !(1..=Self::SCHEMA_VERSION).contains(&manifest.schema_version) {
            return Err("unsupported backup manifest version".into());
        }
        Ok(manifest)
    }

    pub fn is_complete(&self) -> bool {
        self.databases.iter().all(|d| d.success)
    }

    pub fn summary_label(&self) -> &'static str {
        if self.databases.is_empty() {
            "NO DATABASE EXPORTS"
        } else if self.is_complete() {
            "COMPLETE BACKUP VERIFIED"
        } else {
            "PARTIAL BACKUP"
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditReport {
    pub created_at: DateTime<Utc>,
    pub install: XamppInstall,
    pub workflow: crate::phase::WorkflowStatus,
    pub findings: Vec<Finding>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Finding {
    pub severity: FindingSeverity,
    pub area: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FindingSeverity {
    Info,
    Warn,
    Blocker,
}
