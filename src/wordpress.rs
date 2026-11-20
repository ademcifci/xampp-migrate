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
    // children — see docs/archive/AUDIT.md finding D.
    let (configs, scan_errors) = crate::discover::find_wp_config_paths(htdocs);

    let mut sites = Vec::new();
    for config in configs {
        let relative = config
            .strip_prefix(htdocs)
            .unwrap_or(&config)
            .to_string_lossy()
            .replace('\\', "/");
        let placement = site_placement(&relative);
        let top = match placement {
            SitePlacement::HtdocsRoot => ".".to_string(),
            _ => relative.split('/').next().unwrap_or("").to_string(),
        };

        let row = inspect_config(&config, &top, &relative, placement, blocked_databases);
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

/// Where a `wp-config.php` sits relative to htdocs, judged by the depth of
/// its *site folder* (the config's parent), not of the config file itself —
/// `shop/wp-config.php` is an ordinary top-level site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SitePlacement {
    /// `htdocs/wp-config.php`: WordPress installed directly in htdocs.
    HtdocsRoot,
    /// `htdocs/<site>/wp-config.php`.
    TopLevel,
    /// `htdocs/<a>/<b>/.../wp-config.php`.
    Nested,
}

fn site_placement(config_relative: &str) -> SitePlacement {
    let folder_depth = config_relative
        .split('/')
        .filter(|part| !part.is_empty())
        .count()
        .saturating_sub(1);
    match folder_depth {
        0 => SitePlacement::HtdocsRoot,
        1 => SitePlacement::TopLevel,
        _ => SitePlacement::Nested,
    }
}

fn inspect_config(
    path: &Path,
    top: &str,
    relative: &str,
    placement: SitePlacement,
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

    if blocked_databases
        .iter()
        .any(|b| b.eq_ignore_ascii_case(row.database.as_ref().unwrap()))
    {
        row.status = WordPressSiteStatus::Blocked;
        row.reason = "database is on block/exclude list".into();
        return row;
    }

    match placement {
        SitePlacement::Nested => {
            row.status = WordPressSiteStatus::Nested;
            row.reason = "nested WordPress path; manual URL/script review".into();
            return row;
        }
        SitePlacement::HtdocsRoot => {
            row.reason =
                "WordPress installed directly in htdocs (no site folder); manual review".into();
            return row;
        }
        SitePlacement::TopLevel => {}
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

    fn write_config(dir: &Path, db: &str, host: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(
            dir.join("wp-config.php"),
            format!(
                "<?php\ndefine('DB_NAME', '{db}');\ndefine('DB_USER', 'u');\ndefine('DB_HOST', '{host}');\n"
            ),
        )
        .unwrap();
    }

    /// PREP7-4: depth is measured from the site folder, so an ordinary
    /// `htdocs/shop/wp-config.php` is a Candidate (not Nested) and the
    /// exclude list / test-port checks actually run for it.
    #[test]
    fn scan_reports_top_level_nested_root_and_excluded_sites_correctly() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("xampp-migrate-wp-scan-status-{nanos}"));
        let htdocs = root.join("htdocs");
        write_config(&htdocs.join("shop"), "shopdb", "localhost");
        write_config(&htdocs.join("blog"), "secretdb", "localhost");
        write_config(&htdocs.join("oldtest"), "olddb", "127.0.0.1:3307");
        write_config(&htdocs.join("clients").join("acme"), "acmedb", "localhost");
        write_config(&htdocs, "rootdb", "localhost");

        let report =
            scan_wordpress_sites(&htdocs, &root.join("work"), &["SECRETDB".to_string()]).unwrap();
        let row = |cfg: &str| {
            report
                .sites
                .iter()
                .find(|s| s.config_relative == cfg)
                .unwrap_or_else(|| panic!("{cfg} missing from {:?}", report.sites))
                .clone()
        };

        let shop = row("shop/wp-config.php");
        assert!(
            matches!(shop.status, WordPressSiteStatus::Candidate),
            "{shop:?}"
        );
        assert_eq!(shop.site_folder, "shop");

        let blog = row("blog/wp-config.php");
        assert!(
            matches!(blog.status, WordPressSiteStatus::Blocked),
            "{blog:?}"
        );

        let old = row("oldtest/wp-config.php");
        assert!(matches!(old.status, WordPressSiteStatus::Review), "{old:?}");
        assert!(old.reason.contains("3307"), "{old:?}");

        let acme = row("clients/acme/wp-config.php");
        assert!(
            matches!(acme.status, WordPressSiteStatus::Nested),
            "{acme:?}"
        );
        assert_eq!(acme.site_folder, "clients");

        let at_root = row("wp-config.php");
        assert!(
            matches!(at_root.status, WordPressSiteStatus::Review),
            "{at_root:?}"
        );
        assert!(at_root.reason.contains("directly in htdocs"), "{at_root:?}");
        assert_eq!(at_root.site_folder, ".");

        let _ = std::fs::remove_dir_all(&root);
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
