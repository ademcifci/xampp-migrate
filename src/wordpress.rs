use chrono::Utc;
use serde::{Deserialize, Serialize};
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

    // Shared with discover::scan_wordpress_sites (audit/plan's lightweight
    // site count) so the two can no longer disagree about which installs
    // exist just because one of them only walked htdocs's immediate
    // children — see docs/AUDIT.md finding D.
    let (configs, scan_errors) = crate::discover::find_wp_config_paths(htdocs);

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

/// The live `define(...)` value: comments are masked and quotes/escapes are
/// read as PHP does (a plain regex here read a commented-out older define,
/// and mis-read values containing a quote).
fn wp_setting(source: &str, name: &str) -> Option<String> {
    crate::wp_config::wp_define(source, name)
        .map(|m| m.value)
        .filter(|v| !v.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Audit 2026-11-06: a commented-out older define was read first, so a
    /// site could be checked against the wrong database name.
    #[test]
    fn settings_come_from_the_live_define_not_a_comment() {
        let source = "<?php\n/*\ndefine('DB_NAME', 'old_db');\n*/\n// define('DB_USER', 'old_user');\n\
                      define('DB_NAME', 'shop');\ndefine('DB_USER', 'shop_user');\ndefine('DB_HOST', 'localhost:3306');\n";
        assert_eq!(wp_setting(source, "DB_NAME").as_deref(), Some("shop"));
        assert_eq!(wp_setting(source, "DB_USER").as_deref(), Some("shop_user"));
        assert_eq!(
            wp_setting(source, "DB_HOST").as_deref(),
            Some("localhost:3306")
        );
        assert_eq!(
            wp_setting("<?php\ndefine('DB_NAME', 'it\\'s');", "DB_NAME").as_deref(),
            Some("it's")
        );
        assert_eq!(wp_setting("<?php\ndefine('DB_NAME', '');", "DB_NAME"), None);
        assert_eq!(wp_setting("<?php", "DB_NAME"), None);
    }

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
        let root = std::env::temp_dir().join(format!("xampp-toolbox-wp-scan-test-{tag}-{nanos}"));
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
