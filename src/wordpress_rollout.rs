use chrono::Utc;
use rand::Rng;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::error::{MigrateError, Result};
use crate::manifest::WorkspaceLayout;
use crate::stage::staged_xampp_root;
use crate::test_db::mysql_query;
use crate::wp_config::{has_define, replace_define_value, sql_literal, wp_define};

const TEST_DB_HOST: &str = "127.0.0.1:3307";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RolloutSiteSpec {
    pub database: String,
    pub mysql_user: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RolloutCatalog {
    pub sites: BTreeMap<String, RolloutSiteSpec>,
}

/// Identifiers that flow into generated SQL (`sql_literal`/`mysql_account`)
/// or PHP (`replace_define_value`) are restricted to a safe charset. This
/// is a defense-in-depth check, not the only escaping: it protects a
/// hand-edited `wordpress-rollout-catalog.json` from introducing values
/// that would otherwise rely solely on string escaping being correct.
fn is_safe_identifier(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Top-level `htdocs` folder names (catalog keys, CLI/GUI site arguments).
pub fn validate_site_folder_name(site: &str) -> Result<()> {
    if is_safe_identifier(site) {
        Ok(())
    } else {
        Err(MigrateError::Other(
            "invalid site folder name (use letters, digits, underscore, or hyphen only)".into(),
        ))
    }
}

/// The rollout catalog; empty only when there is no file yet. A file that
/// can't be read or parsed, or names an entry with characters this tool won't
/// put into SQL or PHP, is an error: reading it as empty (or dropping the
/// entry) and saving would replace the operator's own catalog.
pub fn load_catalog(work_root: &Path) -> Result<RolloutCatalog> {
    let path = work_root.join("wordpress-rollout-catalog.json");
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(RolloutCatalog {
                sites: BTreeMap::new(),
            })
        }
        Err(e) => {
            return Err(MigrateError::GateBlocked(format!(
                "{} can't be read ({e}); it was left as it is",
                path.display()
            )))
        }
    };
    let catalog = serde_json::from_str::<RolloutCatalog>(&raw).map_err(|e| {
        MigrateError::GateBlocked(format!(
            "{} is damaged ({e}); fix it or move it aside, then try again. It was left as it is",
            path.display()
        ))
    })?;
    if let Some((folder, _)) = catalog.sites.iter().find(|(folder, spec)| {
        !(is_safe_identifier(folder)
            && is_safe_identifier(&spec.database)
            && is_safe_identifier(&spec.mysql_user))
    }) {
        return Err(MigrateError::GateBlocked(format!(
            "{}: the entry for {folder:?} uses characters other than letters, digits, '_' and '-'; fix it, then try again",
            path.display()
        )));
    }
    Ok(catalog)
}

pub fn save_catalog(work_root: &Path, catalog: &RolloutCatalog) -> Result<()> {
    std::fs::create_dir_all(work_root).map_err(|e| MigrateError::Other(e.to_string()))?;
    let path = work_root.join("wordpress-rollout-catalog.json");
    let json = serde_json::to_string_pretty(catalog)?;
    crate::safety_io::atomic_write(&path, json.as_bytes())
        .map_err(|e| MigrateError::Other(e.to_string()))?;
    Ok(())
}

