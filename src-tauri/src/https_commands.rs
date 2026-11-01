//! IPC for Local HTTPS. Thin on purpose: the work is in
//! `xampp_toolbox::local_https`. See docs/LOCAL_HTTPS_PLAN.md.

use tauri::{AppHandle, State};
use xampp_toolbox::local_https::{self, ApplyReport, HttpsPlan, HttpsState, HttpsStatus, RemoveReport, TrustScope};

use crate::commands::{component_production_writes_allowed, map_err, run_job};
use crate::state::AppState;

/// HTTPS virtual hosts, their certificates, names on offer, and what this
/// tool set up. Runs XAMPP's openssl.exe, so off the UI thread. Reads only.
#[tauri::command]
pub async fn https_status(state: State<'_, AppState>) -> Result<HttpsStatus, String> {
    let root = state.xampp_root();
    let work_root = state.work_root();
    tauri::async_runtime::spawn_blocking(move || local_https::status(root.as_deref(), &work_root))
        .await
        .map_err(|e| e.to_string())
}

/// Which virtual hosts these names would change. Reads Apache's config, so
/// off the UI thread. Reads only.
#[tauri::command]
pub async fn https_plan(state: State<'_, AppState>, names: Vec<String>) -> Result<HttpsPlan, String> {
    let root = state.xampp_root();
    tauri::async_runtime::spawn_blocking(move || local_https::plan(root.as_deref(), &names).map_err(map_err))
        .await
        .map_err(|e| e.to_string())?
}

/// The XAMPP folder the typed confirmation has to match.
fn install_root(state: &AppState) -> Result<std::path::PathBuf, String> {
    let work_root = state.work_root();
    let status = local_https::status(state.xampp_root().as_deref(), &work_root);
    if let Some(s) = status.state {
        return Ok(s.xampp_root);
    }
    status.xampp_root.ok_or_else(|| status.error.unwrap_or_else(|| "no XAMPP folder found".into()))
}

/// Makes the certificate, points Apache at it, restarts Apache and asks
/// Windows to trust it. Needs the same production-write opt-in as the
/// cutover wizard; administrator rights are checked by the library.
#[tauri::command]
pub async fn https_apply(
    app: AppHandle,
    state: State<'_, AppState>,
    names: Vec<String>,
    scope: TrustScope,
    typed_path: String,
) -> Result<ApplyReport, String> {
    let work_root = state.work_root();
    let root = install_root(&state)?;
    xampp_toolbox::php_update::switch::confirm_typed_root(&typed_path, &root).map_err(map_err)?;
    let allow_writes = component_production_writes_allowed(&state);
    run_job(app, &state, move || {
        local_https::apply(local_https::ApplyOptions {
            xampp_root: Some(&root),
            work_root: &work_root,
            names,
            scope,
            allow_production_writes: allow_writes,
            skip_trust: false,
            verify_served: true,
        })
        .map_err(map_err)
    })
    .await
}

/// Asks Windows (again) to trust the current certificate. Windows shows
/// its own confirmation for the current user's store.
#[tauri::command]
pub async fn https_trust(app: AppHandle, state: State<'_, AppState>, scope: TrustScope) -> Result<HttpsState, String> {
    let work_root = state.work_root();
    run_job(app, &state, move || local_https::trust(&work_root, scope).map_err(map_err)).await
}

/// Puts the previous HTTPS settings back and removes the certificate and
/// its trust. Same confirmation as applying.
#[tauri::command]
pub async fn https_remove(
    app: AppHandle,
    state: State<'_, AppState>,
    typed_path: String,
) -> Result<RemoveReport, String> {
    let work_root = state.work_root();
    let root = install_root(&state)?;
    xampp_toolbox::php_update::switch::confirm_typed_root(&typed_path, &root).map_err(map_err)?;
    let allow_writes = component_production_writes_allowed(&state);
    run_job(app, &state, move || local_https::remove(Some(&root), &work_root, allow_writes).map_err(map_err)).await
}
