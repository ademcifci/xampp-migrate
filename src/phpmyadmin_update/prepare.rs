//! File preparation and opt-in literal fixes. Combined validation is separate;
//! a file-preparation marker alone never permits a live switch.
use super::{artifact, config, inventory};
use crate::component_version::{range_contains, ComponentVersion};
use crate::error::{MigrateError, Result};
use crate::file_inventory::{FileInventory, InventoryEntry};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub struct PrepareOptions<'a> {
    pub xampp_root: Option<&'a Path>,
    pub work_root: &'a Path,
    pub version: &'a str,
    pub offline: bool,
    pub fix_cookie_secret: bool,
    pub fix_cookie_auth: bool,
    pub fix_retired_settings: bool,
    pub allow_unsupported_php: bool,
}

#[derive(Serialize, Deserialize)]
pub struct PrepareReport {
    pub from_version: String,
    pub target_version: String,
    pub website_php: String,
    pub prepared_dir: PathBuf,
    pub marker_path: PathBuf,
    pub baseline_verified: bool,
    pub carried_over: Vec<String>,
    pub local_patches: Vec<String>,
    pub locally_removed: Vec<String>,
    #[serde(default)]
    pub omitted_cli_helpers: Vec<String>,
    pub left_behind: Vec<String>,
    pub collisions: Vec<String>,
    pub applied_fixes: Vec<String>,
    pub storage_sql_changed: Option<bool>,
    pub added_storage_tables: Vec<String>,
    pub findings: Vec<inventory::Finding>,
    pub files_prepared: bool,
    #[serde(default)]
    pub validation_eligible: bool,
    pub web_checked: bool,
    pub storage_checked: bool,
    pub login_checked: bool,
    pub ready_to_switch: bool,
    pub unsupported_php_confirmed: bool,
}

#[derive(Serialize, Deserialize)]
pub struct PreparedMarker {
    pub schema_version: u32,
    pub xampp_root: PathBuf,
    pub prepared_dir: PathBuf,
    pub from_version: String,
    pub target_version: String,
    pub archive_sha256: String,
    /// Deliberately excludes volatile tmp/cache files; compare via the
    /// persistent source walk, not FileInventory::verify on the whole tree.
    pub source_files: FileInventory,
    pub prepared_files: FileInventory,
    pub ready_to_switch: bool,
    pub website_php: String,
    pub unsupported_php_confirmed: bool,
    /// Old preparations must be repeated: runtime validation cannot waive
    /// missing baselines, modified vendor files or other preparation blockers.
    #[serde(default)]
    pub validation_eligible: bool,
}

impl PreparedMarker {
    pub(crate) fn verify_identity(
        &self,
        root: &Path,
        prepared: &Path,
        version: &str,
    ) -> Result<()> {
        if self.target_version != version
            || crate::safety_io::normalized(&self.xampp_root)?
                != crate::safety_io::normalized(root)?
            || crate::safety_io::normalized(&self.prepared_dir)?
                != crate::safety_io::normalized(prepared)?
        {
            return Err(MigrateError::GateBlocked(
                "the preparation marker belongs to a different install or release".into(),
            ));
        }
        Ok(())
    }
    pub fn verify_files_and_source(&self) -> Result<()> {
        if self.schema_version != 1
            || self.source_files.files.is_empty()
            || self.prepared_files.files.is_empty()
        {
            return Err(MigrateError::GateBlocked("the phpMyAdmin preparation marker has no supported complete inventory; prepare again".into()));
        }
        self.prepared_files.verify(&self.prepared_dir)?;
        if snapshot_key(&persistent_inventory(&self.xampp_root.join("phpMyAdmin"))?)
            != snapshot_key(&self.source_files)
        {
            return Err(MigrateError::GateBlocked(
                "installed phpMyAdmin files or configuration changed; prepare it again".into(),
            ));
        }
        Ok(())
    }
}

