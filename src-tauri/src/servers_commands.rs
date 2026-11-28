use std::path::PathBuf;
use tauri::{AppHandle, State};

use crate::commands::{explicit_xampp_root_setting, map_err, run_job_after};
use crate::state::AppState;

#[tauri::command]
pub async fn servers_snapshot(
    state: State<'_, AppState>,
) -> Result<xampp_toolbox::modules::Snapshot, String> {
    let root = explicit_xampp_root_setting(&state)?;
    let work = state.work_root();
    tauri::async_runtime::spawn_blocking(move || {
        xampp_toolbox::modules::snapshot(&root, &work).map_err(map_err)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn servers_action(
    app: AppHandle,
    state: State<'_, AppState>,
    root: PathBuf,
    id: String,
    action: String,
    password: Option<String>,
) -> Result<xampp_toolbox::modules::ActionReport, String> {
    let selected = explicit_xampp_root_setting(&state)?;
    if xampp_toolbox::safety_io::normalized(&root).map_err(|e| e.to_string())?
        != xampp_toolbox::safety_io::normalized(&selected).map_err(|e| e.to_string())?
    {
        return Err(
            "The selected XAMPP folder changed. Refresh the Servers screen before trying again."
                .into(),
        );
    }
    let work = state.work_root();
    let check_root = selected.clone();
    let check_work = work.clone();
    run_job_after(
        app,
        &state,
        || {
            let current = explicit_xampp_root_setting(&state)?;
            if xampp_toolbox::safety_io::normalized(&current).map_err(|e| e.to_string())?
                != xampp_toolbox::safety_io::normalized(&check_root).map_err(|e| e.to_string())?
                || xampp_toolbox::safety_io::normalized(&state.work_root())
                    .map_err(|e| e.to_string())?
                    != xampp_toolbox::safety_io::normalized(&check_work)
                        .map_err(|e| e.to_string())?
            {
                return Err(
                    "The selected folders changed. Refresh the Servers screen before trying again."
                        .into(),
                );
            }
            Ok(())
        },
        move || {
            xampp_toolbox::modules::action(&selected, &work, &id, &action, password.as_deref())
                .map_err(map_err)
        },
    )
    .await
}
