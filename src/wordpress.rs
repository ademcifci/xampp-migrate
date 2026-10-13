use chrono::Utc;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::error::{MigrateError, Result};
use crate::manifest::WorkspaceLayout;
use crate::plan::MigrationPlan;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WordPressSiteRow {
    pub site_folder: String,
    pub config_relative: String,
    pub database: Option<String>,
    pub database_user: Option<String>,
    pub db_host: Option<String>,
    pub status: WordPressSiteStatus,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum WordPressSiteStatus {
    Candidate,
    Review,
    Blocked,
    Nested,
    Tested,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WordPressScanReport {
    pub created_at: chrono::DateTime<Utc>,
    pub htdocs_root: PathBuf,
    pub report_path: PathBuf,
    pub sites: Vec<WordPressSiteRow>,
    pub scan_errors: Vec<String>,
}

const SKIP_DIRS: &[&str] = &[
    "node_modules",
    ".git",
    "vendor",
    "dist",
    "build",
    ".next",
    ".cache",
];

pub fn scan_wordpress_sites(
    htdocs: &Path,
    work_root: &Path,
    blocked_databases: &[String],
) -> Result<WordPressScanReport> {
    if !htdocs.is_dir() {
        return Err(MigrateError::Other(format!(
            "htdocs not found: {}",
            htdocs.display()
        )));
    }

    let mut pending = vec![htdocs.to_path_buf()];
    // Canonicalized directories already queued, so a directory symlink or
    // NTFS junction under htdocs that loops back on an ancestor (or itself)
    // can't make this scan run forever. Best-effort: if canonicalize fails
    // for a given directory it's still scanned once via `pending`, just
    // without loop protection for that one entry.
    let mut visited: HashSet<PathBuf> = std::fs::canonicalize(htdocs).into_iter().collect();
    let mut configs = Vec::new();
    let mut scan_errors = Vec::new();

    while let Some(dir) = pending.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(e) => {
                scan_errors.push(format!("{}: {}", dir.display(), e));
                continue;
            }
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                let name = entry.file_name().to_string_lossy().to_lowercase();
                if SKIP_DIRS.contains(&name.as_str()) {
                    continue;
                }
                if let Ok(canon) = std::fs::canonicalize(&path) {
                    if !visited.insert(canon) {
                        continue;
                    }
                }
                pending.push(path);
            } else if entry.file_name() == "wp-config.php" {
                configs.push(path);
            }
        }
    }

    configs.sort();

    let mut sites = Vec::new();
    for config in configs {
        let relative = config
            .strip_prefix(htdocs)
            .unwrap_or(&config)
            .to_string_lossy()
            .replace('\\', "/");
        let top = relative.split('/').next().unwrap_or("").to_string();
        let nested = relative.contains('/');

        let row = inspect_config(&config, &top, &relative, nested, blocked_databases);
        sites.push(row);
    }

    let stamp = Utc::now().format("%Y%m%d-%H%M%S");
    let report_path = WorkspaceLayout::new(work_root.to_path_buf())
        .reports
        .join(format!("WordPressScan-{stamp}"))
        .join("wordpress-sites.json");

    if let Some(parent) = report_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let report = WordPressScanReport {
        created_at: Utc::now(),
        htdocs_root: htdocs.to_path_buf(),
        report_path: report_path.clone(),
        sites,
        scan_errors,
    };
    std::fs::write(&report_path, serde_json::to_string_pretty(&report)?)?;
    Ok(report)
}

pub fn blocked_from_plan(work_root: &Path) -> Vec<String> {
    MigrationPlan::load(work_root)
        .map(|p| p.exclude_databases)
        .unwrap_or_default()
}

