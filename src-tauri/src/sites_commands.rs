//! IPC for Local domains. Thin on purpose: the work is in
//! `xampp_toolbox::local_sites`. See docs/LOCAL_DOMAINS_PLAN.md.

use std::path::PathBuf;
use tauri::{AppHandle, State};
use xampp_toolbox::local_https::TrustScope;
use xampp_toolbox::local_sites::{self, AddReport, RemoveReport, SiteCheck, SitesStatus};

use crate::commands::{component_production_writes_allowed, map_err, run_job};
use crate::state::AppState;

/// The local domains set up, `htdocs`'s folders, and the ports. Reads only.
#[tauri::command]
pub async fn sites_status(state: State<'_, AppState>) -> Result<SitesStatus, String> {
    let root = state.xampp_root();
    let work_root = state.work_root();
    tauri::async_runtime::spawn_blocking(move || local_sites::status(root.as_deref(), &work_root))
        .await
        .map_err(|e| e.to_string())
}

/// What adding the site would mean, and what's in the way. Reads only.
#[tauri::command]
pub async fn sites_check(
    state: State<'_, AppState>,
    domain: String,
    folder: String,
    https: bool,
    allow_outside_htdocs: bool,
) -> Result<SiteCheck, String> {
    let root = state.xampp_root();
    let work_root = state.work_root();
    tauri::async_runtime::spawn_blocking(move || {
        local_sites::check(
            root.as_deref(),
            &work_root,
            &domain,
            &PathBuf::from(folder),
            https,
            None,
            allow_outside_htdocs,
        )
        .map_err(map_err)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The XAMPP folder the typed confirmation has to match.
fn install_root(state: &AppState) -> Result<PathBuf, String> {
    let work_root = state.work_root();
    if let Some(s) = local_sites::load_state(&work_root) {
        return Ok(s.xampp_root);
    }
    let status = local_sites::status(state.xampp_root().as_deref(), &work_root);
    status.xampp_root.ok_or_else(|| status.error.unwrap_or_else(|| "no XAMPP folder found".into()))
}

/// Adds the site: Apache's settings, the hosts file, and with HTTPS the
/// certificate. Needs the same production-write opt-in as the cutover wizard
/// (settings + env, or wizard authorization); administrator rights are
/// checked by the library.
#[tauri::command]
pub async fn sites_add(
    app: AppHandle,
    state: State<'_, AppState>,
    domain: String,
    folder: String,
    https: bool,
    scope: TrustScope,
    typed_path: String,
    allow_outside_htdocs: bool,
) -> Result<AddReport, String> {
    let work_root = state.work_root();
    let root = install_root(&state)?;
    xampp_toolbox::php_update::switch::confirm_typed_root(&typed_path, &root).map_err(map_err)?;
    let allow_writes = component_production_writes_allowed(&state);
    run_job(app, &state, move || {
        local_sites::add(local_sites::AddOptions {
            xampp_root: Some(&root),
            work_root: &work_root,
            domain,
            folder: PathBuf::from(folder),
            https,
            scope,
            allow_production_writes: allow_writes,
            allow_outside_htdocs,
            hosts_file: None,
            skip_trust: false,
        })
        .map_err(map_err)
    })
    .await
}

/// Takes a site out again. Same confirmation as adding.
#[tauri::command]
pub async fn sites_remove(
    app: AppHandle,
    state: State<'_, AppState>,
    domain: String,
    typed_path: String,
) -> Result<RemoveReport, String> {
    let work_root = state.work_root();
    let root = install_root(&state)?;
    xampp_toolbox::php_update::switch::confirm_typed_root(&typed_path, &root).map_err(map_err)?;
    let allow_writes = component_production_writes_allowed(&state);
    run_job(app, &state, move || {
        local_sites::remove(Some(&root), &work_root, &domain, allow_writes, None).map_err(map_err)
    })
    .await
}
