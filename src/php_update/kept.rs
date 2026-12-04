//! Installed PHP versions share the active PHP switch and its recovery journal.
use std::path::{Path, PathBuf};

use super::{inventory, prepare, release, switch, PhpVersion};
use crate::{MigrateError, Result};

pub const DIRECTORY: &str = "php-versions";
static SETTINGS: std::sync::Mutex<[bool; 3]> = std::sync::Mutex::new([false; 3]);
const ENVS: [&str; 3] = [
    "XAMPP_TOOLBOX_CARRY_KEPT_PHP_VERSIONS",
    "XAMPP_TOOLBOX_BACKUP_KEPT_PHP_VERSIONS",
    "XAMPP_TOOLBOX_ALLOW_END_OF_LIFE_PHP_INSTALLS",
];

pub fn set_settings_override(carry: bool, backup: bool, end_of_life: bool) {
    if let Ok(mut settings) = SETTINGS.lock() {
        *settings = [carry, backup, end_of_life];
    }
}

pub fn settings_status() -> [crate::file_inventory::OperatorBoolSettingStatus; 3] {
    let settings = SETTINGS.lock().map(|s| *s).unwrap_or([false; 3]);
    std::array::from_fn(|i| setting_status(settings[i], std::env::var(ENVS[i]).ok()))
}

fn setting_status(
    saved: bool,
    environment: Option<String>,
) -> crate::file_inventory::OperatorBoolSettingStatus {
    let env = environment.and_then(|s| match s.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    });
    crate::file_inventory::OperatorBoolSettingStatus {
        enabled: env.unwrap_or(saved),
        from_env: env.is_some(),
    }
}

pub fn carry_requested() -> bool {
    settings_status()[0].enabled
}
pub fn backup_requested() -> bool {
    settings_status()[1].enabled
}
pub fn end_of_life_installs_requested() -> bool {
    settings_status()[2].enabled
}

pub fn backup_note(root: &Path, included: bool) -> std::io::Result<String> {
    let dir = root.join(DIRECTORY);
    let bytes = if dir.exists() {
        crate::disk::checked_dir_size(&dir)?
    } else {
        0
    };
    let versions = if dir.is_dir() {
        let mut names = std::fs::read_dir(&dir)?
            .map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()))
            .collect::<std::io::Result<Vec<_>>>()?;
        names.sort();
        names.join(", ")
    } else {
        String::new()
    };
    Ok(if included {
        format!("Kept PHP versions: included and verified in files/php-versions ({bytes} bytes; {versions}). The active PHP is files/php. Restore kept versions to php-versions, preserving their own php.ini files.")
    } else {
        format!("Kept PHP versions: excluded ({bytes} bytes; {versions}); this backup cannot restore php-versions. The active PHP is files/php.")
    })
}

#[derive(serde::Serialize, serde::Deserialize)]
struct CarryRecord {
    included: bool,
    inventory: Option<crate::file_inventory::FileInventory>,
    versions: Vec<String>,
}

fn carry_record_path(work: &Path) -> PathBuf {
    work.join("cutover-wizard/kept-php-versions.json")
}

fn carry_note(record: &CarryRecord) -> Option<String> {
    if record.versions.is_empty() {
        return None;
    }
    Some(if record.included {
        format!(
            "Kept PHP versions carried into the new install: {}.",
            record.versions.join(", ")
        )
    } else {
        format!(
            "Kept PHP versions stay with the old install: {}. The new XAMPP's PHP becomes active.",
            record.versions.join(", ")
        )
    })
}

pub(crate) fn preview_note(work: &Path) -> Result<Option<String>> {
    let record: Option<CarryRecord> =
        crate::safety_io::read_optional_json(&carry_record_path(work))?;
    Ok(record.as_ref().and_then(carry_note))
}