/// Bind marker paths, hashes and identity to the selected install and pin.
pub(crate) fn verified_preparation(
    root: &Path,
    work: &Path,
    version: &str,
) -> Result<(PreparedMarker, artifact::PinnedRelease)> {
    artifact::archive_name(version)?;
    let marker_path = artifact::work_path(
        work,
        &format!("phpmyadmin-prepared/phpMyAdmin-{version}.prepared.json"),
    )?;
    let prepared = artifact::work_path(work, &format!("phpmyadmin-prepared/phpMyAdmin-{version}"))?;
    let marker: PreparedMarker = serde_json::from_slice(&std::fs::read(marker_path)?)?;
    marker.verify_identity(root, &prepared, version)?;
    marker.verify_files_and_source()?;
    let pin = artifact::load_pins(work)?
        .into_iter()
        .find(|p| p.release.version == version && p.expected_sha256 == marker.archive_sha256)
        .ok_or_else(|| {
            MigrateError::GateBlocked(
                "the preparation does not match its trusted release pin; prepare again".into(),
            )
        })?;
    Ok((marker, pin))
}

pub(crate) fn review_path(work: &Path, version: &str) -> Result<PathBuf> {
    artifact::archive_name(version)?;
    artifact::work_path(
        work,
        &format!("phpmyadmin-prepared/phpMyAdmin-{version}.review.json"),
    )
}

pub fn prepare(options: PrepareOptions<'_>) -> Result<PrepareReport> {
    crate::jobs::check_cancelled()?;
    let root = crate::php_update::inventory::resolve_xampp_root(options.xampp_root)?;
    crate::safety_io::separate(&root, options.work_root)?;
    crate::safety_io::require_supported_paths(&root, options.work_root)?;
    let _root = crate::safety_io::operation_lock(&root)?;
    let _work = crate::work_root_guard::assert_independent_work_root_access(
        options.work_root,
        "prepare phpMyAdmin",
    )?;
    crate::component_swap::ensure_no_other_update(
        options.work_root,
        crate::component_swap::Component::PhpMyAdmin,
    )?;
    if super::switch::journal_path(options.work_root).exists() {
        return Err(MigrateError::GateBlocked(
            "finalize or recover the current phpMyAdmin update before preparing another".into(),
        ));
    }
    let php = crate::php_update::inventory::run_php_check(Some(&root), options.work_root)?;
    let website_php = php.website_php.ok_or_else(|| {
        MigrateError::GateBlocked(
            "the website's PHP version is not verified; start Apache and check again".into(),
        )
    })?;
    let installed = inventory::installed_version(&root).ok_or_else(|| {
        MigrateError::GateBlocked("could not read installed phpMyAdmin's version".into())
    })?;
    let pin = artifact::load_pins(options.work_root)?
        .into_iter()
        .find(|p| p.release.version == options.version)
        .ok_or_else(|| {
            MigrateError::GateBlocked(
                "pin the exact target phpMyAdmin release before preparing".into(),
            )
        })?;
    validate_target(&root, &website_php, &pin, &options)?;
    let raw = artifact::download_with_mode(options.work_root, options.version, options.offline)?;
    crate::jobs::report_progress("Verifying the installed release's original files for comparison");
    let baseline = match artifact::baseline(options.work_root, &installed, options.offline) {
        Ok(b) => Some(b),
        Err(MigrateError::Other(_)) => None,
        Err(e) => return Err(e), // Hash/layout/trust failures never become a fallback.
    };
    build(&root, &website_php, &pin, &raw, baseline.as_ref(), &options)
}

fn validate_target(
    root: &Path,
    php: &str,
    pin: &artifact::PinnedRelease,
    options: &PrepareOptions<'_>,
) -> Result<inventory::CheckReport> {
    let check = inventory::inspect(root, Some(php))?;
    if !check.configuration_supported {
        return Err(MigrateError::GateBlocked(
            "phpMyAdmin's configuration or Apache alias needs attention; run phpmyadmin check"
                .into(),
        ));
    }
    let current = check
        .installed_version
        .as_deref()
        .and_then(ComponentVersion::parse_release)
        .unwrap();
    let target = ComponentVersion::parse_release(&pin.release.version).unwrap();
    if target <= current {
        return Err(MigrateError::GateBlocked(
            "the target phpMyAdmin release must be newer than the installed release".into(),
        ));
    }
    let php_version = ComponentVersion::parse(php)
        .ok_or_else(|| MigrateError::GateBlocked("the website PHP version is unreadable".into()))?;
    if range_contains(&pin.release.php_versions, &php_version) != Some(true)
        && (!options.allow_unsupported_php || check.latest_compatible_version.is_some())
    {
        return Err(MigrateError::GateBlocked("the target does not declare support for this website's PHP. An explicit unsupported-PHP override is allowed only when no compatible release is recorded".into()));
    }
    Ok(check)
}

