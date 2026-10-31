//! Read-only component inspection. No credentials or mutation authorization.
use crate::state::AppState;
use tauri::State;
use xampp_migrate::phpmyadmin_update::{inventory, release};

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
pub async fn phpmyadmin_list_releases(online: bool) -> Result<release::ReleaseList, String> {
    tauri::async_runtime::spawn_blocking(move || release::list(online).map_err(|e| e.to_string()))
        .await
        .map_err(|e| e.to_string())?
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
