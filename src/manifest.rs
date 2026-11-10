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

/// Which databases a backup set out to export.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackupScope {
    /// Written before the scope was recorded. Those backups left out
    /// `mysql` (accounts and grants), `phpmyadmin` and `test`.
    #[default]
    Unrecorded,
    /// Every database the server listed except `information_schema`,
    /// `performance_schema` and `sys`, which the server rebuilds itself.
    AllDatabases,
    /// Only the databases named, or all but those excluded.
    SelectedDatabases,
    /// Every database except a short, explicitly-confirmed list of
    /// databases known to be corrupt beyond this tool's repair (mysqldump
    /// fails on them regardless of retries). Set only by the cutover
    /// wizard's `HandleCorruptDatabases` step after the operator reviewed
    /// and confirmed each exclusion; never by `exclude_databases` alone
    /// (see `BackupOptions::confirmed_corrupt_exclusions`). Counts as a
    /// full-install backup for cutover/promote purposes, same as
    /// `AllDatabases` — the exclusions are recorded in
    /// `BackupManifest::excluded_databases` so they stay visible.
    FullExceptConfirmedCorrupt,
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
    #[serde(default)]
    pub scope: BackupScope,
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
        // Atomic: a crash mid-write must not leave a truncated manifest that
        // makes a good backup unusable.
        crate::safety_io::atomic_write(&Self::path_in(backup_dir), json.as_bytes())?;
        let failures = self
            .databases
            .iter()
            .filter(|d| !d.success)
            .collect::<Vec<_>>();
        let fail_json = serde_json::to_string_pretty(&failures)?;
        crate::safety_io::atomic_write(&Self::failures_path(backup_dir), fail_json.as_bytes())?;
        Ok(())
    }

    pub fn load(backup_dir: &Path) -> Result<Self, String> {
        let path = Self::path_in(backup_dir);
        let raw = std::fs::read_to_string(&path)
            .map_err(|e| format!("read {}: {}", path.display(), e))?;
        let manifest: Self =
            serde_json::from_str(&raw).map_err(|e| format!("parse manifest: {e}"))?;
        if !(1..=Self::SCHEMA_VERSION).contains(&manifest.schema_version) {
            return Err("unsupported backup manifest version".into());
        }
        Ok(manifest)
    }

    /// Every export it attempted succeeded. Says nothing about scope.
    pub fn is_complete(&self) -> bool {
        self.databases.iter().all(|d| d.success)
    }

    /// Set out to back up the whole install: every database (accounts and
    /// grants included) and the file copy. Only such a backup can become
    /// `latest-backup.json` or stand behind a full upgrade.
    ///
    /// `FullExceptConfirmedCorrupt` counts too: it's a full backup minus a
    /// short, explicitly-confirmed list of databases this tool could not
    /// repair, not an arbitrary partial selection.
    pub fn is_full_install_scope(&self) -> bool {
        matches!(
            self.scope,
            BackupScope::AllDatabases | BackupScope::FullExceptConfirmedCorrupt
        ) && self.file_copy.is_some()
    }

    /// What the backup holds, before verification (run `verify` for that).
    pub fn summary_label(&self) -> &'static str {
        if self.databases.is_empty() {
            "NO DATABASE EXPORTS"
        } else if !self.is_complete() {
            "PARTIAL BACKUP (some database exports failed)"
        } else if self.scope == BackupScope::Unrecorded {
            "OLDER BACKUP (accounts and grants were not included)"
        } else if self.scope == BackupScope::SelectedDatabases {
            "SELECTED DATABASES ONLY (not a full backup)"
        } else if self.scope == BackupScope::FullExceptConfirmedCorrupt {
            "COMPLETE BACKUP (confirmed-corrupt databases excluded; not verified yet; run verify)"
        } else if self.file_copy.is_none() {
            "DATABASES ONLY (no file copy)"
        } else {
            "COMPLETE BACKUP (not verified yet; run verify)"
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
