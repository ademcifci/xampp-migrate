//! Component inspection, cancellable work-folder jobs and read-only storage
//! qualification. No live install mutation; storage credentials are transient.
use crate::commands::run_job;
use crate::state::AppState;
use tauri::{AppHandle, State};
use xampp_migrate::phpmyadmin_update::{artifact, inventory, prepare, release, storage, web_check};

#[tauri::command]
pub async fn phpmyadmin_check(
    state: State<'_, AppState>,
) -> Result<inventory::CheckReport, String> {
    let root = state.xampp_root();
    let work = state.work_root();
    tauri::async_runtime::spawn_blocking(move || {
        inventory::check(root.as_deref(), &work).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn phpmyadmin_list_releases(
    state: State<'_, AppState>,
    online: bool,
) -> Result<release::ReleaseChoices, String> {
    let work = state.work_root();
    tauri::async_runtime::spawn_blocking(move || {
        release::choices(&work, online).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn phpmyadmin_pin_release(
    app: AppHandle,
    state: State<'_, AppState>,
    version: String,
) -> Result<artifact::PinReport, String> {
    let work = state.work_root();
    let root = state.xampp_root();
    run_job(app, &state, move || {
        if let Some(root) = root {
            xampp_migrate::safety_io::separate(&root, &work).map_err(|e| e.to_string())?;
        }
        artifact::pin(&work, &version, true).map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub async fn phpmyadmin_download(
    app: AppHandle,
    state: State<'_, AppState>,
    version: String,
) -> Result<artifact::DownloadReport, String> {
    let work = state.work_root();
    let root = state.xampp_root();
    run_job(app, &state, move || {
        if let Some(root) = root {
            xampp_migrate::safety_io::separate(&root, &work).map_err(|e| e.to_string())?;
        }
        artifact::download(&work, &version).map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub async fn phpmyadmin_prepare(
    app: AppHandle,
    state: State<'_, AppState>,
    version: String,
    offline: bool,
    fix_cookie_secret: bool,
    allow_unsupported_php: bool,
) -> Result<prepare::PrepareReport, String> {
    let root = state.xampp_root();
    let work = state.work_root();
    run_job(app, &state, move || {
        prepare::prepare(prepare::PrepareOptions {
            xampp_root: root.as_deref(),
            work_root: &work,
            version: &version,
            offline,
            fix_cookie_secret,
            allow_unsupported_php,
        })
        .map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub async fn component_versions(
    state: State<'_, AppState>,
) -> Result<inventory::ComponentVersions, String> {
    let root = state.xampp_root();
    tauri::async_runtime::spawn_blocking(move || {
        inventory::component_versions(root.as_deref()).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn phpmyadmin_web_check(
    app: AppHandle,
    state: State<'_, AppState>,
    version: String,
) -> Result<web_check::WebCheckReport, String> {
    let root = state.xampp_root();
    let work = state.work_root();
    run_job(app, &state, move || {
        web_check::check(web_check::WebCheckOptions {
            xampp_root: root.as_deref(), work_root: &work, version: &version, port: 8189,
        }).map_err(|e| e.to_string())
    }).await
}

#[tauri::command]
pub async fn phpmyadmin_storage_check(
    app: AppHandle,
    state: State<'_, AppState>,
    version: String,
    root_password: Option<String>,
) -> Result<storage::StorageReport, String> {
    let root = state.xampp_root();
    let work = state.work_root();
    run_job(app, &state, move || {
        storage::check(storage::StorageOptions {
            xampp_root: root.as_deref(), work_root: &work, version: &version,
            root_password: root_password.as_deref(),
        }).map_err(|e| e.to_string())
    }).await
}
