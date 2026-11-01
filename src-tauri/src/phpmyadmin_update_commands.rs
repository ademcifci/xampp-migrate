//! Component inspection, work-folder jobs and read-only storage qualification.
//! Repair/switch mutations require explicit typed-folder authorization;
//! storage credentials are transient.
use crate::commands::{component_allow_production_writes_typed, run_job};
use crate::state::AppState;
use tauri::{AppHandle, State};
use xampp_toolbox::phpmyadmin_update::{artifact, inventory, prepare, release, storage, web_check, validate, switch};

#[tauri::command]
pub async fn phpmyadmin_check(
    state: State<'_, AppState>,
) -> Result<inventory::CheckReport, String> {
    let root = state.xampp_root();
    let work = state.work_root();
    tauri::async_runtime::spawn_blocking(move || {
        inventory::check(root.as_deref(), &work).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn phpmyadmin_list_releases(
    state: State<'_, AppState>,
    online: bool,
) -> Result<release::ReleaseChoices, String> {
    let work = state.work_root();
    tauri::async_runtime::spawn_blocking(move || {
        release::choices(&work, online).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn phpmyadmin_pin_release(
    app: AppHandle,
    state: State<'_, AppState>,
    version: String,
) -> Result<artifact::PinReport, String> {
    let work = state.work_root();
    let root = state.xampp_root();
    run_job(app, &state, move || {
        if let Some(root) = root {
            xampp_toolbox::safety_io::separate(&root, &work).map_err(|e| e.to_string())?;
        }
        artifact::pin(&work, &version, true).map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub async fn phpmyadmin_download(
    app: AppHandle,
    state: State<'_, AppState>,
    version: String,
) -> Result<artifact::DownloadReport, String> {
    let work = state.work_root();
    let root = state.xampp_root();
    run_job(app, &state, move || {
        if let Some(root) = root {
            xampp_toolbox::safety_io::separate(&root, &work).map_err(|e| e.to_string())?;
        }
        artifact::download(&work, &version).map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub async fn phpmyadmin_prepare(
    app: AppHandle,
    state: State<'_, AppState>,
    version: String,
    offline: bool,
    fix_cookie_secret: bool,
    fixes: PreparationFixes,
    allow_unsupported_php: bool,
) -> Result<prepare::PrepareReport, String> {
    let root = state.xampp_root();
    let work = state.work_root();
    run_job(app, &state, move || {
        prepare::prepare(prepare::PrepareOptions {
            xampp_root: root.as_deref(),
            work_root: &work,
            version: &version,
            offline,
            fix_cookie_secret,
            fix_cookie_auth: fixes.cookie_auth,
            fix_retired_settings: fixes.retired_settings,
            allow_unsupported_php,
        })
        .map_err(|e| e.to_string())
    })
    .await
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreparationFixes {
    pub cookie_auth: bool,
    pub retired_settings: bool,
}

#[tauri::command]
pub async fn component_versions(
    state: State<'_, AppState>,
) -> Result<inventory::ComponentVersions, String> {
    let root = state.xampp_root();
    tauri::async_runtime::spawn_blocking(move || {
        inventory::component_versions(root.as_deref()).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn phpmyadmin_web_check(
    app: AppHandle,
    state: State<'_, AppState>,
    version: String,
) -> Result<web_check::WebCheckReport, String> {
    let root = state.xampp_root();
    let work = state.work_root();
    run_job(app, &state, move || {
        web_check::check(web_check::WebCheckOptions {
            xampp_root: root.as_deref(), work_root: &work, version: &version, port: 8189,
        }).map_err(|e| e.to_string())
    }).await
}

#[tauri::command]
pub async fn phpmyadmin_storage_check(
    app: AppHandle,
    state: State<'_, AppState>,
    version: String,
    root_password: Option<String>,
) -> Result<storage::StorageReport, String> {
    let root = state.xampp_root();
    let work = state.work_root();
    run_job(app, &state, move || {
        storage::check(storage::StorageOptions {
            xampp_root: root.as_deref(), work_root: &work, version: &version,
            root_password: root_password.as_deref(),
        }).map_err(|e| e.to_string())
    }).await
}

#[tauri::command]
pub async fn phpmyadmin_status(state: State<'_, AppState>) -> Result<switch::Status, String> {
    let root = state.xampp_root(); let work = state.work_root();
    tauri::async_runtime::spawn_blocking(move || switch::status(root.as_deref(), &work).map_err(|e| e.to_string())).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn phpmyadmin_schema_review(app: AppHandle, state: State<'_, AppState>, version: String) -> Result<validate::SchemaReview, String> {
    let root = state.xampp_root(); let work = state.work_root();
    run_job(app, &state, move || {
        let root = root.or_else(|| xampp_toolbox::discover::auto_detect_root().ok()).ok_or_else(|| "no XAMPP installation found".to_owned())?;
        validate::schema_review(&root, &work, &version).map_err(|e| e.to_string())
    }).await
}

#[tauri::command]
pub async fn phpmyadmin_validate(app: AppHandle, state: State<'_, AppState>, version: String, password: Option<String>, allow_skipped_login: bool, acknowledge_schema_change: bool) -> Result<validate::Validation, String> {
    let root = state.xampp_root(); let work = state.work_root();
    run_job(app, &state, move || validate::validate(validate::ValidateOptions {
        xampp_root: root.as_deref(), work_root: &work, version: &version, password: password.as_deref(), port: 8189,
        allow_skipped_login, acknowledge_schema_change,
    }).map_err(|e| e.to_string())).await
}

#[tauri::command]
pub async fn phpmyadmin_switch(app: AppHandle, state: State<'_, AppState>, version: String, typed_path: String, password: Option<String>, auto_rollback: bool) -> Result<switch::SwitchReport, String> {
    let root = state.xampp_root(); let work = state.work_root();
    let allow_writes = component_allow_production_writes_typed(&state, &work, &typed_path)?;
    run_job(app, &state, move || switch::switch(switch::SwitchOptions {
        xampp_root: root.as_deref(), work_root: &work, version: &version, typed_path: &typed_path,
        allow_production_writes: allow_writes, password: password.as_deref(), auto_rollback,
    }).map_err(|e| e.to_string())).await
}

#[tauri::command]
pub async fn phpmyadmin_rollback(app: AppHandle, state: State<'_, AppState>, typed_path: String) -> Result<switch::Journal, String> {
    let root = state.xampp_root(); let work = state.work_root();
    let allow_writes = component_allow_production_writes_typed(&state, &work, &typed_path)?;
    run_job(app, &state, move || {
        let root = root.or_else(|| xampp_toolbox::discover::auto_detect_root().ok()).ok_or_else(|| "no XAMPP installation found".to_owned())?;
        switch::rollback(&root, &work, &typed_path, allow_writes).map_err(|e| e.to_string())
    }).await
}

#[tauri::command]
pub async fn phpmyadmin_finalize(app: AppHandle, state: State<'_, AppState>, typed_path: String, delete_old: bool) -> Result<switch::FinalizeReport, String> {
    let root = state.xampp_root(); let work = state.work_root();
    let allow_writes = component_allow_production_writes_typed(&state, &work, &typed_path)?;
    run_job(app, &state, move || {
        let root = root.or_else(|| xampp_toolbox::discover::auto_detect_root().ok()).ok_or_else(|| "no XAMPP installation found".to_owned())?;
        switch::finalize(&root, &work, &typed_path, allow_writes, delete_old).map_err(|e| e.to_string())
    }).await
}

#[tauri::command]
pub async fn phpmyadmin_create_missing_tables(app: AppHandle, state: State<'_, AppState>, version: String, typed_path: String, password: Option<String>) -> Result<storage::StorageReport, String> {
    let root = state.xampp_root(); let work = state.work_root();
    let allow_writes = component_allow_production_writes_typed(&state, &work, &typed_path)?;
    run_job(app, &state, move || {
        let root = root.or_else(|| xampp_toolbox::discover::auto_detect_root().ok()).ok_or_else(|| "no XAMPP installation found".to_owned())?;
        xampp_toolbox::phpmyadmin_update::schema::create_missing(&root, &work, &version, &typed_path, allow_writes, password.as_deref()).map_err(|e| e.to_string())
    }).await
}

#[tauri::command]
pub async fn phpmyadmin_repair_storage(app: AppHandle, state: State<'_, AppState>, version: String, typed_path: String, password: String, allow_offline_repair: bool) -> Result<xampp_toolbox::phpmyadmin_update::storage_repair::RepairReport, String> {
    let root = state.xampp_root(); let work = state.work_root();
    let allow_writes = component_allow_production_writes_typed(&state, &work, &typed_path)?;
    run_job(app, &state, move || {
        let root = root.or_else(|| xampp_toolbox::discover::auto_detect_root().ok()).ok_or_else(|| "no XAMPP installation found".to_owned())?;
        xampp_toolbox::phpmyadmin_update::storage_repair::repair(xampp_toolbox::phpmyadmin_update::storage_repair::Options {
            root: &root, work: &work, version: &version, typed_path: &typed_path, approved: allow_writes,
            allow_offline_repair, password: &password,
        }).map_err(|e| e.to_string())
    }).await
}

#[tauri::command]
pub async fn phpmyadmin_storage_repair_plan(state: State<'_, AppState>, version: String) -> Result<xampp_toolbox::phpmyadmin_update::storage_repair::PlanPreview, String> {
    let root = state.xampp_root(); let work = state.work_root();
    tauri::async_runtime::spawn_blocking(move || {
        let root = root.or_else(|| xampp_toolbox::discover::auto_detect_root().ok()).ok_or_else(|| "no XAMPP installation found".to_owned())?;
        xampp_toolbox::phpmyadmin_update::storage_repair::preview(&root, &work, &version).map_err(|e| e.to_string())
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn phpmyadmin_storage_repair_status(state: State<'_, AppState>) -> Result<Option<xampp_toolbox::phpmyadmin_update::storage_repair::RecoveryStatus>, String> {
    let root = state.xampp_root(); let work = state.work_root();
    tauri::async_runtime::spawn_blocking(move || {
        let root = root.or_else(|| xampp_toolbox::discover::auto_detect_root().ok()).ok_or_else(|| "no XAMPP installation found".to_owned())?;
        xampp_toolbox::phpmyadmin_update::storage_repair::recovery_status(&root, &work).map_err(|e| e.to_string())
    }).await.map_err(|e| e.to_string())?
}
