use tauri::AppHandle;
use tauri_plugin_opener::OpenerExt;
use xampp_toolbox::diagnostics;

#[derive(serde::Serialize)]
pub struct AppVersion {
    pub version: String,
    pub commit: String,
}

#[tauri::command]
pub fn app_version() -> AppVersion {
    AppVersion {
        version: diagnostics::build_version().to_string(),
        commit: diagnostics::build_commit().to_string(),
    }
}

#[tauri::command]
pub fn diagnostic_status() -> Option<diagnostics::Status> {
    diagnostics::status()
}

#[tauri::command]
pub fn diagnostic_event(event: String, operation: String, message: String, secrets: Vec<String>) {
    diagnostics::register_secrets(&secrets);
    diagnostics::record(&event, &operation, &message);
}

/// Only when asked: one request to GitHub for the latest release's version.
#[tauri::command]
pub async fn check_for_update() -> Result<xampp_toolbox::update_check::UpdateCheck, String> {
    tauri::async_runtime::spawn_blocking(|| {
        xampp_toolbox::update_check::check(env!("CARGO_PKG_VERSION")).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn open_diagnostic_folder(app: AppHandle) -> Result<(), String> {
    let status = diagnostics::status().ok_or("diagnostics are not initialized")?;
    let parent = status.path.parent().ok_or("log folder is unavailable")?;
    app.opener()
        .open_path(parent.to_string_lossy(), None::<&str>)
        .map_err(|e| e.to_string())
}
