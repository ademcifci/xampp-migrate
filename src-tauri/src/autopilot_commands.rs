//! IPC for the automatic (installer-style) upgrade. Thin on purpose: the
//! work is in `xampp_toolbox::autopilot`. See docs/AUTOMATED_MODE_PLAN.md.

use crate::commands::{map_err, off_ui_thread, resolve_production_authorization, run_job};
use crate::state::AppState;
use serde::Serialize;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, State};
use xampp_toolbox::autopilot::{self, AutopilotInputs, AutopilotRun, Secrets};
use xampp_toolbox::config_diff::ConfigDifferences;

fn normalized_path_key(path: &Path) -> Result<String, String> {
    xampp_toolbox::safety_io::normalized(path)
        .map(|p| p.to_string_lossy().to_ascii_lowercase())
        .map_err(|e| e.to_string())
}

/// Lists databases only for an install the operator has bound in settings,
/// validated automatic-upgrade inputs, or an active run — not an arbitrary path.
fn resolve_list_databases_root(state: &AppState, claimed: &str) -> Result<PathBuf, String> {
    let claimed_path = PathBuf::from(claimed.trim());
    if !xampp_toolbox::discover::is_probable_xampp(&claimed_path) {
        return Err(format!(
            "{} doesn't look like an XAMPP folder (no Apache, MariaDB, or PHP in it)",
            claimed_path.display()
        ));
    }
    let claimed_key = normalized_path_key(&claimed_path)?;

    let matches = |candidate: &Path| -> Result<bool, String> {
        Ok(normalized_path_key(candidate)? == claimed_key)
    };

    if let Ok(Some(run)) = autopilot::load_run(&state.work_root()) {
        if matches(&run.inputs.production_root)? {
            return Ok(claimed_path);
        }
    }
    if let Some(validated) = state.lock_validated_autopilot().clone() {
        if matches(&validated)? {
            return Ok(claimed_path);
        }
    }
    if let Some(cfg) = state.xampp_root() {
        if matches(&cfg)? {
            return Ok(cfg);
        }
    }
    Err(
        "That production folder doesn't match the XAMPP folder in settings, the folders you validated on the automatic upgrade path, or the active upgrade run."
            .into(),
    )
}

/// Blank = no password; the library then falls back to the env var.
fn secrets(db_password: Option<String>) -> Secrets {
    crate::commands::register_password(db_password.as_deref());
    Secrets {
        db_password: db_password.filter(|p| !p.is_empty()),
    }
}

/// Starting values for the input pages, from the saved settings and
/// auto-detection.
#[tauri::command]
pub async fn autopilot_suggest_inputs(app: AppHandle) -> Result<AutopilotInputs, String> {
    // Auto-detection can ask Windows for its services.
    off_ui_thread(&app, suggest_inputs).await
}

fn suggest_inputs(state: &AppState) -> AutopilotInputs {
    let s = state.lock_settings().clone();
    let production_root = s.xampp_root.clone().map(PathBuf::from).unwrap_or_default();
    let rollback_root = if s.rollback_root.trim().is_empty() {
        xampp_toolbox::suggest_rollback_root(&production_root)
    } else {
        PathBuf::from(s.rollback_root.trim())
    };
    let archive = s.stage_archive_path.trim();
    AutopilotInputs {
        work_root: PathBuf::from(&s.work_root),
        production_root,
        rollback_root,
        staged_version: s.staged_version.clone(),
        archive_path: (!archive.is_empty()).then(|| PathBuf::from(archive)),
        databases: Vec::new(),
        exclude_databases: Vec::new(),
        allow_partial_backup: s.allow_partial_backup,
        wordpress_sites: Vec::new(),
        preserve_acls: s.preserve_promote_acls,
        // Q5: on by default. Only a person can tell whether the sites work
        // on the new PHP version; the automated checks can't.
        keep_test_stack_running: true,
        rollback_on_http_regression: true,
        extra_health_urls: Vec::new(),
        accept_weak_baseline: false,
        carry_mailpit_messages: false,
    }
}

