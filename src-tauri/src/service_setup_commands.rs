use tauri::{AppHandle, State};
use xampp_toolbox::service_setup::{self, Report, Status};

use crate::commands::{explicit_xampp_root_setting, map_err, run_job};
use crate::state::AppState;

#[tauri::command]
pub async fn service_setup_status(state: State<'_, AppState>) -> Result<Status, String> {
    let root = explicit_xampp_root_setting(&state)?;
    let work = state.work_root();
    tauri::async_runtime::spawn_blocking(move || {
        service_setup::status(&root, &work).map_err(map_err)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn service_setup_install(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Report, String> {
    let root = explicit_xampp_root_setting(&state)?;
    let work = state.work_root();
    run_job(app, &state, move || {
        service_setup::install(&root, &work).map_err(map_err)
    })
    .await
}

#[tauri::command]
pub async fn service_setup_remove(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Report, String> {
    let root = explicit_xampp_root_setting(&state)?;
    let work = state.work_root();
    run_job(app, &state, move || {
        service_setup::remove(&root, &work).map_err(map_err)
    })
    .await
}
