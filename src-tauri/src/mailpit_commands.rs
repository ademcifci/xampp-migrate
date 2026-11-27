//! IPC for Mailpit (test mail in place of Mercury). Thin on purpose: the work
//! is in `xampp_toolbox::mailpit_update`. Changes take the folder typed
//! again (`typed_path`), checked here and not kept; administrator rights are
//! asked for by the library only when a Mercury service or the task is
//! involved. See docs/SERVERS_AND_MAILPIT_PLAN.md Part A.

use serde::Serialize;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, State};
use xampp_toolbox::mailpit_update as mp;

use crate::commands::{
    component_allow_production_writes, explicit_xampp_root_setting, map_err, run_job,
};
use crate::state::AppState;

#[derive(Serialize)]
pub struct MailpitStatus {
    /// The read-only check: what is installed, running, on the ports, the
    /// task, Mercury, where PHP sends mail, and one plain sentence.
    pub check: mp::check::MailpitCheck,
    /// Plain words for an unfinished set up, update, switch back or remove.
    pub open_operation: Option<String>,
    /// The open operation's kind, when one is open.
    pub open_operation_kind: Option<mp::journal::Operation>,
    /// The newest release pinned in the work folder.
    pub newest_pinned: Option<String>,
    /// A pinned release newer than the installed one.
    pub update_available: Option<String>,
    /// `mailpit-previous-*` folders an update kept.
    pub previous_dirs: Vec<PathBuf>,
    pub mercury_present: bool,
}

fn previous_dirs(root: &Path) -> Vec<PathBuf> {
    xampp_toolbox::component_swap::previous_dirs(root, mp::layout::PREVIOUS_PREFIX)
        .unwrap_or_default()
}

/// The folder a typed confirmation has to match: the open change's install,
/// else the saved XAMPP folder.
fn install_root(state: &AppState, work_root: &Path) -> Result<PathBuf, String> {
    if let Some(j) = mp::journal::open_journal(work_root).map_err(map_err)? {
        return Ok(j.xampp_root);
    }
    explicit_xampp_root_setting(state)
}

