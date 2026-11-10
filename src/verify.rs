use std::path::Path;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::hash::sha256_file;
use crate::manifest::{BackupManifest, FileCopySummary};

const VERIFY_CACHE_VERSION: u32 = 1;
const VERIFY_CACHE_FILE: &str = "verify-cache.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct VerifyCache {
    version: u32,
    manifest_sha256: String,
    inventory_sha256: String,
    integrity_ok: bool,
    summary: String,
    full_install: bool,
    verified_at: DateTime<Utc>,
}

fn verify_cache_path(backup_dir: &Path) -> std::path::PathBuf {
    backup_dir.join(VERIFY_CACHE_FILE)
}

fn backup_inventory_fingerprint(backup_dir: &Path) -> Option<(String, String)> {
    let manifest = backup_dir.join("backup-manifest.json");
    let inventory = backup_dir.join("file-inventory.json");
    if !manifest.is_file() || !inventory.is_file() {
        return None;
    }
    let manifest_sha = sha256_file(&manifest).ok()?;
    let inventory_sha = sha256_file(&inventory).ok()?;
    Some((manifest_sha, inventory_sha))
}

fn load_verify_cache(backup_dir: &Path) -> Option<VerifyCache> {
    let raw = std::fs::read(verify_cache_path(backup_dir)).ok()?;
    serde_json::from_slice(&raw).ok()
}

fn cache_matches(backup_dir: &Path, cache: &VerifyCache) -> bool {
    if cache.version != VERIFY_CACHE_VERSION {
        return false;
    }
    backup_inventory_fingerprint(backup_dir).is_some_and(|(m, i)| {
        m.eq_ignore_ascii_case(&cache.manifest_sha256)
            && i.eq_ignore_ascii_case(&cache.inventory_sha256)
    })
}

fn write_verify_cache(
    backup_dir: &Path,
    integrity_ok: bool,
    summary: &str,
    full_install: bool,
) -> std::io::Result<()> {
    let (manifest_sha256, inventory_sha256) = match backup_inventory_fingerprint(backup_dir) {
        Some(f) => f,
        None => return Ok(()),
    };
    let cache = VerifyCache {
        version: VERIFY_CACHE_VERSION,
        manifest_sha256,
        inventory_sha256,
        integrity_ok,
        summary: summary.to_string(),
        full_install,
        verified_at: Utc::now(),
    };
    let path = verify_cache_path(backup_dir);
    crate::safety_io::atomic_write(&path, &serde_json::to_vec_pretty(&cache)?)
}