fn key(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/").to_lowercase()
}

pub(crate) fn persistent_inventory(root: &Path) -> Result<FileInventory> {
    let mut files = Vec::new();
    let walker = walkdir::WalkDir::new(root)
        .min_depth(1)
        .into_iter()
        .filter_entry(|e| {
            e.path().strip_prefix(root).ok().is_none_or(|p| {
                p.components()
                    .next()
                    .is_none_or(|c| !c.as_os_str().eq_ignore_ascii_case("tmp"))
            })
        });
    for entry in walker {
        crate::jobs::check_cancelled()?;
        let entry = entry.map_err(|_| {
            MigrateError::GateBlocked("could not inspect phpMyAdmin's files".into())
        })?;
        if entry.path_is_symlink() || entry.depth() > 64 || files.len() >= 50_000 {
            return Err(MigrateError::GateBlocked(
                "phpMyAdmin contains a link or exceeds file inspection limits".into(),
            ));
        }
        if entry.file_type().is_file() {
            files.push(InventoryEntry {
                path: entry.path().strip_prefix(root).unwrap().to_owned(),
                bytes: entry
                    .metadata()
                    .map_err(|_| {
                        MigrateError::Other("could not inspect phpMyAdmin file metadata".into())
                    })?
                    .len(),
                sha256: crate::hash::sha256_file(entry.path())?,
            });
        }
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(FileInventory {
        schema_version: 1,
        files,
        critical_files: Vec::new(),
        total_file_count: 0,
        total_bytes: 0,
    })
}

fn snapshot_key(inventory: &FileInventory) -> BTreeMap<String, (u64, String)> {
    inventory
        .files
        .iter()
        .map(|e| (key(&e.path), (e.bytes, e.sha256.clone())))
        .collect()
}

fn read_inventory(report: &artifact::DownloadReport) -> Result<FileInventory> {
    let inv: FileInventory = serde_json::from_slice(&std::fs::read(&report.inventory_path)?)?;
    if inv.schema_version != 1 || inv.files.is_empty() {
        return Err(MigrateError::GateBlocked(
            "the raw release has no complete file inventory".into(),
        ));
    }
    inv.verify(&report.extracted_dir)?;
    Ok(inv)
}

fn theme_supports(root: &Path, theme: &str, version: &str) -> bool {
    let Ok(bytes) = std::fs::read(root.join("themes").join(theme).join("theme.json")) else {
        return false;
    };
    let Ok(json) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return false;
    };
    let Some(supports) = json.get("supports").and_then(|v| v.as_array()) else {
        return false;
    };
    let line = ComponentVersion::parse_release(version).unwrap().line();
    supports
        .iter()
        .filter_map(|v| v.as_str())
        .any(|s| s == line || s == version)
}

pub(crate) fn table_names(root: &Path) -> Result<BTreeSet<String>> {
    let sql = std::fs::read_to_string(root.join("sql/create_tables.sql"))?;
    let re =
        regex::Regex::new(r"(?i)\bCREATE\s+TABLE\s+(?:IF\s+NOT\s+EXISTS\s+)?`?(pma__[a-z0-9_]+)`?")
            .unwrap();
    Ok(re
        .captures_iter(&sql)
        .map(|c| c[1].to_lowercase())
        .collect())
}

