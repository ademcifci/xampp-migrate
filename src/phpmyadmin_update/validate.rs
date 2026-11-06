//! Combined, file-bound evidence. A loose page/storage report can never make
//! an installation switch-ready. Recheck source, pin and runtime on every use.
use super::{artifact, config::Config, inventory, prepare, storage, web_check};
use crate::{MigrateError, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

pub struct ValidateOptions<'a> {
    pub xampp_root: Option<&'a Path>,
    pub work_root: &'a Path,
    pub version: &'a str,
    pub password: Option<&'a str>,
    pub port: u16,
    pub allow_skipped_login: bool,
    pub acknowledge_schema_change: bool,
}
#[derive(Serialize, Deserialize, Clone)]
pub struct Validation {
    pub schema_version: u32,
    pub xampp_root: PathBuf,
    pub target_version: String,
    pub preparation_sha256: String,
    pub review_sha256: String,
    pub runtime: BTreeMap<PathBuf, String>,
    pub checked_at: chrono::DateTime<chrono::Utc>,
    pub ready_to_switch: bool,
    pub login_checked: bool,
    pub login_skipped: bool,
    pub storage_checked: bool,
    pub configuration_checked: bool,
    pub schema_change_acknowledged: bool,
    pub warnings: Vec<String>,
}
fn blocked(s: &str) -> MigrateError {
    MigrateError::GateBlocked(s.into())
}

#[derive(Serialize)]
pub struct SchemaReview {
    pub schema_review_required: bool,
    pub from_version: String,
    pub target_version: String,
    pub source_sql: String,
    pub target_sql: String,
}

