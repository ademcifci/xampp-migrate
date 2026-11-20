//! IPC for Local domains. Thin on purpose: the work is in
//! `xampp_toolbox::local_sites`. See docs/LOCAL_DOMAINS_PLAN.md.

use std::path::PathBuf;
use tauri::{AppHandle, State};
use xampp_toolbox::local_https::TrustScope;
use xampp_toolbox::local_sites::{self, AddReport, RemoveReport, SiteCheck, SitesStatus};

use crate::commands::{
    component_allow_production_writes, explicit_xampp_root_setting, map_err, run_job,
};
use crate::state::AppState;

/// The local domains set up, `htdocs`'s folders, and the ports. Reads only.
#[tauri::command]
pub async fn sites_status(state: State<'_, AppState>) -> Result<SitesStatus, String> {
    let root = explicit_xampp_root_setting(&state)?;
    let work_root = state.work_root();
    tauri::async_runtime::spawn_blocking(move || local_sites::status(Some(&root), &work_root))
        .await
        .map_err(|e| e.to_string())
}

/// What adding the site would mean, and what's in the way. Reads only.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn sites_check(
    state: State<'_, AppState>,
    domain: String,
    folder: String,
    https: bool,
    allow_outside_htdocs: bool,
    replacing_domain: Option<String>,
    path_prefixes: Option<Vec<String>>,
) -> Result<SiteCheck, String> {
    let root = explicit_xampp_root_setting(&state)?;
    let work_root = state.work_root();
    tauri::async_runtime::spawn_blocking(move || {
        local_sites::check_configuration(
            Some(&root),
            &work_root,
            &domain,
            &PathBuf::from(folder),
            https,
            None,
            allow_outside_htdocs,
            replacing_domain.as_deref(),
            &path_prefixes.unwrap_or_default(),
        )
        .map_err(map_err)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The XAMPP folder the typed confirmation has to match.
fn install_root(state: &AppState) -> Result<PathBuf, String> {
    let root = explicit_xampp_root_setting(state)?;
    local_sites::resolve_install_root(&state.work_root(), Some(&root)).map_err(map_err)
}

/// Adds the site: Apache's settings, the hosts file, and with HTTPS the
/// certificate. Needs the same production-write opt-in as the cutover wizard
/// (settings + env, or wizard authorization); administrator rights are
/// checked by the library.
#[allow(clippy::too_many_arguments)]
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
    replacing_domain: Option<String>,
    path_prefixes: Option<Vec<String>>,
    local_only: Option<bool>,
) -> Result<AddReport, String> {
    let work_root = state.work_root();
    let root = install_root(&state)?;
    let allow_writes = component_allow_production_writes(&state, &work_root, &typed_path, &root)?;
    run_job(app, &state, move || {
        local_sites::save(
            local_sites::AddOptions {
                xampp_root: Some(&root),
                work_root: &work_root,
                domain,
                folder: PathBuf::from(folder),
                https,
                local_only: local_only.unwrap_or(false),
                scope,
                allow_production_writes: allow_writes,
                allow_outside_htdocs,
                hosts_file: None,
                skip_trust: false,
            },
            replacing_domain,
            path_prefixes.unwrap_or_default(),
        )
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
    let allow_writes = component_allow_production_writes(&state, &work_root, &typed_path, &root)?;
    run_job(app, &state, move || {
        local_sites::remove(Some(&root), &work_root, &domain, allow_writes, None).map_err(map_err)
    })
    .await
}
