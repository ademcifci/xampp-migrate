//! IPC for the MariaDB-only update. Thin on purpose: the work is in
//! `xampp_toolbox::mariadb_update`. See docs/MARIADB_ONLY_MODE_PLAN.md.
//! Root passwords arrive per call, are used for that job only and are never
//! stored.
use std::path::PathBuf;
use tauri::{AppHandle, State};
use xampp_toolbox::mariadb_update::{
    failed_exports, inventory, prepare, release, switch, tablespaces,
};

use crate::commands::{
    component_allow_production_writes, explicit_xampp_root_setting, map_err, run_job,
};
use crate::state::AppState;

/// The read-only check; never connects to the database.
#[tauri::command]
pub async fn mariadb_check(state: State<'_, AppState>) -> Result<inventory::CheckReport, String> {
    let root = explicit_xampp_root_setting(&state)?;
    let work = state.work_root();
    tauri::async_runtime::spawn_blocking(move || {
        inventory::check(Some(&root), &work).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Which page to open on: an update in progress or waiting to be finalized,
/// and releases already prepared. Reads only.
#[tauri::command]
pub async fn mariadb_status(state: State<'_, AppState>) -> Result<switch::UpdateStatus, String> {
    let work = state.work_root();
    // An open update is shown even if the saved XAMPP folder changed since.
    // An unreadable journal is for the status to report (`error`), not a
    // reason to fail: the app must still offer recovery.
    // A tablespace repair on its own names its install too (MDB F13): with
    // no saved folder it must still be found and offered.
    let open_repair = xampp_toolbox::mariadb_update::tablespaces::open_repair(&work)
        .ok()
        .flatten();
    let root = match switch::load_journal(&work) {
        Ok(Some(j)) if j.is_open() => j.xampp_root,
        _ => match open_repair {
            Some(repair) => repair.xampp_root,
            None => explicit_xampp_root_setting(&state)?,
        },
    };
    tauri::async_runtime::spawn_blocking(move || switch::status(Some(&root), &work))
        .await
        .map_err(|e| e.to_string())
}

/// Supported long-term lines with their pins; online also asks mariadb.org
/// for each line's newest release and refreshes the support dates.
#[tauri::command]
pub async fn mariadb_list_releases(
    state: State<'_, AppState>,
    online: bool,
) -> Result<release::ReleaseChoices, String> {
    let work = state.work_root();
    tauri::async_runtime::spawn_blocking(move || release::choices(&work, online).map_err(map_err))
        .await
        .map_err(|e| e.to_string())?
}

/// Downloads a release, checks both published SHA-256 values and pins it. The
/// person confirmed in the app, so this always approves.
#[tauri::command]
pub async fn mariadb_pin_release(
    app: AppHandle,
    state: State<'_, AppState>,
    version: String,
) -> Result<release::PinReport, String> {
    let work = state.work_root();
    let root = explicit_xampp_root_setting(&state)?;
    run_job(app, &state, move || {
        xampp_toolbox::safety_io::separate(&root, &work).map_err(|e| e.to_string())?;
        release::pin(&work, &version, true).map_err(map_err)
    })
    .await
}

/// Prepare (plan §4.1 page 3): builds the folder in the work folder and
/// rehearses on a mariabackup copy. The install's files aren't changed.
/// Cancellable.
#[tauri::command]
pub async fn mariadb_prepare(
    app: AppHandle,
    state: State<'_, AppState>,
    version: String,
    password: Option<String>,
) -> Result<prepare::PreparedMarker, String> {
    crate::commands::register_password(password.as_deref());
    let root = explicit_xampp_root_setting(&state)?;
    let work = state.work_root();
    run_job(app, &state, move || {
        prepare::prepare(&prepare::PrepareOptions {
            xampp_root: Some(&root),
            work_root: &work,
            version: &version,
            // 3307, or the next free port when this XAMPP's MariaDB uses 3307.
            rehearsal_port: None,
            keep_rehearsal: false,
            root_password: password.as_deref().filter(|p| !p.is_empty()),
        })
        .map_err(map_err)
    })
    .await
}

/// A preparation's saved result, for the review after a restart.
#[tauri::command]
pub async fn mariadb_prepared(
    state: State<'_, AppState>,
    version: String,
) -> Result<Option<prepare::PreparedMarker>, String> {
    let work = state.work_root();
    tauri::async_runtime::spawn_blocking(move || prepare::load_marker(&work, &version))
        .await
        .map_err(|e| e.to_string())
}

/// The folder a typed confirmation has to match: the open update's install,
/// else the saved XAMPP folder.
fn install_root(state: &AppState, work: &std::path::Path) -> Result<PathBuf, String> {
    if let Some(j) = switch::load_journal(work)
        .map_err(map_err)?
        .filter(switch::SwitchJournal::is_open)
    {
        return Ok(j.xampp_root);
    }
    explicit_xampp_root_setting(state)
}

/// The switch (plan §4.1 page 5). The typed folder stands in for the CLI's
/// production opt-in; it's checked here and not kept. A real install also
/// needs administrator rights, which the library checks.
#[tauri::command]
pub async fn mariadb_switch(
    app: AppHandle,
    state: State<'_, AppState>,
    version: String,
    typed_path: String,
    auto_rollback: bool,
    password: Option<String>,
) -> Result<switch::SwitchReport, String> {
    crate::commands::register_password(password.as_deref());
    let work = state.work_root();
    let root = install_root(&state, &work)?;
    let allow_writes = component_allow_production_writes(&state, &work, &typed_path, &root)?;
    run_job(app, &state, move || {
        switch::run_switch(switch::SwitchOptions {
            xampp_root: Some(&root),
            work_root: &work,
            version: &version,
            auto_rollback,
            typed_root: &typed_path,
            allow_production_writes: allow_writes,
            root_password: password.as_deref().filter(|p| !p.is_empty()),
        })
        .map_err(map_err)
    })
    .await
}

#[tauri::command]
pub async fn mariadb_failed_exports(
    state: State<'_, AppState>,
    version: String,
) -> Result<Option<xampp_toolbox::autopilot::FailedExportsView>, String> {
    let root = explicit_xampp_root_setting(&state)?;
    let work = state.work_root();
    tauri::async_runtime::spawn_blocking(move || {
        failed_exports::failed_exports(&root, &work, &version).map_err(map_err)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn mariadb_check_repair_target(
    state: State<'_, AppState>,
    password: Option<String>,
) -> Result<xampp_toolbox::cutover_wizard::RepairTargetStatus, String> {
    crate::commands::register_password(password.as_deref());
    let root = explicit_xampp_root_setting(&state)?;
    tauri::async_runtime::spawn_blocking(move || {
        let password = password.or_else(|| std::env::var("XAMPP_TOOLBOX_DB_PASSWORD").ok());
        xampp_toolbox::cutover_wizard::repair_target_status(
            &root,
            password.as_deref().filter(|p| !p.is_empty()),
        )
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn mariadb_resolve_failed_exports(
    app: AppHandle,
    state: State<'_, AppState>,
    version: String,
    backup_dir: PathBuf,
    actions: Vec<xampp_toolbox::cutover_wizard::CorruptDbActionEntry>,
    typed_path: Option<String>,
    password: Option<String>,
) -> Result<xampp_toolbox::autopilot::ResolveReport, String> {
    crate::commands::register_password(password.as_deref());
    let root = explicit_xampp_root_setting(&state)?;
    let work = state.work_root();
    let authorization = if actions
        .iter()
        .any(|a| a.action == xampp_toolbox::cutover_wizard::CorruptDbAction::Repair)
    {
        Some(
            xampp_toolbox::cutover_wizard::ProductionAuthorization::by_confirmation_for_install(
                typed_path.as_deref().unwrap_or_default(),
                &root,
                &work,
            )
            .map_err(map_err)?,
        )
    } else {
        None
    };
    run_job(app, &state, move || {
        let password = password.or_else(|| std::env::var("XAMPP_TOOLBOX_DB_PASSWORD").ok());
        failed_exports::resolve_with(
            failed_exports::ResolveOptions {
                root: &root,
                work: &work,
                version: &version,
                backup_dir: &backup_dir,
                authorization: authorization.as_ref(),
                password: password.as_deref().filter(|p| !p.is_empty()),
            },
            actions,
            &xampp_toolbox::autopilot::RealRepairer,
        )
        .map_err(map_err)
    })
    .await
}

/// What the repair would do with each file that shares a tablespace ID: asks
/// the running server which file it uses. Reads only.
#[tauri::command]
pub async fn mariadb_tablespace_plan(
    app: AppHandle,
    state: State<'_, AppState>,
    password: Option<String>,
) -> Result<tablespaces::RepairPlan, String> {
    crate::commands::register_password(password.as_deref());
    let root = explicit_xampp_root_setting(&state)?;
    run_job(app, &state, move || {
        tablespaces::plan(Some(&root), password.as_deref().filter(|p| !p.is_empty()))
            .map_err(map_err)
    })
    .await
}

/// Repairs the files the person looked at (`expected`, from the plan). Same
/// confirmation as the switch; refuses if the files changed since.
#[tauri::command]
pub async fn mariadb_tablespace_repair(
    app: AppHandle,
    state: State<'_, AppState>,
    typed_path: String,
    password: Option<String>,
    expected: Vec<tablespaces::PlannedFile>,
) -> Result<tablespaces::RepairReport, String> {
    crate::commands::register_password(password.as_deref());
    let work = state.work_root();
    let root = install_root(&state, &work)?;
    let allow_writes = component_allow_production_writes(&state, &work, &typed_path, &root)?;
    run_job(app, &state, move || {
        tablespaces::repair(&tablespaces::RepairOptions {
            xampp_root: Some(&root),
            work_root: &work,
            root_password: password.as_deref().filter(|p| !p.is_empty()),
            typed_root: &typed_path,
            allow_production_writes: allow_writes,
            expected: &expected,
        })
        .map_err(map_err)
    })
    .await
}

/// After a tablespace repair stopped part-way: puts the files back (if
/// MariaDB never ran without them) and starts MariaDB. Same confirmation.
#[tauri::command]
pub async fn mariadb_tablespace_recover(
    app: AppHandle,
    state: State<'_, AppState>,
    typed_path: String,
    password: Option<String>,
) -> Result<tablespaces::RecoverReport, String> {
    crate::commands::register_password(password.as_deref());
    let work = state.work_root();
    let root = match tablespaces::open_repair(&work).map_err(map_err)? {
        Some(j) => j.xampp_root,
        None => explicit_xampp_root_setting(&state)?,
    };
    let allow_writes = component_allow_production_writes(&state, &work, &typed_path, &root)?;
    run_job(app, &state, move || {
        tablespaces::recover(
            Some(&root),
            &work,
            &typed_path,
            allow_writes,
            password.as_deref().filter(|p| !p.is_empty()),
        )
        .map_err(map_err)
    })
    .await
}

/// Puts the previous MariaDB and its original data back. Same confirmation as
/// the switch.
#[tauri::command]
pub async fn mariadb_rollback(
    app: AppHandle,
    state: State<'_, AppState>,
    typed_path: String,
    dump_first: bool,
    password: Option<String>,
) -> Result<switch::RollbackReport, String> {
    crate::commands::register_password(password.as_deref());
    let work = state.work_root();
    let root = install_root(&state, &work)?;
    let allow_writes = component_allow_production_writes(&state, &work, &typed_path, &root)?;
    run_job(app, &state, move || {
        switch::rollback(
            Some(&root),
            &work,
            &typed_path,
            allow_writes,
            dump_first,
            password.as_deref().filter(|p| !p.is_empty()),
        )
        .map_err(map_err)
    })
    .await
}

/// Ends the update; deleting the previous (or failed) folder needs the typed
/// folder too, since it ends the rollback window.
#[tauri::command]
pub async fn mariadb_finalize(
    app: AppHandle,
    state: State<'_, AppState>,
    delete_old: bool,
    typed_path: Option<String>,
    discard_newer_writes: Option<bool>,
    password: Option<String>,
) -> Result<switch::FinalizeReport, String> {
    crate::commands::register_password(password.as_deref());
    let work = state.work_root();
    let root = match switch::load_journal(&work).map_err(map_err)? {
        Some(j) => j.xampp_root,
        None => return Err("there's no MariaDB update to finalize".into()),
    };
    let allowed = delete_old
        && component_allow_production_writes(
            &state,
            &work,
            typed_path.as_deref().unwrap_or(""),
            &root,
        )?;
    run_job(app, &state, move || {
        switch::finalize(
            Some(&root),
            &work,
            delete_old,
            typed_path.as_deref(),
            allowed,
            discard_newer_writes.unwrap_or(false),
            password.as_deref().filter(|p| !p.is_empty()),
        )
        .map_err(map_err)
    })
    .await
}
