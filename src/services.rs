use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::error::{MigrateError, Result};
use crate::manifest::WorkspaceLayout;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceBackupReport {
    pub created_at: chrono::DateTime<Utc>,
    pub backup_dir: PathBuf,
    pub services: Vec<ServiceBackupEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceBackupEntry {
    pub name: String,
    pub sc_qc_path: PathBuf,
    pub query_state_path: PathBuf,
    pub image_path: String,
}

const DEFAULT_SERVICES: &[&str] = &["Apache2.4", "mysql"];

pub fn backup_services(work_root: &Path, service_names: &[String]) -> Result<ServiceBackupReport> {
    let names: Vec<String> = if service_names.is_empty() {
        DEFAULT_SERVICES
            .iter()
            .map(|s| s.to_string())
            .collect()
    } else {
        service_names.to_vec()
    };

    for name in &names {
        if !is_safe_service_name(name) {
            return Err(MigrateError::Other(format!(
                "invalid service name '{name}' (path separators not allowed)"
            )));
        }
    }

    let backup_dir = WorkspaceLayout::new(work_root.to_path_buf()).work_root.join("service-backup");
    std::fs::create_dir_all(&backup_dir)?;

    let mut entries = Vec::new();
    for name in &names {
        let qc = backup_dir.join(format!("{name}-service.txt"));
        let state = backup_dir.join(format!("{name}-query.txt"));
        let qc_out = run_sc(&["qc", name])?;
        let q_out = run_sc(&["query", name])?;
        std::fs::write(&qc, &qc_out)?;
        std::fs::write(&state, &q_out)?;
        let image = extract_image_path(&qc_out);
        entries.push(ServiceBackupEntry {
            name: name.clone(),
            sc_qc_path: qc,
            query_state_path: state,
            image_path: image,
        });
    }

    let report = ServiceBackupReport {
        created_at: Utc::now(),
        backup_dir: backup_dir.clone(),
        services: entries,
    };
    std::fs::write(
        backup_dir.join("service-backup-manifest.json"),
        serde_json::to_string_pretty(&report)?,
    )?;
    Ok(report)
}

/// Rejects names that could escape `backup_dir` when joined into a file path
/// (e.g. `--service "../../elsewhere"`), or that `sc.exe` could otherwise
/// misparse as a flag rather than a positional service name. Mirrors
/// `backup::is_safe_db_name`.
fn is_safe_service_name(name: &str) -> bool {
    !name.is_empty()
        && !name.contains(['\\', '/'])
        && !name.contains("..")
        && !name.starts_with('-')
}

pub fn service_backup_exists(work_root: &Path) -> bool {
    let dir = work_root.join("service-backup");
    dir.join("Apache2.4-service.txt").is_file() && dir.join("mysql-service.txt").is_file()
}

fn run_sc(args: &[&str]) -> Result<String> {
    let output = Command::new("sc.exe")
        .args(args)
        .output()
        .map_err(|e| MigrateError::ToolMissing(e.to_string()))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        return Err(MigrateError::Other(format!(
            "sc.exe {} failed: {}{}",
            args.join(" "),
            stdout,
            stderr
        )));
    }
    Ok(format!("{}{}", stdout, stderr))
}

fn extract_image_path(sc_qc: &str) -> String {
    for line in sc_qc.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("BINARY_PATH_NAME") {
            return rest.trim().trim_start_matches(':').trim().to_string();
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_path_traversal_attempts() {
        assert!(!is_safe_service_name("../evil"));
        assert!(!is_safe_service_name("..\\evil"));
        assert!(!is_safe_service_name("a/b"));
        assert!(!is_safe_service_name("a\\b"));
    }

    #[test]
    fn rejects_empty_name() {
        assert!(!is_safe_service_name(""));
    }

    #[test]
    fn rejects_leading_dash() {
        // sc.exe takes the service name as a positional argument, but
        // reject this anyway for consistency with is_safe_db_name and in
        // case this value is ever reused somewhere flag parsing applies.
        assert!(!is_safe_service_name("-verbose"));
        assert!(!is_safe_service_name("--help"));
    }

    #[test]
    fn accepts_ordinary_service_names() {
        assert!(is_safe_service_name("Apache2.4"));
        assert!(is_safe_service_name("mysql"));
    }
}
