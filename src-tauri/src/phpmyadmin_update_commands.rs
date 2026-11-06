//! Component inspection, work-folder jobs and read-only storage qualification.
//! Repair/switch mutations require explicit typed-folder authorization;
//! storage credentials are transient.
use crate::commands::{
    component_allow_production_writes_typed, explicit_xampp_root_setting, run_job,
};
use crate::state::AppState;
use std::path::PathBuf;
use tauri::{AppHandle, State};
use xampp_toolbox::phpmyadmin_update::{
    artifact, inventory, prepare, release, storage, switch, validate, web_check,
};

fn parts_root(state: &AppState) -> Result<PathBuf, String> {
    explicit_xampp_root_setting(state)
}

#[tauri::command]
pub async fn phpmyadmin_check(
    state: State<'_, AppState>,
) -> Result<inventory::CheckReport, String> {
    let root = parts_root(&state)?;
    let work = state.work_root();
    tauri::async_runtime::spawn_blocking(move || {
        inventory::check(Some(&root), &work).map_err(|e| e.to_string())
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
    let root = parts_root(&state)?;
    run_job(app, &state, move || {
        xampp_toolbox::safety_io::separate(&root, &work).map_err(|e| e.to_string())?;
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
    let root = parts_root(&state)?;
    run_job(app, &state, move || {
        xampp_toolbox::safety_io::separate(&root, &work).map_err(|e| e.to_string())?;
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
    let root = parts_root(&state)?;
    let work = state.work_root();
    run_job(app, &state, move || {
        prepare::prepare(prepare::PrepareOptions {
            xampp_root: Some(&root),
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
    let root = parts_root(&state)?;
    tauri::async_runtime::spawn_blocking(move || {
        inventory::component_versions(Some(&root)).map_err(|e| e.to_string())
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
    let root = parts_root(&state)?;
    let work = state.work_root();
    run_job(app, &state, move || {
        web_check::check(web_check::WebCheckOptions {
            xampp_root: Some(&root),
            work_root: &work,
            version: &version,
            port: 8189,
        })
        .map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub async fn phpmyadmin_storage_check(
    app: AppHandle,
    state: State<'_, AppState>,
    version: String,
    root_password: Option<String>,
) -> Result<storage::StorageReport, String> {
    crate::commands::register_password(root_password.as_deref());
    let root = parts_root(&state)?;
    let work = state.work_root();
    run_job(app, &state, move || {
        storage::check(storage::StorageOptions {
            xampp_root: Some(&root),
            work_root: &work,
            version: &version,
            root_password: root_password.as_deref(),
        })
        .map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub async fn phpmyadmin_status(state: State<'_, AppState>) -> Result<switch::Status, String> {
    let root = parts_root(&state)?;
    let work = state.work_root();
    tauri::async_runtime::spawn_blocking(move || {
        switch::status(Some(&root), &work).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn phpmyadmin_schema_review(
    app: AppHandle,
    state: State<'_, AppState>,
    version: String,
) -> Result<validate::SchemaReview, String> {
    let root = parts_root(&state)?;
    let work = state.work_root();
    run_job(app, &state, move || {
        validate::schema_review(&root, &work, &version).map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub async fn phpmyadmin_validate(
    app: AppHandle,
    state: State<'_, AppState>,
    version: String,
    password: Option<String>,
    allow_skipped_login: bool,
    acknowledge_schema_change: bool,
) -> Result<validate::Validation, String> {
    crate::commands::register_password(password.as_deref());
    let root = parts_root(&state)?;
    let work = state.work_root();
    run_job(app, &state, move || {
        validate::validate(validate::ValidateOptions {
            xampp_root: Some(&root),
            work_root: &work,
            version: &version,
            password: password.as_deref(),
            port: 8189,
            allow_skipped_login,
            acknowledge_schema_change,
        })
        .map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub async fn phpmyadmin_switch(
    app: AppHandle,
    state: State<'_, AppState>,
    version: String,
    typed_path: String,
    password: Option<String>,
    auto_rollback: bool,
) -> Result<switch::SwitchReport, String> {
    crate::commands::register_password(password.as_deref());
    let root = parts_root(&state)?;
    let work = state.work_root();
    let allow_writes = component_allow_production_writes_typed(&state, &work, &typed_path)?;
    run_job(app, &state, move || {
        switch::switch(switch::SwitchOptions {
            xampp_root: Some(&root),
            work_root: &work,
            version: &version,
            typed_path: &typed_path,
            allow_production_writes: allow_writes,
            password: password.as_deref(),
            auto_rollback,
        })
        .map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub async fn phpmyadmin_rollback(
    app: AppHandle,
    state: State<'_, AppState>,
    typed_path: String,
) -> Result<switch::Journal, String> {
    let root = parts_root(&state)?;
    let work = state.work_root();
    let allow_writes = component_allow_production_writes_typed(&state, &work, &typed_path)?;
    run_job(app, &state, move || {
        switch::rollback(&root, &work, &typed_path, allow_writes).map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub async fn phpmyadmin_finalize(
    app: AppHandle,
    state: State<'_, AppState>,
    typed_path: String,
    delete_old: bool,
) -> Result<switch::FinalizeReport, String> {
    let root = parts_root(&state)?;
    let work = state.work_root();
    // Only deleting the retained copy needs the folder typed and writes
    // authorized; finalizing and keeping it changes nothing in production.
    let allow_writes = finalize_authorization(delete_old, || {
        component_allow_production_writes_typed(&state, &work, &typed_path)
    })?;
    run_job(app, &state, move || {
        switch::finalize(&root, &work, &typed_path, allow_writes, delete_old)
            .map_err(|e| e.to_string())
    })
    .await
}

fn finalize_authorization(
    delete_old: bool,
    authorize: impl FnOnce() -> Result<bool, String>,
) -> Result<bool, String> {
    if delete_old {
        authorize()
    } else {
        Ok(false)
    }
}

#[cfg(test)]
mod finalize_tests {
    #[test]
    fn keeping_the_retained_copy_needs_no_typed_folder() {
        let refused =
            || Err::<bool, String>("the typed folder doesn't match the XAMPP folder".into());
        assert_eq!(
            super::finalize_authorization(false, refused),
            Ok(false),
            "keep: never asks"
        );
        assert!(
            super::finalize_authorization(true, refused).is_err(),
            "delete: still checked"
        );
        assert_eq!(super::finalize_authorization(true, || Ok(true)), Ok(true));
    }
}

#[tauri::command]
pub async fn phpmyadmin_create_missing_tables(
    app: AppHandle,
    state: State<'_, AppState>,
    version: String,
    typed_path: String,
    password: Option<String>,
) -> Result<storage::StorageReport, String> {
    crate::commands::register_password(password.as_deref());
    let root = parts_root(&state)?;
    let work = state.work_root();
    let allow_writes = component_allow_production_writes_typed(&state, &work, &typed_path)?;
    run_job(app, &state, move || {
        xampp_toolbox::phpmyadmin_update::schema::create_missing(
            &root,
            &work,
            &version,
            &typed_path,
            allow_writes,
            password.as_deref(),
        )
        .map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub async fn phpmyadmin_repair_storage(
    app: AppHandle,
    state: State<'_, AppState>,
    version: String,
    typed_path: String,
    password: String,
    allow_offline_repair: bool,
) -> Result<xampp_toolbox::phpmyadmin_update::storage_repair::RepairReport, String> {
    crate::commands::register_password(Some(&password));
    let root = parts_root(&state)?;
    let work = state.work_root();
    let allow_writes = component_allow_production_writes_typed(&state, &work, &typed_path)?;
    run_job(app, &state, move || {
        xampp_toolbox::phpmyadmin_update::storage_repair::repair(
            xampp_toolbox::phpmyadmin_update::storage_repair::Options {
                root: &root,
                work: &work,
                version: &version,
                typed_path: &typed_path,
                approved: allow_writes,
                allow_offline_repair,
                password: &password,
            },
        )
        .map_err(|e| e.to_string())
    })
    .await
}

/// Puts the database back as it was before an interrupted or failed
/// offline repair and starts MariaDB. Same confirmation as the repair.
#[tauri::command]
pub async fn phpmyadmin_recover_storage(
    app: AppHandle,
    state: State<'_, AppState>,
    typed_path: String,
    password: String,
) -> Result<xampp_toolbox::phpmyadmin_update::storage_repair::RecoverReport, String> {
    crate::commands::register_password(Some(&password));
    let root = parts_root(&state)?;
    let work = state.work_root();
    let allow_writes = component_allow_production_writes_typed(&state, &work, &typed_path)?;
    run_job(app, &state, move || {
        xampp_toolbox::phpmyadmin_update::storage_repair::recover_stopped(
            xampp_toolbox::phpmyadmin_update::storage_repair::RecoverOptions {
                root: &root,
                work: &work,
                typed_path: &typed_path,
                approved: allow_writes,
                password: &password,
            },
        )
        .map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub async fn phpmyadmin_storage_repair_plan(
    state: State<'_, AppState>,
    version: String,
) -> Result<xampp_toolbox::phpmyadmin_update::storage_repair::PlanPreview, String> {
    let root = parts_root(&state)?;
    let work = state.work_root();
    tauri::async_runtime::spawn_blocking(move || {
        xampp_toolbox::phpmyadmin_update::storage_repair::preview(&root, &work, &version)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn phpmyadmin_storage_repair_status(
    state: State<'_, AppState>,
) -> Result<Option<xampp_toolbox::phpmyadmin_update::storage_repair::RecoveryStatus>, String> {
    let work = state.work_root();
    tauri::async_runtime::spawn_blocking(move || {
        xampp_toolbox::phpmyadmin_update::storage_repair::recovery_status_in(&work)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}