fn build(
    root: &Path,
    website_php: &str,
    pin: &artifact::PinnedRelease,
    raw: &artifact::DownloadReport,
    baseline: Option<&artifact::DownloadReport>,
    options: &PrepareOptions<'_>,
) -> Result<PrepareReport> {
    crate::safety_io::separate(root, options.work_root)?;
    let check = validate_target(root, website_php, pin, options)?;
    if raw.version != pin.release.version
        || baseline.is_some_and(|b| Some(b.version.as_str()) != check.installed_version.as_deref())
    {
        return Err(MigrateError::GateBlocked(
            "release comparison inputs do not match the installed and target versions".into(),
        ));
    }
    let source_root = root.join("phpMyAdmin");
    let source = persistent_inventory(&source_root)?;
    let original_config = std::fs::read_to_string(source_root.join("config.inc.php"))?;
    let new_inventory = read_inventory(raw)?;
    let new_files = snapshot_key(&new_inventory);
    let old_inventory = baseline.map(read_inventory).transpose()?;
    let old_files: BTreeMap<_, _> = old_inventory
        .as_ref()
        .map(snapshot_key)
        .unwrap_or_default()
        .into_iter()
        .filter(|(path, _)| path != "tmp" && !path.starts_with("tmp/"))
        .collect();
    let source_files = snapshot_key(&source);
    let version = &pin.release.version;
    let prepared = artifact::work_path(
        options.work_root,
        &format!("phpmyadmin-prepared/phpMyAdmin-{version}"),
    )?;
    let marker_path = artifact::work_path(
        options.work_root,
        &format!("phpmyadmin-prepared/phpMyAdmin-{version}.prepared.json"),
    )?;
    let report_path = artifact::work_path(options.work_root, "reports/phpmyadmin-prepare.json")?;
    let scratch = artifact::work_path(
        options.work_root,
        &format!(
            "phpmyadmin-prepared/.prepare-{:016x}",
            rand::random::<u64>()
        ),
    )?;
    crate::safety_io::create_private_dir(
        scratch.parent().unwrap(),
        "phpMyAdmin preparation files",
    )?;
    // Older preparations may have explicit or protected file permissions,
    // which changing the parent's inherited rules cannot remove. Protect the
    // selected version's existing secrets even when no optional fix is used.
    for relative in [
        format!("phpmyadmin-prepared/phpMyAdmin-{version}.config-original.php"),
        format!("phpmyadmin-prepared/phpMyAdmin-{version}/config.inc.php"),
    ] {
        let path = artifact::work_path(options.work_root, &relative)?;
        match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() && !meta.file_type().is_symlink() => {
                crate::safety_io::restrict_to_owner_and_admins(&path)?;
            }
            Ok(_) => {
                return Err(MigrateError::GateBlocked(format!(
                    "{} is not a regular configuration file; no new preparation was written",
                    path.display()
                )));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    let mut report = PrepareReport {
        from_version: check.installed_version.unwrap(),
        target_version: version.clone(),
        website_php: website_php.into(),
        prepared_dir: prepared.clone(),
        marker_path: marker_path.clone(),
        baseline_verified: baseline.is_some(),
        carried_over: vec!["config.inc.php".into()],
        local_patches: Vec::new(),
        locally_removed: Vec::new(),
        omitted_cli_helpers: Vec::new(),
        left_behind: vec!["tmp/ (old cache)".into()],
        collisions: Vec::new(),
        applied_fixes: Vec::new(),
        storage_sql_changed: None,
        added_storage_tables: Vec::new(),
        findings: check.findings,
        files_prepared: false,
        validation_eligible: false,
        web_checked: false,
        storage_checked: false,
        login_checked: false,
        ready_to_switch: false,
        unsupported_php_confirmed: options.allow_unsupported_php
            && ComponentVersion::parse(website_php)
                .is_some_and(|php| range_contains(&pin.release.php_versions, &php) == Some(false)),
    };
    let result = (|| -> Result<()> {
        crate::jobs::report_progress("Building phpMyAdmin's new files in the work folder");
        crate::component_swap::copy_verified(&raw.extracted_dir, &scratch, &new_inventory)?;
        // Only vendor files have been copied so far. Restrict the scratch
        // tree before carrying over any configuration or custom files.
        crate::safety_io::restrict_dir_to_owner_and_admins(&scratch)?;
        let mut vendor_changed = false;
        for old in old_files.keys().filter(|k| !source_files.contains_key(*k)) {
            if baseline.is_some_and(|b| b.baseline_cli_stubs.contains(old)) {
                report.omitted_cli_helpers.push(old.clone());
                continue;
            }
            report.locally_removed.push(old.clone());
            vendor_changed |= old.starts_with("vendor/");
        }
        let mut theme_decisions = BTreeMap::<String, bool>::new();
        for entry in &source.files {
            let rel = key(&entry.path);
            if rel == "config.inc.php" {
                continue;
            }
            if baseline.is_some()
                && rel.starts_with("vendor/")
                && old_files.get(&rel) != source_files.get(&rel)
            {
                vendor_changed = true;
            }
            if let Some(old_hash) = old_files.get(&rel) {
                if Some(old_hash) != source_files.get(&rel) {
                    report
                        .local_patches
                        .push(entry.path.to_string_lossy().replace('\\', "/"));
                }
                continue; // Never transplant the old release's code or local patches.
            }
            if new_files.contains_key(&rel) {
                if baseline.is_some() {
                    report
                        .collisions
                        .push(entry.path.to_string_lossy().replace('\\', "/"));
                }
                continue;
            }
            let theme = entry.path.components().collect::<Vec<_>>();
            if theme.len() >= 3 && theme[0].as_os_str().eq_ignore_ascii_case("themes") {
                let name = theme[1].as_os_str().to_string_lossy().to_string();
                let supported = *theme_decisions.entry(name.clone()).or_insert_with(|| {
                    !raw.extracted_dir.join("themes").join(&name).exists()
                        && theme_supports(&source_root, &name, version)
                });
                if !supported {
                    report
                        .left_behind
                        .push(entry.path.to_string_lossy().replace('\\', "/"));
                    continue;
                }
            }
            if rel.starts_with("vendor/") {
                report
                    .left_behind
                    .push(entry.path.to_string_lossy().replace('\\', "/"));
                continue;
            }
            let to = scratch.join(&entry.path);
            if let Some(parent) = to.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::copy(source_root.join(&entry.path), to)?;
            report
                .carried_over
                .push(entry.path.to_string_lossy().replace('\\', "/"));
        }
        if theme_decisions.values().any(|supported| !supported) {
            report.findings.push(finding(inventory::Level::Warning, "Some custom theme files were left behind because their theme does not declare support for the target release or collides with a bundled theme."));
        }
        if !report.omitted_cli_helpers.is_empty() {
            report.findings.push(finding(inventory::Level::Info, "The installed copy omits optional Composer command-line helpers identified by the verified baseline archive. These omissions do not block validation; runtime vendor files remain integrity-checked."));
        }
        if vendor_changed {
            report.findings.push(finding(inventory::Level::Blocker, "Installed vendor files differ from the verified old release. A Composer-modified installation needs manual review."));
        }
        if baseline.is_none() {
            report.findings.push(finding(inventory::Level::Blocker, "The verified old-release baseline is unavailable. Carry-over used the only-in-old fallback; installed vendor integrity and local patches are unverified."));
        }
        if !report.local_patches.is_empty() || !report.locally_removed.is_empty() {
            report.findings.push(finding(inventory::Level::Warning, "Local release-file changes were found. Old patches are listed for review and are not copied into the new version."));
        }
        if !report.collisions.is_empty() {
            report.findings.push(finding(
                inventory::Level::Warning,
                "Some local files collide with the new release's files and were not carried over.",
            ));
        }
        if options.fix_cookie_secret || options.fix_cookie_auth || options.fix_retired_settings {
            let backup = artifact::work_path(
                options.work_root,
                &format!("phpmyadmin-prepared/phpMyAdmin-{version}.config-original.php"),
            )?;
            crate::safety_io::atomic_write_private(&backup, original_config.as_bytes())?;
        }
        let mut config = if options.fix_cookie_secret {
            report.applied_fixes.push("cookie-secret".into());
            report
                .findings
                .retain(|f| !f.message.starts_with("The cookie secret is missing"));
            report.findings.push(finding(
                inventory::Level::Info,
                "A new 32-byte cookie secret was generated in the prepared copy only.",
            ));
            config::regenerate_cookie_secret(&original_config)
                .map_err(|e| MigrateError::GateBlocked(e.to_string()))?
        } else {
            original_config.clone()
        };
        if options.fix_cookie_auth {
            config = config::rewrite(
                &config,
                &[
                    (true, "auth_type", config::Literal::Text("cookie".into())),
                    (true, "user", config::Literal::Text(String::new())),
                    (true, "password", config::Literal::Text(String::new())),
                ],
            )
            .map_err(|e| MigrateError::GateBlocked(e.to_string()))?;
            report.applied_fixes.push("cookie-auth".into());
            report
                .findings
                .retain(|f| !f.message.starts_with("phpMyAdmin logs in automatically"));
            report.findings.push(finding(inventory::Level::Warning, "The prepared copy now requires cookie login. Its configured user/password were cleared; you will need a database password to log in."));
        }
        if options.fix_retired_settings {
            let defaults =
                std::fs::read_to_string(raw.extracted_dir.join("libraries/config.default.php"))?;
            let (fixed, keys) = config::comment_retired(&config, &defaults)
                .map_err(|e| MigrateError::GateBlocked(e.to_string()))?;
            config = fixed;
            if !keys.is_empty() {
                report.applied_fixes.push("retired-settings".into());
                report.findings.push(finding(inventory::Level::Warning, &format!("Settings absent from the target's defaults were commented out: {}. Review these changes before installing.", keys.join(", "))));
            }
        }
        let parsed_config =
            config::Config::parse(&config).map_err(|e| MigrateError::GateBlocked(e.to_string()))?;
        if parsed_config
            .text(false, "TempDir")
            .is_some_and(|dir| !dir.is_empty())
        {
            report.findings.push(finding(inventory::Level::Warning, "The custom TempDir setting was preserved. Only the prepared copy's own tmp folder was tested for writability; the configured path was not written to."));
        }
        crate::safety_io::atomic_write_private(&scratch.join("config.inc.php"), config.as_bytes())?;
        let tmp = scratch.join("tmp");
        std::fs::create_dir_all(&tmp)?;
        let probe = tmp.join(format!(".writable-{:016x}", rand::random::<u64>()));
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)?;
        std::fs::remove_file(probe)?;
        let new_tables = table_names(&raw.extracted_dir)?;
        let old_tables = baseline
            .map(|b| table_names(&b.extracted_dir))
            .transpose()?
            .unwrap_or_default();
        report.added_storage_tables = new_tables.difference(&old_tables).cloned().collect();
        if let Some(old) = baseline {
            report.storage_sql_changed = Some(
                crate::hash::sha256_file(&old.extracted_dir.join("sql/create_tables.sql"))?
                    != crate::hash::sha256_file(&raw.extracted_dir.join("sql/create_tables.sql"))?,
            );
        }
        if snapshot_key(&persistent_inventory(&source_root)?) != source_files {
            return Err(MigrateError::GateBlocked(
                "installed phpMyAdmin changed while preparing; try again".into(),
            ));
        }
        let validation_eligible = !report
            .findings
            .iter()
            .any(|f| matches!(f.level, inventory::Level::Blocker));
        report.validation_eligible = validation_eligible;
        report.findings.push(finding(
            inventory::Level::Info,
            "Files are prepared for review only. Run validation before switching.",
        ));
        let marker = PreparedMarker {
            schema_version: 1,
            xampp_root: root.to_owned(),
            prepared_dir: prepared.clone(),
            from_version: report.from_version.clone(),
            target_version: version.clone(),
            archive_sha256: pin.expected_sha256.clone(),
            source_files: source,
            prepared_files: FileInventory::capture(&scratch)?,
            ready_to_switch: false,
            website_php: website_php.into(),
            unsupported_php_confirmed: report.unsupported_php_confirmed,
            validation_eligible,
        };
        crate::jobs::check_cancelled()?;
        // Publish files and a deliberately non-ready marker; live switching is absent.
        if marker_path.exists() {
            std::fs::remove_file(&marker_path)?;
        }
        let old = artifact::work_path(
            options.work_root,
            &format!("phpmyadmin-prepared/.old-{:016x}", rand::random::<u64>()),
        )?;
        if prepared.exists() {
            std::fs::rename(&prepared, &old)?;
        }
        if let Err(e) = std::fs::rename(&scratch, &prepared) {
            if old.exists() {
                let _ = std::fs::rename(&old, &prepared);
            }
            return Err(e.into());
        }
        crate::component_swap::save_journal(&marker_path, &marker)?;
        if old.exists() {
            std::fs::remove_dir_all(old)?;
        }
        report.files_prepared = true;
        crate::safety_io::atomic_write(
            &review_path(options.work_root, version)?,
            &serde_json::to_vec_pretty(&report)?,
        )?;
        crate::safety_io::atomic_write(&report_path, &serde_json::to_vec_pretty(&report)?)?;
        Ok(())
    })();
    if scratch.exists() {
        let _ = std::fs::remove_dir_all(scratch);
    }
    result?;
    Ok(report)
}

fn finding(level: inventory::Level, message: &str) -> inventory::Finding {
    inventory::Finding {
        level,
        message: message.into(),
    }
}

#[cfg(test)]
#[path = "prepare_tests.rs"]
mod tests;