fn schema_review_files(source: &Path, target: &Path, from: &str, to: &str) -> Result<SchemaReview> {
    fn read(path: &Path) -> Result<String> {
        use std::io::Read;
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take(256 * 1024 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > 256 * 1024 {
            return Err(blocked("release storage SQL exceeds the review size limit"));
        }
        String::from_utf8(bytes).map_err(|_| blocked("release storage SQL is not valid UTF-8"))
    }
    let source_sql = read(&source.join("sql/create_tables.sql"))?;
    let target_sql = read(&target.join("sql/create_tables.sql"))?;
    Ok(SchemaReview {
        schema_review_required: source_sql.as_bytes() != target_sql.as_bytes(),
        from_version: from.into(),
        target_version: to.into(),
        source_sql,
        target_sql,
    })
}

/// Verified public release SQL only. No database queries or schema mutations.
pub fn schema_review(root: &Path, work: &Path, version: &str) -> Result<SchemaReview> {
    crate::safety_io::separate(root, work)?;
    let _root = crate::safety_io::operation_lock(root)?;
    let _work = crate::safety_io::operation_lock(work)?;
    crate::component_swap::ensure_no_other_update(
        work,
        crate::component_swap::Component::PhpMyAdmin,
    )?;
    let (marker, _) = prepare::verified_preparation(root, work, version)?;
    if !marker.validation_eligible {
        return Err(blocked(
            "resolve preparation blockers before reviewing validation requirements",
        ));
    }
    let raw = artifact::download_with_mode(work, version, true)?;
    let baseline = artifact::baseline(work, &marker.from_version, true)?;
    let review = schema_review_files(
        &baseline.extracted_dir,
        &raw.extracted_dir,
        &marker.from_version,
        version,
    )?;
    marker.verify_files_and_source()?;
    Ok(review)
}
pub(crate) fn evidence_path(work: &Path, version: &str) -> Result<PathBuf> {
    artifact::archive_name(version)?;
    artifact::work_path(
        work,
        &format!("phpmyadmin-prepared/phpMyAdmin-{version}.validated.json"),
    )
}
fn marker_hash(work: &Path, version: &str) -> Result<String> {
    crate::hash::sha256_file(&artifact::work_path(
        work,
        &format!("phpmyadmin-prepared/phpMyAdmin-{version}.prepared.json"),
    )?)
    .map_err(Into::into)
}

pub fn validate(options: ValidateOptions<'_>) -> Result<Validation> {
    let root = crate::php_update::inventory::resolve_xampp_root(options.xampp_root)?;
    crate::safety_io::separate(&root, options.work_root)?;
    let _root = crate::safety_io::operation_lock(&root)?;
    let _work = crate::work_root_guard::assert_independent_work_root_access(
        options.work_root,
        "validate phpMyAdmin",
    )?;
    crate::component_swap::ensure_no_other_update(
        options.work_root,
        crate::component_swap::Component::PhpMyAdmin,
    )?;
    if super::switch::journal_path(options.work_root).exists() {
        return Err(blocked(
            "finalize or recover the existing phpMyAdmin update before validating another",
        ));
    }
    let path = evidence_path(options.work_root, options.version)?;
    if path.exists() {
        std::fs::remove_file(&path)?;
    }
    let (marker, pin) = prepare::verified_preparation(&root, options.work_root, options.version)?;
    if !marker.validation_eligible {
        return Err(blocked("preparation has unresolved blockers or predates combined validation; prepare again and resolve its findings"));
    }
    let review_path = prepare::review_path(options.work_root, options.version)?;
    let review: prepare::PrepareReport =
        serde_json::from_slice(&std::fs::read(&review_path).map_err(|_| {
            blocked("the saved preparation review is missing; prepare again before validating")
        })?)?;
    if review.target_version != options.version
        || review.from_version != marker.from_version
        || crate::safety_io::normalized(&review.prepared_dir)?
            != crate::safety_io::normalized(&marker.prepared_dir)?
    {
        return Err(blocked(
            "the preparation review belongs to another copy; prepare again",
        ));
    }
    let check = inventory::inspect(&root, Some(&marker.website_php))?;
    if !check.configuration_supported {
        return Err(blocked("the current phpMyAdmin alias or configuration is no longer supported; check and prepare again"));
    }
    let config = Config::parse(&std::fs::read_to_string(
        marker.prepared_dir.join("config.inc.php"),
    )?)
    .map_err(|e| blocked(&e.to_string()))?;
    storage::local_connection(&root, &config)?;
    review_runtime_config(&config, &root, &marker.prepared_dir)?;
    let ini = std::fs::read_to_string(root.join("php/php.ini"))?;
    let setting = |key: &str| {
        ini.lines()
            .filter(|l| !l.trim_start().starts_with(';'))
            .filter_map(|l| l.split_once('='))
            .rfind(|(k, _)| k.trim().eq_ignore_ascii_case(key))
            .map(|(_, v)| {
                v.split(';')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .trim_matches('"')
                    .to_ascii_lowercase()
            })
    };
    let opcache_loaded = crate::php_update::prepare::enabled_extensions(&ini)
        .iter()
        .any(|e| e.to_lowercase().contains("opcache"));
    if let Some(problem) = opcache_problem(
        opcache_loaded,
        setting("opcache.enable").as_deref(),
        setting("opcache.validate_timestamps").as_deref(),
        setting("opcache.revalidate_freq").as_deref(),
    ) {
        return Err(blocked(&problem));
    }
    let raw = artifact::download_with_mode(options.work_root, options.version, true)?;
    let baseline = artifact::baseline(options.work_root, &marker.from_version, true)?;
    let schema_changed = schema_review_files(
        &baseline.extracted_dir,
        &raw.extracted_dir,
        &marker.from_version,
        options.version,
    )?
    .schema_review_required;
    if schema_changed && !options.acknowledge_schema_change {
        return Err(blocked("storage SQL changed between releases. Review the supplied SQL and existing schema, then explicitly acknowledge that review; ALTER is never automatic"));
    }
    let runtime = runtime_fingerprint(&root)?;
    crate::jobs::report_progress("Validating configuration-storage access");
    let storage = storage::check(storage::StorageOptions {
        xampp_root: Some(&root),
        work_root: options.work_root,
        version: options.version,
        root_password: options.password,
    })?;
    if !storage.storage_passed {
        return Err(blocked("configuration-storage validation needs attention; review the storage check report before switching"));
    }
    crate::jobs::report_progress(
        "Validating the prepared configuration and cookie login on temporary Apache",
    );
    let web = web_check::check_prepared(
        web_check::WebCheckOptions {
            xampp_root: Some(&root),
            work_root: options.work_root,
            version: options.version,
            port: options.port,
        },
        options.password,
    )?;
    if let Some(version) = web
        .database_version
        .as_deref()
        .and_then(crate::component_version::ComponentVersion::parse)
    {
        if crate::component_version::range_contains(&pin.release.mysql_versions, &version)
            != Some(true)
        {
            return Err(blocked(
                "the authenticated database version is outside the target release's recorded range",
            ));
        }
    }
    if web.login_skipped && !options.allow_skipped_login {
        return Err(blocked("cookie login was not tested. Supply the database root password, or explicitly acknowledge skipping that probe"));
    }
    marker.verify_files_and_source()?;
    if runtime_fingerprint(&root)? != runtime {
        return Err(blocked(
            "Apache/PHP or their configuration changed during validation; validate again",
        ));
    }
    let mut warnings: Vec<String> = review
        .findings
        .iter()
        .chain(storage.findings.iter())
        .filter(|f| matches!(f.level, inventory::Level::Warning))
        .map(|f| f.message.clone())
        .collect();
    if web.login_skipped {
        warnings.push(
            "Cookie login was explicitly skipped; only the login page/assets were proven.".into(),
        );
    }
    if marker.unsupported_php_confirmed {
        warnings.push("This PHP version is outside the release's recorded compatibility range; the unsupported override was acknowledged at preparation.".into());
    }
    if schema_changed {
        warnings.push(
            "Changed storage SQL was explicitly reviewed; the tool did not ALTER existing tables."
                .into(),
        );
    }
    let defaults = std::fs::read_to_string(raw.extracted_dir.join("libraries/config.default.php"))?;
    for (server, key) in config.keys() {
        let needle = if server {
            format!("['Servers'][$i]['{key}']")
        } else {
            format!("$cfg['{key}']")
        };
        if !defaults.contains(&needle) {
            warnings.push(format!("Configuration key {key} is absent from the target's defaults; review whether it was retired or renamed."));
        }
    }
    let result = Validation {
        schema_version: 1,
        xampp_root: root,
        target_version: options.version.into(),
        preparation_sha256: marker_hash(options.work_root, options.version)?,
        review_sha256: crate::hash::sha256_file(&review_path)?,
        runtime,
        checked_at: chrono::Utc::now(),
        ready_to_switch: true,
        login_checked: web.login_checked,
        login_skipped: web.login_skipped,
        storage_checked: storage.storage_checked,
        configuration_checked: web.prepared_configuration_checked,
        schema_change_acknowledged: schema_changed,
        warnings,
    };
    crate::jobs::check_cancelled()?;
    crate::safety_io::atomic_write(&path, &serde_json::to_vec_pretty(&result)?)?;
    Ok(result)
}

pub(crate) fn verify(
    root: &Path,
    work: &Path,
    version: &str,
) -> Result<(prepare::PreparedMarker, Validation)> {
    let (marker, _) = prepare::verified_preparation(root, work, version)?;
    let evidence: Validation =
        serde_json::from_slice(&std::fs::read(evidence_path(work, version)?).map_err(|_| {
            blocked("this preparation has no complete validation; validate it before switching")
        })?)?;
    if evidence.schema_version != 1
        || !evidence.ready_to_switch
        || !evidence.configuration_checked
        || !evidence.storage_checked
        || (!evidence.login_checked && !evidence.login_skipped)
        || !marker.validation_eligible
        || evidence.target_version != version
        || crate::safety_io::normalized(&evidence.xampp_root)?
            != crate::safety_io::normalized(root)?
        || marker_hash(work, version)? != evidence.preparation_sha256
        || crate::hash::sha256_file(&prepare::review_path(work, version)?)?
            != evidence.review_sha256
        || runtime_fingerprint(root)? != evidence.runtime
    {
        return Err(blocked(
            "validation is stale, incomplete or for a different install; prepare/validate again",
        ));
    }
    if inventory::installed_version(root).as_deref() != Some(&marker.from_version) {
        return Err(blocked(
            "installed phpMyAdmin changed after preparation; prepare again",
        ));
    }
    Ok((marker, evidence))
}

fn review_runtime_config(config: &Config, root: &Path, prepared: &Path) -> Result<()> {
    if !config.flat_keys_only() {
        return Err(blocked(
            "nested custom configuration settings require manual qualification",
        ));
    }
    for key in [
        "AuthLog",
        "PmaAbsoluteUri",
        "TempDir",
        "Lang",
        "SendErrorReports",
    ] {
        if config.value(false, key).is_some() && config.text(false, key).is_none() {
            return Err(blocked(
                "a runtime configuration string has an unsupported type; its value was not logged",
            ));
        }
    }
    for key in ["ZeroConf", "VersionCheck", "AllowArbitraryServer"] {
        if config.value(false, key).is_some() && config.boolean(false, key).is_none() {
            return Err(blocked(
                "a runtime configuration boolean has an unsupported type",
            ));
        }
    }
    for key in ["ThemePath", "ThemesPath"] {
        if config.value(false, key).is_some()
            && !config
                .text(false, key)
                .is_some_and(|s| matches!(s, "" | "themes" | "themes/" | "./themes" | "./themes/"))
        {
            return Err(blocked(
                "custom external theme paths require manual qualification",
            ));
        }
    }
    if config.value(false, "ThemeDefault").is_some()
        && !config.text(false, "ThemeDefault").is_some_and(|s| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        })
    {
        return Err(blocked(
            "the configured default theme is not a supported local theme identifier",
        ));
    }
    let auth = config.text(true, "auth_type").unwrap_or("cookie");
    if !matches!(auth, "cookie" | "config") {
        return Err(blocked("only cookie/config authentication is supported"));
    }
    if auth == "cookie" && config.secret_bytes(false, "blowfish_secret") != Some(32) {
        return Err(blocked("cookie authentication requires a 32-byte secret; prepare again with the cookie-secret fix"));
    }
    let temp = config.text(false, "TempDir").unwrap_or("");
    if !matches!(temp, "" | "tmp" | "tmp/" | "./tmp" | "./tmp/") {
        let temp = Path::new(temp);
        if !temp.is_absolute()
            || crate::safety_io::normalized(temp)?
                != crate::safety_io::normalized(&root.join("phpMyAdmin/tmp"))?
        {
            return Err(blocked("custom TempDir needs manual qualification; use the install's phpMyAdmin/tmp for automatic switching"));
        }
    }
    for file in ["config.header.inc.php", "config.footer.inc.php"] {
        if prepared.join(file).exists() {
            return Err(blocked("custom executable phpMyAdmin headers/footers need manual qualification before an automatic switch"));
        }
    }
    // Themes may contain legacy layout PHP. Do not execute carried-over PHP
    // during a supposedly read-only validation.
    for e in walkdir::WalkDir::new(prepared.join("themes")) {
        let e = e.map_err(|_| blocked("could not inspect prepared themes"))?;
        if e.path_is_symlink() {
            return Err(blocked("linked themes are not supported"));
        }
        if e.file_type().is_file()
            && e.path()
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("php"))
        {
            return Err(blocked("executable theme files need manual qualification"));
        }
    }
    Ok(())
}

