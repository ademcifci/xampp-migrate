//! IPC for the Tomcat update's read-only check and release download. Thin on
//! purpose: the work is in `xampp_toolbox::tomcat_update`. See
//! docs/EXTRA_COMPONENTS_UPDATE_PLAN.md §5.

use serde::Serialize;
use std::path::PathBuf;
use tauri::{AppHandle, State};
use xampp_toolbox::tomcat_update::inventory::{self, TomcatCheck};
use xampp_toolbox::tomcat_update::release;
use xampp_toolbox::tomcat_update::switch::{
    self, FinalizeReport, RecoverReport, SwitchJournal, SwitchOptions, SwitchReport,
    TomcatUpdateStatus,
};

use crate::commands::{
    component_allow_production_writes, explicit_xampp_root_setting, map_err, run_job,
};
use crate::state::AppState;

/// The read-only check: Java, services, AJP, own web apps, update targets.
#[tauri::command]
pub async fn tomcat_check(state: State<'_, AppState>) -> Result<TomcatCheck, String> {
    let root = explicit_xampp_root_setting(&state)?;
    let work_root = state.work_root();
    tauri::async_runtime::spawn_blocking(move || inventory::check(&root, &work_root))
        .await
        .map_err(|e| e.to_string())
}

#[derive(Serialize)]
pub struct TomcatVersionChoice {
    pub line: String,
    pub version: String,
    pub pinned: bool,
}

#[derive(Serialize)]
pub struct TomcatVersionChoices {
    /// Newest first.
    pub choices: Vec<TomcatVersionChoice>,
    /// Set when some of Apache's lists couldn't be read; pinned releases are
    /// still listed.
    pub online_error: Option<String>,
}

/// The versions to choose from: Apache's current lists (when `online`) plus
/// any pinned release.
#[tauri::command]
pub async fn tomcat_list_versions(
    state: State<'_, AppState>,
    online: bool,
) -> Result<TomcatVersionChoices, String> {
    let work_root = state.work_root();
    tauri::async_runtime::spawn_blocking(move || {
        let pinned = release::load_pinned(&work_root);
        let is_pinned = |v: &str| pinned.iter().any(|p| p.version == v);
        let mut choices: Vec<TomcatVersionChoice> = Vec::new();
        let mut online_error = None;
        if online {
            let listing = release::fetch_available(&release::LiveNet);
            if !listing.errors.is_empty() {
                online_error = Some(listing.errors.join(" "));
            }
            choices.extend(listing.versions.into_iter().map(|a| TomcatVersionChoice {
                pinned: is_pinned(&a.version),
                line: a.line,
                version: a.version,
            }));
        }
        for p in &pinned {
            if choices.iter().any(|c| c.version == p.version) {
                continue;
            }
            let mut parts = p.version.split('.');
            let line = format!(
                "{}.{}",
                parts.next().unwrap_or_default(),
                parts.next().unwrap_or_default()
            );
            choices.push(TomcatVersionChoice {
                line,
                version: p.version.clone(),
                pinned: true,
            });
        }
        let key = |v: &str| {
            v.split('.')
                .map(|p| p.parse::<u32>().unwrap_or(0))
                .collect::<Vec<_>>()
        };
        choices.sort_by_key(|c| std::cmp::Reverse(key(&c.version)));
        TomcatVersionChoices {
            choices,
            online_error,
        }
    })
    .await
    .map_err(|e| e.to_string())
}

#[derive(Serialize)]
pub struct TomcatDownloadReport {
    pub version: String,
    pub zip_name: String,
    pub sha512: String,
    pub archive_bytes: u64,
    pub archive_path: PathBuf,
    pub extracted_to: PathBuf,
}

/// Downloads the version, checks it against Apache's published SHA-512, pins
/// it and extracts it into the work folder. The person confirmed in the app,
/// so this always approves. It first re-reads the check: a line the check
/// refuses (Java too old, ended line) isn't downloaded. Production is not
/// touched.
#[tauri::command]
pub async fn tomcat_download(
    app: AppHandle,
    state: State<'_, AppState>,
    version: String,
) -> Result<TomcatDownloadReport, String> {
    let root = explicit_xampp_root_setting(&state)?;
    let work_root = state.work_root();
    run_job(app, &state, move || {
        let check = inventory::check(&root, &work_root);
        let line = version.split('.').take(2).collect::<Vec<_>>().join(".");
        match check.targets.iter().find(|t| t.line == line) {
            Some(t) if t.available => {}
            Some(t) => {
                return Err(t
                    .refusal
                    .clone()
                    .unwrap_or_else(|| format!("Tomcat {line} can't be chosen for this install.")))
            }
            None => {
                return Err(format!(
                    "Tomcat {line} isn't a line this install can update to."
                ))
            }
        }
        let pin = release::pin_tomcat_release(&work_root, &version, true).map_err(map_err)?;
        let pinned = release::find_pinned(&work_root, &version)
            .ok_or_else(|| "the pin was written but can't be read back".to_owned())?;
        let extract = release::download_and_extract(&work_root, &pinned).map_err(map_err)?;
        Ok(TomcatDownloadReport {
            version: pin.version,
            zip_name: pin.zip_name,
            sha512: pin.sha512,
            archive_bytes: pin.archive_bytes,
            archive_path: pin.archive_path,
            extracted_to: extract.home,
        })
    })
    .await
}