pub(crate) fn preflight(root: &Path, work: &Path, staged: &Path) -> Result<Option<String>> {
    if !root.join(DIRECTORY).exists() {
        return Ok(None);
    }
    if !carry_requested() {
        return Ok(Some(
            "Kept PHP versions stay with the old install. The new XAMPP's own PHP becomes active."
                .into(),
        ));
    }
    version_path(root, "8.0.0")?;
    for entry in std::fs::read_dir(root.join(DIRECTORY))? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        let version = entry_version(&name)?;
        let path = version_path(root, &name)?;
        let cli = inventory::probe_php(&path.join("php.exe"), &["-n"], None)?;
        if !cli.thread_safe
            || !cli.x64
            || !PhpVersion::parse(&cli.version).is_some_and(|v| v.same_release(&version))
        {
            return Err(MigrateError::GateBlocked(format!(
                "kept PHP {name} is not the matching PHP 8 x64 thread-safe build"
            )));
        }
        if staged.join("apache/bin/httpd.exe").is_file() {
            check_target_against(root, work, &version, &staged.join("apache"))?;
        }
    }
    Ok(Some("Kept PHP versions will be carried. Each must load in the new Apache before assembly completes.".into()))
}

pub(crate) fn carry_into_preview(root: &Path, work: &Path, preview: &Path) -> Result<String> {
    let included = carry_requested();
    let source = root.join(DIRECTORY);
    let mut record = CarryRecord {
        included,
        inventory: None,
        versions: Vec::new(),
    };
    if source.exists() {
        if included {
            version_path(root, "8.0.0")?;
        }
        for entry in std::fs::read_dir(&source)? {
            let name = entry?.file_name().to_string_lossy().into_owned();
            if included {
                version_path(root, &name)?;
            }
            record.versions.push(name);
        }
        record.versions.sort();
        if included {
            record.inventory = Some(crate::file_inventory::FileInventory::capture(&source)?);
            for version in &record.versions {
                check_target_against(
                    root,
                    work,
                    &parse_version(version)?,
                    &preview.join("apache"),
                )?;
            }
        }
    }
    let destination = preview.join(DIRECTORY);
    if destination.exists() {
        version_path(preview, "8.0.0")?;
        crate::file_inventory::FileInventory::capture(&destination)?;
        std::fs::remove_dir_all(&destination)?;
    }
    if let Some(inventory) = &record.inventory {
        prepare::copy_tree(&source, &destination)?;
        inventory.verify(&destination)?;
        inventory.verify(&source)?;
    }
    crate::safety_io::atomic_write(
        &carry_record_path(work),
        &serde_json::to_vec_pretty(&record)?,
    )?;
    Ok(carry_note(&record).unwrap_or_default())
}

pub(crate) fn verify_carry(root: &Path, work: &Path, preview: &Path) -> Result<()> {
    let record: Option<CarryRecord> =
        crate::safety_io::read_optional_json(&carry_record_path(work))?;
    let Some(record) = record else {
        if !root.join(DIRECTORY).exists() && !preview.join(DIRECTORY).exists() && !carry_requested()
        {
            return Ok(());
        }
        return Err(MigrateError::GateBlocked(
            "the preview has no kept PHP decision; rebuild Assembly preview".into(),
        ));
    };
    verify_carry_record(record, carry_requested(), root, preview)
}

fn verify_carry_record(
    record: CarryRecord,
    requested: bool,
    root: &Path,
    preview: &Path,
) -> Result<()> {
    if record.included != requested {
        return Err(MigrateError::GateBlocked(
            "the Carry kept PHP versions setting changed; rebuild Assembly preview and review it"
                .into(),
        ));
    }
    if record.included {
        if let Some(inventory) = record.inventory {
            version_path(root, "8.0.0")?;
            version_path(preview, "8.0.0")?;
            for tree in [root, preview] {
                let mut versions = std::fs::read_dir(tree.join(DIRECTORY))?
                    .map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()))
                    .collect::<std::io::Result<Vec<_>>>()?;
                versions.sort();
                if versions != record.versions {
                    return Err(MigrateError::GateBlocked(
                        "kept PHP versions changed after assembly; rebuild Assembly preview".into(),
                    ));
                }
            }
            inventory.verify(&root.join(DIRECTORY))?;
            inventory.verify(&preview.join(DIRECTORY))?;
        } else if root.join(DIRECTORY).exists() || preview.join(DIRECTORY).exists() {
            return Err(MigrateError::GateBlocked(
                "kept PHP versions changed after assembly; rebuild Assembly preview".into(),
            ));
        }
    } else if preview.join(DIRECTORY).exists() {
        return Err(MigrateError::GateBlocked(
            "the preview contains kept PHP despite Carry being off; rebuild Assembly preview"
                .into(),
        ));
    }
    Ok(())
}

