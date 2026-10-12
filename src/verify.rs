use std::path::Path;

use crate::hash::sha256_file;
use crate::manifest::BackupManifest;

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
        log.is_file() && fc.exit_code < 8
    });

    if database_checks.iter().any(|c| !c.ok) {
        errors.push("one or more database exports failed verification".into());
    }
    if file_copy_ok == Some(false) {
        errors.push("file copy log missing or robocopy exit code >= 8".into());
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