/// Builds the new Tomcat from the pinned release in the work folder, checks it
/// with `configtest` and a test copy on free ports. Writes only to the work
/// folder; production is only read. `deploy_own_apps` also starts the person's
/// own web apps in the test copy.
#[tauri::command]
pub async fn tomcat_prepare(
    app: AppHandle,
    state: State<'_, AppState>,
    version: String,
    deploy_own_apps: bool,
) -> Result<xampp_toolbox::tomcat_update::prepare::TomcatPrepareReport, String> {
    let root = explicit_xampp_root_setting(&state)?;
    let work_root = state.work_root();
    run_job(app, &state, move || {
        use xampp_toolbox::tomcat_update::prepare;
        prepare::prepare(prepare::PrepareOptions {
            xampp_root: Some(&root),
            work_root: &work_root,
            version: &version,
            deploy_own_apps,
        })
        .map_err(map_err)
    })
    .await
}

/// What the page needs to choose between "switch", "finished, finalize" and
/// "unfinished, recover": the update in progress, the prepared versions and
/// where the current Tomcat will be kept.
#[tauri::command]
pub async fn tomcat_update_status(
    state: State<'_, AppState>,
) -> Result<TomcatUpdateStatus, String> {
    let work_root = state.work_root();
    let root = explicit_xampp_root_setting(&state).ok();
    tauri::async_runtime::spawn_blocking(move || switch::update_status(root.as_deref(), &work_root))
        .await
        .map_err(|e| e.to_string())
}

/// The saved prepare review for the most recent prepared Tomcat (or
/// `version`), only while the prepared copy and production's Tomcat are
/// unchanged. Lets the Ready panel survive a restart as administrator.
/// Read-only.
#[tauri::command]
pub async fn tomcat_prepared_review(
    state: State<'_, AppState>,
    version: Option<String>,
) -> Result<xampp_toolbox::tomcat_update::prepare::PreparedReview, String> {
    let root = explicit_xampp_root_setting(&state)?;
    let work_root = state.work_root();
    tauri::async_runtime::spawn_blocking(move || {
        xampp_toolbox::tomcat_update::prepare::prepared_review(
            &root,
            &work_root,
            version.as_deref(),
        )
    })
    .await
    .map_err(|e| e.to_string())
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

/// The switch. The typed folder stands in for the CLI's production opt-in;
/// it's checked here and not kept. From the moment the service is stopped the
/// job can't be cancelled: it runs to the end or rolls back.
#[tauri::command]
pub async fn tomcat_switch(
    app: AppHandle,
    state: State<'_, AppState>,
    version: String,
    typed_path: String,
    auto_rollback: bool,
    accept_javax_conversion: bool,
) -> Result<SwitchReport, String> {
    let work_root = state.work_root();
    let root = install_root(&state, &work_root)?;
    let allow_writes = component_allow_production_writes(&state, &work_root, &typed_path, &root)?;
    run_job(app, &state, move || {
        switch::run_tomcat_switch(SwitchOptions {
            xampp_root: Some(&root),
            work_root: &work_root,
            version: &version,
            auto_rollback,
            accept_javax_conversion,
            typed_root: &typed_path,
            allow_production_writes: allow_writes,
        })
        .map_err(map_err)
    })
    .await
}

/// Puts the previous Tomcat back, after a finished switch or one that
/// stopped part-way. Same confirmation as the switch.
#[tauri::command]
pub async fn tomcat_rollback(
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

/// Finishes an interrupted update: one that had switched is kept, any other
/// is rolled back.
#[tauri::command]
pub async fn tomcat_recover(
    app: AppHandle,
    state: State<'_, AppState>,
    typed_path: String,
) -> Result<RecoverReport, String> {
    let work_root = state.work_root();
    let root = install_root(&state, &work_root)?;
    let allow_writes = component_allow_production_writes(&state, &work_root, &typed_path, &root)?;
    run_job(app, &state, move || {
        switch::recover(Some(&root), &work_root, &typed_path, allow_writes).map_err(map_err)
    })
    .await
}

/// Ends the update; with `delete_old`, deletes the previous Tomcat folder
/// (only one this app made inside the install; a failed folder is never
/// deleted).
#[tauri::command]
pub async fn tomcat_finalize(
    app: AppHandle,
    state: State<'_, AppState>,
    delete_old: bool,
    typed_path: Option<String>,
) -> Result<FinalizeReport, String> {
    let work_root = state.work_root();
    let root = match switch::load_journal(&work_root).map_err(map_err)? {
        Some(j) => j.xampp_root,
        None => return Err("there's no Tomcat update to finalize".into()),
    };
    let allowed = delete_old
        && component_allow_production_writes(
            &state,
            &work_root,
            typed_path.as_deref().unwrap_or(""),
            &root,
        )?;
    let typed = typed_path;
    run_job(app, &state, move || {
        switch::finalize(
            Some(&root),
            &work_root,
            typed.as_deref(),
            delete_old,
            allowed,
        )
        .map_err(map_err)
    })
    .await
}
