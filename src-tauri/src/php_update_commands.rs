//! IPC for the PHP-only update. Thin on purpose: the work is in
//! `xampp_toolbox::php_update`. See docs/PHP_ONLY_MODE_PLAN.md.

use serde::Serialize;
use std::path::PathBuf;
use tauri::{AppHandle, State};
use xampp_toolbox::php_update::extension_repair::{self, ExtensionRepairReport};
use xampp_toolbox::php_update::extensions::{self, ExtensionApplyReport, ExtensionReconcileReport};
use xampp_toolbox::php_update::inventory::{run_php_check, write_php_check_report, PhpCheckReport};
use xampp_toolbox::php_update::prepare::{
    run_php_prepare_with_xdebug, write_php_prepare_report, PhpPrepareReport, PrepareOptions,
};
use xampp_toolbox::php_update::release::{self, PhpPinReport};
use xampp_toolbox::php_update::switch::{
    self, FinalizeReport, PhpUpdateStatus, SwitchJournal, SwitchOptions, SwitchReport,
};
use xampp_toolbox::php_update::PhpVersion;

use crate::commands::{
    component_allow_production_writes, explicit_xampp_root_setting, map_err, run_job,
};
use crate::state::AppState;

/// The read-only check (plan §4.1 page 1). Runs php.exe and asks the local
/// website for its PHP version, so it runs off the UI thread. It changes
/// nothing except writing `reports/php-check.json` in the work folder.
#[tauri::command]
pub async fn php_check(state: State<'_, AppState>) -> Result<PhpCheckReport, String> {
    let root = explicit_xampp_root_setting(&state)?;
    let work_root = state.work_root();
    tauri::async_runtime::spawn_blocking(move || {
        let report = run_php_check(Some(&root), &work_root).map_err(map_err)?;
        // The report is a convenience copy; failing to save it shouldn't
        // hide the result.
        let _ = write_php_check_report(&report, &work_root);
        Ok(report)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// One sentence for the mode chooser when the installed PHP is behind on
/// security fixes (plan Q6); `None` when there's nothing to say or no
/// XAMPP was found.
#[tauri::command]
pub async fn php_security_note(state: State<'_, AppState>) -> Result<Option<String>, String> {
    let root = match explicit_xampp_root_setting(&state) {
        Ok(root) => root,
        Err(_) => return Ok(None),
    };
    let work_root = state.work_root();
    tauri::async_runtime::spawn_blocking(move || {
        let version = xampp_toolbox::php_update::inventory::installed_php_version(&root)?;
        xampp_toolbox::php_update::support::security_note(
            &version,
            &work_root,
            chrono::Local::now().date_naive(),
        )
    })
    .await
    .map_err(|e| e.to_string())
}

/// Which page to open on: an update in progress or waiting to be
/// finalized, and builds already prepared. Reads only. An open update is
/// found even if the saved XAMPP folder changed since it started.
#[tauri::command]
pub async fn php_update_status(state: State<'_, AppState>) -> Result<PhpUpdateStatus, String> {
    let work_root = state.work_root();
    // An unreadable journal is for the status to report (`journal_unreadable`),
    // not a reason to fail: the app must still offer recovery.
    let root = match switch::load_journal(&work_root) {
        Ok(Some(j)) if j.is_open() => j.xampp_root,
        _ => explicit_xampp_root_setting(&state)?,
    };
    tauri::async_runtime::spawn_blocking(move || switch::update_status(Some(&root), &work_root))
        .await
        .map_err(|e| e.to_string())
}

#[derive(Serialize)]
pub struct PhpVersionChoice {
    pub line: String,
    pub version: String,
    pub pinned: bool,
    /// Offered by windows.php.net right now.
    pub current_build: bool,
    /// Set when the line gets no more security fixes; it can't be chosen.
    pub end_of_life: Option<String>,
    pub size_label: Option<String>,
}

#[derive(Serialize)]
pub struct PhpVersionChoices {
    pub allow_end_of_life_installs: bool,
    /// Newest first.
    pub choices: Vec<PhpVersionChoice>,
    /// Set when the online list couldn't be read; the pinned builds are
    /// still listed.
    pub online_error: Option<String>,
}

/// The builds to choose from (plan §4.1 page 2): windows.php.net's current
/// build of each line (when `online`), plus any pinned build.
#[tauri::command]
pub async fn php_list_versions(
    state: State<'_, AppState>,
    online: bool,
) -> Result<PhpVersionChoices, String> {
    let work_root = state.work_root();
    tauri::async_runtime::spawn_blocking(move || {
        let today = chrono::Local::now().date_naive();
        let pinned = release::load_pinned(&work_root);
        let is_pinned = |v: &str| pinned.iter().any(|p| p.version == v);
        let mut choices = Vec::new();
        let mut online_error = None;
        if online {
            match release::fetch_available_builds() {
                Ok(builds) => choices.extend(builds.into_iter().map(|b| PhpVersionChoice {
                    pinned: is_pinned(&b.version),
                    current_build: true,
                    end_of_life: release::end_of_life_label(&b, &work_root, today),
                    line: b.line,
                    version: b.version,
                    size_label: b.size_label,
                })),
                Err(e) => online_error = Some(map_err(e)),
            }
        }
        for p in &pinned {
            if choices.iter().any(|c| c.version == p.version) {
                continue;
            }
            let Some(v) = p.php_version() else { continue };
            choices.push(PhpVersionChoice {
                line: v.line(),
                version: p.version.clone(),
                pinned: true,
                current_build: false,
                end_of_life: release::version_end_of_life_label(&p.version, &work_root, today),
                size_label: p
                    .zip_size_bytes
                    .map(|b| format!("{:.1}MB", b as f64 / 1_000_000.0)),
            });
        }
        choices.sort_by_key(|c| std::cmp::Reverse(PhpVersion::parse(&c.version)));
        PhpVersionChoices {
            allow_end_of_life_installs:
                xampp_toolbox::php_update::kept::end_of_life_installs_requested(),
            choices,
            online_error,
        }
    })
    .await
    .map_err(|e| e.to_string())
}

/// Downloads the build, checks it against both published SHA-256 hashes
/// and pins it. The person confirmed in the app, so this always approves.
#[tauri::command]
pub async fn php_pin_release(
    app: AppHandle,
    state: State<'_, AppState>,
    version: String,
) -> Result<PhpPinReport, String> {
    let work_root = state.work_root();
    run_job(app, &state, move || {
        release::pin_php_release(&work_root, &version, true).map_err(map_err)
    })
    .await
}

/// Prepare (plan §4.1 page 3): everything happens in the work folder and on
/// test port 8080; the install isn't changed. Cancellable.
#[tauri::command]
pub async fn php_prepare(
    app: AppHandle,
    state: State<'_, AppState>,
    version: String,
    download_matching_xdebug: Option<bool>,
) -> Result<PhpPrepareReport, String> {
    let root = explicit_xampp_root_setting(&state)?;
    let work_root = state.work_root();
    run_job(app, &state, move || {
        let report = run_php_prepare_with_xdebug(
            PrepareOptions {
                xampp_root: Some(&root),
                work_root: &work_root,
                version: &version,
                run_test_server: true,
            },
            download_matching_xdebug.unwrap_or(false),
        )
        .map_err(map_err)?;
        let _ = write_php_prepare_report(&report, &work_root);
        Ok(report)
    })
    .await
}

/// The folder a typed confirmation has to match: the open update's install,
/// else the saved XAMPP folder.
fn install_root(state: &AppState, work_root: &std::path::Path) -> Result<PathBuf, String> {
    if let Some(j) = switch::load_journal(work_root)
        .map_err(map_err)?
        .filter(SwitchJournal::is_open)
    {
        return Ok(j.xampp_root);
    }
    explicit_xampp_root_setting(state)
}

/// The switch (plan §4.1 page 5). The typed folder stands in for the CLI's
/// production opt-in; it's checked here and not kept. A real install also
/// needs administrator rights, which the library checks.
#[tauri::command]
pub async fn php_switch(
    app: AppHandle,
    state: State<'_, AppState>,
    version: String,
    typed_path: String,
    auto_rollback: bool,
) -> Result<SwitchReport, String> {
    let work_root = state.work_root();
    let root = install_root(&state, &work_root)?;
    let allow_writes = component_allow_production_writes(&state, &work_root, &typed_path, &root)?;
    run_job(app, &state, move || {
        switch::run_php_switch(SwitchOptions {
            xampp_root: Some(&root),
            work_root: &work_root,
            version: &version,
            auto_rollback,
            typed_root: &typed_path,
            allow_production_writes: allow_writes,
        })
        .map_err(map_err)
    })
    .await
}

/// Puts the previous PHP back, after a finished switch or one that stopped
/// part-way. Same confirmation as the switch.
#[tauri::command]
pub async fn php_rollback(
    app: AppHandle,
    state: State<'_, AppState>,
    typed_path: String,
) -> Result<SwitchJournal, String> {
    let work_root = state.work_root();
    let root = install_root(&state, &work_root)?;
    let allow_writes = component_allow_production_writes(&state, &work_root, &typed_path, &root)?;
    run_job(app, &state, move || {
        switch::rollback(Some(&root), &work_root, &typed_path, allow_writes).map_err(map_err)
    })
    .await
}

/// Ends the update; with `delete_old`, deletes the previous (or failed)
/// PHP folder. Only that folder is deleted, and only if it's one this app
/// made inside the install.
#[tauri::command]
pub async fn php_finalize(
    app: AppHandle,
    state: State<'_, AppState>,
    delete_old: bool,
    typed_path: Option<String>,
    keep_installed: Option<bool>,
) -> Result<FinalizeReport, String> {
    let work_root = state.work_root();
    let root = match switch::load_journal(&work_root).map_err(map_err)? {
        Some(j) => j.xampp_root,
        None => return Err("there's no PHP update to finalize".into()),
    };
    let keep_installed = keep_installed.unwrap_or(false);
    let allowed = (delete_old || keep_installed)
        && component_allow_production_writes(
            &state,
            &work_root,
            typed_path.as_deref().unwrap_or(""),
            &root,
        )?;
    let typed = typed_path;
    run_job(app, &state, move || {
        switch::finalize_with_keep(
            Some(&root),
            &work_root,
            typed.as_deref(),
            delete_old,
            keep_installed,
            allowed,
        )
        .map_err(map_err)
    })
    .await
}

#[tauri::command]
pub async fn php_versions_list(
    state: State<'_, AppState>,
) -> Result<xampp_toolbox::php_update::kept::Versions, String> {
    let root = explicit_xampp_root_setting(&state)?;
    let work = state.work_root();
    tauri::async_runtime::spawn_blocking(move || {
        xampp_toolbox::php_update::kept::list(&root, &work).map_err(map_err)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn php_kept_switch(
    app: AppHandle,
    state: State<'_, AppState>,
    version: String,
    typed_path: String,
) -> Result<SwitchReport, String> {
    let work = state.work_root();
    let root = explicit_xampp_root_setting(&state)?;
    let allow = component_allow_production_writes(&state, &work, &typed_path, &root)?;
    run_job(app, &state, move || {
        switch::run_kept_php_switch(SwitchOptions {
            xampp_root: Some(&root),
            work_root: &work,
            version: &version,
            auto_rollback: true,
            typed_root: &typed_path,
            allow_production_writes: allow,
        })
        .map_err(map_err)
    })
    .await
}

#[tauri::command]
pub async fn php_kept_remove(
    app: AppHandle,
    state: State<'_, AppState>,
    version: String,
    typed_path: String,
) -> Result<(), String> {
    let work = state.work_root();
    let root = explicit_xampp_root_setting(&state)?;
    let allow = component_allow_production_writes(&state, &work, &typed_path, &root)?;
    run_job(app, &state, move || {
        xampp_toolbox::php_update::kept::remove(&root, &work, &version, &typed_path, allow)
            .map_err(map_err)
    })
    .await
}

#[tauri::command]
pub async fn php_kept_install(
    app: AppHandle,
    state: State<'_, AppState>,
    version: String,
    typed_path: String,
    download_matching_xdebug: bool,
    confirm_end_of_life: bool,
) -> Result<PathBuf, String> {
    let work = state.work_root();
    let root = explicit_xampp_root_setting(&state)?;
    let allow = component_allow_production_writes(&state, &work, &typed_path, &root)?;
    run_job(app, &state, move || {
        release::pin_kept_php_release(&work, &version, confirm_end_of_life).map_err(map_err)?;
        let report = run_php_prepare_with_xdebug(
            PrepareOptions {
                xampp_root: Some(&root),
                work_root: &work,
                version: &version,
                run_test_server: true,
            },
            download_matching_xdebug,
        )
        .map_err(map_err)?;
        let _ = write_php_prepare_report(&report, &work);
        if !report.ready {
            return Err(report
                .findings
                .iter()
                .filter(|f| f.level == xampp_toolbox::php_update::inventory::FindingLevel::Blocker)
                .map(|f| f.message.clone())
                .collect::<Vec<_>>()
                .join("\n"));
        }
        xampp_toolbox::php_update::kept::install(
            &root,
            &work,
            &version,
            &typed_path,
            allow,
            confirm_end_of_life,
        )
        .map_err(map_err)
    })
    .await
}

/// Compare enabled extensions between two `php` folders (read-only preview or
/// post-cutover review).
#[tauri::command]
pub async fn php_extension_reconcile(
    state: State<'_, AppState>,
    old_php_root: String,
    new_php_root: String,
    mode: String,
    read_only: bool,
) -> Result<ExtensionReconcileReport, String> {
    let work_root = state.work_root();
    tauri::async_runtime::spawn_blocking(move || {
        extensions::reconcile(
            std::path::Path::new(&old_php_root),
            std::path::Path::new(&new_php_root),
            &mode,
            read_only,
            Some(&work_root),
        )
        .map_err(map_err)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Enable selected extensions in production `php.ini` (requires typed path).
#[tauri::command]
pub async fn php_extension_apply(
    app: AppHandle,
    state: State<'_, AppState>,
    typed_path: String,
    selections: Vec<String>,
) -> Result<ExtensionApplyReport, String> {
    let work_root = state.work_root();
    let root = install_root(&state, &work_root)?;
    let _allow = component_allow_production_writes(&state, &work_root, &typed_path, &root)?;
    // A job like every other production write: one at a time, cancellable at
    // its safe points, recorded in the session log, and the window won't
    // close under it.
    run_job(app, &state, move || {
        extension_repair::apply_extensions_to_install(&root, &work_root, &selections)
            .map_err(map_err)
    })
    .await
}

/// Copy missing extension or runtime DLLs, enable selections, and refresh
/// Apache `LoadFile` preloads for shared dependencies.
#[tauri::command]
pub async fn php_extension_repair(
    app: AppHandle,
    state: State<'_, AppState>,
    typed_path: String,
    old_php_root: String,
    new_php_root: String,
    selections: Vec<String>,
    allow_line_download: bool,
) -> Result<ExtensionRepairReport, String> {
    let work_root = state.work_root();
    let root = install_root(&state, &work_root)?;
    let _allow = component_allow_production_writes(&state, &work_root, &typed_path, &root)?;
    run_job(app, &state, move || {
        extension_repair::repair_extensions(extension_repair::ExtensionRepairOptions {
            xampp_root: &root,
            new_php: std::path::Path::new(&new_php_root),
            old_php: std::path::Path::new(&old_php_root),
            work_root: &work_root,
            selections: &selections,
            allow_line_download,
        })
        .map_err(map_err)
    })
    .await
}
