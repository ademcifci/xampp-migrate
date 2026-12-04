use std::path::{Path, PathBuf};

use crate::state::AppSettings;

const FILE_NAME: &str = "xampp-toolbox-ui-settings.json";
const POINTER_FILE_NAME: &str = "last-work-root.json";

/// Fixed, work-root-independent location used only to remember which
/// work_root the real settings file lives under across app restarts.
fn pointer_path_from(appdata: Option<std::ffi::OsString>) -> Option<PathBuf> {
    appdata
        .filter(|a| !a.is_empty())
        .map(|a| Path::new(&a).join("xampp-toolbox").join(POINTER_FILE_NAME))
}

/// Without `APPDATA` there is no fixed place: a file in whatever folder the
/// app happened to start in could be some other run's pointer, so none is
/// read or written (the next launch then uses the default work folder).
fn pointer_path() -> Option<PathBuf> {
    pointer_path_from(std::env::var_os("APPDATA"))
}

pub fn save_last_work_root(work_root: &str) -> Result<(), String> {
    let Some(path) = pointer_path() else {
        xampp_toolbox::diagnostics::record(
            "work_root_pointer_unavailable",
            "desktop",
            "APPDATA isn't set, so the last work folder isn't remembered for the next launch",
        );
        return Ok(());
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let json = serde_json::json!({ "work_root": work_root });
    let text = serde_json::to_string_pretty(&json).map_err(|e| e.to_string())?;
    xampp_toolbox::safety_io::atomic_write(&path, text.as_bytes()).map_err(|e| e.to_string())
}

pub fn load_last_work_root() -> Option<String> {
    let raw = std::fs::read_to_string(pointer_path()?).ok()?;
    let value: serde_json::Value = serde_json::from_str(&raw).ok()?;
    value.get("work_root")?.as_str().map(String::from)
}

pub fn load(work_root: &str) -> Option<AppSettings> {
    let path = Path::new(work_root).join(FILE_NAME);
    if !path.is_file() {
        return None;
    }
    let raw = std::fs::read_to_string(&path).ok()?;
    let mut settings: AppSettings = serde_json::from_str(&raw).ok()?;
    // Production opt-ins live in memory only, even if the file was edited.
    settings.allow_production_cutover = false;
    settings.allow_production_readonly_access = false;
    migrate_old_htdocs_defaults(&mut settings);
    Some(settings)
}

/// Before 2.0.11 the defaults were depth 12 and 100,000 files, and every
/// settings file stored them whether or not anyone chose them. That exact
/// pair is read as "the default", so the new defaults apply; any other
/// value someone set is kept.
fn migrate_old_htdocs_defaults(settings: &mut AppSettings) {
    if settings.htdocs_reconcile_depth == 12 && settings.htdocs_reconcile_max_files == 100_000 {
        settings.htdocs_reconcile_depth =
            xampp_toolbox::file_inventory::HTDOCS_RECONCILE_DEFAULT_DEPTH;
        settings.htdocs_reconcile_max_files =
            xampp_toolbox::file_inventory::HTDOCS_RECONCILE_DEFAULT_MAX_FILES;
    }
}

/// Settings exactly as written to disk: without the in-memory-only
/// production opt-ins.
fn persisted_json(settings: &AppSettings) -> Result<String, String> {
    let mut value = serde_json::to_value(settings).map_err(|e| e.to_string())?;
    if let Some(map) = value.as_object_mut() {
        map.remove("allow_production_cutover");
        map.remove("allow_production_readonly_access");
    }
    serde_json::to_string_pretty(&value).map_err(|e| e.to_string())
}

/// Loads saved UI settings, or creates and persists defaults for a new work root
/// (staged version from pinned releases only; online feed refresh is via
/// `list_available_releases_online` in the UI, not at startup).
pub fn load_or_create(work_root: &str) -> AppSettings {
    if let Some(settings) = load(work_root) {
        return settings;
    }
    let root = Path::new(work_root);
    let settings = AppSettings {
        work_root: work_root.to_string(),
        staged_version: xampp_toolbox::release::suggest_staged_version(root),
        ..Default::default()
    };
    // An unreadable file is kept aside for inspection, never overwritten.
    let path = root.join(FILE_NAME);
    if path.is_file() {
        let aside = root.join(format!(
            "{FILE_NAME}.corrupt-{}",
            chrono::Utc::now().format("%Y%m%d-%H%M%S")
        ));
        if let Err(e) = std::fs::rename(&path, &aside) {
            xampp_toolbox::diagnostics::record(
                "settings_unreadable",
                "desktop",
                &format!("{} is unreadable and could not be moved aside ({e}); using defaults without saving", path.display()),
            );
            return settings;
        }
        xampp_toolbox::diagnostics::record(
            "settings_unreadable",
            "desktop",
            &format!(
                "{} was unreadable; kept as {} and replaced with defaults",
                path.display(),
                aside.display()
            ),
        );
    }
    let _ = save(work_root, &settings);
    settings
}

pub fn save(work_root: &str, settings: &AppSettings) -> Result<(), String> {
    let dir = Path::new(work_root);
    if let Some(root) = settings
        .xampp_root
        .as_ref()
        .filter(|s| !s.trim().is_empty())
    {
        xampp_toolbox::safety_io::separate(Path::new(root), dir).map_err(|e| e.to_string())?;
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let path = dir.join(FILE_NAME);
    let json = persisted_json(settings)?;
    xampp_toolbox::safety_io::atomic_write(&path, json.as_bytes()).map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn htdocs_reconcile_limits_round_trip_in_settings_file() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("xampp-toolbox-settings-htdocs-{nanos}"));
        let work = dir.to_string_lossy().to_string();
        let settings = AppSettings {
            work_root: work.clone(),
            htdocs_reconcile_depth: 24,
            htdocs_reconcile_max_files: 250_000,
            ..AppSettings::default()
        };
        save(&work, &settings).unwrap();
        let loaded = load(&work).unwrap();
        assert_eq!(loaded.htdocs_reconcile_depth, 24);
        assert_eq!(loaded.htdocs_reconcile_max_files, 250_000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_old_default_htdocs_limits_saved_by_earlier_versions_become_the_new_defaults() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("xampp-toolbox-settings-old-htdocs-{nanos}"));
        let work = dir.to_string_lossy().to_string();
        let old = AppSettings {
            work_root: work.clone(),
            htdocs_reconcile_depth: 12,
            htdocs_reconcile_max_files: 100_000,
            ..AppSettings::default()
        };
        save(&work, &old).unwrap();
        let loaded = load(&work).unwrap();
        assert_eq!(
            loaded.htdocs_reconcile_depth,
            xampp_toolbox::file_inventory::HTDOCS_RECONCILE_DEFAULT_DEPTH
        );
        assert_eq!(
            loaded.htdocs_reconcile_max_files,
            xampp_toolbox::file_inventory::HTDOCS_RECONCILE_DEFAULT_MAX_FILES
        );
        // A value someone chose is kept, even if one half matches.
        let chosen = AppSettings {
            htdocs_reconcile_depth: 12,
            htdocs_reconcile_max_files: 300_000,
            ..old
        };
        save(&work, &chosen).unwrap();
        let loaded = load(&work).unwrap();
        assert_eq!(loaded.htdocs_reconcile_depth, 12);
        assert_eq!(loaded.htdocs_reconcile_max_files, 300_000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn operator_bool_flags_round_trip_in_settings_file() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("xampp-toolbox-settings-flags-{nanos}"));
        let work = dir.to_string_lossy().to_string();
        let settings = AppSettings {
            work_root: work.clone(),
            full_snapshot_inventory: true,
            quick_htdocs_promote_check: true,
            keep_old_dashboard: true,
            check_patch_releases: true,
            allow_remote_health_urls: true,
            ..AppSettings::default()
        };
        save(&work, &settings).unwrap();
        let loaded = load(&work).unwrap();
        assert!(loaded.full_snapshot_inventory);
        assert!(loaded.quick_htdocs_promote_check);
        assert!(loaded.keep_old_dashboard);
        assert!(loaded.check_patch_releases);
        // A settings file from before the option existed keeps the full check.
        let old: AppSettings = serde_json::from_str(&format!(
            r#"{{"work_root":{},"xampp_root":null,"staged_version":"8.2.0","rollback_root":""}}"#,
            serde_json::to_string(&work).unwrap()
        ))
        .unwrap();
        assert!(!old.quick_htdocs_promote_check);
        assert!(!old.keep_old_dashboard);
        assert!(!old.check_patch_releases);
        assert!(loaded.allow_remote_health_urls);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn production_opt_ins_are_never_written_or_reloaded() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("xampp-toolbox-settings-{nanos}"));
        let work = dir.to_string_lossy().to_string();
        let settings = AppSettings {
            work_root: work.clone(),
            allow_production_cutover: true,
            allow_production_readonly_access: true,
            ..Default::default()
        };
        save(&work, &settings).unwrap();
        let raw = std::fs::read_to_string(dir.join(FILE_NAME)).unwrap();
        assert!(!raw.contains("allow_production"), "{raw}");

        // A hand-edited file can't turn them on either.
        std::fs::write(
            dir.join(FILE_NAME),
            raw.replacen(
                '{',
                r#"{"allow_production_cutover": true, "allow_production_readonly_access": true,"#,
                1,
            ),
        )
        .unwrap();
        let loaded = load(&work).unwrap();
        assert!(!loaded.allow_production_cutover && !loaded.allow_production_readonly_access);

        // The UI still receives them while the app runs.
        let ipc = serde_json::to_value(&settings).unwrap();
        assert_eq!(ipc["allow_production_cutover"], true);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unreadable_settings_are_kept_aside_not_overwritten() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("xampp-toolbox-settings-corrupt-{nanos}"));
        std::fs::create_dir_all(&dir).unwrap();
        let work = dir.to_string_lossy().to_string();
        std::fs::write(dir.join(FILE_NAME), "{ not json").unwrap();

        let settings = load_or_create(&work);
        assert_eq!(settings.work_root, work);
        let kept: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(&format!("{FILE_NAME}.corrupt-"))
            })
            .collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(
            std::fs::read_to_string(kept[0].path()).unwrap(),
            "{ not json"
        );
        assert!(load(&work).is_some(), "defaults were saved in its place");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_last_work_folder_pointer_needs_a_fixed_location() {
        assert_eq!(pointer_path_from(None), None);
        assert_eq!(pointer_path_from(Some(std::ffi::OsString::new())), None);
        let path = pointer_path_from(Some(r"C:\Users\x\AppData\Roaming".into())).unwrap();
        assert!(path.ends_with(Path::new("xampp-toolbox").join(POINTER_FILE_NAME)));
        assert!(path.is_absolute());
    }
}
