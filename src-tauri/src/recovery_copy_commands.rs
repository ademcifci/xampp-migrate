//! IPC for the recovery copy: reading back the data a rolled-back full
//! upgrade moved aside. Thin on purpose: the work is in
//! `xampp_toolbox::recovery_copy`. See docs/OPERATOR.md, "Getting data back
//! after a rollback". Root passwords arrive per call and are never stored.

use std::path::{Path, PathBuf};
use tauri::{AppHandle, State};
use tauri_plugin_opener::OpenerExt;
use xampp_toolbox::recovery_copy::{self, ExportReport, Overview, Status};

use crate::commands::{explicit_xampp_root_setting, map_err, register_password, run_job};
use crate::state::AppState;

fn password(value: Option<String>) -> Option<String> {
    let value = value.filter(|p| !p.is_empty());
    register_password(value.as_deref());
    value
}

/// What was rolled back, whether a copy exists or runs, earlier exports.
/// Reads only and never connects.
#[tauri::command]
pub async fn recovery_copy_overview(state: State<'_, AppState>) -> Result<Overview, String> {
    let work_root = state.work_root();
    tauri::async_runtime::spawn_blocking(move || recovery_copy::overview(&work_root))
        .await
        .map_err(|e| e.to_string())
}

/// Copies the moved-aside install's MariaDB into the work folder (first
/// time only), starts it on 127.0.0.1 and lists its databases.
#[tauri::command]
pub async fn recovery_copy_start(
    app: AppHandle,
    state: State<'_, AppState>,
    from: Option<String>,
    db_password: Option<String>,
) -> Result<Status, String> {
    let work_root = state.work_root();
    // Only used to refuse a source that is (or overlaps) the live install.
    let production = explicit_xampp_root_setting(&state).ok();
    let from = from
        .map(|f| f.trim().to_owned())
        .filter(|f| !f.is_empty())
        .map(PathBuf::from);
    let db_password = password(db_password);
    run_job(app, &state, move || {
        recovery_copy::start(
            &recovery_copy::StartOptions {
                work_root: &work_root,
                from: from.as_deref(),
                production_root: production.as_deref(),
                port: recovery_copy::DEFAULT_PORT,
            },
            db_password.as_deref(),
        )
        .map_err(map_err)
    })
    .await
}

#[tauri::command]
pub async fn recovery_copy_export(
    app: AppHandle,
    state: State<'_, AppState>,
    databases: Vec<String>,
    db_password: Option<String>,
) -> Result<ExportReport, String> {
    let work_root = state.work_root();
    let db_password = password(db_password);
    run_job(app, &state, move || {
        recovery_copy::export(&work_root, &databases, db_password.as_deref()).map_err(map_err)
    })
    .await
}

#[tauri::command]
pub async fn recovery_copy_stop(
    app: AppHandle,
    state: State<'_, AppState>,
    db_password: Option<String>,
) -> Result<(), String> {
    let work_root = state.work_root();
    let db_password = password(db_password);
    run_job(app, &state, move || {
        recovery_copy::stop(&work_root, db_password.as_deref()).map_err(map_err)
    })
    .await
}

#[tauri::command]
pub async fn recovery_copy_remove(
    app: AppHandle,
    state: State<'_, AppState>,
    db_password: Option<String>,
) -> Result<(), String> {
    let work_root = state.work_root();
    let db_password = password(db_password);
    run_job(app, &state, move || {
        recovery_copy::remove(&work_root, db_password.as_deref()).map_err(map_err)
    })
    .await
}

/// Opens an export folder in Explorer. Only folders under the work folder's
/// exports are opened.
#[tauri::command]
pub fn recovery_copy_open_export(
    app: AppHandle,
    state: State<'_, AppState>,
    dir: String,
) -> Result<(), String> {
    let exports = recovery_copy::exports_root(&state.work_root());
    let normalized = |p: &Path| xampp_toolbox::safety_io::normalized(p).map_err(|e| e.to_string());
    let dir = normalized(Path::new(&dir))?;
    if dir.parent() != Some(normalized(&exports)?.as_path()) || !dir.is_dir() {
        return Err("that isn't a recovery export folder".into());
    }
    app.opener()
        .open_path(dir.to_string_lossy(), None::<&str>)
        .map_err(|e| e.to_string())
}
