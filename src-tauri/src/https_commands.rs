//! IPC for Local HTTPS. Thin on purpose: the work is in
//! `xampp_toolbox::local_https`. See docs/LOCAL_HTTPS_PLAN.md.

use tauri::{AppHandle, State};
use xampp_toolbox::local_https::{
    self, ApplyReport, HttpsPlan, HttpsState, HttpsStatus, RemoveReport, TrustScope,
};

use crate::commands::{
    component_allow_production_writes, explicit_xampp_root_setting, map_err, run_job,
};
use crate::state::AppState;

fn parts_https_root(state: &AppState) -> Result<std::path::PathBuf, String> {
    let root = explicit_xampp_root_setting(state)?;
    local_https::reject_stale_work_root_install(&state.work_root(), &root, "Local HTTPS")
        .map_err(map_err)?;
    Ok(root)
}

/// HTTPS virtual hosts, their certificates, names on offer, and what this
/// tool set up. Runs XAMPP's openssl.exe, so off the UI thread. Reads only.
#[tauri::command]
pub async fn https_status(state: State<'_, AppState>) -> Result<HttpsStatus, String> {
    let root = parts_https_root(&state)?;
    let work_root = state.work_root();
    tauri::async_runtime::spawn_blocking(move || local_https::status(Some(&root), &work_root))
        .await
        .map_err(|e| e.to_string())
}

/// Which virtual hosts these names would change. Reads Apache's config, so
/// off the UI thread. Reads only.
#[tauri::command]
pub async fn https_plan(
    state: State<'_, AppState>,
    names: Vec<String>,
) -> Result<HttpsPlan, String> {
    let root = parts_https_root(&state)?;
    tauri::async_runtime::spawn_blocking(move || {
        local_https::plan(Some(&root), &names).map_err(map_err)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The XAMPP folder the typed confirmation has to match.
fn install_root(state: &AppState) -> Result<std::path::PathBuf, String> {
    parts_https_root(state)
}

#[tauri::command]
pub async fn https_recover_configuration(
    app: AppHandle,
    state: State<'_, AppState>,
    typed_path: String,
) -> Result<bool, String> {
    let work = state.work_root();
    let root = explicit_xampp_root_setting(&state)?;
    let allow = component_allow_production_writes(&state, &work, &typed_path, &root)?;
    run_job(app, &state, move || {
        let control =
            xampp_toolbox::php_update::switch::apache_control(&root, allow).map_err(map_err)?;
        let _root = xampp_toolbox::safety_io::operation_lock(&root).map_err(|e| e.to_string())?;
        let _work = xampp_toolbox::safety_io::operation_lock(&work).map_err(|e| e.to_string())?;
        let hosts = xampp_toolbox::local_sites::hosts::system_path();
        let _hosts = xampp_toolbox::safety_io::operation_lock(&hosts).map_err(|e| e.to_string())?;
        xampp_toolbox::local_config::restore_pending(&root, &work, &hosts, control.as_ref())
            .map_err(map_err)
    })
    .await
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
    let allow_writes = component_allow_production_writes(&state, &work_root, &typed_path, &root)?;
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
pub async fn https_trust(
    app: AppHandle,
    state: State<'_, AppState>,
    scope: TrustScope,
) -> Result<HttpsState, String> {
    let work_root = state.work_root();
    run_job(app, &state, move || {
        local_https::trust(&work_root, scope).map_err(map_err)
    })
    .await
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
    // Pending trust cleanup changes no install file and works after the
    // install was moved or removed.
    if local_https::removal_pending(&work_root).map_err(map_err)? {
        return run_job(app, &state, move || {
            local_https::remove(None, &work_root, false).map_err(map_err)
        })
        .await;
    }
    let root = install_root(&state)?;
    let allow_writes = component_allow_production_writes(&state, &work_root, &typed_path, &root)?;
    run_job(app, &state, move || {
        local_https::remove(Some(&root), &work_root, allow_writes).map_err(map_err)
    })
    .await
}
