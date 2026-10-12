use std::path::Path;

use crate::state::AppSettings;

const FILE_NAME: &str = "xampp-migrate-ui-settings.json";

pub fn load(work_root: &str) -> Option<AppSettings> {
    let path = Path::new(work_root).join(FILE_NAME);
    if !path.is_file() {
        return None;
    }
    let raw = std::fs::read_to_string(&path).ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn save(work_root: &str, settings: &AppSettings) -> Result<(), String> {
    let dir = Path::new(work_root);
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let path = dir.join(FILE_NAME);
    let json = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    std::fs::write(path, json).map_err(|e| e.to_string())?;
    Ok(())
}
