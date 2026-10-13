use std::path::Path;

use crate::hash::sha256_file;
use crate::manifest::{BackupManifest, FileCopySummary};

#[derive(Debug, Clone, serde::Serialize)]
pub struct VerifyReport {
    pub backup_dir: String,
    pub summary: String,
    pub database_checks: Vec<DatabaseCheck>,
    pub file_copy_ok: Option<bool>,
    pub errors: Vec<String>,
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
                errors: vec![e],
            };
        }
    };

    let mut database_checks = Vec::new();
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

    let file_copy_ok = manifest.file_copy.as_ref().map(|fc| {
        let log = backup_dir.join(&fc.log_path);
        if !log.is_file() || fc.exit_code >= 8 {
            return false;
        }
        recheck_copied_files(backup_dir, fc)
    });

    if manifest.databases.is_empty() {
        if let Some(err) = &manifest.install_snapshot.database_discovery_error {
            errors.push(format!(
                "backup manifest contains no database export records (database discovery failed: {err})"
            ));
        }
        // Else: database discovery succeeded and genuinely found none — not a failure,
        // consistent with BackupManifest::summary_label()'s "NO DATABASE EXPORTS" state.
    }
    if database_checks.iter().any(|c| !c.ok) {
        errors.push("one or more database exports failed verification".into());
    }
    if file_copy_ok == Some(false) {
        errors.push(
            "file copy log missing, robocopy exit code >= 8, or copied files/ tree no longer \
             matches the counts recorded at backup time (possible deletion/corruption since)"
                .into(),
        );
    }

    let summary = if errors.is_empty() {
        if manifest.is_complete() {
            "COMPLETE BACKUP VERIFIED"
        } else {
            "PARTIAL BACKUP VERIFIED"
        }
    } else {
        "VERIFICATION FAILED"
    };

    VerifyReport {
        backup_dir: backup_dir.display().to_string(),
        summary: summary.to_string(),
        database_checks,
        file_copy_ok,
        errors,
    }
}

/// Re-walks the backed-up `files/` tree and compares actual file/dir counts
/// against what robocopy reported at backup time. Catches deletion or
/// truncation of the copied tree after the fact; the original exit-code
/// check alone would stay green even if the tree was later gutted.
fn recheck_copied_files(backup_dir: &Path, fc: &FileCopySummary) -> bool {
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