pub(crate) fn parse_version(text: &str) -> Result<PhpVersion> {
    let version = PhpVersion::parse(text).filter(|v| v.major == 8 && v.to_string() == text);
    version.ok_or_else(|| {
        MigrateError::GateBlocked("use an exact PHP 8 version, such as 8.3.36".into())
    })
}

fn entry_version(name: &str) -> Result<PhpVersion> {
    parse_version(name).map_err(|_| {
        MigrateError::GateBlocked(format!(
            "php-versions\\{name} isn't a kept PHP version; move it out of php-versions"
        ))
    })
}

/// Refuse junctions even when they point back into the install. Renames and
/// deletion must always act on this install's own folders.
pub(crate) fn version_path(root: &Path, version: &str) -> Result<PathBuf> {
    parse_version(version)?;
    let parent = root.join(DIRECTORY);
    let path = parent.join(version);
    for dir in [&parent, &path] {
        match std::fs::symlink_metadata(dir) {
            Ok(meta) => {
                #[cfg(windows)]
                let linked = {
                    use std::os::windows::fs::MetadataExt;
                    meta.file_attributes() & 0x400 != 0
                };
                #[cfg(not(windows))]
                let linked = meta.file_type().is_symlink();
                if linked || !meta.is_dir() {
                    return Err(MigrateError::GateBlocked(format!(
                        "{} must be an ordinary directory",
                        dir.display()
                    )));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(path)
}

pub(crate) fn require_unused(root: &Path, version: &str) -> Result<PathBuf> {
    let path = version_path(root, version)?;
    if path.exists() {
        return Err(MigrateError::GateBlocked(format!(
            "{} already exists; nothing will overwrite it",
            path.display()
        )));
    }
    Ok(path)
}

#[derive(Debug, serde::Serialize)]
pub struct KeptVersion {
    pub version: String,
    pub path: PathBuf,
    pub size_bytes: u64,
    pub end_of_life: Option<String>,
    pub xdebug: super::xdebug::XdebugStatus,
}

#[derive(Debug, serde::Serialize)]
pub struct Versions {
    pub root: PathBuf,
    pub blocked: bool,
    pub active: Option<String>,
    pub kept: Vec<KeptVersion>,
    /// Entries in `php-versions` that aren't an exact PHP 8 version name.
    pub ignored: Vec<String>,
}

pub fn list(root: &Path, work: &Path) -> Result<Versions> {
    let mut kept = Vec::new();
    let mut ignored = Vec::new();
    let parent = root.join(DIRECTORY);
    if parent.exists() {
        // Check the collection itself before enumerating it.
        version_path(root, "8.0.0")?;
        for entry in std::fs::read_dir(&parent)? {
            let entry = entry?;
            let version = entry.file_name().to_string_lossy().into_owned();
            if parse_version(&version).is_err() {
                ignored.push(version);
                continue;
            }
            let path = version_path(root, &version)?;
            kept.push(KeptVersion {
                xdebug: super::xdebug::status_for_php(&path, Some(&root.join("php")))?,
                size_bytes: crate::disk::checked_dir_size(&path)?,
                end_of_life: release::version_end_of_life_label(
                    &version,
                    work,
                    chrono::Local::now().date_naive(),
                ),
                version,
                path,
            });
        }
    }
    kept.sort_by_key(|v| std::cmp::Reverse(PhpVersion::parse(&v.version)));
    ignored.sort();
    Ok(Versions {
        root: root.to_path_buf(),
        blocked: !crate::component_swap::open_records(work).is_empty(),
        active: inventory::installed_php_version(root).map(|v| v.to_string()),
        kept,
        ignored,
    })
}

fn guard(
    root: &Path,
    work: &Path,
) -> Result<(
    crate::safety_io::OperationGuard,
    crate::safety_io::OperationGuard,
)> {
    crate::safety_io::separate(root, work)?;
    crate::safety_io::require_supported_paths(root, work)?;
    let locks = (
        crate::safety_io::operation_lock(root)?,
        crate::safety_io::operation_lock(work)?,
    );
    crate::component_swap::ensure_no_component_update_open(work)?;
    crate::component_swap::ensure_no_full_upgrade_open(work)?;
    crate::install_registry::claim(root, work, crate::install_registry::Scope::Upgrade)?;
    Ok(locks)
}

pub fn remove(root: &Path, work: &Path, version: &str, typed: &str, allow: bool) -> Result<()> {
    let _locks = guard(root, work)?;
    crate::component_swap::authorize_retained_delete(root, Some(typed), allow, "kept PHP")?;
    let path = version_path(root, version)?;
    // Capture rejects links inside the tree before guarded deletion starts.
    crate::file_inventory::FileInventory::capture(&path)?;
    let aside = crate::component_swap::set_aside_for_deletion(&path)?;
    crate::component_swap::close_then_delete(Some(aside), || Ok(()))
}

/// Use the normal prepared-build checks, then install only the verified copy.
pub fn install(
    root: &Path,
    work: &Path,
    version: &str,
    typed: &str,
    allow: bool,
    confirm_end_of_life: bool,
) -> Result<PathBuf> {
    let _locks = guard(root, work)?;
    crate::component_swap::authorize_retained_delete(
        root,
        Some(typed),
        allow,
        "installing kept PHP",
    )?;
    let release = release::find_pinned(work, version)
        .ok_or_else(|| MigrateError::GateBlocked("pin and prepare this PHP build first".into()))?;
    parse_version(&release.version)?;
    if !(end_of_life_installs_requested() && confirm_end_of_life)
        && release::version_end_of_life_label(
            &release.version,
            work,
            chrono::Local::now().date_naive(),
        )
        .is_some()
    {
        return Err(MigrateError::GateBlocked(
            "this PHP line no longer gets security fixes".into(),
        ));
    }
    let current = inventory::installed_php_version(root)
        .ok_or_else(|| MigrateError::GateBlocked("couldn't read the active PHP version".into()))?;
    let prepared = switch::check_prepared(work, &release, root, &current)?;
    if !prepared.marker.test_server_passed {
        return Err(MigrateError::GateBlocked(
            "prepare this version with the test web server before installing it".into(),
        ));
    }
    let dest = require_unused(root, &release.version)?;
    std::fs::create_dir_all(root.join(DIRECTORY))?;
    // A unique sibling keeps a partial copy out of the installed version list.
    let temporary = root.join(format!("php-incoming-kept-{:016x}", rand::random::<u64>()));
    let result = (|| {
        prepare::copy_tree(&prepared.dir, &temporary)?;
        prepared.marker.verify_files(&temporary)?;
        prepared.marker.verify_source(root)?;
        crate::jobs::check_cancelled()?;
        crate::component_swap::rename_with_retry(
            &temporary,
            &dest,
            std::time::Duration::from_secs(30),
        )
    })();
    if result.is_err() && temporary.exists() {
        std::fs::remove_dir_all(&temporary).map_err(|e| {
            MigrateError::GateBlocked(format!(
                "installation failed; remove the partial copy {} ({e})",
                temporary.display()
            ))
        })?;
    }
    result?;
    Ok(dest)
}

/// Test with an isolated ini: kept ini paths intentionally name the future
/// active folder, and must not load extensions from the current active PHP.
pub(crate) fn check_target(
    root: &Path,
    work: &Path,
    target: &PhpVersion,
) -> Result<switch::Prepared> {
    check_target_against(root, work, target, &root.join("apache"))
}

fn check_target_against(
    root: &Path,
    work: &Path,
    target: &PhpVersion,
    apache: &Path,
) -> Result<switch::Prepared> {
    let dir = version_path(root, &target.to_string())?;
    let files = crate::file_inventory::FileInventory::capture(&dir)?;
    let scratch = work.join("php-kept-test");
    for sub in ["logs", "tmp", "htdocs"] {
        std::fs::create_dir_all(scratch.as_path().join(sub))?;
    }
    let ini = crate::error::read_text_file(&dir.join("php.ini"))?.0;
    let isolated = prepare::test_ini(&ini, &root.join("php"), &dir, scratch.as_path());
    let ini_path = scratch.as_path().join("php.ini");
    std::fs::write(&ini_path, isolated)?;
    let (path, _) = prepare::test_path_env(
        &std::env::var_os("PATH").unwrap_or_default(),
        &root.join("php"),
        &dir,
    );
    let env = inventory::ProbeEnv {
        path,
        cwd: scratch.as_path(),
    };
    let cli = inventory::probe_php(
        &dir.join("php.exe"),
        &["-c", &ini_path.to_string_lossy()],
        Some(&env),
    )?;
    if !cli.thread_safe
        || !cli.x64
        || !PhpVersion::parse(&cli.version).is_some_and(|v| v.same_release(target))
        || !cli.startup_messages.is_empty()
    {
        return Err(MigrateError::GateBlocked(format!("kept PHP {target} must be the matching x64 thread-safe build and start cleanly: {}. If Xdebug is enabled, install its matching DLL before switching", cli.startup_messages.join("; "))));
    }
    let extensions: Vec<_> = prepare::enabled_extensions(&ini)
        .iter()
        .map(|v| prepare::extension_file_name(v))
        .collect();
    let preloads: Vec<_> = prepare::shared_dlls(&apache.join("bin"), &dir, &extensions)
        .into_iter()
        .filter(|d| d.preload)
        .map(|d| d.name)
        .collect();
    let apache_config = super::preload::plan(root, &dir, &preloads)?;
    let conf = scratch.as_path().join("httpd.conf");
    std::fs::write(
        &conf,
        prepare::test_httpd_conf(
            apache,
            &dir,
            scratch.as_path(),
            8080,
            &apache_config.test_preloads,
        ),
    )?;
    let checked = prepare::apache_config_test(&apache.join("bin/httpd.exe"), &env, &conf);
    if !checked.ok {
        return Err(MigrateError::GateBlocked(format!(
            "Apache cannot load kept PHP {target}: {}",
            checked.output
        )));
    }
    Ok(switch::Prepared {
        marker: prepare::PreparedMarker {
            test_server_passed: false,
            version: target.to_string(),
            xampp_root: root.to_path_buf(),
            from_version: inventory::installed_php_version(root)
                .map(|v| v.to_string())
                .unwrap_or_default(),
            ready: true,
            preload: preloads,
            prepared_at: chrono::Utc::now(),
            files: Some(files),
            source_ini_sha256: Some(crate::hash::sha256_file(&root.join("php/php.ini"))?),
            source_apache_sha256: Some(crate::hash::sha256_file(
                &root.join("apache/conf/extra/httpd-xampp.conf"),
            )?),
            apache_config_sha256: Some(crate::hash::sha256_bytes(apache_config.after.as_bytes())),
            source_carry_over: Some(prepare::capture_carry_over_source(&root.join("php"))?),
        },
        dir,
        apache_config,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_php8_names_only_and_no_overwrite() {
        let base =
            std::env::temp_dir().join(format!("kept-php-path-test-{:016x}", rand::random::<u64>()));
        for name in [
            "../php",
            "8.3/../../php",
            "7.4.33",
            "8.3",
            "8.3.0RC1",
            "08.3.0",
            "8.3.0 ",
        ] {
            assert!(version_path(base.as_path(), name).is_err(), "{name}");
        }
        let dest = require_unused(base.as_path(), "8.3.36").unwrap();
        std::fs::create_dir_all(&dest).unwrap();
        assert!(require_unused(base.as_path(), "8.3.36").is_err());
        std::fs::write(base.as_path().join(DIRECTORY).join("8.2.35"), "file").unwrap();
        assert!(version_path(base.as_path(), "8.2.35").is_err());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn stray_entries_are_ignored_by_list_and_named_by_preflight() {
        let base = std::env::temp_dir().join(format!(
            "kept-php-stray-test-{:016x}",
            rand::random::<u64>()
        ));
        let (root, work) = (base.join("root"), base.join("work"));
        std::fs::create_dir_all(root.join(DIRECTORY).join("8.2.12-old")).unwrap();
        std::fs::write(root.join(DIRECTORY).join("desktop.ini"), "x").unwrap();
        std::fs::create_dir_all(&work).unwrap();
        let versions = list(&root, &work).unwrap();
        assert!(versions.kept.is_empty());
        assert_eq!(versions.ignored, ["8.2.12-old", "desktop.ini"]);
        // A valid name that is a file is still refused.
        std::fs::write(root.join(DIRECTORY).join("8.2.35"), "file").unwrap();
        assert!(list(&root, &work).is_err());
        std::fs::remove_file(root.join(DIRECTORY).join("8.2.35")).unwrap();
        let err = entry_version("8.2.12-old").unwrap_err().to_string();
        assert!(
            err.contains("php-versions\\8.2.12-old isn't a kept PHP version"),
            "{err}"
        );
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn carry_decision_refuses_setting_changes_and_missing_carried_files() {
        let base = std::env::temp_dir().join(format!(
            "kept-php-carry-test-{:016x}",
            rand::random::<u64>()
        ));
        let root = base.join("root");
        let work = base.join("work");
        let preview = base.join("preview");
        std::fs::create_dir_all(root.join(DIRECTORY).join("8.3.36")).unwrap();
        std::fs::write(root.join(DIRECTORY).join("8.3.36/php.ini"), "own settings").unwrap();
        let inventory =
            crate::file_inventory::FileInventory::capture(&root.join(DIRECTORY)).unwrap();
        prepare::copy_tree(&root.join(DIRECTORY), &preview.join(DIRECTORY)).unwrap();
        let record = CarryRecord {
            included: true,
            inventory: Some(inventory),
            versions: vec!["8.3.36".into()],
        };
        // A mismatched decision is refused regardless of this process's settings.
        let mismatched = CarryRecord {
            included: !carry_requested(),
            inventory: None,
            versions: vec![],
        };
        crate::safety_io::atomic_write(
            &carry_record_path(&work),
            &serde_json::to_vec(&mismatched).unwrap(),
        )
        .unwrap();
        assert!(verify_carry(&root, &work, &preview)
            .unwrap_err()
            .to_string()
            .contains("setting changed"));
        crate::safety_io::atomic_write(
            &carry_record_path(&work),
            &serde_json::to_vec(&record).unwrap(),
        )
        .unwrap();
        assert!(preview_note(&work).unwrap().unwrap().contains("8.3.36"));
        let record: CarryRecord = crate::safety_io::read_optional_json(&carry_record_path(&work))
            .unwrap()
            .unwrap();
        verify_carry_record(record, true, &root, &preview).unwrap();
        std::fs::remove_file(preview.join(DIRECTORY).join("8.3.36/php.ini")).unwrap();
        let record: CarryRecord = crate::safety_io::read_optional_json(&carry_record_path(&work))
            .unwrap()
            .unwrap();
        assert!(verify_carry_record(record, true, &root, &preview).is_err());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn backup_notes_record_inclusion_size_and_active_location() {
        let base = std::env::temp_dir().join(format!(
            "kept-php-backup-test-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(base.join(DIRECTORY).join("8.3.36")).unwrap();
        std::fs::write(base.join(DIRECTORY).join("8.3.36/php.ini"), "own settings").unwrap();
        let included = backup_note(&base, true).unwrap();
        let excluded = backup_note(&base, false).unwrap();
        assert!(
            included.contains("included and verified")
                && included.contains("12 bytes")
                && included.contains("files/php")
        );
        assert!(
            excluded.contains("excluded")
                && excluded.contains("8.3.36")
                && excluded.contains("cannot restore")
        );
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn environment_values_win_over_saved_settings_in_both_directions() {
        let off = setting_status(true, Some(" OFF ".into()));
        assert!(!off.enabled && off.from_env);
        let on = setting_status(false, Some("yes".into()));
        assert!(on.enabled && on.from_env);
        let absent = setting_status(true, None);
        assert!(absent.enabled && !absent.from_env);
        let invalid = setting_status(false, Some("maybe".into()));
        assert!(!invalid.enabled && !invalid.from_env);
    }

    #[test]
    fn removal_refuses_every_open_component_journal_before_touching_php() {
        let base = std::env::temp_dir().join(format!(
            "kept-php-guard-test-{:016x}",
            rand::random::<u64>()
        ));
        let root = base.join("root");
        let work = base.join("work");
        let target = root.join(DIRECTORY).join("8.3.36");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(target.join("php.ini"), "preserve").unwrap();
        for name in [
            switch::JOURNAL_FILE,
            super::super::settings_apply::JOURNAL_FILE,
            "mariadb-update-journal.json",
        ] {
            std::fs::write(work.join(name), r#"{"step":"started"}"#).unwrap();
            let error = remove(&root, &work, "8.3.36", &root.to_string_lossy(), true)
                .unwrap_err()
                .to_string();
            assert!(error.contains("still open"), "{error}");
            assert_eq!(
                std::fs::read_to_string(target.join("php.ini")).unwrap(),
                "preserve"
            );
            std::fs::remove_file(work.join(name)).unwrap();
        }
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    #[cfg(windows)]
    fn collection_junction_is_refused_without_touching_its_target() {
        let base = std::env::temp_dir().join(format!(
            "kept-php-junction-test-{:016x}",
            rand::random::<u64>()
        ));
        let root = base.join("root");
        let outside = base.join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("sentinel"), "preserve").unwrap();
        let linked = root.join(DIRECTORY);
        let output = crate::platform::command("cmd.exe")
            .args(["/C", "mklink", "/J"])
            .arg(&linked)
            .arg(&outside)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(version_path(&root, "8.3.36").is_err());
        assert_eq!(
            std::fs::read_to_string(outside.join("sentinel")).unwrap(),
            "preserve"
        );
        std::fs::remove_dir(&linked).unwrap();
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    #[ignore = "copies two supplied disposable PHP builds and starts an isolated loopback Apache; set XTB_KEPT_TEST_SOURCE and XTB_KEPT_TEST_TARGET"]
    fn real_kept_switch_both_ways_rollback_and_remove() {
        use super::super::test_instance::{self, ApacheControl, InstanceApache};
        let source = PathBuf::from(std::env::var_os("XTB_KEPT_TEST_SOURCE").expect("source XAMPP"));
        let target_php =
            PathBuf::from(std::env::var_os("XTB_KEPT_TEST_TARGET").expect("target PHP folder"));
        let base = std::path::absolute(
            std::env::temp_dir().join(format!("kept-php-live-{:016x}", rand::random::<u64>())),
        )
        .unwrap();
        let root = base.join("xampp");
        let work = base.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        // Build a lean source from programs only: archived fixtures can contain
        // stale config paths, which the normal test-instance guard must refuse.
        let lean = base.join("source");
        for directory in ["apache/bin", "apache/modules", "php"] {
            prepare::copy_tree(&source.join(directory), &lean.join(directory)).unwrap();
        }
        for directory in ["apache/conf/extra", "apache/logs", "mysql", "htdocs", "tmp"] {
            std::fs::create_dir_all(lean.join(directory)).unwrap();
        }
        std::fs::copy(
            source.join("apache/conf/mime.types"),
            lean.join("apache/conf/mime.types"),
        )
        .unwrap();
        let forward = lean.to_string_lossy().replace('\\', "/");
        std::fs::write(lean.join("apache/conf/httpd.conf"), format!(
            "ServerRoot \"{forward}/apache\"\nListen 127.0.0.1:{port}\nServerName localhost\n\
             LoadModule authz_core_module modules/mod_authz_core.so\n\
             LoadModule dir_module modules/mod_dir.so\n\
             LoadModule mime_module modules/mod_mime.so\n\
             Include conf/extra/httpd-xampp.conf\n\
             TypesConfig conf/mime.types\nDocumentRoot \"{forward}/htdocs\"\n\
             <Directory \"{forward}/htdocs\">\nRequire all granted\nDirectoryIndex index.php\n</Directory>\n\
             <FilesMatch \"\\.php$\">\nSetHandler application/x-httpd-php\n</FilesMatch>\n\
             ErrorLog logs/error.log\nPidFile logs/httpd.pid\n"
        )).unwrap();
        std::fs::write(lean.join("apache/conf/extra/httpd-xampp.conf"), format!(
            "LoadFile \"{forward}/php/php8ts.dll\"\nLoadFile \"{forward}/php/libpq.dll\"\n\
             LoadFile \"{forward}/php/libsqlite3.dll\"\n\
             LoadModule php_module \"{forward}/php/php8apache2_4.dll\"\nPHPIniDir \"{forward}/php\"\n"
        )).unwrap();
        std::fs::write(
            lean.join("php/php.ini"),
            format!("memory_limit=128M\ndate.timezone=UTC\nextension_dir=\"{forward}/php/ext\"\n"),
        )
        .unwrap();
        test_instance::create(&lean, &root, port, None).unwrap();
        let control = InstanceApache::for_root(&root).unwrap();
        struct Stop<'a>(&'a InstanceApache);
        impl Drop for Stop<'_> {
            fn drop(&mut self) {
                let _ = self.0.stop();
            }
        }
        let _stop = Stop(&control);
        let active = inventory::installed_php_version(&root).unwrap();
        let incoming = inventory::probe_php(&target_php.join("php.exe"), &["-n"], None)
            .unwrap()
            .version;
        let target = parse_version(&incoming).unwrap();
        assert!(!active.same_release(&target));
        let dest = require_unused(&root, &incoming).unwrap();
        prepare::copy_tree(&target_php, &dest).unwrap();
        std::fs::write(
            dest.join("php.ini"),
            format!(
                "memory_limit=256M\ndate.timezone=UTC\nextension_dir=\"{}/php/ext\"\n",
                root.to_string_lossy().replace('\\', "/")
            ),
        )
        .unwrap();
        let target_ini = std::fs::read(dest.join("php.ini")).unwrap();
        if root.join("htdocs/dashboard").exists() {
            std::fs::remove_dir_all(root.join("htdocs/dashboard")).unwrap();
        }
        std::fs::write(
            root.join("htdocs/index.php"),
            "<?php echo 'kept PHP qualification';",
        )
        .unwrap();
        control.start().unwrap();
        let typed = root.to_string_lossy();
        let perform = |version: &str| {
            switch::run_kept_php_switch(switch::SwitchOptions {
                xampp_root: Some(&root),
                work_root: &work,
                version,
                auto_rollback: true,
                typed_root: &typed,
                allow_production_writes: false,
            })
            .unwrap()
        };
        let first = perform(&incoming);
        assert!(
            matches!(first.outcome, switch::SwitchOutcome::Switched),
            "{first:?}"
        );
        assert!(first.pages_compared > 0);
        assert_eq!(std::fs::read(root.join("php/php.ini")).unwrap(), target_ini);
        switch::finalize(Some(&root), &work, None, false, false).unwrap();
        let second = perform(&active.to_string());
        assert!(
            matches!(second.outcome, switch::SwitchOutcome::Switched),
            "{second:?}"
        );
        switch::finalize(Some(&root), &work, None, false, false).unwrap();
        let id = target.major * 10000 + target.minor * 100 + target.patch;
        std::fs::write(root.join("htdocs/index.php"), format!("<?php if (PHP_VERSION_ID === {id}) {{ http_response_code(500); }} echo 'rollback qualification';")).unwrap();
        let failed = perform(&incoming);
        assert!(
            matches!(failed.outcome, switch::SwitchOutcome::RolledBack { .. }),
            "{failed:?}"
        );
        assert_eq!(inventory::installed_php_version(&root).unwrap(), active);
        assert_eq!(std::fs::read(dest.join("php.ini")).unwrap(), target_ini);
        remove(&root, &work, &incoming, &typed, false).unwrap();
        assert!(!dest.exists());
        control.stop().unwrap();
        println!("Kept PHP live qualification passed at {}", base.display());
    }
}
