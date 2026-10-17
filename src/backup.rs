use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::discover::discover_with_password;
use crate::hash::sha256_file;
use crate::jobs::{mysqldump_database, robocopy_xampp_files};
use crate::manifest::{BackupManifest, DatabaseExportRecord, FileCopySummary, WorkspaceLayout};

pub struct BackupOptions {
    pub xampp_root: Option<PathBuf>,
    pub work_root: PathBuf,
    pub databases: Vec<String>,
    pub exclude_databases: Vec<String>,
    pub skip_file_copy: bool,
    pub db_password: Option<String>,
}

pub fn run_backup(opts: BackupOptions) -> std::io::Result<BackupManifest> {
    let source = opts.xampp_root.clone().map(Ok).unwrap_or_else(crate::discover::auto_detect_root)
        .map_err(std::io::Error::other)?;
    crate::safety_io::separate(&source, &opts.work_root)?;
    let _production = crate::safety_io::operation_lock(&source)?;
    let _work = crate::safety_io::operation_lock(&opts.work_root)?;
    let _operation = crate::work_root_guard::assert_independent_work_root_access(&opts.work_root, "run a backup")
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    let layout = WorkspaceLayout::new(opts.work_root.clone());
    layout.ensure_dirs()?;

    let password = opts.db_password.clone().or_else(|| std::env::var("XAMPP_MIGRATE_DB_PASSWORD").ok());
    let install = discover_with_password(Some(&source), password.as_deref()).map_err(|e| {
        std::io::Error::new(std::io::ErrorKind::NotFound, e.to_string())
    })?;
    if opts.databases.is_empty() {
        if let Some(error) = &install.database_discovery_error {
            return Err(std::io::Error::other(format!("database discovery failed before backup: {error}")));
        }
    }

    let work_root = opts.work_root.clone();
    let stamp = Utc::now().format("%Y%m%d-%H%M%S-%f");
    let backup_dir = layout.backups.join(stamp.to_string());
    std::fs::create_dir_all(&backup_dir)?;
    let result = backup_into(&backup_dir, install, opts);
    if result.is_err() && crate::jobs::cancel_requested() {
        // A cancelled backup would otherwise become "latest" (it has the
        // newest timestamp) and get picked up by verify/stage/overlay.
        let _ = std::fs::remove_dir_all(&backup_dir);
        clear_latest_backup_pointer_if(&work_root, &backup_dir);
    }
    result
}

const LATEST_BACKUP_FILE: &str = "latest-backup.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LatestBackupPointer {
    path: PathBuf,
    created_at: DateTime<Utc>,
}

fn write_latest_backup_pointer(work_root: &Path, backup_dir: &Path) -> std::io::Result<()> {
    let pointer = LatestBackupPointer {
        path: backup_dir.to_path_buf(),
        created_at: Utc::now(),
    };
    let path = work_root.join(LATEST_BACKUP_FILE);
    crate::safety_io::atomic_write(&path, &serde_json::to_vec_pretty(&pointer)?)?;
    Ok(())
}

