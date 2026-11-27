//! IPC for FileZilla Server, Mercury and Tomcat: the read-only check and
//! Turn off / Turn back on. Thin on purpose: the work is in
//! `xampp_toolbox::component_power`. See docs/EXTRA_COMPONENTS_UPDATE_PLAN.md.

use xampp_toolbox::component_power::{self, ComponentCheck, PowerOptions, PowerReport};
use xampp_toolbox::extra_components::{self, ExtraComponent};

use crate::commands::{
    component_allow_production_writes, explicit_xampp_root_setting, map_err, run_job,
};
use crate::state::AppState;
use tauri::{AppHandle, State};

/// Which of the three folders exist under the saved XAMPP folder, with their
/// versions. Reads files only; empty when no XAMPP folder is set. The mode
/// chooser uses it to show or hide the card.
#[tauri::command]
pub async fn extra_components_detected(
    state: State<'_, AppState>,
) -> Result<Vec<ExtraComponent>, String> {
    let Ok(root) = explicit_xampp_root_setting(&state) else {
        return Ok(Vec::new());
    };
    let work_root = state.work_root();
    tauri::async_runtime::spawn_blocking(move || {
        let mut found = extra_components::detect_with(&root, Some(&work_root));
        found.extend(xampp_toolbox::mailpit_update::summary::as_extra_component(
            &root,
        ));
        found
    })
    .await
    .map_err(|e| e.to_string())
}

/// The read-only check of every detected component: services, programs
/// started from the Control Panel, Autostart, and any Turn off record.
#[tauri::command]
pub async fn extra_components_check(
    state: State<'_, AppState>,
) -> Result<Vec<ComponentCheck>, String> {
    let root = explicit_xampp_root_setting(&state)?;
    let work_root = state.work_root();
    tauri::async_runtime::spawn_blocking(move || component_power::check_all(&root, &work_root))
        .await
        .map_err(|e| e.to_string())
}

/// Turn off. The typed folder stands in for the CLI's production opt-in; it
/// is checked here and not kept. The library checks administrator rights.
#[tauri::command]
pub async fn extra_components_turn_off(
    app: AppHandle,
    state: State<'_, AppState>,
    component: String,
    typed_path: String,
) -> Result<PowerReport, String> {
    let work_root = state.work_root();
    let root = explicit_xampp_root_setting(&state)?;
    let allow = component_allow_production_writes(&state, &work_root, &typed_path, &root)?;
    run_job(app, &state, move || {
        component_power::turn_off(PowerOptions {
            xampp_root: Some(&root),
            work_root: &work_root,
            id: &component,
            typed_root: &typed_path,
            allow_production_writes: allow,
        })
        .map_err(map_err)
    })
    .await
}

/// Turn back on, from the Turn off record. Same confirmation.
#[tauri::command]
pub async fn extra_components_turn_on(
    app: AppHandle,
    state: State<'_, AppState>,
    component: String,
    typed_path: String,
) -> Result<PowerReport, String> {
    let work_root = state.work_root();
    let root = explicit_xampp_root_setting(&state)?;
    let allow = component_allow_production_writes(&state, &work_root, &typed_path, &root)?;
    run_job(app, &state, move || {
        component_power::turn_on(PowerOptions {
            xampp_root: Some(&root),
            work_root: &work_root,
            id: &component,
            typed_root: &typed_path,
            allow_production_writes: allow,
        })
        .map_err(map_err)
    })
    .await
}