fn inspect_config(
    path: &Path,
    top: &str,
    relative: &str,
    nested: bool,
    blocked_databases: &[String],
) -> WordPressSiteRow {
    let meta = std::fs::metadata(path);
    let mut row = WordPressSiteRow {
        site_folder: top.to_string(),
        config_relative: relative.to_string(),
        database: None,
        database_user: None,
        db_host: None,
        status: WordPressSiteStatus::Review,
        reason: String::new(),
    };

    if let Ok(m) = meta {
        if m.len() > 1_000_000 {
            row.reason = "wp-config.php larger than 1MB".into();
            return row;
        }
    }

    let source = std::fs::read_to_string(path).unwrap_or_default();
    row.database = wp_setting(&source, "DB_NAME");
    row.database_user = wp_setting(&source, "DB_USER");
    row.db_host = wp_setting(&source, "DB_HOST");

    if row.database.is_none() || row.database_user.is_none() || row.db_host.is_none() {
        row.reason = "DB settings not found as simple define() literals".into();
        return row;
    }

    if nested {
        row.status = WordPressSiteStatus::Nested;
        row.reason = "nested WordPress path; manual URL/script review".into();
        return row;
    }

    if blocked_databases
        .iter()
        .any(|b| b.eq_ignore_ascii_case(row.database.as_ref().unwrap()))
    {
        row.status = WordPressSiteStatus::Blocked;
        row.reason = "database is on block/exclude list".into();
        return row;
    }

    if row.db_host.as_deref().unwrap_or("").contains(":3307") {
        row.status = WordPressSiteStatus::Review;
        row.reason = "already references test DB port 3307".into();
        return row;
    }

    row.status = WordPressSiteStatus::Candidate;
    row.reason = "verify database exists on test server before rollout edits".into();
    row
}

fn wp_setting(source: &str, name: &str) -> Option<String> {
    let pattern = format!(
        "(?im)^\\s*define\\s*\\(\\s*['\"]{name}['\"]\\s*,\\s*['\"]([^'\"]+)['\"]\\s*\\)\\s*;"
    );
    let re = Regex::new(&pattern).ok()?;
    re.captures(source).map(|c| c[1].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds `root/htdocs/site/wp-config.php` plus a directory symlink
    /// `root/htdocs/site/loop` pointing back at `root/htdocs` itself, so a
    /// scan that didn't guard against cycles would recurse forever. Returns
    /// `None` if this sandbox can't create directory symlinks (e.g. no
    /// Developer Mode / admin on this Windows host), so the test can skip
    /// itself on an environment limitation rather than fail on it.
    fn make_cyclic_htdocs(tag: &str) -> Option<PathBuf> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("xampp-migrate-wp-scan-test-{tag}-{nanos}"));
        let htdocs = root.join("htdocs");
        let site = htdocs.join("site");
        std::fs::create_dir_all(&site).unwrap();
        std::fs::write(
            site.join("wp-config.php"),
            "<?php\ndefine('DB_NAME', 'x');\ndefine('DB_USER', 'y');\ndefine('DB_HOST', 'z');\n",
        )
        .unwrap();

        let loop_link = site.join("loop");
        #[cfg(windows)]
        let created = std::os::windows::fs::symlink_dir(&htdocs, &loop_link).is_ok();
        #[cfg(not(windows))]
        let created = std::os::unix::fs::symlink(&htdocs, &loop_link).is_ok();

        if !created {
            let _ = std::fs::remove_dir_all(&root);
            return None;
        }
        Some(htdocs)
    }

    #[test]
    fn scan_terminates_on_a_directory_symlink_cycle() {
        let Some(htdocs) = make_cyclic_htdocs("cycle") else {
            eprintln!("skipping: this sandbox can't create directory symlinks");
            return;
        };
        let root = htdocs.parent().unwrap().to_path_buf();
        let work_root = root.join("work");

        let report = scan_wordpress_sites(&htdocs, &work_root, &[])
            .expect("scan should terminate and succeed despite the symlink cycle");
        assert_eq!(
            report.sites.len(),
            1,
            "expected exactly one real wp-config.php, got {:?}",
            report.sites
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