fn clear_latest_backup_pointer_if(work_root: &Path, backup_dir: &Path) {
    let path = work_root.join(LATEST_BACKUP_FILE);
    if !path.is_file() {
        return;
    }
    if let Ok(raw) = std::fs::read_to_string(&path) {
        if let Ok(pointer) = serde_json::from_str::<LatestBackupPointer>(&raw) {
            if pointer.path == backup_dir {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
}

fn backup_from_pointer(work_root: &Path) -> Option<PathBuf> {
    let path = work_root.join(LATEST_BACKUP_FILE);
    let raw = std::fs::read_to_string(&path).ok()?;
    let pointer: LatestBackupPointer = serde_json::from_str(&raw).ok()?;
    let dir = pointer.path;
    if dir.is_dir() && BackupManifest::path_in(&dir).is_file() {
        Some(dir)
    } else {
        None
    }
}

fn cancelled_io() -> std::io::Error {
    std::io::Error::other(crate::error::MigrateError::Cancelled.to_string())
}

fn backup_into(
    backup_dir: &Path,
    install: crate::discover::XamppInstall,
    opts: BackupOptions,
) -> std::io::Result<BackupManifest> {
    let backup_dir = backup_dir.to_path_buf();
    let sql_dir = backup_dir.join("sql");
    std::fs::create_dir_all(&sql_dir)?;

    let mut records = Vec::new();
    let password = opts
        .db_password
        .or_else(|| std::env::var("XAMPP_MIGRATE_DB_PASSWORD").ok());

    let db_list = if opts.databases.is_empty() {
        install.detected_databases.clone()
    } else {
        opts.databases.clone()
    };

    let total = db_list.len();
    for (i, name) in db_list.into_iter().enumerate() {
        if crate::jobs::cancel_requested() {
            return Err(cancelled_io());
        }
        crate::jobs::report_progress(&format!("Exporting database {} of {total}: {name}", i + 1));
        if opts
            .exclude_databases
            .iter()
            .any(|e| e.eq_ignore_ascii_case(&name))
        {
            continue;
        }
        if !is_safe_db_name(&name) {
            records.push(DatabaseExportRecord {
                name: name.clone(),
                sql_file: PathBuf::new(),
                bytes: 0,
                sha256: String::new(),
                success: false,
                error: Some("invalid database name (path separators not allowed)".into()),
            });
            continue;
        }
        // Database identifiers are not Windows filenames (colon/device
        // names are possible). The manifest preserves the original name.
        let sql_file = sql_dir.join(format!("database-{i:04}.sql"));
        let dump_result = mysqldump_database(&install.root, &name, &sql_file, password.as_deref());
        match dump_result {
            Ok(()) => {
                let bytes = std::fs::metadata(&sql_file)?.len();
                let sha256 = sha256_file(&sql_file)?;
                records.push(DatabaseExportRecord {
                    name: name.clone(),
                    sql_file: sql_file.strip_prefix(&backup_dir).unwrap_or(&sql_file).to_path_buf(),
                    bytes,
                    sha256,
                    success: true,
                    error: None,
                });
            }
            Err(crate::error::MigrateError::Cancelled) => return Err(cancelled_io()),
            Err(e) => {
                records.push(DatabaseExportRecord {
                    name: name.clone(),
                    sql_file: sql_file.clone(),
                    bytes: 0,
                    sha256: String::new(),
                    success: false,
                    error: Some(e.to_string()),
                });
            }
        }
    }

    let file_copy = if opts.skip_file_copy {
        None
    } else {
        let files_dest = backup_dir.join("files");
        let log_path = backup_dir.join("robocopy.log");
        let copy = robocopy_xampp_files(&install.root, &files_dest, &log_path)
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        crate::jobs::require_robocopy_integrity(&copy, "backup file copy")
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        Some(FileCopySummary {
            tool: "robocopy".into(),
            exit_code: copy.exit_code,
            log_path: log_path
                .strip_prefix(&backup_dir)
                .unwrap_or(&log_path)
                .to_path_buf(),
            dirs_copied: copy.dirs_copied,
            files_copied: copy.files_copied,
            files_skipped: copy.files_skipped,
            files_failed: copy.files_failed,
        })
    };

    let manifest = BackupManifest {
        schema_version: BackupManifest::SCHEMA_VERSION,
        created_at: Utc::now(),
        xampp_root: install.root.clone(),
        install_snapshot: install,
        databases: records,
        excluded_databases: opts.exclude_databases,
        file_copy,
        notes: vec![
            "mysql/data was excluded from file copy; use SQL exports for databases.".into(),
            "Production credentials are supplied in memory or through XAMPP_MIGRATE_DB_PASSWORD; never recorded in this manifest.".into(),
        ],
    };

    if manifest.file_copy.is_some() {
        crate::file_inventory::FileInventory::capture(&backup_dir.join("files"))?
            .save(&backup_dir.join("file-inventory.json"))?;
    }
    manifest.save(&backup_dir)?;
    write_latest_backup_pointer(&opts.work_root, &backup_dir)?;
    Ok(manifest)
}

/// Rejects names that could escape `sql_dir` when joined into a file path
/// (e.g. `--databases "../../elsewhere"`).
fn is_safe_db_name(name: &str) -> bool {
    !name.contains(['\\', '/']) && !name.contains("..") && !name.starts_with('-')
}

/// Picks the lexicographically-last entry under `work_root/backups/` as
/// "latest" — correct only because `run_backup` always names that
/// directory `%Y%m%d-%H%M%S` (zero-padded, fixed width), which sorts
/// identically whether compared as strings or as timestamps. If that
/// naming ever changes to something not sortable this way (or a backup
/// folder is ever renamed/copied in by hand), this silently picks the
/// wrong one instead of erroring.
pub fn latest_backup_dir(work_root: &Path) -> Option<PathBuf> {
    if let Some(dir) = backup_from_pointer(work_root) {
        return Some(dir);
    }
    let backups = work_root.join("backups");
    if !backups.is_dir() {
        return None;
    }
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(backups)
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    dirs.pop()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latest_backup_pointer_preferred_over_lexicographic_sort() {
        let work = std::env::temp_dir().join(format!(
            "xampp-migrate-test-latest-backup-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let backups = work.join("backups");
        let older = backups.join("20260101-000000");
        let newer = backups.join("20990101-000000");
        let pointed = backups.join("20260201-000000");
        std::fs::create_dir_all(&older).unwrap();
        std::fs::create_dir_all(&newer).unwrap();
        std::fs::create_dir_all(&pointed).unwrap();
        for dir in [&older, &newer, &pointed] {
            std::fs::write(
                BackupManifest::path_in(dir),
                r#"{"schema_version":1,"created_at":"2026-01-01T00:00:00Z","xampp_root":"C:\\xampp","install_snapshot":{"root":"C:\\xampp"},"databases":[],"excluded_databases":[],"notes":[]}"#,
            )
            .unwrap();
        }
        write_latest_backup_pointer(&work, &pointed).unwrap();
        assert_eq!(latest_backup_dir(&work).as_deref(), Some(pointed.as_path()));
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn rejects_path_traversal_attempts() {
        assert!(!is_safe_db_name("../evil"));
        assert!(!is_safe_db_name("..\\evil"));
        assert!(!is_safe_db_name("a/b"));
        assert!(!is_safe_db_name("a\\b"));
    }

    #[test]
    fn rejects_leading_dash() {
        // mysqldump/mysql would otherwise read this as a flag, not a
        // positional database name, since it's appended as the last arg.
        assert!(!is_safe_db_name("-verbose"));
        assert!(!is_safe_db_name("--help"));
    }

    #[test]
    fn accepts_ordinary_database_names() {
        assert!(is_safe_db_name("wp_clone_test"));
        assert!(is_safe_db_name("a11ybytes"));
    }
}
