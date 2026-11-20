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

/// Display-only inventory for the explicitly selected installation. Never
/// auto-detect a different stack or start component/version probe processes.
#[tauri::command]
pub async fn current_stack(
    state: tauri::State<'_, crate::state::AppState>,
) -> Result<Option<xampp_toolbox::current_stack::CurrentStack>, String> {
    if state.lock_current_job().is_some() {
        return Err(
            "An operation is running; stack versions will refresh when it finishes.".into(),
        );
    }
    let Some(root) = state.xampp_root() else {
        return Ok(None);
    };
    let snapshot = tauri::async_runtime::spawn_blocking(move || {
        if !xampp_toolbox::discover::is_probable_xampp(&root) {
            return Err(format!(
                "The selected XAMPP folder is unavailable: {}",
                root.display()
            ));
        }
        Ok(Some(xampp_toolbox::current_stack::read(&root)))
    })
    .await
    .map_err(|error| error.to_string())?;
    // Display reads must not take an installation mutation lock and make a
    // real update refuse. Discard a read if a job began while it was running.
    if state.lock_current_job().is_some() {
        return Err(
            "An operation is running; stack versions will refresh when it finishes.".into(),
        );
    }
    snapshot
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
pub fn open_third_party_notices(app: AppHandle) -> Result<(), String> {
    use tauri::Manager;
    let dir = app.path().resource_dir().map_err(|e| e.to_string())?;
    let path = dir.join(THIRD_PARTY_NOTICES);
    if !path.is_file() {
        return Err(format!(
            "{} isn't there. The installer puts it next to the app; for the portable app, it's published \
             with each release.",
            path.display()
        ));
    }
    app.opener()
        .open_path(path.to_string_lossy(), None::<&str>)
        .map_err(|e| e.to_string())
}

/// Installed beside the app (`bundle.resources` in `tauri.conf.json`).
const THIRD_PARTY_NOTICES: &str = "THIRD-PARTY-NOTICES.txt";

#[tauri::command]
pub fn open_diagnostic_folder(app: AppHandle) -> Result<(), String> {
    let status = diagnostics::status().ok_or("diagnostics are not initialized")?;
    let parent = status.path.parent().ok_or("log folder is unavailable")?;
    app.opener()
        .open_path(parent.to_string_lossy(), None::<&str>)
        .map_err(|e| e.to_string())
}
