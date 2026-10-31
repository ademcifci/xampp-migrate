//! MariaDB-only update. So far only the read-only check, which never connects
//! to the database.
use crate::state::AppState;
use tauri::State;
use xampp_migrate::mariadb_update::inventory;

#[tauri::command]
pub async fn mariadb_check(state: State<'_, AppState>) -> Result<inventory::CheckReport, String> {
    let root = state.xampp_root();
    let work = state.work_root();
    tauri::async_runtime::spawn_blocking(move || inventory::check(root.as_deref(), &work).map_err(|e| e.to_string()))
        .await
        .map_err(|e| e.to_string())?
}
