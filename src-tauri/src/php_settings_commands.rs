//! Commands for the shared PHP settings review and recovery.
use crate::commands::{
    component_allow_production_writes, explicit_xampp_root_setting, map_err, run_job,
};
use crate::state::AppState;
use serde::Serialize;
use std::path::PathBuf;
use tauri::{AppHandle, State};
use xampp_toolbox::php_update::{settings, settings_apply, xdebug};

#[derive(Serialize)]
pub struct SettingsStatus {
    root: Option<PathBuf>,
    journal: Option<settings_apply::Journal>,
    error: Option<String>,
}

#[tauri::command]
pub async fn php_settings_read(
    state: State<'_, AppState>,
) -> Result<settings::SettingsView, String> {
    let root = explicit_xampp_root_setting(&state)?;
    tauri::async_runtime::spawn_blocking(move || settings::read(&root).map_err(map_err))
        .await
        .map_err(|e| e.to_string())?
}
#[tauri::command]
pub async fn php_settings_review(
    state: State<'_, AppState>,
    changes: settings::SettingsChanges,
    expected_hash: String,
) -> Result<settings::PreparedSettings, String> {
    let root = explicit_xampp_root_setting(&state)?;
    tauri::async_runtime::spawn_blocking(move || {
        settings::prepare(&root, &changes, &expected_hash).map_err(map_err)
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
pub async fn php_xdebug_status(state: State<'_, AppState>) -> Result<xdebug::XdebugStatus, String> {
    let root = explicit_xampp_root_setting(&state)?;
    let work = state.work_root();
    tauri::async_runtime::spawn_blocking(move || xdebug::status(&root, &work).map_err(map_err))
        .await
        .map_err(|e| e.to_string())?
}
#[tauri::command]
pub async fn php_settings_status(state: State<'_, AppState>) -> Result<SettingsStatus, String> {
    let work = state.work_root();
    let configured = explicit_xampp_root_setting(&state).ok();
    tauri::async_runtime::spawn_blocking(move || match settings_apply::load_journal(&work) {
        Ok(journal) => {
            let root = journal
                .as_ref()
                .filter(|j| j.is_open())
                .map(|j| j.xampp_root.clone())
                .or(configured);
            SettingsStatus {
                root,
                journal: journal.filter(|j| j.is_open()),
                error: None,
            }
        }
        Err(e) => SettingsStatus {
            root: configured,
            journal: None,
            error: Some(e.to_string()),
        },
    })
    .await
    .map_err(|e| e.to_string())
}
#[tauri::command]
pub async fn php_settings_apply(
    app: AppHandle,
    state: State<'_, AppState>,
    typed_path: String,
    expected_hash: String,
    changes: settings::SettingsChanges,
) -> Result<settings_apply::SettingsReport, String> {
    let root = explicit_xampp_root_setting(&state)?;
    let work = state.work_root();
    let allowed = component_allow_production_writes(&state, &work, &typed_path, &root)?;
    run_job(app, &state, move || {
        settings_apply::apply(&root, &work, &typed_path, &expected_hash, &changes, allowed)
            .map_err(map_err)
    })
    .await
}
#[tauri::command]
pub async fn php_settings_recover(
    app: AppHandle,
    state: State<'_, AppState>,
    typed_path: String,
) -> Result<settings_apply::SettingsReport, String> {
    let work = state.work_root();
    let journal = settings_apply::load_journal(&work)
        .map_err(map_err)?
        .ok_or("No PHP settings recovery is available")?;
    let root = journal.xampp_root;
    let allowed = component_allow_production_writes(&state, &work, &typed_path, &root)?;
    run_job(app, &state, move || {
        settings_apply::recover(&root, &work, &typed_path, allowed).map_err(map_err)
    })
    .await
}