/// Err if the folders can't work at all; Ok carries warnings.
#[tauri::command]
pub fn autopilot_validate_inputs(
    state: State<AppState>,
    inputs: AutopilotInputs,
) -> Result<Vec<String>, String> {
    autopilot::validate_inputs(&inputs).map_err(map_err)?;
    if !xampp_toolbox::discover::is_probable_xampp(&inputs.production_root) {
        return Err(format!(
            "{} doesn't look like an XAMPP folder (no Apache, MariaDB, or PHP in it)",
            inputs.production_root.display()
        ));
    }
    *state.lock_validated_autopilot() = Some(inputs.production_root.clone());
    let mut warnings = Vec::new();
    if !xampp_toolbox::disk::same_drive(&inputs.work_root, &inputs.production_root) {
        warnings.push(
            "The work folder is on a different drive from XAMPP. That works, but the upgrade \
             copies the new version across drives, which can take longer."
                .to_string(),
        );
    }
    Ok(warnings)
}

#[tauri::command]
pub async fn autopilot_list_databases(
    state: State<'_, AppState>,
    production_root: String,
    db_password: Option<String>,
) -> Result<Vec<String>, String> {
    let root = resolve_list_databases_root(&state, &production_root)?;
    tauri::async_runtime::spawn_blocking(move || {
        let password = secrets(db_password).db_password;
        xampp_toolbox::discover::list_databases_with_password(&root, password.as_deref())
            .map_err(map_err)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Serialize)]
pub struct WordPressSiteChoice {
    pub folder: String,
    /// Only catalog sites can be rehearsed (the catalog names each site's
    /// database and the account to create for it).
    pub in_catalog: bool,
}

/// Top-level htdocs folders that hold a WordPress install.
fn wordpress_folders(htdocs: &Path, sites: &[PathBuf]) -> Vec<String> {
    let mut folders: Vec<String> = sites
        .iter()
        .filter_map(|p| p.strip_prefix(htdocs).ok()?.components().next())
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    folders.sort();
    folders.dedup();
    folders
}

#[tauri::command]
pub async fn autopilot_list_wordpress_sites(
    state: State<'_, AppState>,
    production_root: String,
    work_root: String,
) -> Result<Vec<WordPressSiteChoice>, String> {
    let root = resolve_list_databases_root(&state, &production_root)?;
    let work = work_root.trim().to_string();
    tauri::async_runtime::spawn_blocking(move || {
        let htdocs = root.join("htdocs");
        let work = Path::new(&work);
        // Reads only: the catalog is written when preparation starts, inside
        // its job and locks, for the folders it validated.
        let sites = xampp_toolbox::discover::scan_wordpress_sites(&htdocs);
        let (catalog, _) = xampp_toolbox::wordpress_rollout::catalog_with_htdocs(work, &htdocs)
            .map_err(map_err)?;
        Ok(wordpress_folders(&htdocs, &sites)
            .into_iter()
            .map(|folder| WordPressSiteChoice {
                in_catalog: catalog.sites.contains_key(&folder),
                folder,
            })
            .collect())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn autopilot_preflight(
    app: AppHandle,
    state: State<'_, AppState>,
    inputs: AutopilotInputs,
    db_password: Option<String>,
) -> Result<serde_json::Value, String> {
    let secrets = secrets(db_password);
    run_job(app, &state, move || {
        let report = autopilot::run_preflight(&inputs, &secrets).map_err(map_err)?;
        Ok(serde_json::json!({
            "checks": report.checks,
            "blocked": report.blocked(),
            "warnings": report.warnings(),
        }))
    })
    .await
}

#[derive(Serialize)]
pub struct TaskTitle {
    pub id: autopilot::PrepareTask,
    pub title: &'static str,
}

/// The preparation tasks in order. Progress events carry these titles.
#[tauri::command]
pub fn autopilot_list_tasks() -> Vec<TaskTitle> {
    autopilot::PrepareTask::all_in_order()
        .iter()
        .map(|t| TaskTitle {
            id: *t,
            title: t.title(),
        })
        .collect()
}

#[derive(Serialize)]
pub struct CutoverTaskTitle {
    pub id: autopilot::CutoverTask,
    pub title: &'static str,
}

/// The cutover tasks in order. Progress events carry these titles.
#[tauri::command]
pub fn autopilot_list_cutover_tasks() -> Vec<CutoverTaskTitle> {
    autopilot::CutoverTask::all_in_order()
        .iter()
        .map(|t| CutoverTaskTitle {
            id: *t,
            title: t.title(),
        })
        .collect()
}

/// Runs the cutover with every production step as a dry run.
#[tauri::command]
pub async fn autopilot_rehearse_cutover(
    app: AppHandle,
    state: State<'_, AppState>,
    run_id: Option<String>,
) -> Result<AutopilotRun, String> {
    let work_root = state.work_root();
    ensure_shown_run(&work_root, run_id.as_deref())?;
    run_job(app, &state, move || {
        autopilot::start_cutover(&work_root, None, &Secrets::default(), false, true)
            .map_err(map_err)?;
        reload(&work_root)
    })
    .await
}

/// The real upgrade. The typed path (plus administrator rights) creates the
/// authorization here, and it's dropped when this call returns: never
/// stored in the app state or on disk, so every attempt confirms again.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn autopilot_upgrade(
    app: AppHandle,
    state: State<'_, AppState>,
    typed_path: String,
    auto_rollback: bool,
    rollback_on_http_regression: bool,
    db_password: Option<String>,
    run_id: Option<String>,
    extra_health_urls: Option<Vec<String>>,
    accept_weak_baseline: Option<bool>,
) -> Result<AutopilotRun, String> {
    let work_root = state.work_root();
    ensure_shown_run(&work_root, run_id.as_deref())?;
    let authorization = resolve_production_authorization(&state, &work_root, &typed_path)?;
    let secrets = secrets(db_password);
    run_job(app, &state, move || {
        // The addresses that must answer afterwards, and whether to go ahead
        // when the check before the stop can't confirm the sites by itself.
        if extra_health_urls.is_some() || accept_weak_baseline.is_some() {
            autopilot::set_upgrade_preferences(
                &work_root,
                extra_health_urls.unwrap_or_default(),
                accept_weak_baseline.unwrap_or(false),
            )
            .map_err(map_err)?;
        }
        autopilot::start_cutover(
            &work_root,
            Some(authorization),
            &secrets,
            auto_rollback,
            rollback_on_http_regression,
        )
        .map_err(map_err)?;
        reload(&work_root)
    })
    .await
}

/// After an upgrade stopped part-way: puts the old install back, or just
/// restarts the services if production was never swapped.
#[tauri::command]
pub async fn autopilot_recover(
    app: AppHandle,
    state: State<'_, AppState>,
    typed_path: String,
    run_id: Option<String>,
) -> Result<AutopilotRun, String> {
    let work_root = state.work_root();
    ensure_shown_run(&work_root, run_id.as_deref())?;
    let authorization = resolve_production_authorization(&state, &work_root, &typed_path)?;
    run_job(app, &state, move || {
        autopilot::recover(&work_root, authorization).map_err(map_err)?;
        reload(&work_root)
    })
    .await
}

/// After the site check found problems and nothing was rolled back: keeps
/// the new version so it can be finalized. Changes nothing in production.
#[tauri::command]
pub async fn autopilot_accept_site_regressions(
    app: AppHandle,
    state: State<'_, AppState>,
    run_id: Option<String>,
) -> Result<AutopilotRun, String> {
    let work_root = state.work_root();
    ensure_shown_run(&work_root, run_id.as_deref())?;
    run_job(app, &state, move || {
        autopilot::accept_site_regressions(&work_root).map_err(map_err)?;
        reload(&work_root)
    })
    .await
}

/// What deleting the old install would also delete (read-only), for the
/// finalize confirmation.
#[tauri::command]
pub async fn autopilot_finalize_notice(
    app: AppHandle,
) -> Result<autopilot::FinalizeNotice, String> {
    off_ui_thread(&app, |state| {
        autopilot::finalize_notice(&state.work_root()).map_err(map_err)
    })
    .await?
}

/// After a completed upgrade: out-of-support notes for the PHP and MariaDB
/// now in production (read-only; empty when both are fine).
#[tauri::command]
pub async fn autopilot_support_notes(app: AppHandle) -> Result<Vec<String>, String> {
    off_ui_thread(&app, |state| {
        let run = autopilot::load_run(&state.work_root()).map_err(map_err)?;
        Ok(run
            .map(|run| {
                autopilot::component_support_notes(
                    &run.inputs.production_root,
                    &state.work_root(),
                    chrono::Local::now().date_naive(),
                )
            })
            .unwrap_or_default())
    })
    .await?
}

#[tauri::command]
pub async fn autopilot_finalize(
    app: AppHandle,
    state: State<'_, AppState>,
    delete_old_install: bool,
    typed_path: Option<String>,
    run_id: Option<String>,
) -> Result<AutopilotRun, String> {
    let work_root = state.work_root();
    ensure_shown_run(&work_root, run_id.as_deref())?;
    // Deleting the old install ends the rollback window: the same
    // confirmation as the upgrade (typed folder, elevated), as component
    // finalize asks for its retained copy.
    if delete_old_install {
        resolve_production_authorization(&state, &work_root, typed_path.as_deref().unwrap_or(""))?;
    }
    run_job(app, &state, move || {
        autopilot::finalize(
            &work_root,
            delete_old_install,
            typed_path.as_deref().filter(|p| !p.trim().is_empty()),
        )
        .map_err(map_err)?;
        reload(&work_root)
    })
    .await
}

/// The run in the current work folder, if any: drives the Resume page.
#[tauri::command]
pub async fn autopilot_get_run(app: AppHandle) -> Result<Option<serde_json::Value>, String> {
    off_ui_thread(&app, |state| {
        autopilot::load_run_view(&state.work_root())
            .map_err(map_err)?
            .map(|(run, active)| {
                let phase = if active && run.cutover.as_ref().is_some_and(|c| !c.rehearsal) {
                    xampp_toolbox::cutover_wizard::load_session(&run.inputs.work_root)
                        .filter(|s| {
                            s.production_root == run.inputs.production_root
                                && s.rollback_root == run.inputs.rollback_root
                        })
                        .and_then(|s| xampp_toolbox::cutover_wizard::promote_progress(&s))
                } else {
                    None
                };
                let mut value = serde_json::to_value(run).map_err(|e| e.to_string())?;
                value["runtime_active"] = active.into();
                value["runtime_swap_phase"] = phase.into();
                Ok(value)
            })
            .transpose()
    })
    .await?
}

/// What the new install would drop (settings, files, folders) and what has
/// been chosen for each. Reads only; an error means the preview isn't built.
#[tauri::command]
pub async fn autopilot_carry_plan(
    app: AppHandle,
) -> Result<xampp_toolbox::carry_forward::PlanView, String> {
    off_ui_thread(&app, |state| {
        xampp_toolbox::carry_forward::current_view(&state.work_root()).map_err(map_err)
    })
    .await?
}

/// Saves the choices and rebuilds the new install's preview with them. Only
/// builds in the work folder: production isn't touched, and once the upgrade
/// itself has started the choices can no longer change.
#[tauri::command]
pub async fn autopilot_carry_apply(
    app: AppHandle,
    state: State<'_, AppState>,
    choices: std::collections::BTreeMap<String, xampp_toolbox::carry_forward::Choice>,
    carry_mailpit_messages: Option<bool>,
    accept_groups: Option<Vec<String>>,
    accept_group: Option<String>,
    run_id: Option<String>,
) -> Result<xampp_toolbox::carry_forward::PlanView, String> {
    let work_root = state.work_root();
    ensure_shown_run(&work_root, run_id.as_deref())?;
    if let Some(run) = autopilot::load_run(&work_root).map_err(map_err)? {
        if run.cutover.as_ref().is_some_and(|c| !c.rehearsal) {
            return Err(
                "the upgrade has started, so the choices can't change now; the preview it uses is fixed"
                    .into(),
            );
        }
    }
    run_job(app, &state, move || {
        xampp_toolbox::carry_forward::apply_choices_with_groups(
            &work_root,
            choices,
            carry_mailpit_messages,
            accept_groups
                .unwrap_or_default()
                .into_iter()
                .chain(accept_group)
                .collect(),
        )
        .map_err(map_err)
    })
    .await
}

/// Database exports that failed in this preparation's backup, each with the
/// error it recorded and whether repair or exclusion applies. Reads only.
#[tauri::command]
pub async fn autopilot_failed_exports(
    app: AppHandle,
) -> Result<Option<autopilot::FailedExportsView>, String> {
    off_ui_thread(&app, |state| {
        autopilot::failed_exports(&state.work_root()).map_err(map_err)
    })
    .await?
}

/// Blockers that no choice on the stopped-preparation page can clear (today:
/// the full upgrade would downgrade MariaDB), each saying where to go
/// instead. Reads only; empty without a run.
#[tauri::command]
pub async fn autopilot_standing_blockers(app: AppHandle) -> Result<Vec<String>, String> {
    off_ui_thread(&app, |state| {
        Ok(
            match autopilot::load_run(&state.work_root()).map_err(map_err)? {
                Some(run) => autopilot::standing_blockers(&run.inputs),
                None => Vec::new(),
            },
        )
    })
    .await?
}

/// Read-only: whether the database server a repair would reach is positively
/// this run's install (`verified`, `mismatch`, or `unverifiable`).
#[tauri::command]
pub async fn autopilot_check_repair_target(
    app: AppHandle,
    db_password: Option<String>,
) -> Result<xampp_toolbox::cutover_wizard::RepairTargetStatus, String> {
    let secrets = secrets(db_password);
    off_ui_thread(&app, move |state| {
        let run = autopilot::load_run(&state.work_root())
            .map_err(map_err)?
            .ok_or_else(|| "there's no automatic upgrade here".to_string())?;
        let password = secrets
            .db_password
            .clone()
            .or_else(|| std::env::var("XAMPP_TOOLBOX_DB_PASSWORD").ok());
        Ok(xampp_toolbox::cutover_wizard::repair_target_status(
            &run.inputs.production_root,
            password.as_deref(),
        ))
    })
    .await?
}

/// Applies the choices for the failed exports. A repair changes the live
/// database, so it needs the typed folder (and administrator rights), which
/// make the authorization here and nowhere else; an exclusion changes nothing
/// in production. The preparation is then ready to resume.
#[tauri::command]
pub async fn autopilot_resolve_failed_exports(
    app: AppHandle,
    state: State<'_, AppState>,
    actions: Vec<xampp_toolbox::cutover_wizard::CorruptDbActionEntry>,
    typed_path: Option<String>,
    db_password: Option<String>,
    run_id: Option<String>,
) -> Result<autopilot::ResolveReport, String> {
    let work_root = state.work_root();
    ensure_shown_run(&work_root, run_id.as_deref())?;
    let repairing = actions.iter().any(|a| a.action.changes_production());
    let authorization = if repairing {
        Some(resolve_production_authorization(
            &state,
            &work_root,
            typed_path.as_deref().unwrap_or_default(),
        )?)
    } else {
        None
    };
    let secrets = secrets(db_password);
    run_job(app, &state, move || {
        autopilot::resolve_failed_exports(&work_root, actions, authorization.as_ref(), &secrets)
            .map_err(map_err)
    })
    .await
}

/// The same choices as the automatic upgrade's review page, for Advanced
/// mode: saved in the work folder and applied whenever the preview is built,
/// so a choice made in either mode shows in both.
#[tauri::command]
pub async fn cutover_wizard_carry_apply(
    app: AppHandle,
    state: State<'_, AppState>,
    choices: std::collections::BTreeMap<String, xampp_toolbox::carry_forward::Choice>,
    carry_mailpit_messages: Option<bool>,
    accept_groups: Option<Vec<String>>,
    accept_group: Option<String>,
) -> Result<xampp_toolbox::carry_forward::PlanView, String> {
    let work_root = state.work_root();
    run_job(app, &state, move || {
        xampp_toolbox::carry_forward::apply_choices_with_groups(
            &work_root,
            choices,
            carry_mailpit_messages,
            accept_groups
                .unwrap_or_default()
                .into_iter()
                .chain(accept_group)
                .collect(),
        )
        .map_err(map_err)
    })
    .await
}

/// A run file copied or moved into the current work folder from another
/// one: every action on it is refused, so the page offers the real choices
/// instead of Resume.
#[derive(Debug, Serialize)]
pub struct RunFolderMismatch {
    /// The work folder the run belongs to (where its work happens).
    pub saved_work_root: String,
    /// The work folder selected now, which only holds a copy of the run.
    pub current_work_root: String,
}

fn run_folder_mismatch(work_root: &Path) -> Result<Option<RunFolderMismatch>, String> {
    let Some(run) = autopilot::load_run(work_root).map_err(map_err)? else {
        return Ok(None);
    };
    if !autopilot::run_belongs_elsewhere(&run, work_root).map_err(map_err)? {
        return Ok(None);
    }
    Ok(Some(RunFolderMismatch {
        saved_work_root: run.inputs.work_root.display().to_string(),
        current_work_root: work_root.display().to_string(),
    }))
}

#[tauri::command]
pub async fn autopilot_run_folder_mismatch(
    app: AppHandle,
) -> Result<Option<RunFolderMismatch>, String> {
    off_ui_thread(&app, |state| run_folder_mismatch(&state.work_root())).await?
}

/// The run that the copy in `here` was made from, still in its own work
/// folder: the one "select that folder again" switches to.
fn original_of_copied_run(here: &Path) -> Result<AutopilotRun, String> {
    let copy = autopilot::load_run(here).map_err(map_err)?.ok_or_else(|| {
        format!(
            "there's no automatic upgrade in {} any more; reload",
            here.display()
        )
    })?;
    if !autopilot::run_belongs_elsewhere(&copy, here).map_err(map_err)? {
        return Err(format!(
            "the automatic upgrade in {} already belongs to this work folder; reload",
            here.display()
        ));
    }
    let saved = copy.inputs.work_root.clone();
    let original = autopilot::load_run(&saved).map_err(map_err)?.ok_or_else(|| {
        format!(
            "{} no longer holds this automatic upgrade (it may have been moved or deleted), so it can't be \
             selected again. Nothing was changed; start a new preparation here instead",
            saved.display()
        )
    })?;
    if original.id != copy.id
        || autopilot::run_belongs_elsewhere(&original, &saved).map_err(map_err)?
    {
        return Err(format!(
            "{} now holds a different automatic upgrade ({}) from the copy here ({}). Nothing was changed; \
             check that folder in Settings, or start a new preparation here",
            saved.display(),
            original.id,
            copy.id
        ));
    }
    Ok(original)
}

/// Selects the copied run's own work folder again (with the run's other
/// folders and version, as starting it did) and returns the run there.
#[tauri::command]
pub async fn autopilot_return_to_run_folder(
    app: AppHandle,
    run_id: Option<String>,
) -> Result<AutopilotRun, String> {
    off_ui_thread(&app, move |state| {
        crate::commands::with_job_reserved(state, || {
            let here = state.work_root();
            ensure_shown_run(&here, run_id.as_deref())?;
            let original = original_of_copied_run(&here)?;
            remember_inputs(state, &original.inputs)?;
            Ok(original)
        })
    })
    .await?
}

/// Saves the run's folders and version as the app settings, so the next
/// launch finds the run and Advanced mode works on the same install.
fn remember_inputs(state: &AppState, inputs: &AutopilotInputs) -> Result<(), String> {
    let mut s = state.lock_settings().clone();
    s.work_root = inputs.work_root.display().to_string();
    s.xampp_root = Some(inputs.production_root.display().to_string());
    s.rollback_root = inputs.rollback_root.display().to_string();
    s.staged_version = inputs.staged_version.clone();
    s.stage_archive_path = inputs
        .archive_path
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    // Advanced mode's selected-database backup settings are independent.
    s.allow_partial_backup = inputs.allow_partial_backup;
    s.preserve_promote_acls = inputs.preserve_acls;
    // Same path as the settings page: guarded, and a folder change drops
    // authorization and moves the diagnostic log.
    crate::commands::apply_settings(state, s)
}

/// The run the page shows must be the one in the current work folder: a
/// second window, or settings changed since, would otherwise upgrade, roll
/// back, keep or finalize a different run than the one confirmed.
fn ensure_shown_run(work_root: &Path, shown: Option<&str>) -> Result<(), String> {
    let shown = shown.filter(|id| !id.trim().is_empty()).ok_or_else(|| {
        "this page doesn't say which automatic upgrade it shows; reload it and try again"
            .to_string()
    })?;
    match autopilot::load_run(work_root).map_err(map_err)? {
        Some(run) if run.id == shown => Ok(()),
        Some(run) => Err(format!(
            "the automatic upgrade in {} is a different run ({}) from the one shown; reload and check it before continuing. Nothing was changed",
            work_root.display(),
            run.id
        )),
        None => Err(format!("there's no automatic upgrade in {} any more; reload. Nothing was changed", work_root.display())),
    }
}

fn reload(work_root: &Path) -> Result<AutopilotRun, String> {
    autopilot::load_run(work_root)
        .map_err(map_err)?
        .ok_or_else(|| "the run file disappeared".to_string())
}

#[tauri::command]
pub async fn autopilot_start_prepare(
    app: AppHandle,
    state: State<'_, AppState>,
    inputs: AutopilotInputs,
    db_password: Option<String>,
) -> Result<AutopilotRun, String> {
    autopilot::validate_inputs(&inputs).map_err(map_err)?;
    let work_root = inputs.work_root.clone();
    let secrets = secrets(db_password);
    // The settings change happens under the same job reservation as the
    // preparation, so no other job can start between them.
    let remembered = inputs.clone();
    crate::commands::run_job_after(
        app,
        &state,
        || {
            // Refused before the settings change, not after it.
            xampp_toolbox::install_registry::ensure_no_other_open_work(
                &remembered.production_root,
                &remembered.work_root,
                xampp_toolbox::install_registry::Scope::Upgrade,
            )
            .map_err(map_err)?;
            remember_inputs(&state, &remembered)
        },
        move || {
            autopilot::start_prepare(inputs, &secrets).map_err(map_err)?;
            reload(&work_root)
        },
    )
    .await
}

#[tauri::command]
pub async fn autopilot_resume(
    app: AppHandle,
    state: State<'_, AppState>,
    db_password: Option<String>,
    run_id: Option<String>,
) -> Result<AutopilotRun, String> {
    let work_root = state.work_root();
    ensure_shown_run(&work_root, run_id.as_deref())?;
    let secrets = secrets(db_password);
    run_job(app, &state, move || {
        autopilot::resume_prepare(&work_root, &secrets).map_err(map_err)?;
        reload(&work_root)
    })
    .await
}

/// Makes sure the test site is running while the run is paused for
/// testing (it may not be after a reboot). Ok carries a status note.
#[tauri::command]
pub async fn autopilot_start_test_site(
    app: AppHandle,
    state: State<'_, AppState>,
    run_id: Option<String>,
) -> Result<String, String> {
    let work_root = state.work_root();
    ensure_shown_run(&work_root, run_id.as_deref())?;
    run_job(app, &state, move || {
        autopilot::start_test_site(&work_root).map_err(map_err)
    })
    .await
}

#[tauri::command]
pub async fn autopilot_continue_after_tests(
    app: AppHandle,
    state: State<'_, AppState>,
    db_password: Option<String>,
    run_id: Option<String>,
    skip_testing: Option<bool>,
) -> Result<AutopilotRun, String> {
    let work_root = state.work_root();
    ensure_shown_run(&work_root, run_id.as_deref())?;
    let secrets = secrets(db_password);
    run_job(app, &state, move || {
        if skip_testing.unwrap_or(false) {
            autopilot::skip_tests(&work_root, &secrets).map_err(map_err)?;
        } else {
            autopilot::continue_after_tests(&work_root, &secrets).map_err(map_err)?;
        }
        reload(&work_root)
    })
    .await
}

/// Checks whether continuing would rebuild the test stack first.
#[tauri::command]
pub async fn autopilot_tests_to_redo(
    app: AppHandle,
    run_id: Option<String>,
) -> Result<Vec<autopilot::PrepareTask>, String> {
    off_ui_thread(&app, move |state| {
        let work = state.work_root();
        ensure_shown_run(&work, run_id.as_deref())?;
        autopilot::tasks_to_redo_before_tests(&work).map_err(map_err)
    })
    .await?
}

/// The report Assembly preview writes: what the new install won't carry
/// over from the current one.
#[tauri::command]
pub async fn autopilot_config_differences(
    app: AppHandle,
) -> Result<Option<serde_json::Value>, String> {
    off_ui_thread(&app, |state| config_differences(&state.work_root())).await?
}

fn config_differences(work_root: &Path) -> Result<Option<serde_json::Value>, String> {
    // The saved report may predate the current comparison rules: recompute it
    // from the preview so the screen and the upgrade's own checks agree. If
    // that can't be done, the saved report is shown as it is.
    let baseline = work_root
        .join("cutover-wizard")
        .join("config-differences.json");
    let fresh = xampp_toolbox::cutover_wizard::load_session(work_root)
        .map(|session| xampp_toolbox::cutover_wizard::refresh_config_differences(&session))
        .transpose();
    let (diff, path) = match fresh {
        Ok(Some(Some(diff))) => (
            diff,
            work_root.join("cutover-wizard/config-differences-current.json"),
        ),
        other => {
            if let Err(e) = other {
                xampp_toolbox::diagnostics::record(
                    "config_differences_refresh_failed",
                    "autopilot_config_differences",
                    &e.to_string(),
                );
            }
            if !baseline.is_file() {
                return Ok(None);
            }
            let raw = std::fs::read_to_string(&baseline).map_err(|e| e.to_string())?;
            (
                serde_json::from_str::<ConfigDifferences>(&raw).map_err(|e| e.to_string())?,
                baseline,
            )
        }
    };
    Ok(Some(serde_json::json!({
        "summary": diff.summary(),
        "not_carried_over": diff.not_carried_over_count(),
        "report_path": path.display().to_string(),
        "differences": diff,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_act_only_on_the_run_the_page_shows() {
        let work = std::env::temp_dir().join(format!(
            "xampp-shown-run-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&work).unwrap();
        assert!(ensure_shown_run(&work, Some("anything"))
            .unwrap_err()
            .contains("no automatic upgrade"));
        let run = AutopilotRun::new(AutopilotInputs {
            work_root: work.clone(),
            production_root: work.join("xampp"),
            rollback_root: work.join("xampp-old"),
            staged_version: "9.9.9".into(),
            archive_path: None,
            databases: vec![],
            exclude_databases: vec![],
            allow_partial_backup: false,
            wordpress_sites: vec![],
            preserve_acls: false,
            keep_test_stack_running: false,
            rollback_on_http_regression: true,
            extra_health_urls: vec![],
            accept_weak_baseline: false,
            carry_mailpit_messages: false,
        });
        std::fs::write(
            autopilot::run_path(&work),
            serde_json::to_string(&run).unwrap(),
        )
        .unwrap();
        ensure_shown_run(&work, Some(&run.id)).unwrap();
        assert!(ensure_shown_run(&work, Some("another-run"))
            .unwrap_err()
            .contains("different run"));
        assert!(ensure_shown_run(&work, None)
            .unwrap_err()
            .contains("reload"));
        std::fs::remove_dir_all(work).unwrap();
    }

    /// AP-A03 follow-up: the page learns up front that the run here was
    /// copied from another work folder, and "select it again" only switches
    /// to that folder when it still holds the same run.
    #[test]
    fn a_copied_run_is_reported_and_only_its_own_folder_is_offered() {
        let root = std::env::temp_dir().join(format!(
            "xampp-copied-run-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let a = root.join("work-a");
        let b = root.join("work-b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        assert!(
            run_folder_mismatch(&b).unwrap().is_none(),
            "no run, no mismatch"
        );
        let run = AutopilotRun::new(AutopilotInputs {
            work_root: a.clone(),
            production_root: root.join("xampp"),
            rollback_root: root.join("xampp-old"),
            staged_version: "9.9.9".into(),
            archive_path: None,
            databases: vec![],
            exclude_databases: vec![],
            allow_partial_backup: false,
            wordpress_sites: vec![],
            preserve_acls: false,
            keep_test_stack_running: false,
            rollback_on_http_regression: true,
            extra_health_urls: vec![],
            accept_weak_baseline: false,
            carry_mailpit_messages: false,
        });
        let raw = serde_json::to_string(&run).unwrap();
        std::fs::write(autopilot::run_path(&a), &raw).unwrap();
        std::fs::write(autopilot::run_path(&b), &raw).unwrap();

        assert!(run_folder_mismatch(&a).unwrap().is_none());
        assert!(run_folder_mismatch(&a.join(".")).unwrap().is_none());
        let mismatch = run_folder_mismatch(&b).unwrap().expect("copied run");
        assert_eq!(mismatch.saved_work_root, a.display().to_string());
        assert_eq!(mismatch.current_work_root, b.display().to_string());

        assert_eq!(original_of_copied_run(&b).unwrap().id, run.id);
        assert!(original_of_copied_run(&a)
            .unwrap_err()
            .contains("already belongs"));

        // A different run in A now: don't switch to it.
        let mut other = run.clone();
        other.id = "another-run".into();
        std::fs::write(
            autopilot::run_path(&a),
            serde_json::to_string(&other).unwrap(),
        )
        .unwrap();
        assert!(original_of_copied_run(&b)
            .unwrap_err()
            .contains("different automatic upgrade"));

        // A moved away: nothing to go back to.
        std::fs::remove_file(autopilot::run_path(&a)).unwrap();
        assert!(original_of_copied_run(&b)
            .unwrap_err()
            .contains("no longer holds"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn wordpress_folders_are_top_level_htdocs_names_without_duplicates() {
        let htdocs = PathBuf::from(r"D:\xampp\htdocs");
        let sites = vec![
            htdocs.join("shop"),
            htdocs.join("clients").join("acme"),
            htdocs.join("clients").join("globex"),
            PathBuf::from(r"E:\elsewhere\site"),
        ];
        assert_eq!(wordpress_folders(&htdocs, &sites), vec!["clients", "shop"]);
    }

    #[test]
    fn blank_password_means_none() {
        assert!(secrets(Some(String::new())).db_password.is_none());
        assert_eq!(
            secrets(Some("pw".into())).db_password.as_deref(),
            Some("pw")
        );
    }

    #[test]
    fn rollback_suggestion_keeps_a_free_configured_path() {
        let free = std::env::temp_dir().join("xampp-toolbox-no-such-rollback-dir");
        assert_eq!(
            xampp_toolbox::resolve_rollback_root(&free, Path::new(r"D:\xampp")).unwrap(),
            free
        );
    }

    #[test]
    fn configured_existing_rollback_path_errors() {
        let taken = std::env::temp_dir();
        let prod = std::env::temp_dir().join("xampp-toolbox-fake-prod");
        let err = xampp_toolbox::resolve_rollback_root(&taken, &prod).unwrap_err();
        assert!(err.to_string().contains("already exists"), "{err}");
    }
}