/// Read-only.
#[tauri::command]
pub async fn mailpit_status(state: State<'_, AppState>) -> Result<MailpitStatus, String> {
    let root = explicit_xampp_root_setting(&state)?;
    let work_root = state.work_root();
    tauri::async_runtime::spawn_blocking(move || {
        let check = mp::check::check(&root, &work_root);
        let journal = mp::journal::open_journal(&work_root).map_err(map_err)?;
        Ok(MailpitStatus {
            open_operation: journal.as_ref().map(mp::journal::describe),
            open_operation_kind: journal.as_ref().map(|j| j.operation),
            newest_pinned: mp::release::newest_pinned(&work_root).map(|r| r.version),
            update_available: mp::update::available_update(&root, &work_root).map(|r| r.version),
            previous_dirs: previous_dirs(&root),
            mercury_present: check.mercury.is_some(),
            check,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Reads GitHub's release list and pins the newest release this app can
/// install (the person confirmed in the app, so this approves), after
/// checking it against the SHA-256 GitHub publishes. Production is not
/// touched.
#[tauri::command]
pub async fn mailpit_pin_newest(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<mp::release::MailpitPinReport, String> {
    let work_root = state.work_root();
    run_job(app, &state, move || {
        let available = mp::release::fetch_available(&mp::release::LiveNet).map_err(map_err)?;
        let newest = available.first().ok_or_else(|| {
            "GitHub lists no Mailpit release this app can install (1.34.0 or newer, with a published SHA-256)."
                .to_owned()
        })?;
        mp::release::pin_mailpit_release(&work_root, &newest.version, true).map_err(map_err)
    })
    .await
}

/// Sets Mailpit up in place of Mercury. A failed step puts everything back
/// when `auto_rollback` is on.
#[tauri::command]
pub async fn mailpit_setup(
    app: AppHandle,
    state: State<'_, AppState>,
    version: String,
    start_with_windows: bool,
    php_test: bool,
    auto_rollback: bool,
    typed_path: String,
) -> Result<mp::setup::SetupReport, String> {
    let work_root = state.work_root();
    let root = install_root(&state, &work_root)?;
    let allow = component_allow_production_writes(&state, &work_root, &typed_path, &root)?;
    run_job(app, &state, move || {
        mp::setup::run_setup(mp::setup::SetupOptions {
            xampp_root: Some(&root),
            work_root: &work_root,
            version: &version,
            start_with_windows,
            php_test,
            auto_rollback,
            ports: mp::layout::Ports::default(),
            typed_root: &typed_path,
            allow_production_writes: allow,
        })
        .map_err(map_err)
    })
    .await
}

/// Starts Mailpit (through its task when it has one).
#[tauri::command]
pub async fn mailpit_start(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<mp::control::ControlReport, String> {
    let root = explicit_xampp_root_setting(&state)?;
    let work_root = state.work_root();
    run_job(app, &state, move || {
        mp::control::start(Some(&root), &work_root).map_err(map_err)
    })
    .await
}

/// Stops only the program at this install's `mailpit\mailpit.exe`.
#[tauri::command]
pub async fn mailpit_stop(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<mp::control::ControlReport, String> {
    let root = explicit_xampp_root_setting(&state)?;
    let work_root = state.work_root();
    run_job(app, &state, move || {
        mp::control::stop(Some(&root), &work_root).map_err(map_err)
    })
    .await
}

/// Turns Start with Windows on or off (on needs administrator rights).
#[tauri::command]
pub async fn mailpit_task(
    app: AppHandle,
    state: State<'_, AppState>,
    enable: bool,
    typed_path: String,
) -> Result<mp::control::ControlReport, String> {
    let work_root = state.work_root();
    let root = install_root(&state, &work_root)?;
    let allow = component_allow_production_writes(&state, &work_root, &typed_path, &root)?;
    run_job(app, &state, move || {
        let common = mp::Common {
            xampp_root: Some(&root),
            work_root: &work_root,
            typed_root: &typed_path,
            allow_production_writes: allow,
        };
        if enable {
            mp::control::run_task_on(&common)
        } else {
            mp::control::run_task_off(&common)
        }
        .map_err(map_err)
    })
    .await
}

/// Updates Mailpit to a pinned, newer release. A failed step puts the old
/// one back when `auto_rollback` is on.
#[tauri::command]
pub async fn mailpit_update(
    app: AppHandle,
    state: State<'_, AppState>,
    version: String,
    auto_rollback: bool,
    typed_path: String,
) -> Result<mp::update::UpdateReport, String> {
    let work_root = state.work_root();
    let root = install_root(&state, &work_root)?;
    let allow = component_allow_production_writes(&state, &work_root, &typed_path, &root)?;
    run_job(app, &state, move || {
        mp::update::run_update(mp::update::UpdateOptions {
            xampp_root: Some(&root),
            work_root: &work_root,
            version: &version,
            auto_rollback,
            typed_root: &typed_path,
            allow_production_writes: allow,
            allow_same_version: false,
        })
        .map_err(map_err)
    })
    .await
}

/// Keeps or (with `delete_old`) deletes the earlier Mailpit an update kept.
#[tauri::command]
pub async fn mailpit_finalize(
    app: AppHandle,
    state: State<'_, AppState>,
    delete_old: bool,
    typed_path: String,
) -> Result<mp::update::FinalizeReport, String> {
    let work_root = state.work_root();
    let root = install_root(&state, &work_root)?;
    let allow = component_allow_production_writes(&state, &work_root, &typed_path, &root)?;
    run_job(app, &state, move || {
        mp::update::run_finalize(
            &mp::Common {
                xampp_root: Some(&root),
                work_root: &work_root,
                typed_root: &typed_path,
                allow_production_writes: allow,
            },
            delete_old,
        )
        .map_err(map_err)
    })
    .await
}

/// Stops Mailpit, removes its task and turns Mercury back on. Mailpit and
/// its messages are kept.
#[tauri::command]
pub async fn mailpit_switch_back(
    app: AppHandle,
    state: State<'_, AppState>,
    typed_path: String,
) -> Result<mp::back::SwitchBackReport, String> {
    let work_root = state.work_root();
    let root = install_root(&state, &work_root)?;
    let allow = component_allow_production_writes(&state, &work_root, &typed_path, &root)?;
    run_job(app, &state, move || {
        mp::back::run_switch_back(&mp::Common {
            xampp_root: Some(&root),
            work_root: &work_root,
            typed_root: &typed_path,
            allow_production_writes: allow,
        })
        .map_err(map_err)
    })
    .await
}

/// Deletes Mailpit's files and the two `.bat` files (only what
/// `mailpit.json` lists as this app's own).
#[tauri::command]
pub async fn mailpit_remove(
    app: AppHandle,
    state: State<'_, AppState>,
    typed_path: String,
) -> Result<mp::back::RemoveReport, String> {
    let work_root = state.work_root();
    let root = install_root(&state, &work_root)?;
    let allow = component_allow_production_writes(&state, &work_root, &typed_path, &root)?;
    run_job(app, &state, move || {
        mp::back::run_remove(&mp::Common {
            xampp_root: Some(&root),
            work_root: &work_root,
            typed_root: &typed_path,
            allow_production_writes: allow,
        })
        .map_err(map_err)
    })
    .await
}

/// Finishes an interrupted change: a set up or update is rolled back; a
/// switch back or remove is carried through.
#[tauri::command]
pub async fn mailpit_recover(
    app: AppHandle,
    state: State<'_, AppState>,
    typed_path: String,
) -> Result<mp::setup::RecoverReport, String> {
    let work_root = state.work_root();
    let root = install_root(&state, &work_root)?;
    let allow = component_allow_production_writes(&state, &work_root, &typed_path, &root)?;
    run_job(app, &state, move || {
        mp::setup::recover(Some(&root), &work_root, &typed_path, allow).map_err(map_err)
    })
    .await
}
