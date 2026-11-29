use chrono::Utc;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::discover::{discover, is_probable_xampp, list_services_via_sc, XamppInstall};
use crate::error::{MigrateError, Result};
use crate::hash::sha256_file;
use crate::manifest::{BackupManifest, WorkspaceLayout};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrepareReport {
    pub created_at: chrono::DateTime<Utc>,
    pub report_path: PathBuf,
    pub source_root: PathBuf,
    pub staged_root: PathBuf,
    pub backup_dir: Option<PathBuf>,
    pub ready_for_planning: bool,
    pub ready_for_cutover: bool,
    pub file_checks: Vec<CheckRow>,
    pub version_comparison: Vec<VersionRow>,
    pub config_comparison: Vec<ConfigRow>,
    pub absolute_path_hits: Vec<PathHit>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckRow {
    pub item: String,
    pub ok: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VersionRow {
    pub component: String,
    pub existing: String,
    pub staged: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigRow {
    pub relative_path: String,
    pub existing_present: bool,
    pub staged_present: bool,
    pub identical_sha256: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PathHit {
    pub file: String,
    pub line: u32,
}

const STAGED_FILES: &[&str] = &[
    "php\\php.exe",
    "apache\\bin\\httpd.exe",
    "mysql\\bin\\mysqld.exe",
    "mysql\\bin\\mysql.exe",
    "phpMyAdmin\\index.php",
    "htdocs\\index.php",
    "apache\\conf\\httpd.conf",
    "php\\php.ini",
    "mysql\\bin\\my.ini",
];

const CONFIG_FILES: &[&str] = &[
    "apache\\conf\\httpd.conf",
    "apache\\conf\\extra\\httpd-vhosts.conf",
    "apache\\conf\\extra\\httpd-ssl.conf",
    "php\\php.ini",
    "mysql\\bin\\my.ini",
    "phpMyAdmin\\config.inc.php",
];

pub struct PrepareOptions {
    pub source_root: PathBuf,
    pub work_root: PathBuf,
    pub staged_version: String,
    pub backup_path: Option<PathBuf>,
}

pub fn run_prepare(opts: PrepareOptions) -> Result<PrepareReport> {
    crate::safety_io::separate(&opts.source_root, &opts.work_root)?;
    let _operation = crate::work_root_guard::assert_independent_work_root_access(
        &opts.work_root,
        "run prepare",
    )?;
    let staged_root = crate::stage::staged_xampp_root(&opts.work_root, &opts.staged_version);
    if !is_probable_xampp(&staged_root) {
        return Err(MigrateError::Other(format!(
            "staged XAMPP not found at {}; run stage first",
            staged_root.display()
        )));
    }

    let source = discover(Some(&opts.source_root))?;
    let staged = discover(Some(&staged_root))?;

    let mut file_checks = Vec::new();
    for rel in STAGED_FILES {
        let path = staged_root.join(rel);
        let ok = path.is_file();
        file_checks.push(CheckRow {
            item: format!("staged: {}", rel),
            ok,
            detail: if ok {
                "present".into()
            } else {
                "missing".into()
            },
        });
    }

    let version_comparison = vec![
        VersionRow {
            component: "PHP".into(),
            existing: version_of(&source, "php"),
            staged: version_of(&staged, "php"),
        },
        VersionRow {
            component: "Apache".into(),
            existing: version_of(&source, "apache"),
            staged: version_of(&staged, "apache"),
        },
        VersionRow {
            component: "MariaDB".into(),
            existing: version_of(&source, "mysql"),
            staged: version_of(&staged, "mysql"),
        },
    ];

    let mut config_comparison = Vec::new();
    for rel in CONFIG_FILES {
        let old = opts.source_root.join(rel);
        let new = staged_root.join(rel);
        let existing_present = old.is_file();
        let staged_present = new.is_file();
        let identical = if existing_present && staged_present {
            match (sha256_file(&old), sha256_file(&new)) {
                (Ok(a), Ok(b)) => a.eq_ignore_ascii_case(&b),
                _ => false,
            }
        } else {
            false
        };
        config_comparison.push(ConfigRow {
            relative_path: rel.replace('\\', "/"),
            existing_present,
            staged_present,
            identical_sha256: identical,
        });
    }

    let path_re = Regex::new(r"(?i)([a-z]:[/\\]xampp|[/\\]xampp[/\\]|/xampp/)").unwrap();
    let mut absolute_path_hits = Vec::new();
    for rel in CONFIG_FILES {
        let path = staged_root.join(rel);
        if !path.is_file() {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        for (idx, line) in text.lines().enumerate() {
            if path_re.is_match(line) {
                absolute_path_hits.push(PathHit {
                    file: rel.replace('\\', "/"),
                    line: (idx + 1) as u32,
                });
            }
        }
    }

    let mut warnings = Vec::new();
    warnings.push("Read-only report; does not authorise cutover.".into());
    warnings.push("Review config diffs manually; do not overwrite staged defaults blindly.".into());

    let (backup_dir, backup_error) = match crate::backup::explicit_or_latest_backup(
        opts.backup_path,
        &opts.work_root,
        crate::backup::LatestBackupPolicy::PreferPointer,
    ) {
        Ok(dir) => (dir, None),
        Err(e) => (None, Some(e.to_string())),
    };

    if let Some(dir) = &backup_dir {
        if let Ok(manifest) = BackupManifest::load(dir) {
            let failed = manifest.databases.iter().filter(|d| !d.success).count();
            if failed > 0 {
                warnings.push(format!(
                    "{} in backup; no automatic DB migration.",
                    crate::plural(failed, "database export failure")
                ));
            }
        }
    } else if let Some(e) = backup_error {
        warnings.push(format!("Could not pick the latest backup: {e}"));
    } else {
        warnings.push("No backup folder found under work root.".into());
    }

    let cold = opts.work_root.join("mysql-data-recovery").join("ibdata1");
    if !cold.is_file() {
        warnings.push("Cold MariaDB ibdata1 snapshot not detected.".into());
    }

    if !absolute_path_hits.is_empty() {
        warnings.push(format!(
            "Staged config references xampp paths on {}; review before cutover.",
            crate::plural(absolute_path_hits.len(), "line")
        ));
    }

    match list_services_via_sc() {
        Ok(services) => {
            if !crate::services::registrations_under_root(&services, &opts.source_root).is_empty() {
                warnings.push("Windows services still reference the existing XAMPP path.".into());
            }
        }
        Err(e) => warnings.push(format!(
            "Windows services couldn't be listed ({e}), so services using the existing XAMPP path weren't checked."
        )),
    }

    let ready_for_planning = file_checks.iter().all(|c| c.ok);
    let ready_for_cutover = false;

    let layout = WorkspaceLayout::new(opts.work_root.clone());
    layout.ensure_dirs()?;
    let stamp = Utc::now().format("%Y%m%d-%H%M%S");
    let report_path = layout
        .reports
        .join(format!("Prepare-{stamp}"))
        .join("prepare-report.json");
    if let Some(parent) = report_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let report = PrepareReport {
        created_at: Utc::now(),
        report_path: report_path.clone(),
        source_root: opts.source_root.clone(),
        staged_root,
        backup_dir,
        ready_for_planning,
        ready_for_cutover,
        file_checks,
        version_comparison,
        config_comparison,
        absolute_path_hits,
        warnings,
    };

    std::fs::write(&report_path, serde_json::to_string_pretty(&report)?)?;
    Ok(report)
}

fn version_of(install: &XamppInstall, which: &str) -> String {
    match which {
        "php" => install.php.as_ref().map(|c| c.version_hint.clone()),
        "apache" => install.apache.as_ref().map(|c| c.version_hint.clone()),
        "mysql" => install.mysql.as_ref().map(|c| c.version_hint.clone()),
        _ => None,
    }
    .unwrap_or_else(|| "n/a".into())
}