pub(crate) fn runtime_fingerprint(root: &Path) -> Result<BTreeMap<PathBuf, String>> {
    let mut files = BTreeMap::new();
    for directory in ["php", "apache/bin", "apache/modules", "apache/conf"] {
        for e in walkdir::WalkDir::new(root.join(directory)) {
            let e = e.map_err(|_| blocked("could not fingerprint the Apache/PHP runtime"))?;
            if e.path_is_symlink() {
                return Err(blocked(
                    "linked Apache/PHP runtime files need manual review",
                ));
            }
            if e.file_type().is_file()
                && e.path().extension().is_some_and(|s| {
                    ["dll", "exe", "ini", "conf"]
                        .iter()
                        .any(|x| s.eq_ignore_ascii_case(x))
                })
            {
                files.insert(
                    e.path().strip_prefix(root).unwrap().to_owned(),
                    crate::hash::sha256_file(e.path())?,
                );
            }
        }
    }
    let db_ini = root.join("mysql/bin/my.ini");
    if db_ini.is_file() {
        files.insert(
            PathBuf::from("mysql/bin/my.ini"),
            crate::hash::sha256_file(&db_ini)?,
        );
    }
    if !files.contains_key(Path::new("php/php.ini"))
        || !files.contains_key(Path::new("apache/bin/httpd.exe"))
    {
        return Err(blocked("Apache/PHP runtime fingerprint is incomplete"));
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_inventory::FileInventory;
    #[test]
    fn schema_review_is_bounded_and_does_not_treat_read_access_as_schema_approval() {
        let base = std::env::temp_dir().join(format!(
            "xampp-pma-schema-review-{:016x}",
            rand::random::<u64>()
        ));
        let old = base.join("old");
        let new = base.join("new");
        for path in [&old, &new] {
            std::fs::create_dir_all(path.join("sql")).unwrap();
        }
        let sql = "CREATE TABLE pma__bookmark (id INT);";
        std::fs::write(old.join("sql/create_tables.sql"), sql).unwrap();
        std::fs::write(new.join("sql/create_tables.sql"), sql).unwrap();
        assert!(
            !schema_review_files(&old, &new, "4.9.2", "5.2.3")
                .unwrap()
                .schema_review_required
        );
        std::fs::write(
            new.join("sql/create_tables.sql"),
            "CREATE TABLE pma__bookmark (id BIGINT);",
        )
        .unwrap();
        let review = schema_review_files(&old, &new, "4.9.2", "5.2.3").unwrap();
        assert!(review.schema_review_required);
        assert!(review.source_sql.contains("INT") && review.target_sql.contains("BIGINT"));
        std::fs::write(
            new.join("sql/create_tables.sql"),
            vec![b'x'; 256 * 1024 + 1],
        )
        .unwrap();
        assert!(schema_review_files(&old, &new, "4.9.2", "5.2.3").is_err());
        std::fs::remove_dir_all(base).unwrap();
    }
    #[test]
    fn readiness_is_bound_to_marker_source_prepared_files_and_runtime_not_loose_reports() {
        let base = std::env::temp_dir().join(format!(
            "xampp-pma-validation-{:016x}",
            rand::random::<u64>()
        ));
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(base.clone());
        let root = base.join("install");
        let work = base.join("work");
        let prepared = work.join("phpmyadmin-prepared/phpMyAdmin-5.2.3");
        for directory in [
            root.join("phpMyAdmin"),
            root.join("php"),
            root.join("apache/bin"),
            root.join("apache/modules"),
            root.join("apache/conf"),
            root.join("mysql/bin"),
            root.join("htdocs"),
            prepared.clone(),
        ] {
            std::fs::create_dir_all(directory).unwrap();
        }
        std::fs::write(
            root.join("phpMyAdmin/package.json"),
            r#"{"version":"5.2.1"}"#,
        )
        .unwrap();
        std::fs::write(root.join("php/php.ini"), "original").unwrap();
        std::fs::write(root.join("apache/bin/httpd.exe"), "fixture").unwrap();
        std::fs::write(prepared.join("index.php"), "release").unwrap();
        let marker = prepare::PreparedMarker {
            schema_version: 1,
            xampp_root: root.clone(),
            prepared_dir: prepared.clone(),
            from_version: "5.2.1".into(),
            target_version: "5.2.3".into(),
            archive_sha256: "a".repeat(64),
            source_files: prepare::persistent_inventory(&root.join("phpMyAdmin")).unwrap(),
            prepared_files: FileInventory::capture(&prepared).unwrap(),
            ready_to_switch: false,
            website_php: "8.2.12".into(),
            unsupported_php_confirmed: false,
            validation_eligible: true,
        };
        crate::component_swap::save_journal(
            &work.join("phpmyadmin-prepared/phpMyAdmin-5.2.3.prepared.json"),
            &marker,
        )
        .unwrap();
        let pin = artifact::PinnedRelease {
            release: super::super::release::Release {
                version: "5.2.3".into(),
                php_versions: ">=7.2,<8.4".into(),
                mysql_versions: ">=5.5".into(),
                date: "2025-10-08".into(),
            },
            zip_name: "phpMyAdmin-5.2.3-all-languages.zip".into(),
            download_url:
                "https://files.phpmyadmin.net/phpMyAdmin/5.2.3/phpMyAdmin-5.2.3-all-languages.zip"
                    .into(),
            expected_sha256: "a".repeat(64),
            archive_bytes: 1,
            pinned_at: chrono::Utc::now(),
        };
        crate::component_swap::save_journal(
            &work.join("known-phpmyadmin-releases.json"),
            &vec![pin],
        )
        .unwrap();
        assert!(verify(&root, &work, "5.2.3").is_err());
        // Never validated: not ready, and not reported as a refusal either.
        let status = super::super::switch::status(Some(&root), &work).unwrap();
        assert!(status.ready_versions.is_empty() && status.not_ready.is_empty());
        let mut evidence = Validation {
            schema_version: 1,
            xampp_root: root.clone(),
            target_version: "5.2.3".into(),
            preparation_sha256: marker_hash(&work, "5.2.3").unwrap(),
            review_sha256: {
                let review_path = prepare::review_path(&work, "5.2.3").unwrap();
                std::fs::write(&review_path, "fixture review").unwrap();
                crate::hash::sha256_file(&review_path).unwrap()
            },
            runtime: runtime_fingerprint(&root).unwrap(),
            checked_at: chrono::Utc::now(),
            ready_to_switch: true,
            login_checked: true,
            login_skipped: false,
            storage_checked: true,
            configuration_checked: true,
            schema_change_acknowledged: false,
            warnings: vec![],
        };
        let path = evidence_path(&work, "5.2.3").unwrap();
        crate::component_swap::save_journal(&path, &evidence).unwrap();
        verify(&root, &work, "5.2.3").unwrap();
        let status = super::super::switch::status(Some(&root), &work).unwrap();
        assert!(status.ready_versions == ["5.2.3"] && status.not_ready.is_empty());
        std::fs::write(root.join("php/php.ini"), "changed").unwrap();
        assert!(verify(&root, &work, "5.2.3").is_err());
        // A validated version that went stale says why it isn't offered.
        let status = super::super::switch::status(Some(&root), &work).unwrap();
        assert!(status.ready_versions.is_empty());
        assert_eq!(status.not_ready.len(), 1);
        assert_eq!(status.not_ready[0].version, "5.2.3");
        assert!(
            status.not_ready[0]
                .reason
                .starts_with("validation is stale"),
            "{}",
            status.not_ready[0].reason
        );
        std::fs::write(root.join("php/php.ini"), "original").unwrap();
        std::fs::write(prepared.join("index.php"), "changed").unwrap();
        assert!(verify(&root, &work, "5.2.3").is_err());
        std::fs::write(prepared.join("index.php"), "release").unwrap();
        evidence.login_checked = false;
        crate::component_swap::save_journal(&path, &evidence).unwrap();
        assert!(verify(&root, &work, "5.2.3").is_err());
        evidence.login_skipped = true;
        crate::component_swap::save_journal(&path, &evidence).unwrap();
        verify(&root, &work, "5.2.3").unwrap();
        assert!(verify(&base, &work, "5.2.3").is_err());
        std::fs::write(
            root.join("phpMyAdmin/package.json"),
            r#"{"version":"5.2.2"}"#,
        )
        .unwrap();
        assert!(verify(&root, &work, "5.2.3").is_err());
    }
}

/// The post-switch check retries for about four seconds; opcache must show
/// the new files within that time, or the new version is judged on the old
/// code and rolled back (L contract: unsupported opcache refuses first).
/// Settings are lower-cased values from php.ini; PHP's default frequency is 2.
fn opcache_problem(
    loaded: bool,
    enable: Option<&str>,
    validate: Option<&str>,
    frequency: Option<&str>,
) -> Option<String> {
    let off = |v: Option<&str>| v.is_some_and(|s| matches!(s, "0" | "off" | "false"));
    if !loaded || off(enable) {
        return None;
    }
    if off(validate) {
        return Some("opcache timestamp validation is disabled; enable it and restart Apache before using automatic phpMyAdmin switching".into());
    }
    match frequency.map(|f| f.parse::<u32>()) {
        None => None,
        Some(Ok(seconds)) if seconds <= 2 => None,
        Some(Ok(seconds)) => Some(format!(
            "opcache.revalidate_freq is {seconds} s, longer than the switch's check waits for the new files; set it to \
             2 or less and restart Apache before switching phpMyAdmin"
        )),
        Some(Err(_)) => Some("opcache.revalidate_freq isn't a number of seconds; fix it in php.ini before switching phpMyAdmin".into()),
    }
}

#[cfg(test)]
mod opcache_tests {
    #[test]
    fn opcache_must_show_new_files_within_the_switch_check() {
        use super::opcache_problem as p;
        assert_eq!(p(false, None, Some("0"), Some("60")), None, "not loaded");
        assert_eq!(p(true, Some("0"), Some("0"), Some("60")), None, "disabled");
        assert_eq!(p(true, None, None, None), None, "PHP's defaults");
        assert_eq!(p(true, None, Some("1"), Some("2")), None);
        assert!(p(true, None, Some("0"), None)
            .unwrap()
            .contains("validation is disabled"));
        assert!(p(true, None, Some("1"), Some("60"))
            .unwrap()
            .contains("60 s"));
        assert!(p(true, None, Some("1"), Some("soon")).is_some());
    }
}