fn sanitize_mysql_user_token(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn suggested_rollout_mysql_user(catalog: &RolloutCatalog, database: &str, folder: &str) -> String {
    let candidates = [
        format!("wp_{}", sanitize_mysql_user_token(database)),
        format!("wp_{}", sanitize_mysql_user_token(folder)),
    ];
    for candidate in candidates {
        if is_safe_identifier(&candidate)
            && !catalog
                .sites
                .values()
                .any(|spec| spec.mysql_user == candidate)
        {
            return candidate;
        }
    }
    let mut n = 2u32;
    let base = format!("wp_{}", sanitize_mysql_user_token(folder));
    loop {
        let candidate = format!("{base}_{n}");
        if is_safe_identifier(&candidate)
            && !catalog
                .sites
                .values()
                .any(|spec| spec.mysql_user == candidate)
        {
            return candidate;
        }
        n += 1;
    }
}

/// Adds catalog entries for WordPress folders found under `htdocs` that are not
/// already listed. Existing entries are never overwritten. Writes
/// `wordpress-rollout-catalog.json` when anything new is added.
pub fn sync_catalog_from_htdocs(work_root: &Path, htdocs: &Path) -> Result<()> {
    let (catalog, added) = catalog_with_htdocs(work_root, htdocs)?;
    if added {
        save_catalog(work_root, &catalog)?;
    }
    Ok(())
}

/// The catalog as [`sync_catalog_from_htdocs`] would save it, and whether
/// that adds anything. Reads only.
pub fn catalog_with_htdocs(work_root: &Path, htdocs: &Path) -> Result<(RolloutCatalog, bool)> {
    if !htdocs.is_dir() {
        return Ok((load_catalog(work_root)?, false));
    }
    let (configs, _) = crate::discover::find_wp_config_paths(htdocs);
    let mut best_config: BTreeMap<String, (usize, PathBuf)> = BTreeMap::new();
    for config in configs {
        let relative = config
            .strip_prefix(htdocs)
            .unwrap_or(&config)
            .to_string_lossy()
            .replace('\\', "/");
        let top = relative.split('/').next().unwrap_or("").to_string();
        if !is_safe_identifier(&top) {
            continue;
        }
        let depth = relative.split('/').count();
        let replace = best_config
            .get(&top)
            .map(|(existing_depth, _)| depth < *existing_depth)
            .unwrap_or(true);
        if replace {
            best_config.insert(top, (depth, config));
        }
    }

    let mut catalog = load_catalog(work_root)?;
    let mut added = false;
    for (folder, (_, config_path)) in best_config {
        if catalog.sites.contains_key(&folder) {
            continue;
        }
        let text = std::fs::read_to_string(&config_path).unwrap_or_default();
        let database = wp_define(&text, "DB_NAME")
            .map(|d| d.value)
            .filter(|db| is_safe_identifier(db));
        if database.is_none() {
            continue;
        }
        let database = database.unwrap();
        let mysql_user = suggested_rollout_mysql_user(&catalog, &database, &folder);
        catalog.sites.insert(
            folder,
            RolloutSiteSpec {
                database,
                mysql_user,
            },
        );
        added = true;
    }
    Ok((catalog, added))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ReadinessState {
    Ready,
    MissingDatabase,
    NoBaseTables,
    ExistingNamedAccountManualReview,
    AlreadyIsolatedManualReview,
    TargetUserAlreadyExists,
    NotInCatalog,
    ErrorRequiresReview,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReadinessRow {
    pub site: String,
    pub database: String,
    pub new_user: String,
    pub db_exists: bool,
    pub base_tables: u32,
    pub target_user_exists: bool,
    pub state: ReadinessState,
    /// Why the check couldn't run, for `ErrorRequiresReview`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub fn rollout_readiness(
    work_root: &Path,
    staged_version: &str,
    site_filter: Option<&str>,
    root_password: Option<&str>,
) -> Result<Vec<ReadinessRow>> {
    let catalog = load_catalog(work_root)?;
    // A new work folder's catalog is empty by design until `wordpress
    // init-catalog` is run and the result edited by hand. Sweeping an empty catalog with no --site filter used
    // to silently return zero rows — indistinguishable from "all sites
    // ready" at a glance — rather than telling the operator there's
    // nothing to check yet.
    if site_filter.is_none() && catalog.sites.is_empty() {
        return Err(MigrateError::Other(
            "rollout catalog is empty — run `wordpress init-catalog`, then add site(s) to \
             wordpress-rollout-catalog.json before checking readiness"
                .into(),
        ));
    }
    let names: Vec<String> = if let Some(s) = site_filter {
        validate_site_folder_name(s)?;
        vec![s.to_string()]
    } else {
        catalog.sites.keys().cloned().collect()
    };

    let mut rows = Vec::new();
    for site in names {
        let row = match readiness_one(work_root, staged_version, &catalog, &site, root_password) {
            Ok(r) => r,
            Err(e) => ReadinessRow {
                site,
                database: String::new(),
                new_user: String::new(),
                db_exists: false,
                base_tables: 0,
                target_user_exists: false,
                state: ReadinessState::ErrorRequiresReview,
                error: Some(e.to_string()),
            },
        };
        rows.push(row);
    }

    let stamp = Utc::now().format("%Y%m%d-%H%M%S");
    let dir = WorkspaceLayout::new(work_root.to_path_buf())
        .reports
        .join(format!("WordPressRollout-{stamp}"));
    std::fs::create_dir_all(&dir)?;
    std::fs::write(
        dir.join("readiness.json"),
        serde_json::to_string_pretty(&rows)?,
    )?;
    Ok(rows)
}

fn readiness_one(
    work_root: &Path,
    staged_version: &str,
    catalog: &RolloutCatalog,
    site: &str,
    root_password: Option<&str>,
) -> Result<ReadinessRow> {
    let spec = catalog.sites.get(site).ok_or_else(|| {
        MigrateError::Other(
            "site not in rollout catalog; run `wordpress init-catalog` and add it to \
                 wordpress-rollout-catalog.json"
                .into(),
        )
    })?;

    let config = staged_wp_config(work_root, staged_version, site)?;
    let text = std::fs::read_to_string(&config)?;
    let db = wp_define(&text, "DB_NAME").ok_or_else(|| MigrateError::Other("DB_NAME".into()))?;
    let user = wp_define(&text, "DB_USER").ok_or_else(|| MigrateError::Other("DB_USER".into()))?;
    let host = wp_define(&text, "DB_HOST").ok_or_else(|| MigrateError::Other("DB_HOST".into()))?;

    if db.value != spec.database {
        return Err(MigrateError::GateBlocked("database name mismatch".into()));
    }

    let db_lit = sql_literal(&db.value);
    let exists = mysql_query(
        work_root,
        staged_version,
        format!("SELECT COUNT(*) FROM information_schema.SCHEMATA WHERE SCHEMA_NAME={db_lit};"),
        root_password,
    )?
    .trim()
        == "1";

    let base_tables = if exists {
        mysql_query(
            work_root,
            staged_version,
            format!(
                "SELECT COUNT(*) FROM information_schema.TABLES WHERE TABLE_SCHEMA={db_lit} AND TABLE_TYPE='BASE TABLE';"
            ),
            root_password,
        )?
        .trim()
        .parse()
        .unwrap_or(0)
    } else {
        0
    };

    let user_lit = sql_literal(&spec.mysql_user);
    let target_user_exists = mysql_query(
        work_root,
        staged_version,
        format!("SELECT COUNT(*) FROM mysql.user WHERE User={user_lit} AND Host='127.0.0.1';"),
        root_password,
    )?
    .trim()
        == "1";

    let state = if !exists {
        ReadinessState::MissingDatabase
    } else if base_tables == 0 {
        ReadinessState::NoBaseTables
    } else if host.value == TEST_DB_HOST {
        ReadinessState::AlreadyIsolatedManualReview
    } else if target_user_exists {
        ReadinessState::TargetUserAlreadyExists
    } else if user.value != "root" {
        ReadinessState::ExistingNamedAccountManualReview
    } else {
        ReadinessState::Ready
    };

    Ok(ReadinessRow {
        site: site.to_string(),
        database: spec.database.clone(),
        new_user: spec.mysql_user.clone(),
        db_exists: exists,
        base_tables,
        target_user_exists,
        state,
        error: None,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigureDbReport {
    pub site: String,
    pub approved: bool,
    pub preview: bool,
    pub created_user: bool,
    pub config_updated: bool,
    pub authentication_passed: bool,
    pub report_dir: PathBuf,
}

pub fn configure_site_db(
    work_root: &Path,
    staged_version: &str,
    site: &str,
    approve: bool,
    root_password: Option<&str>,
) -> Result<ConfigureDbReport> {
    validate_site_folder_name(site)?;
    let catalog = load_catalog(work_root)?;
    let spec = catalog.sites.get(site).ok_or_else(|| {
        MigrateError::GateBlocked(
            "site not in rollout catalog; run `wordpress init-catalog` and add it to \
                 wordpress-rollout-catalog.json"
                .into(),
        )
    })?;

    let config = staged_wp_config(work_root, staged_version, site)?;
    let bytes = std::fs::read(&config)?;
    // Rewriting a lossily decoded file would replace the site's own bytes.
    let content = String::from_utf8(bytes.clone()).map_err(|_| {
        MigrateError::GateBlocked(format!(
            "{} isn't UTF-8; save it as UTF-8 (or configure this test site by hand)",
            config.display()
        ))
    })?;
    confined_path_defines(&content, &test_site_root(work_root, staged_version, site))?;

    let readiness = readiness_one(work_root, staged_version, &catalog, site, root_password)?;
    if readiness.state == ReadinessState::AlreadyIsolatedManualReview {
        let password = wp_define(&content, "DB_PASSWORD")
            .ok_or_else(|| MigrateError::GateBlocked("isolated site password missing".into()))?;
        if wp_define(&content, "DB_USER").is_some_and(|u| u.value == spec.mysql_user)
            && mysql_query_as_user(
                work_root,
                staged_version,
                &spec.mysql_user,
                &password.value,
                &spec.database,
                "SELECT 1;",
            )
            .is_ok()
        {
            return Ok(ConfigureDbReport {
                site: site.into(),
                approved: approve,
                preview: !approve,
                created_user: false,
                config_updated: false,
                authentication_passed: true,
                report_dir: work_root.join("reports"),
            });
        }
    }
    let ownership_path = work_root
        .join("isolated-mariadb")
        .join(format!("account-{site}.json"));
    let expected_owner =
        serde_json::json!({"site": site, "database": spec.database, "user": spec.mysql_user});
    let owned = std::fs::read(&ownership_path)
        .ok()
        .and_then(|raw| serde_json::from_slice::<serde_json::Value>(&raw).ok())
        .is_some_and(|v| v == expected_owner);
    if !matches!(
        readiness.state,
        ReadinessState::Ready | ReadinessState::ExistingNamedAccountManualReview
    ) && !(owned && readiness.state == ReadinessState::TargetUserAlreadyExists)
    {
        return Err(MigrateError::GateBlocked(format!(
            "rollout blocked: {:?}",
            readiness.state
        )));
    }

    let stamp = Utc::now().format("%Y%m%d-%H%M%S");
    let report_dir = WorkspaceLayout::new(work_root.to_path_buf())
        .reports
        .join(format!("ConfigureSiteDbUser-{stamp}"));
    std::fs::create_dir_all(&report_dir)?;

    let new_pw = generate_password();
    let new_user = &spec.mysql_user;
    let db = &spec.database;

    // The new wp-config.php is made and linted before any account exists,
    // so a value this can't rewrite (DB_PASSWORD from getenv(), say)
    // refuses with nothing created. The preview runs the same check.
    let mut new_content = content.clone();
    for (key, val) in [
        ("DB_HOST", TEST_DB_HOST),
        ("DB_USER", new_user.as_str()),
        ("DB_PASSWORD", new_pw.as_str()),
    ] {
        new_content = replace_define_value(&new_content, key, val).ok_or_else(|| {
            MigrateError::GateBlocked(format!(
                "wp-config.php sets {key} in a way this can't rewrite (it must be a plain quoted value); \
                 nothing was created or changed. Set it by hand, or make it a plain value and try again"
            ))
        })?;
    }
    let stage = staged_xampp_root(work_root, staged_version);
    php_lint(&stage, &new_content)?;

    if !approve {
        let report = ConfigureDbReport {
            site: site.to_string(),
            approved: false,
            preview: true,
            created_user: false,
            config_updated: false,
            authentication_passed: false,
            report_dir: report_dir.clone(),
        };
        std::fs::write(
            report_dir.join("result.json"),
            serde_json::to_string_pretty(&report)?,
        )?;
        return Ok(report);
    }

    let account = mysql_account(new_user);
    crate::safety_io::atomic_write(&ownership_path, &serde_json::to_vec(&expected_owner)?)?;
    let create_sql = format!(
        "CREATE USER IF NOT EXISTS {account} IDENTIFIED BY {pw}; ALTER USER {account} IDENTIFIED BY {pw};",
        account = account,
        pw = sql_literal(&new_pw)
    );
    mysql_query(work_root, staged_version, &create_sql, root_password)?;

    let grant_sql = format!(
        "GRANT SELECT, INSERT, UPDATE, DELETE, CREATE, DROP, ALTER, INDEX, CREATE TEMPORARY TABLES, LOCK TABLES ON `{db}`.* TO {account}; FLUSH PRIVILEGES;",
        db = db.replace('`', "``"),
        account = account
    );
    if let Err(e) = mysql_query(work_root, staged_version, &grant_sql, root_password) {
        let drop_sql = format!("DROP USER IF EXISTS {account};");
        let _ = mysql_query(work_root, staged_version, &drop_sql, root_password);
        return Err(e);
    }

    let auth_ok = mysql_query_as_user(
        work_root,
        staged_version,
        new_user,
        &new_pw,
        db,
        "SELECT 1;",
    )
    .is_ok();

    if !auth_ok {
        let report = ConfigureDbReport {
            site: site.to_string(),
            approved: true,
            preview: false,
            created_user: true,
            config_updated: false,
            authentication_passed: false,
            report_dir: report_dir.clone(),
        };
        std::fs::write(
            report_dir.join("result.json"),
            serde_json::to_string_pretty(&report)?,
        )?;
        return Err(MigrateError::GateBlocked(format!(
            "created MySQL user {new_user} but authentication check failed; wp-config.php left untouched (see {})",
            report_dir.display()
        )));
    }

    std::fs::write(report_dir.join("wp-config.php.before"), &bytes)?;
    if let Err(e) = crate::safety_io::atomic_write(&config, new_content.as_bytes()) {
        // Don't leave an account behind that no wp-config.php names.
        let drop_sql = format!("DROP USER IF EXISTS {account};");
        if mysql_query(work_root, staged_version, &drop_sql, root_password).is_ok() {
            let _ = std::fs::remove_file(&ownership_path);
        }
        return Err(MigrateError::Other(format!(
            "couldn't write {}: {e}; the test MySQL account was removed again and wp-config.php is unchanged",
            config.display()
        )));
    }

    let report = ConfigureDbReport {
        site: site.to_string(),
        approved: true,
        preview: false,
        created_user: true,
        config_updated: true,
        authentication_passed: auth_ok,
        report_dir: report_dir.clone(),
    };
    std::fs::write(
        report_dir.join("result.json"),
        serde_json::to_string_pretty(&report)?,
    )?;
    Ok(report)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrepareHttpReport {
    pub site: String,
    pub url: String,
    pub approved: bool,
    pub config_updated: bool,
    pub guard_created: bool,
    pub report_dir: PathBuf,
}

pub fn prepare_rollout_http(
    work_root: &Path,
    staged_version: &str,
    site: &str,
    approve: bool,
) -> Result<PrepareHttpReport> {
    validate_site_folder_name(site)?;
    let catalog = load_catalog(work_root)?;
    let spec = catalog.sites.get(site).ok_or_else(|| {
        MigrateError::GateBlocked(
            "site not in rollout catalog; run `wordpress init-catalog` and add it to \
                 wordpress-rollout-catalog.json"
                .into(),
        )
    })?;

    let site_dir = test_site_root(work_root, staged_version, site);
    let config = site_dir.join("wp-config.php");
    let content = std::fs::read_to_string(&config).map_err(|e| {
        MigrateError::GateBlocked(format!(
            "{} can't be read as UTF-8 text ({e})",
            config.display()
        ))
    })?;
    confined_path_defines(&content, &site_dir)?;
    confined_htaccess(work_root, staged_version, site, &site_dir)?;
    if content.contains("XAMPP_ROLLOUT_GUARD_BEGIN")
        && site_dir
            .join("wp-content/mu-plugins/xampp-isolated-http-guard.php")
            .is_file()
    {
        return Ok(PrepareHttpReport {
            site: site.into(),
            url: format!("http://127.0.0.1:8080/{site}"),
            approved: approve,
            config_updated: false,
            guard_created: true,
            report_dir: work_root.join("reports"),
        });
    }

    let db = wp_define(&content, "DB_NAME").map(|d| d.value);
    let user = wp_define(&content, "DB_USER").map(|d| d.value);
    let host = wp_define(&content, "DB_HOST").map(|d| d.value);

    if db.as_deref() != Some(&spec.database)
        || user.as_deref() != Some(&spec.mysql_user)
        || host.as_deref() != Some(TEST_DB_HOST)
    {
        return Err(MigrateError::GateBlocked(
            "configure dedicated DB account first".into(),
        ));
    }

    for key in [
        "WP_HOME",
        "WP_SITEURL",
        "DISABLE_WP_CRON",
        "WP_HTTP_BLOCK_EXTERNAL",
        "DISALLOW_FILE_EDIT",
    ] {
        if has_define(&content, key) {
            return Err(MigrateError::GateBlocked(format!(
                "existing {key} requires manual review"
            )));
        }
    }
    if content.contains("XAMPP_ROLLOUT_GUARD_BEGIN") {
        return Err(MigrateError::GateBlocked(
            "rollout guard already present".into(),
        ));
    }

    let url = format!("http://127.0.0.1:8080/{}", site);
    let stamp = Utc::now().format("%Y%m%d-%H%M%S");
    let report_dir = WorkspaceLayout::new(work_root.to_path_buf())
        .reports
        .join(format!("PrepareRolloutSite-{stamp}"));
    std::fs::create_dir_all(&report_dir)?;

    if !approve {
        let report = PrepareHttpReport {
            site: site.to_string(),
            url: url.clone(),
            approved: false,
            config_updated: false,
            guard_created: false,
            report_dir: report_dir.clone(),
        };
        std::fs::write(
            report_dir.join("result.json"),
            serde_json::to_string_pretty(&report)?,
        )?;
        return Ok(report);
    }

    let backup_dir = report_dir.join("private-backup");
    std::fs::create_dir_all(&backup_dir)?;
    std::fs::copy(&config, backup_dir.join("wp-config.php"))?;

    let block = format!(
        r"// XAMPP_ROLLOUT_GUARD_BEGIN - staged-only settings
define('WP_HOME', '{url}');
define('WP_SITEURL', '{url}');
define('DISABLE_WP_CRON', true);
define('WP_HTTP_BLOCK_EXTERNAL', true);
define('DISALLOW_FILE_EDIT', true);
// XAMPP_ROLLOUT_GUARD_END
"
    );

    let new_raw = match php_open_tag_end(&content) {
        Some(end) => format!("{}\r\n{block}{}", &content[..end], &content[end..]),
        None => {
            return Err(MigrateError::Other(
                "wp-config.php doesn't start with a <?php tag, so the test settings can't be added to it; \
                 review it by hand"
                    .into(),
            ))
        }
    };

    let stage = staged_xampp_root(work_root, staged_version);
    php_lint(&stage, &new_raw)?;

    let mu_dir = site_dir.join("wp-content").join("mu-plugins");
    std::fs::create_dir_all(&mu_dir)?;
    let mu_file = mu_dir.join("xampp-isolated-http-guard.php");
    const GUARD: &str = r"<?php
if (!defined('ABSPATH')) { exit; }
add_filter('pre_wp_mail', function ($pre) { return true; }, PHP_INT_MAX);
add_filter('pre_http_request', function ($pre) {
    return new WP_Error('xampp_staged_http_blocked', 'External WordPress HTTP API blocked in XAMPP test.');
}, PHP_INT_MAX);
";
    std::fs::write(&mu_file, GUARD)?;
    std::fs::write(&config, &new_raw)?;

    let report = PrepareHttpReport {
        site: site.to_string(),
        url,
        approved: true,
        config_updated: true,
        guard_created: true,
        report_dir: report_dir.clone(),
    };
    std::fs::write(
        report_dir.join("result.json"),
        serde_json::to_string_pretty(&report)?,
    )?;
    Ok(report)
}

/// The byte just past the opening `<?php` tag, allowing what PHP and
/// Windows editors allow before and in it: a UTF-8 BOM, leading
/// whitespace, and any letter case (`<?PHP`). PHP needs whitespace (or the
/// end) right after the tag. Everything before the returned offset is kept
/// as it was.
fn php_open_tag_end(content: &str) -> Option<usize> {
    let body = content.strip_prefix('\u{feff}').unwrap_or(content);
    let trimmed = body.trim_start();
    let start = content.len() - trimmed.len();
    let tag = trimmed.get(..5)?;
    if !tag.eq_ignore_ascii_case("<?php") {
        return None;
    }
    let end = start + 5;
    match content[end..].chars().next() {
        None => Some(end),
        Some(c) if c.is_whitespace() => Some(end),
        Some(_) => None,
    }
}

/// Constants that move where WordPress reads and writes files. In a test
/// copy, an absolute value still names production's folders.
const PATH_DEFINES: [&str; 7] = [
    "WP_CONTENT_DIR",
    "UPLOADS",
    "WP_TEMP_DIR",
    "WPCACHEHOME",
    "WP_PLUGIN_DIR",
    "WPMU_PLUGIN_DIR",
    "WP_LANG_DIR",
];

/// Every path constant must stay inside the test site: an absolute path
/// under `site_dir`, or (for `UPLOADS`, which WordPress reads relative to
/// the site) a relative path without `..`. A value this can't read exactly
/// (an expression) needs review by hand.
fn confined_path_defines(content: &str, site_dir: &Path) -> Result<()> {
    confined_abspath(content)?;
    confined_includes(content)?;
    for key in PATH_DEFINES {
        let expression = || {
            MigrateError::GateBlocked(format!(
                "wp-config.php sets {key} with an expression this can't check; the test site could write into \
                 production's files. Review it by hand"
            ))
        };
        // `const KEY = …` defines it too, and isn't read here.
        if crate::wp_config::const_declared(content, key) {
            return Err(expression());
        }
        // Every define, wherever it sits: a one-line
        // `if (!defined('KEY')) define('KEY', …);` counts as much as one at
        // the start of a line, and whichever runs first wins.
        for found in crate::wp_config::define_literals(content, key) {
            let Some(found) = found else {
                return Err(expression());
            };
            confined_path_value(key, found.trim(), site_dir)?;
        }
    }
    Ok(())
}

/// An absolute path strictly under `site_dir`, or (for `UPLOADS`, which
/// WordPress reads relative to the site) a relative path without `..`.
fn confined_path_value(key: &str, value: &str, site_dir: &Path) -> Result<()> {
    let rooted = value.starts_with(['/', '\\']) || value.as_bytes().get(1) == Some(&b':');
    let escapes = value.split(['/', '\\']).any(|part| part == "..");
    let inside = if rooted {
        !escapes
            && crate::services::path_is_strictly_under_root(Path::new(value), site_dir)
                .unwrap_or(false)
    } else {
        key == "UPLOADS" && !escapes && !value.is_empty()
    };
    if !inside {
        return Err(MigrateError::GateBlocked(format!(
            "wp-config.php sets {key} to {value:?}, outside the test site {}; the test site would use production's \
             files. Review it by hand",
            site_dir.display()
        )));
    }
    Ok(())
}

/// `ABSPATH` is where WordPress loads its core (`wp-settings.php`) from, and
/// the default content, plugin and mu-plugin folders follow it. It must
/// follow the copied wp-config.php — WordPress's own `__DIR__ . '/'` (or the
/// older `dirname(__FILE__) . '/'`, optionally with a subfolder) — or be left
/// to wp-load.php. A fixed path (typically the live site's folder) would
/// make the "isolated" test run the live site's code and plugins, and skip
/// the copy's mail/HTTP guard (AP-A01); anything else needs review by hand.
fn confined_abspath(content: &str) -> Result<()> {
    for value in crate::wp_config::define_value_sources(content, "ABSPATH") {
        if abspath_follows_the_config(&value) {
            continue;
        }
        let fixed = plain_literal(&value);
        return Err(MigrateError::GateBlocked(match fixed {
            Some(path) => format!(
                "wp-config.php sets ABSPATH to the fixed path {path:?}, so the test copy would run WordPress \
                 (and its plugins) from there — usually the live site — instead of from the copy. Change it to \
                 WordPress's default `__DIR__ . '/'`, or review this site by hand"
            ),
            None => format!(
                "wp-config.php sets ABSPATH with an expression this can't check ({value}); the test copy could run \
                 the live site's WordPress files. Review it by hand"
            ),
        }));
    }
    Ok(())
}

/// Files wp-config.php loads itself (`require`/`include`, `_once` or not)
/// run as part of the test copy, so like ABSPATH they must come from the
/// copy: WordPress's own `require_once ABSPATH . 'wp-settings.php';`, a path
/// under `__DIR__`/`dirname(__FILE__)`, or a plain relative name, none of
/// them climbing out with `..`. A fixed path (typically into the live site)
/// or an expression this can't check is refused before anything is written.
fn confined_includes(content: &str) -> Result<()> {
    for expr in crate::wp_config::include_expressions(content) {
        if include_stays_in_the_copy(&expr) {
            continue;
        }
        return Err(MigrateError::GateBlocked(match plain_literal(&expr) {
            Some(path) => format!(
                "wp-config.php loads the file {path:?} by a fixed path, so the test copy would run it from \
                 there — usually the live site — instead of from the copy. Change it to a path under \
                 `__DIR__ . '/…'`, or review this site by hand"
            ),
            None => format!(
                "wp-config.php loads a file with an expression this can't check ({expr}); the test copy could \
                 run the live site's files. Review it by hand"
            ),
        }));
    }
    Ok(())
}

fn include_stays_in_the_copy(expr: &str) -> bool {
    let climbs = |path: &str| path.split(['/', '\\']).any(|part| part == "..");
    if let Some(path) = plain_literal(expr) {
        // A relative name resolves against the copy (include_path's ".").
        let rooted = path.starts_with(['/', '\\']) || path.as_bytes().get(1) == Some(&b':');
        return !rooted && !path.is_empty() && !climbs(&path);
    }
    let compact: String = expr.chars().filter(|c| !c.is_whitespace()).collect();
    let lower = compact.to_ascii_lowercase();
    let (rest, needs_separator) = if let Some(rest) = lower.strip_prefix("abspath.") {
        // ABSPATH itself is confined by `confined_abspath` and ends in '/'.
        (rest, false)
    } else if let Some(rest) = lower.strip_prefix("__dir__.") {
        (rest, true)
    } else if let Some(rest) = lower.strip_prefix("dirname(__file__).") {
        (rest, true)
    } else {
        return false;
    };
    let Some(path) = plain_literal(&compact[compact.len() - rest.len()..]) else {
        return false;
    };
    !path.is_empty()
        && !climbs(&path)
        && (!needs_separator || path.starts_with(['/', '\\']))
        && !(path.as_bytes().get(1) == Some(&b':'))
}

/// `__DIR__ . '/'` or `dirname(__FILE__) . '/'` (any case/spacing, either
/// quote style, or `DIRECTORY_SEPARATOR`), optionally naming a subfolder
/// such as `'/wordpress/'` — never one that climbs out with `..`.
fn abspath_follows_the_config(value: &str) -> bool {
    let compact: String = value.chars().filter(|c| !c.is_whitespace()).collect();
    let lower = compact.to_ascii_lowercase();
    let rest = if let Some(rest) = lower.strip_prefix("__dir__.") {
        rest
    } else if let Some(rest) = lower.strip_prefix("dirname(__file__).") {
        rest
    } else {
        return false;
    };
    if rest == "directory_separator" {
        return true;
    }
    // Take the literal from the original text so case is kept.
    let Some(inner) = plain_literal(&compact[compact.len() - rest.len()..]) else {
        return false;
    };
    inner.starts_with(['/', '\\']) && !inner.split(['/', '\\']).any(|part| part == "..")
}

/// The text of `value` when it is one plain quoted string — no other quote
/// and no `$` interpolation inside — else `None`.
fn plain_literal(value: &str) -> Option<String> {
    let quote = value.chars().next().filter(|c| *c == '\'' || *c == '"')?;
    let inner = value[1..].strip_suffix(quote)?;
    (!inner.contains(['\'', '"', '$'])).then(|| inner.to_string())
}

fn staged_wp_config(work_root: &Path, staged_version: &str, site: &str) -> Result<PathBuf> {
    let path = test_site_root(work_root, staged_version, site).join("wp-config.php");
    if !path.is_file() {
        return Err(MigrateError::Other(format!("missing {}", path.display())));
    }
    Ok(path)
}

/// Refuses a test site whose `.htaccess` files would make the test stack
/// read, run or write outside it once published to the staged `htdocs`
/// (Wordfence's "Extended Protection" `php_value auto_prepend_file` names
/// production's `wordfence-waf.php`, which writes production's `wflogs`).
/// `site_dir` is the copy as it is now (the pending copy or the published
/// one); paths are judged where it is served from.
fn confined_htaccess(work: &Path, version: &str, site: &str, site_dir: &Path) -> Result<()> {
    let stage = staged_xampp_root(work, version);
    let published_at = stage.join("htdocs").join(site);
    let problems =
        crate::php_update::test_instance::htaccess_problems(site_dir, &published_at, &stage);
    if problems.is_empty() {
        return Ok(());
    }
    Err(MigrateError::GateBlocked(format!(
        "this site's .htaccess would make the test copy read, run or write outside itself: {}. \
         Each is the test copy's own file (production's is never edited): delete that line, or point \
         it at the same file inside the test copy, then try again. Wordfence's \"Extended \
         Protection\" adds an auto_prepend_file line like this; without it the test copy simply runs \
         without Wordfence's firewall",
        problems.join("; ")
    )))
}

fn test_site_root(work: &Path, version: &str, site: &str) -> PathBuf {
    let pending = work.join("test-sites-pending").join(site);
    if pending.join("wp-config.php").is_file() {
        pending
    } else {
        staged_xampp_root(work, version).join("htdocs").join(site)
    }
}

fn generate_password() -> String {
    const CHARSET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut rng = rand::thread_rng();
    (0..32)
        .map(|_| CHARSET[rng.gen_range(0..CHARSET.len())] as char)
        .collect()
}

fn php_lint(stage: &Path, source: &str) -> Result<()> {
    let php = stage.join("php").join("php.exe");
    let tmp = stage.join(format!(
        ".xampp-lint-{}.php",
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    std::fs::write(&tmp, source)?;
    let output = crate::platform::output_with_timeout(
        crate::platform::command(&php).args(["-l"]).arg(&tmp),
        crate::platform::SHORT_TIMEOUT,
    );
    std::fs::remove_file(&tmp).ok();
    let out = output.map_err(|e| MigrateError::ToolMissing(e.to_string()))?;
    if !out.status.success() {
        return Err(MigrateError::Other("php -l failed for wp-config".into()));
    }
    Ok(())
}

fn mysql_account(user: &str) -> String {
    format!(
        "'{}'@'127.0.0.1'",
        crate::wp_config::escape_sql_string(user)
    )
}

fn mysql_query_as_user(
    work_root: &Path,
    staged_version: &str,
    user: &str,
    password: &str,
    database: &str,
    sql: &str,
) -> Result<String> {
    let stage = staged_xampp_root(work_root, staged_version);
    let mysql = stage.join("mysql").join("bin").join("mysql.exe");
    let mut cmd = crate::platform::command(&mysql);
    cmd.env_remove("MYSQL_PWD");
    let defaults = crate::production_endpoints::MysqlClientDefaults::write(password)
        .map_err(|e| MigrateError::Other(e.to_string()))?;
    crate::production_endpoints::push_mysql_password_extra_file_first(&mut cmd, defaults.path());
    cmd.args([
        "--protocol=tcp",
        "--host=127.0.0.1",
        &format!("--port={}", crate::test_db::TEST_DB_PORT),
        &format!("--user={}", user),
        &format!("--database={}", database),
        "-N",
        "-B",
        "-e",
        sql,
    ]);
    let out = crate::platform::output_with_timeout(&mut cmd, crate::platform::PROBE_TIMEOUT)
        .map_err(|e| MigrateError::Other(e.to_string()))?;
    drop(defaults);
    if !out.status.success() {
        return Err(MigrateError::Other(
            String::from_utf8_lossy(&out.stderr).to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes an explicit, deterministically-empty catalog file to a fresh
    /// temp work-root — deliberately not relying on `RolloutCatalog::default()`
    /// being empty, since that falls back to this machine's real (gitignored,
    /// non-empty) local seed file when one exists.
    fn temp_work_root_with_empty_catalog(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let work_root = std::env::temp_dir().join(format!("xampp-toolbox-test-wp-{tag}-{nanos}"));
        std::fs::create_dir_all(&work_root).unwrap();
        std::fs::write(
            work_root.join("wordpress-rollout-catalog.json"),
            r#"{"sites":{}}"#,
        )
        .unwrap();
        work_root
    }

    #[test]
    fn rollout_readiness_errors_clearly_on_empty_catalog_with_no_site_filter() {
        let work_root = temp_work_root_with_empty_catalog("sweep");
        let err = rollout_readiness(&work_root, "8.2.12", None, None)
            .expect_err("empty catalog with no --site should error, not silently return zero rows");
        let msg = err.to_string();
        assert!(msg.contains("init-catalog"), "{msg}");
        let _ = std::fs::remove_dir_all(&work_root);
    }

    #[test]
    fn rollout_readiness_with_explicit_site_filter_does_not_hit_the_empty_catalog_guard() {
        // An explicit --site should still be attempted (and fail per-row
        // with ErrorRequiresReview from readiness_one, not the catalog-wide
        // "nothing to check" error) even against an empty catalog, since
        // the operator named a specific site they expect to find.
        let work_root = temp_work_root_with_empty_catalog("explicit-site");
        let rows = rollout_readiness(&work_root, "8.2.12", Some("not-cataloged"), None).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].state, ReadinessState::ErrorRequiresReview);
        let _ = std::fs::remove_dir_all(&work_root);
    }

    #[test]
    fn sync_catalog_from_htdocs_drafts_missing_sites_without_overwriting() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("xampp-toolbox-catalog-sync-{nanos}"));
        let htdocs = root.join("htdocs");
        let work = root.join("work");
        std::fs::create_dir_all(htdocs.join("shop")).unwrap();
        std::fs::write(
            htdocs.join("shop/wp-config.php"),
            "<?php\ndefine('DB_NAME', 'shop_db');\ndefine('DB_USER', 'root');\ndefine('DB_HOST', '127.0.0.1');\n",
        )
        .unwrap();
        save_catalog(
            &work,
            &RolloutCatalog {
                sites: BTreeMap::from([(
                    "kept".into(),
                    RolloutSiteSpec {
                        database: "legacy".into(),
                        mysql_user: "wp_legacy".into(),
                    },
                )]),
            },
        )
        .unwrap();
        sync_catalog_from_htdocs(&work, &htdocs).unwrap();
        let catalog = load_catalog(&work).unwrap();
        assert_eq!(catalog.sites["kept"].database, "legacy");
        assert_eq!(catalog.sites["shop"].database, "shop_db");
        assert_eq!(catalog.sites["shop"].mysql_user, "wp_shop_db");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn previewing_the_catalog_writes_nothing() {
        let work = std::env::temp_dir().join(format!(
            "xampp-catalog-preview-{:016x}",
            rand::random::<u64>()
        ));
        let htdocs = work.join("htdocs");
        std::fs::create_dir_all(htdocs.join("shop")).unwrap();
        std::fs::write(
            htdocs.join("shop/wp-config.php"),
            "<?php\ndefine('DB_NAME', 'shop_db');\n",
        )
        .unwrap();
        let (catalog, added) = catalog_with_htdocs(&work, &htdocs).unwrap();
        assert!(added && catalog.sites.contains_key("shop"));
        assert!(
            !work.join("wordpress-rollout-catalog.json").exists(),
            "a preview never writes"
        );
        sync_catalog_from_htdocs(&work, &htdocs).unwrap();
        assert!(load_catalog(&work).unwrap().sites.contains_key("shop"));
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn a_damaged_catalog_is_refused_and_never_replaced() {
        let work = std::env::temp_dir().join(format!(
            "xampp-catalog-damaged-{:016x}",
            rand::random::<u64>()
        ));
        let htdocs = work.join("htdocs");
        std::fs::create_dir_all(htdocs.join("shop")).unwrap();
        std::fs::write(
            htdocs.join("shop/wp-config.php"),
            "<?php\ndefine('DB_NAME', 'shop_db');\n",
        )
        .unwrap();
        assert!(load_catalog(&work).unwrap().sites.is_empty(), "no file yet");
        let path = work.join("wordpress-rollout-catalog.json");
        for damaged in [
            &b"{\"sites\": {\"kept\": {\"database\": \"legacy\""[..],
            br#"{"sites":{"bad name":{"database":"x","mysql_user":"y"}}}"#,
        ] {
            std::fs::write(&path, damaged).unwrap();
            assert!(load_catalog(&work).is_err());
            assert!(sync_catalog_from_htdocs(&work, &htdocs).is_err());
            assert_eq!(
                std::fs::read(&path).unwrap(),
                damaged,
                "left exactly as it was"
            );
        }
        std::fs::remove_dir_all(work).unwrap();
    }

    /// AP-A01: ABSPATH must follow the copied wp-config.php.
    #[test]
    fn abspath_must_follow_the_copied_config() {
        let site = Path::new(r"C:\work\staged\xampp-9.9.9\xampp\htdocs\shop");
        // No ABSPATH at all: wp-load.php derives it from the copy.
        confined_path_defines("<?php\nrequire_once ABSPATH . 'wp-settings.php';\n", site).unwrap();
        for standard in [
            // WordPress's current wp-config-sample.php.
            "if ( ! defined( 'ABSPATH' ) ) {\n\tdefine( 'ABSPATH', __DIR__ . '/' );\n}",
            // Older WordPress.
            "if ( !defined('ABSPATH') )\n\tdefine('ABSPATH', dirname(__FILE__) . '/');",
            "define(\"ABSPATH\", __DIR__ . \"/\");",
            "define('ABSPATH', dirname( __FILE__ ) . DIRECTORY_SEPARATOR);",
            "define('ABSPATH', __DIR__ . '/wordpress/');",
            "define('ABSPATH', __DIR__ . '/'); // a comment",
        ] {
            let config = format!("<?php\n{standard}\nrequire_once ABSPATH . 'wp-settings.php';\n");
            confined_path_defines(&config, site).unwrap_or_else(|e| panic!("{standard}: {e}"));
        }

        let fixed = "<?php\ndefine('ABSPATH', 'C:/sites/htdocs/shop/');\nrequire_once ABSPATH . 'wp-settings.php';\n";
        let err = confined_path_defines(fixed, site).unwrap_err().to_string();
        assert!(
            err.contains("fixed path") && err.contains("C:/sites/htdocs/shop/"),
            "{err}"
        );
        for refused in [
            // On one line after the `defined()` check, not at a line start.
            "if (!defined('ABSPATH')) define('ABSPATH', 'C:\\\\sites\\\\htdocs\\\\shop\\\\');",
            // A second, later definition after a standard one.
            "define('ABSPATH', __DIR__ . '/');\ndefine('ABSPATH', '/srv/shop/');",
            "define('ABSPATH', __DIR__ . '/../live/');",
            "define('ABSPATH', getenv('WP_ROOT'));",
            "define('ABSPATH', $root . '/');",
            "define('ABSPATH', __DIR__ . '/' . $sub);",
            "define('ABSPATH', 'wordpress/');",
        ] {
            let config = format!("<?php\n{refused}\nrequire_once ABSPATH . 'wp-settings.php';\n");
            let err = confined_path_defines(&config, site)
                .expect_err(refused)
                .to_string();
            assert!(err.contains("ABSPATH"), "{refused}: {err}");
        }
        // A commented-out fixed define doesn't count.
        confined_path_defines(
            "<?php\n// define('ABSPATH', 'C:/sites/htdocs/shop/');\n/* define('ABSPATH', '/x/'); */\ndefine('ABSPATH', __DIR__ . '/');\n",
            site,
        )
        .unwrap();
    }

    /// AP-A01 follow-up: files wp-config.php loads must come from the copy.
    #[test]
    fn included_files_must_come_from_the_copy() {
        let site = Path::new(r"C:\work\staged\xampp-9.9.9\xampp\htdocs\shop");
        let config = |body: &str| format!("<?php\ndefine('DB_NAME', 'shop');\n{body}\n");
        for accepted in [
            "require_once ABSPATH . 'wp-settings.php';",
            "require_once( ABSPATH . 'wp-settings.php' );",
            "require_once(ABSPATH.\"wp-settings.php\");",
            "if ( file_exists( __DIR__ . '/wp-config-local.php' ) ) { include __DIR__ . '/wp-config-local.php'; }",
            "include_once dirname( __FILE__ ) . '/salts.php';",
            "require 'wp-salts.php';",
            "REQUIRE_ONCE __DIR__ . '/lib/settings.php';",
            // Words that merely contain or quote a keyword.
            "define('WP_CACHE_KEY_SALT', 'include require');\n$required = 1;\n$x->include('a');",
            // Commented-out includes don't count.
            "// require_once 'C:/sites/htdocs/shop/wp-settings.php';\n# include '/srv/x.php';\n/* require '/srv/y.php'; */",
        ] {
            confined_path_defines(&config(accepted), site)
                .unwrap_or_else(|e| panic!("{accepted}: {e}"));
        }

        let fixed = config("require_once 'C:/sites/htdocs/shop/wp-settings.php';");
        let err = confined_path_defines(&fixed, site).unwrap_err().to_string();
        assert!(
            err.contains("fixed path") && err.contains("C:/sites/htdocs/shop/wp-settings.php"),
            "{err}"
        );
        for refused in [
            "require_once('/srv/shop/wp-settings.php');",
            "include \"C:\\\\sites\\\\shared\\\\config.php\";",
            "include_once __DIR__ . '/../live/wp-config-shared.php';",
            "require ABSPATH . '../shared.php';",
            "require __DIR__ . 'x.php';",
            "require_once getenv('SHARED_CONFIG');",
            "require_once $path;",
            "include 'D:/shared/salts.php' ?>",
            "require '../shared/salts.php';",
        ] {
            let err = confined_path_defines(&config(refused), site)
                .expect_err(refused)
                .to_string();
            assert!(err.contains("wp-config.php loads"), "{refused}: {err}");
        }
    }

    /// AP-A01: the rehearsal's guard step refuses a copy whose ABSPATH is a
    /// fixed path, before it writes the guard or touches wp-config.php.
    #[test]
    fn a_fixed_abspath_stops_the_test_site_guard_before_any_write() {
        let work = temp_work_root_with_empty_catalog("abspath");
        std::fs::write(
            work.join("wordpress-rollout-catalog.json"),
            r#"{"sites":{"shop":{"database":"shopdb","mysql_user":"wp_shop"}}}"#,
        )
        .unwrap();
        let site_dir = work.join("test-sites-pending").join("shop");
        std::fs::create_dir_all(&site_dir).unwrap();
        let live_folder = work.join("live-htdocs").join("shop");
        let config = format!(
            "<?php\ndefine('DB_NAME', 'shopdb');\ndefine('DB_USER', 'wp_shop');\ndefine('DB_HOST', '{TEST_DB_HOST}');\n\
             define('ABSPATH', '{}/');\nrequire_once ABSPATH . 'wp-settings.php';\n",
            live_folder.to_string_lossy().replace('\\', "/")
        );
        std::fs::write(site_dir.join("wp-config.php"), &config).unwrap();

        let err = prepare_rollout_http(&work, "9.9.9", "shop", true)
            .unwrap_err()
            .to_string();
        assert!(err.contains("ABSPATH"), "{err}");
        assert_eq!(
            std::fs::read_to_string(site_dir.join("wp-config.php")).unwrap(),
            config
        );
        assert!(
            !site_dir.join("wp-content").exists(),
            "no guard may be written"
        );
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn path_constants_must_stay_inside_the_test_site() {
        let site = Path::new(r"D:\work\staged\xampp-9.9.9\xampp\htdocs\shop");
        let define = |key: &str, value: &str| format!("<?php\ndefine('{key}', '{value}');\n");
        confined_path_defines("<?php\ndefine('DB_NAME', 'shop');\n", site).unwrap();
        confined_path_defines(
            &define(
                "WP_CONTENT_DIR",
                r"D:\work\staged\xampp-9.9.9\xampp\htdocs\shop\wp-content",
            ),
            site,
        )
        .unwrap();
        confined_path_defines(
            &define(
                "WP_CONTENT_DIR",
                "D:/work/staged/xampp-9.9.9/xampp/htdocs/shop/content",
            ),
            site,
        )
        .unwrap();
        confined_path_defines(&define("UPLOADS", "wp-content/media"), site).unwrap();
        for (key, value) in [
            ("WP_CONTENT_DIR", r"D:\xampp\htdocs\shop\wp-content"),
            ("UPLOADS", "../../../xampp/htdocs/shop/uploads"),
            ("WP_TEMP_DIR", r"D:\xampp\tmp"),
            (
                "WPCACHEHOME",
                "/xampp/htdocs/shop/wp-content/plugins/wp-super-cache/",
            ),
            ("WP_PLUGIN_DIR", "wp-content/plugins"),
            (
                "WP_CONTENT_DIR",
                r"D:\work\staged\xampp-9.9.9\xampp\htdocs\shop\..\..\..\..\..\..\xampp",
            ),
        ] {
            assert!(
                confined_path_defines(&define(key, value), site).is_err(),
                "{key} = {value}"
            );
        }
        let expression = "<?php\ndefine('WP_CONTENT_DIR', dirname(__FILE__) . '/content');\n";
        assert!(confined_path_defines(expression, site)
            .unwrap_err()
            .to_string()
            .contains("expression"));
        // A commented-out define doesn't count.
        confined_path_defines("<?php\n// define('WP_TEMP_DIR', 'D:/xampp/tmp');\n", site).unwrap();
    }

    /// A path constant defined anywhere on a line (not only at its start),
    /// or with `const`, is checked: each of these would point the test site
    /// at production's files.
    #[test]
    fn path_constants_defined_mid_line_or_with_const_are_checked() {
        let site = Path::new(r"D:\work\staged\xampp-9.9.9\xampp\htdocs\shop");
        for refused in [
            "<?php\nif (!defined('WP_CONTENT_DIR')) define('WP_CONTENT_DIR', 'D:/xampp/htdocs/shop/wp-content');\n",
            "<?php\ndefined('WP_PLUGIN_DIR') || define('WP_PLUGIN_DIR', 'D:/xampp/htdocs/shop/wp-content/plugins');\n",
            "<?php define('WPMU_PLUGIN_DIR', 'D:/xampp/htdocs/shop/wp-content/mu-plugins');\n",
            // A safe one first doesn't excuse a later one.
            "<?php\ndefine('WP_CONTENT_DIR', 'D:/work/staged/xampp-9.9.9/xampp/htdocs/shop/c');\n\
             if (true) define('WP_CONTENT_DIR', 'D:/xampp/htdocs/shop/wp-content');\n",
            "<?php\nconst WP_CONTENT_DIR = 'D:/xampp/htdocs/shop/wp-content';\n",
            "<?php\nif (!defined('UPLOADS')) define('UPLOADS', getenv('UPLOADS'));\n",
        ] {
            assert!(confined_path_defines(refused, site).is_err(), "{refused}");
        }
        confined_path_defines(
            "<?php\nif (!defined('WP_CONTENT_DIR')) define('WP_CONTENT_DIR', 'D:/work/staged/xampp-9.9.9/xampp/htdocs/shop/c');\n",
            site,
        )
        .unwrap();
    }

    /// A define inside a `/* … */` block is commented out: neither checked
    /// nor reported as an expression this can't read.
    #[test]
    fn a_define_inside_a_block_comment_is_ignored() {
        let site = Path::new(r"D:\work\staged\xampp-9.9.9\xampp\htdocs\shop");
        let config = "<?php\n/*\n  Old settings:\n  define('WP_CONTENT_DIR', 'D:/xampp/htdocs/shop/wp-content');\n*/\n";
        confined_path_defines(config, site).unwrap();
        assert!(!crate::wp_config::has_define(config, "WP_CONTENT_DIR"));
        assert!(crate::wp_config::has_define(
            "<?php\nif (!defined('WP_HOME')) define('WP_HOME', 'http://x');\n",
            "WP_HOME"
        ));
    }

    #[test]
    fn the_opening_tag_may_have_a_bom_whitespace_or_capitals() {
        assert_eq!(php_open_tag_end("<?php\r\ndefine('A', 1);"), Some(5));
        assert_eq!(php_open_tag_end("\u{feff}<?php\ndefine('A', 1);"), Some(8));
        assert_eq!(php_open_tag_end("<?PHP\n"), Some(5));
        assert_eq!(php_open_tag_end("\r\n  <?php\n"), Some(9));
        assert_eq!(php_open_tag_end("<?php"), Some(5));
        assert_eq!(php_open_tag_end("<?phpx"), None);
        assert_eq!(php_open_tag_end("<html><?php\n"), None);
        assert_eq!(php_open_tag_end(""), None);
    }

    #[test]
    fn validate_site_folder_name_rejects_path_segments() {
        assert!(validate_site_folder_name("mysite").is_ok());
        assert!(validate_site_folder_name("not-cataloged").is_ok());
        assert!(validate_site_folder_name("..").is_err());
        assert!(validate_site_folder_name("../x").is_err());
        assert!(validate_site_folder_name("").is_err());
    }
}