/// Whether a backup still passes verification without re-hashing every file.
/// Used when resuming preparation; falls back to a full check when the cache
/// is missing or stale.
pub fn backup_still_verified(backup_dir: &Path, allow_partial: bool) -> bool {
    if let Some(cache) = load_verify_cache(backup_dir) {
        if cache.integrity_ok && cache_matches(backup_dir, &cache) {
            let manifest = match BackupManifest::load(backup_dir) {
                Ok(m) => m,
                Err(_) => return false,
            };
            if manifest.file_copy.as_ref().is_some_and(|fc| !recheck_copied_files(backup_dir, fc))
            {
                return false;
            }
            if manifest.databases.is_empty()
                && manifest.scope == crate::manifest::BackupScope::AllDatabases
            {
                return false;
            }
            if manifest.install_snapshot.database_discovery_error.is_some() {
                return false;
            }
            // SQL exports can change without touching the inventory fingerprint;
            // re-check hashes only (fast).
            for rec in manifest.databases.iter().filter(|r| r.success) {
                let sql_path = backup_dir.join(&rec.sql_file);
                match sha256_file(&sql_path) {
                    Ok(hash) if hash.eq_ignore_ascii_case(&rec.sha256) => {}
                    _ => return false,
                }
            }
            if cache.summary.contains("VERIFICATION FAILED") && !allow_partial {
                return false;
            }
            return cache.integrity_ok
                && cache.full_install
                && (!cache.summary.contains("PARTIAL") || allow_partial);
        }
    }
    verify_backup(backup_dir).usable_for_full_upgrade(allow_partial)
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct VerifyReport {
    pub backup_dir: String,
    pub summary: String,
    pub database_checks: Vec<DatabaseCheck>,
    pub file_copy_ok: Option<bool>,
    pub integrity_ok: bool,
    pub errors: Vec<String>,
    /// The backup set out to hold the whole install (every database,
    /// accounts and grants included, and the file copy).
    #[serde(default)]
    pub full_install: bool,
    /// Databases confirmed-corrupt and deliberately left out (see
    /// `BackupScope::FullExceptConfirmedCorrupt`). Empty for every other
    /// scope. Surfaced so a Pass on this backup never silently hides that
    /// some databases have no backup.
    #[serde(default)]
    pub excluded_databases: Vec<String>,
}

impl VerifyReport {
    /// What staging and a full upgrade need: a full-install backup whose
    /// contents check out, with failed exports only when the operator
    /// accepted a partial backup. A database-only, selected-database or older
    /// backup never qualifies, whatever its integrity.
    pub fn usable_for_full_upgrade(&self, allow_partial: bool) -> bool {
        self.integrity_ok && self.full_install && (self.errors.is_empty() || allow_partial)
    }

    /// Why [`usable_for_full_upgrade`](Self::usable_for_full_upgrade) is false.
    pub fn full_upgrade_refusal(&self) -> String {
        if !self.full_install {
            format!(
                "{} isn't a full-install backup ({}); run a full backup (all databases and the file copy) and verify it",
                self.backup_dir, self.summary
            )
        } else if self.errors.is_empty() {
            self.summary.clone()
        } else {
            self.errors.join("; ")
        }
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct DatabaseCheck {
    pub name: String,
    pub ok: bool,
    pub detail: String,
}

pub fn verify_backup(backup_dir: &Path) -> VerifyReport {
    let mut errors = Vec::new();
    let manifest = match BackupManifest::load(backup_dir) {
        Ok(m) => m,
        Err(e) => {
            return VerifyReport {
                backup_dir: backup_dir.display().to_string(),
                summary: "MANIFEST MISSING".into(),
                database_checks: Vec::new(),
                file_copy_ok: None,
                integrity_ok: false,
                errors: vec![e],
                full_install: false,
                excluded_databases: Vec::new(),
            };
        }
    };

    let mut database_checks = Vec::new();
    let sql_to_verify = manifest
        .databases
        .iter()
        .filter(|r| r.success)
        .count();
    let mut sql_verified = 0usize;
    for rec in &manifest.databases {
        if !rec.success {
            database_checks.push(DatabaseCheck {
                name: rec.name.clone(),
                ok: false,
                detail: rec
                    .error
                    .clone()
                    .unwrap_or_else(|| "export failed at backup time".into()),
            });
            continue;
        }
        let sql_path = backup_dir.join(&rec.sql_file);
        let safe = !rec.sql_file.as_os_str().is_empty()
            && rec
                .sql_file
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
            && crate::safety_io::normalized(&sql_path)
                .ok()
                .zip(crate::safety_io::normalized(backup_dir).ok())
                .is_some_and(|(p, root)| p.starts_with(root));
        if !safe {
            database_checks.push(DatabaseCheck {
                name: rec.name.clone(),
                ok: false,
                detail: "unsafe SQL path in backup manifest".into(),
            });
            continue;
        }
        if !sql_path.is_file() {
            database_checks.push(DatabaseCheck {
                name: rec.name.clone(),
                ok: false,
                detail: format!("missing file {}", sql_path.display()),
            });
            continue;
        }
        let len = std::fs::metadata(&sql_path).map(|m| m.len()).unwrap_or(0);
        if len != rec.bytes {
            database_checks.push(DatabaseCheck {
                name: rec.name.clone(),
                ok: false,
                detail: format!("size mismatch: expected {} got {}", rec.bytes, len),
            });
            continue;
        }
        sql_verified += 1;
        crate::jobs::report_progress(&format!(
            "Verifying SQL export {sql_verified} of {sql_to_verify}: {}",
            rec.name
        ));
        match sha256_file(&sql_path) {
            Ok(hash) if hash.eq_ignore_ascii_case(&rec.sha256) => {
                database_checks.push(DatabaseCheck {
                    name: rec.name.clone(),
                    ok: true,
                    detail: format!("{} bytes, sha256 ok", rec.bytes),
                });
            }
            Ok(hash) => {
                database_checks.push(DatabaseCheck {
                    name: rec.name.clone(),
                    ok: false,
                    detail: format!("sha256 mismatch (got {hash})"),
                });
            }
            Err(e) => {
                database_checks.push(DatabaseCheck {
                    name: rec.name.clone(),
                    ok: false,
                    detail: e.to_string(),
                });
            }
        }
    }

    if let Some(fc) = &manifest.file_copy {
        // A count that wasn't read can't rule out failed files: the file
        // inventory is taken from the copy, so it can't show them either.
        if fc.files_failed.is_none() {
            errors.push(
                "robocopy's summary wasn't readable when this backup was made, so files that failed to copy can't be ruled out; take a new backup".into(),
            );
        }
        let failed = fc.files_failed.unwrap_or(0);
        if failed > 0 {
            let log = backup_dir.join(&fc.log_path);
            let log_safe = !fc.log_path.as_os_str().is_empty()
                && fc
                    .log_path
                    .components()
                    .all(|c| matches!(c, std::path::Component::Normal(_)))
                && crate::safety_io::normalized(&log)
                    .ok()
                    .zip(crate::safety_io::normalized(backup_dir).ok())
                    .is_some_and(|(p, root)| p.starts_with(root));
            if log_safe {
                errors.push(format!(
                    "robocopy reported {failed} failed file(s) during backup; see {}",
                    log.display()
                ));
            } else {
                errors.push(format!(
                    "robocopy reported {failed} failed file(s) during backup; see the robocopy log in the backup folder"
                ));
            }
        }
    }

    crate::jobs::report_progress("Verifying file backup (inventory and file counts)");
    let file_verify_used_cache = std::cell::Cell::new(false);
    let file_copy_ok = manifest.file_copy.as_ref().map(|fc| {
        let log = backup_dir.join(&fc.log_path);
        let log_safe = !fc.log_path.as_os_str().is_empty()
            && fc
                .log_path
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
            && crate::safety_io::normalized(&log)
                .ok()
                .zip(crate::safety_io::normalized(backup_dir).ok())
                .is_some_and(|(p, root)| p.starts_with(root));
        if !log_safe || !log.is_file() || fc.exit_code >= 8 || fc.files_failed != Some(0) {
            return false;
        }
        if !recheck_copied_files(backup_dir, fc) {
            return false;
        }
        if let Some(cache) = load_verify_cache(backup_dir) {
            if cache.integrity_ok && cache_matches(backup_dir, &cache) {
                crate::jobs::report_progress(
                    "Using saved file backup verification (inventory unchanged)",
                );
                file_verify_used_cache.set(true);
                return true;
            }
        }
        let inventory = std::fs::read(backup_dir.join("file-inventory.json"))
            .ok()
            .and_then(|raw| {
                serde_json::from_slice::<crate::file_inventory::FileInventory>(&raw).ok()
            });
        // Legacy backups remain inspectable, but counts cannot establish
        // integrity. Take a new inventory-backed backup before staging.
        inventory.is_some_and(|inventory| inventory.verify(&backup_dir.join("files")).is_ok())
    });

    if manifest.databases.is_empty() {
        if let Some(err) = &manifest.install_snapshot.database_discovery_error {
            errors.push(format!(
                "backup manifest contains no database export records (database discovery failed: {err})"
            ));
        } else if manifest.scope == crate::manifest::BackupScope::AllDatabases {
            // A whole-server backup always exports at least `mysql`
            // (accounts and grants); none at all means the listing was
            // empty, not that the server was.
            errors.push(
                "backup set out to export every database but holds no database exports (not even the `mysql` \
                 accounts and grants); create a fresh backup"
                    .into(),
            );
        }
        // Else: database discovery succeeded and genuinely found none — not a failure,
        // consistent with BackupManifest::summary_label()'s "NO DATABASE EXPORTS" state.
    }
    if database_checks.iter().any(|c| !c.ok) {
        errors.push("one or more database exports failed verification".into());
    }
    if file_copy_ok == Some(false) {
        errors.push(
            "file-copy integrity could not be established: missing inventory (legacy backup), unreadable/changed files, missing log, or failed copy; create a fresh backup"
                .into(),
        );
    }

    let summary = if !errors.is_empty() {
        "VERIFICATION FAILED"
    } else if !manifest.is_complete() {
        "PARTIAL BACKUP VERIFIED"
    } else if manifest.scope == crate::manifest::BackupScope::Unrecorded {
        "OLDER BACKUP VERIFIED (accounts and grants not included)"
    } else if manifest.scope == crate::manifest::BackupScope::SelectedDatabases {
        "SELECTED DATABASES VERIFIED (not a full backup)"
    } else if manifest.scope == crate::manifest::BackupScope::FullExceptConfirmedCorrupt {
        "COMPLETE BACKUP VERIFIED (confirmed-corrupt databases excluded)"
    } else if manifest.file_copy.is_none() {
        "DATABASES-ONLY BACKUP VERIFIED (no file copy)"
    } else {
        "COMPLETE BACKUP VERIFIED"
    };

    // Not a partial backup that "allow partial" may accept: it holds no
    // database data at all.
    let no_exports_for_all_databases = manifest.databases.is_empty()
        && manifest.scope == crate::manifest::BackupScope::AllDatabases;
    let integrity_ok = file_copy_ok != Some(false)
        && !no_exports_for_all_databases
        && manifest.install_snapshot.database_discovery_error.is_none()
        && manifest.databases.iter().filter(|r| r.success).all(|r| {
            database_checks
                .iter()
                .any(|check| check.name == r.name && check.ok)
        });
    if integrity_ok && file_copy_ok == Some(true) && !file_verify_used_cache.get() {
        let _ = write_verify_cache(backup_dir, true, summary, manifest.is_full_install_scope());
    }
    let excluded_databases = if manifest.scope == crate::manifest::BackupScope::FullExceptConfirmedCorrupt {
        manifest.excluded_databases.clone()
    } else {
        Vec::new()
    };
    VerifyReport {
        backup_dir: backup_dir.display().to_string(),
        summary: summary.to_string(),
        database_checks,
        file_copy_ok,
        integrity_ok,
        errors,
        full_install: manifest.is_full_install_scope(),
        excluded_databases,
    }
}

/// Re-walks the backed-up `files/` tree and compares actual file/dir counts
/// against what robocopy reported at backup time. Catches deletion or
/// truncation of the copied tree after the fact; the original exit-code
/// check alone would stay green even if the tree was later gutted.
fn recheck_copied_files(backup_dir: &Path, fc: &FileCopySummary) -> bool {
    crate::jobs::report_progress("Recounting backed-up files");
    let files_root = backup_dir.join("files");
    if !files_root.is_dir() {
        // robocopy reported success but there's nothing to show for it.
        return fc.files_copied.unwrap_or(0) == 0 && fc.dirs_copied.unwrap_or(0) == 0;
    }

    let mut actual_files = 0u64;
    let mut actual_dirs = 0u64;
    for entry in walkdir::WalkDir::new(&files_root)
        .min_depth(1)
        .into_iter()
        .filter_map(|e| e.ok())
    {
        if entry.file_type().is_dir() {
            actual_dirs += 1;
        } else if entry.file_type().is_file() {
            actual_files += 1;
            if actual_files.is_multiple_of(25_000) {
                crate::jobs::report_progress(&format!(
                    "Recounting backed-up files… {actual_files} so far"
                ));
            }
        }
    }

    if let Some(expected) = fc.files_copied {
        if actual_files < expected {
            return false;
        }
    }
    if let Some(expected) = fc.dirs_copied {
        if actual_dirs < expected {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use std::path::PathBuf;

    use crate::discover::XamppInstall;
    use crate::manifest::{BackupManifest, FileCopySummary};

    #[test]
    fn verify_cache_skips_rehash_when_unchanged() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("xampp-toolbox-verify-cache-{nanos}"));
        std::fs::create_dir_all(dir.join("files")).unwrap();
        std::fs::create_dir_all(dir.join("sql")).unwrap();
        std::fs::write(dir.join("files/sample.txt"), b"data").unwrap();
        std::fs::write(dir.join("sql/mysql.sql"), b"dump").unwrap();
        let sql_hash = crate::hash::sha256_file(&dir.join("sql/mysql.sql")).unwrap();
        let root = PathBuf::from(r"C:\fake-xampp");
        let manifest = BackupManifest {
            schema_version: BackupManifest::SCHEMA_VERSION,
            created_at: Utc::now(),
            xampp_root: root.clone(),
            install_snapshot: XamppInstall {
                root: root.clone(),
                apache: None,
                mysql: None,
                php: None,
                htdocs: root.join("htdocs"),
                services: Vec::new(),
                detected_databases: Vec::new(),
                database_discovery_error: None,
            },
            databases: vec![crate::manifest::DatabaseExportRecord {
                name: "mysql".into(),
                sql_file: PathBuf::from("sql/mysql.sql"),
                bytes: 4,
                sha256: sql_hash,
                success: true,
                error: None,
            }],
            excluded_databases: Vec::new(),
            file_copy: Some(FileCopySummary {
                tool: "robocopy".into(),
                exit_code: 1,
                log_path: PathBuf::from("robocopy.log"),
                dirs_copied: Some(0),
                files_copied: Some(1),
                files_skipped: Some(0),
                files_failed: Some(0),
            }),
            notes: Vec::new(),
            scope: crate::manifest::BackupScope::AllDatabases,
        };
        manifest.save(&dir).unwrap();
        std::fs::write(dir.join("robocopy.log"), "fixture").unwrap();
        let inv = crate::file_inventory::FileInventory::capture(&dir.join("files")).unwrap();
        inv.save(&dir.join("file-inventory.json")).unwrap();
        let first = verify_backup(&dir);
        assert!(first.integrity_ok, "{:?}", first);
        assert_eq!(first.file_copy_ok, Some(true), "{:?}", first);
        assert!(verify_cache_path(&dir).is_file());
        let second = verify_backup(&dir);
        assert!(second.integrity_ok);
        assert!(backup_still_verified(&dir, false));
    }

    #[test]
    fn verify_fails_when_robocopy_reported_failed_files() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("xampp-toolbox-verify-failed-{nanos}"));
        std::fs::create_dir_all(&dir).unwrap();
        let root = PathBuf::from(r"C:\fake-xampp");
        let manifest = BackupManifest {
            schema_version: BackupManifest::SCHEMA_VERSION,
            created_at: Utc::now(),
            xampp_root: root.clone(),
            install_snapshot: XamppInstall {
                root: root.clone(),
                apache: None,
                mysql: None,
                php: None,
                htdocs: root.join("htdocs"),
                services: Vec::new(),
                detected_databases: Vec::new(),
                database_discovery_error: None,
            },
            databases: Vec::new(),
            excluded_databases: Vec::new(),
            file_copy: Some(FileCopySummary {
                tool: "robocopy".into(),
                exit_code: 1,
                log_path: PathBuf::from("robocopy.log"),
                dirs_copied: Some(1),
                files_copied: Some(1),
                files_skipped: Some(0),
                files_failed: Some(2),
            }),
            notes: Vec::new(),
            scope: crate::manifest::BackupScope::AllDatabases,
        };
        manifest.save(&dir).unwrap();
        std::fs::write(dir.join("robocopy.log"), "fixture").unwrap();

        let report = verify_backup(&dir);
        assert_eq!(report.file_copy_ok, Some(false));
        assert!(
            report.errors.iter().any(|e| e.contains("2 failed file")),
            "{:?}",
            report.errors
        );

        // A summary that wasn't read when the backup was made is no proof
        // that nothing failed.
        let mut unread = manifest;
        if let Some(fc) = unread.file_copy.as_mut() {
            fc.files_failed = None;
        }
        unread.save(&dir).unwrap();
        let report = verify_backup(&dir);
        assert_eq!(report.file_copy_ok, Some(false));
        assert!(!report.integrity_ok || !report.errors.is_empty());
        assert!(
            report.errors.iter().any(|e| e.contains("wasn't readable")),
            "{:?}",
            report.errors
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Audit 2026-11-06: mysql.exe missing → empty listing → a full backup
    /// with no exports was reported "COMPLETE BACKUP VERIFIED" and
    /// `usable_for_full_upgrade`, even with partial backups allowed.
    #[test]
    fn a_whole_server_backup_without_any_database_export_fails_verification() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("xampp-toolbox-verify-empty-{nanos}"));
        std::fs::create_dir_all(&dir).unwrap();
        let root = PathBuf::from(r"C:\fake-xampp");
        let manifest = BackupManifest {
            schema_version: BackupManifest::SCHEMA_VERSION,
            created_at: Utc::now(),
            xampp_root: root.clone(),
            install_snapshot: XamppInstall {
                root: root.clone(),
                apache: None,
                mysql: None,
                php: None,
                htdocs: root.join("htdocs"),
                services: Vec::new(),
                detected_databases: Vec::new(),
                database_discovery_error: None,
            },
            databases: Vec::new(),
            excluded_databases: Vec::new(),
            file_copy: None,
            notes: Vec::new(),
            scope: crate::manifest::BackupScope::AllDatabases,
        };
        manifest.save(&dir).unwrap();

        let report = verify_backup(&dir);
        assert_ne!(report.summary, "COMPLETE BACKUP VERIFIED");
        assert!(!report.integrity_ok, "{report:?}");
        assert!(
            !report.usable_for_full_upgrade(true),
            "allowing partial backups must not accept an empty one"
        );
        assert!(
            report
                .errors
                .iter()
                .any(|e| e.contains("no database exports")),
            "{:?}",
            report.errors
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
