use tauri::AppHandle;
use tauri_plugin_opener::OpenerExt;
use xampp_migrate::diagnostics;

#[tauri::command]
pub fn diagnostic_status() -> Option<diagnostics::Status> {
    diagnostics::status()
}

#[tauri::command]
pub fn diagnostic_event(event: String, operation: String, message: String, secrets: Vec<String>) {
    diagnostics::register_secrets(&secrets);
    diagnostics::record(&event, &operation, &message);
}

#[tauri::command]
pub fn open_diagnostic_folder(app: AppHandle) -> Result<(), String> {
    let status = diagnostics::status().ok_or("diagnostics are not initialized")?;
    let parent = status.path.parent().ok_or("log folder is unavailable")?;
    app.opener()
        .open_path(parent.to_string_lossy(), None::<&str>)
        .map_err(|e| e.to_string())
}
