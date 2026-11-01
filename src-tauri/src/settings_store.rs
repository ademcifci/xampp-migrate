use std::path::{Path, PathBuf};

use crate::state::AppSettings;

const FILE_NAME: &str = "xampp-toolbox-ui-settings.json";
const POINTER_FILE_NAME: &str = "last-work-root.json";

/// Fixed, work-root-independent location used only to remember which
/// work_root the real settings file lives under across app restarts.
fn pointer_path() -> PathBuf {
    match std::env::var("APPDATA") {
        Ok(appdata) => Path::new(&appdata).join("xampp-toolbox").join(POINTER_FILE_NAME),
        Err(_) => PathBuf::from(POINTER_FILE_NAME),
    }
}

pub fn save_last_work_root(work_root: &str) {
    let path = pointer_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let json = serde_json::json!({ "work_root": work_root });
    if let Ok(text) = serde_json::to_string_pretty(&json) {
        let _ = std::fs::write(path, text);
    }
}

pub fn load_last_work_root() -> Option<String> {
    let raw = std::fs::read_to_string(pointer_path()).ok()?;
    let value: serde_json::Value = serde_json::from_str(&raw).ok()?;
    value.get("work_root")?.as_str().map(String::from)
}

pub fn load(work_root: &str) -> Option<AppSettings> {
    let path = Path::new(work_root).join(FILE_NAME);
    if !path.is_file() {
        return None;
    }
    let raw = std::fs::read_to_string(&path).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Loads saved UI settings, or creates and persists defaults for a new work root
/// (including a staged XAMPP version from pinned releases and, when online, the feed).
pub fn load_or_create(work_root: &str) -> AppSettings {
    if let Some(settings) = load(work_root) {
        return settings;
    }
    let mut settings = AppSettings::default();
    settings.work_root = work_root.to_string();
    let root = Path::new(work_root);
    settings.staged_version = xampp_toolbox::release::suggest_staged_version(root);
    if let Ok(feed) = xampp_toolbox::release_discovery::fetch_available_versions() {
        if let Some(latest) = feed
            .iter()
            .max_by_key(|r| xampp_toolbox::release::version_key(&r.version))
        {
            if xampp_toolbox::release::version_key(&latest.version)
                > xampp_toolbox::release::version_key(&settings.staged_version)
            {
                settings.staged_version = latest.version.clone();
            }
        }
    }
    let _ = save(work_root, &settings);
    settings
}

pub fn save(work_root: &str, settings: &AppSettings) -> Result<(), String> {
    let dir = Path::new(work_root);
    if let Some(root) = settings.xampp_root.as_ref().filter(|s| !s.trim().is_empty()) {
        xampp_toolbox::safety_io::separate(Path::new(root), dir).map_err(|e| e.to_string())?;
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let path = dir.join(FILE_NAME);
    let json = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    xampp_toolbox::safety_io::atomic_write(&path, json.as_bytes()).map_err(|e| e.to_string())?;
    Ok(())
}
