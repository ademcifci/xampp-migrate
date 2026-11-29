use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_dialog::DialogExt;
use xampp_toolbox::jobs::{with_job, JobControl};

use crate::settings_store;
use crate::state::{AppSettings, AppState};
use xampp_toolbox::apache_smoke::apache_smoke_test;
use xampp_toolbox::audit::{run_audit_with_password, write_audit_report};
use xampp_toolbox::backup::{latest_backup_dir, run_backup, BackupOptions};
use xampp_toolbox::config_pack::{build_config_package, ConfigPackageOptions};
use xampp_toolbox::cutover::{
    build_plan, cutover_automation_policy, run_backup_services, run_gates, CutoverOptions,
};
use xampp_toolbox::cutover_wizard::{
    acknowledge_weak_health_baseline, ensure_session, list_step_descriptions, load_session,
    production_reads_allowed, production_writes_allowed, run_step, start_session,
    write_default_profile, ProductionAuthorization, WizardContext,
};
use xampp_toolbox::discover::discover_with_password;
use xampp_toolbox::isolate::{run_isolate, run_validate};
use xampp_toolbox::phase::Phase;
use xampp_toolbox::plan::MigrationPlan;
use xampp_toolbox::ports::is_port_free;
use xampp_toolbox::prepare::{run_prepare, PrepareOptions};
use xampp_toolbox::rehearse::{run_rehearsal, RehearseOptions};
use xampp_toolbox::stage::staged_xampp_root;
use xampp_toolbox::stage::{run_stage, StageOptions};
use xampp_toolbox::test_db::{
    import_backup_sql, init_test_database, start_test_database, stop_test_database,
};
use xampp_toolbox::verify::verify_backup_full;
use xampp_toolbox::wordpress::{blocked_from_plan, scan_wordpress_sites};
use xampp_toolbox::wordpress_rollout::{
    configure_site_db, load_catalog, prepare_rollout_http, rollout_readiness,
};

pub(crate) fn map_err(e: xampp_toolbox::MigrateError) -> String {
    e.to_string()
}

static ELEVATED_RELAUNCH_NOTICE: AtomicBool = AtomicBool::new(false);

pub fn note_elevated_relaunch_arg() {
    if std::env::args().any(|a| a == "--elevated-relaunch") {
        ELEVATED_RELAUNCH_NOTICE.store(true, Ordering::SeqCst);
    }
}

#[tauri::command]
pub fn take_elevated_relaunch_notice() -> bool {
    ELEVATED_RELAUNCH_NOTICE.swap(false, Ordering::SeqCst)
}

const EXPLICIT_XAMPP_ROOT_MSG: &str =
    "Set the XAMPP root folder in settings (Browse or Detect) and save before this step. \
    Auto-detect is not used when the folder is left blank.";

/// Production mutations in the GUI always use the saved XAMPP root, never silent auto-detect.
pub(crate) fn explicit_xampp_root_setting(state: &AppState) -> Result<PathBuf, String> {
    let s = state.lock_settings();
    let raw = s
        .xampp_root
        .as_ref()
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .ok_or_else(|| EXPLICIT_XAMPP_ROOT_MSG.to_string())?;
    let path = PathBuf::from(raw);
    let work = PathBuf::from(&s.work_root);
    let recovering = [
        xampp_toolbox::component_swap::Component::Php,
        xampp_toolbox::component_swap::Component::MariaDb,
        xampp_toolbox::component_swap::Component::Tomcat,
    ]
    .into_iter()
    .any(|c| xampp_toolbox::component_swap::recovery_root(Some(&path), &work, c).is_ok());
    if !xampp_toolbox::discover::is_probable_xampp(&path) && !recovering {
        return Err(format!(
            "{} doesn't look like an XAMPP folder (no Apache, MariaDB, or PHP in it)",
            path.display()
        ));
    }
    Ok(path)
}

fn install_root_matches_explicit_setting(
    state: &AppState,
    install_root: &Path,
) -> Result<(), String> {
    let explicit = explicit_xampp_root_setting(state)?;
    let a = xampp_toolbox::safety_io::normalized(&explicit).map_err(|e| e.to_string())?;
    let b = xampp_toolbox::safety_io::normalized(install_root).map_err(|e| e.to_string())?;
    if a != b {
        return Err(format!(
            "the install folder for this action ({}) does not match the XAMPP root in settings ({})",
            install_root.display(),
            explicit.display()
        ));
    }
    Ok(())
}

pub const JOB_PROGRESS_EVENT: &str = "job-progress";

/// Runs `f` on a blocking worker as the app's current job: progress is
/// emitted as `job-progress` events and `cancel_job` can stop it at the
/// library's cancellation points.
pub(crate) async fn run_job<T: Send + 'static>(
    app: AppHandle,
    state: &AppState,
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    run_job_after(app, state, || Ok(()), f).await
}

/// [`run_job`], with `prelude` run first on this thread under the same job
/// reservation: a settings change it makes can't race another job starting
/// between a "nothing is running" check and the job itself.
pub(crate) async fn run_job_after<T: Send + 'static>(
    app: AppHandle,
    state: &AppState,
    prelude: impl FnOnce() -> Result<(), String>,
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let operation = std::any::type_name_of_val(&f);
    let emitter = app.clone();
    let ctrl = JobControl::new(Some(Arc::new(move |message: &str| {
        let _ = emitter.emit(JOB_PROGRESS_EVENT, message.to_string());
    })));
    let flag = ctrl.cancel_flag();
    {
        let mut current = state.lock_current_job();
        if current.is_some() {
            return Err("another operation is already running".into());
        }
        *current = Some(flag.clone());
    }
    state.logs.invalidate_and_wait();
    if let Err(e) = prelude() {
        release_job(state, &flag);
        return Err(e);
    }
    xampp_toolbox::diagnostics::record("job_started", operation, "");
    crate::power::set_job_running(&app, true);
    let result = tauri::async_runtime::spawn_blocking(move || {
        // No sleep, and the Inno installer waits (its AppMutex) until the
        // job ends.
        let _operation = xampp_toolbox::keep_awake::OperationGuard::new();
        with_job(ctrl, f)
    })
    .await
    .map_err(|e| e.to_string());
    let mut current = state.lock_current_job();
    if current.as_ref().is_some_and(|c| Arc::ptr_eq(c, &flag)) {
        *current = None;
    }
    drop(current);
    crate::power::set_job_running(&app, false);
    let result = result.and_then(|r| r);
    match &result {
        Ok(_) => xampp_toolbox::diagnostics::record(
            "job_finished",
            operation,
            "worker returned; see command outcome",
        ),
        Err(error) => xampp_toolbox::diagnostics::record("job_failed", operation, error),
    }
    result
}

/// Runs `f` on a blocking worker instead of the window's thread (where Tauri
/// runs commands that aren't `async`). For reads of the disk or of other
/// programs that aren't a job: no progress and no cancelling.
pub(crate) async fn off_ui_thread<T: Send + 'static>(
    app: &AppHandle,
    f: impl FnOnce(&AppState) -> T + Send + 'static,
) -> Result<T, String> {
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || f(&app.state::<AppState>()))
        .await
        .map_err(|e| e.to_string())
}

pub(crate) fn require_no_background_job(state: &AppState) -> Result<(), String> {
    if state.lock_current_job().is_some() {
        return Err(
            "another operation is already running; wait for it to finish or cancel it".into(),
        );
    }
    Ok(())
}

/// Runs a short change on this thread with the job slot reserved, so no job
/// can start while it checks and changes shared state (settings,
/// authorization, lock files).
pub(crate) fn with_job_reserved<T>(
    state: &AppState,
    f: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    {
        let mut current = state.lock_current_job();
        if current.is_some() {
            return Err(
                "another operation is already running; wait for it to finish or cancel it".into(),
            );
        }
        *current = Some(flag.clone());
    }
    state.logs.invalidate_and_wait();
    let result = f();
    release_job(state, &flag);
    result
}

fn release_job(state: &AppState, flag: &Arc<std::sync::atomic::AtomicBool>) {
    let mut current = state.lock_current_job();
    if current.as_ref().is_some_and(|c| Arc::ptr_eq(c, flag)) {
        *current = None;
    }
}

/// True if a running job was asked to stop. It stops at its next
/// cancellation point; work past a point of no return ignores this.
#[tauri::command]
pub fn cancel_job(state: State<AppState>) -> bool {
    xampp_toolbox::diagnostics::record(
        "cancel_requested",
        "job",
        "Cancellation requested; protected changes may run to completion",
    );
    match state.lock_current_job().as_ref() {
        Some(flag) => {
            flag.store(true, Ordering::SeqCst);
            true
        }
        None => false,
    }
}

/// Adds a per-call password to log redaction, beyond the generic
/// `password=` pattern.
pub(crate) fn register_password(password: Option<&str>) {
    if let Some(value) = password.filter(|p| !p.is_empty()) {
        xampp_toolbox::diagnostics::register_secrets(&[value.to_owned()]);
    }
}

/// An entered password is used exactly as typed (spaces included); only an
/// empty one falls back to the environment variable.
fn resolve_db_password(explicit: Option<String>) -> Option<String> {
    let password = explicit
        .filter(|p| !p.is_empty())
        .or_else(|| std::env::var("XAMPP_TOOLBOX_DB_PASSWORD").ok());
    if let Some(ref value) = password {
        xampp_toolbox::diagnostics::register_secrets(std::slice::from_ref(value));
    }
    password
}

fn production_root(state: &AppState) -> Result<PathBuf, String> {
    explicit_xampp_root_setting(state)
}

fn optional_path(value: Option<String>) -> Option<PathBuf> {
    value.and_then(|p| {
        let t = p.trim();
        if t.is_empty() {
            None
        } else {
            Some(PathBuf::from(t))
        }
    })
}

fn resolve_backup_dir(work_root: &Path, backup_path: Option<String>) -> Result<PathBuf, String> {
    if let Some(p) = backup_path {
        let trimmed = p.trim();
        if !trimmed.is_empty() {
            let pb = PathBuf::from(trimmed);
            if !pb.is_dir() {
                return Err(format!("backup path not found: {}", pb.display()));
            }
            if !xampp_toolbox::backup::backup_dir_within_work_root(work_root, &pb)
                .map_err(|e| e.to_string())?
            {
                return Err(
                    "backup folder must be inside the work folder; pick a path under your work folder or leave blank to use the latest backup"
                        .into(),
                );
            }
            return Ok(pb);
        }
    }
    match latest_backup_dir(work_root) {
        Ok(Some(dir)) => Ok(dir),
        Ok(None) => Err("no backup folder; pick a backup path or run backup first".to_string()),
        Err(e) => Err(e.to_string()),
    }
}

fn cutover_opts(state: &AppState) -> Result<CutoverOptions, String> {
    let s = state.lock_settings().clone();
    let production = production_root(state)?;
    let rollback = xampp_toolbox::resolve_rollback_root(Path::new(&s.rollback_root), &production)
        .map_err(map_err)?;
    Ok(CutoverOptions {
        work_root: PathBuf::from(&s.work_root),
        production_root: production,
        staged_version: s.staged_version.clone(),
        rollback_root: rollback,
    })
}

/// Unfinished recovery records in the work folder, found without the saved
/// XAMPP folder. Reads only.
#[tauri::command]
pub async fn recovery_records(
    state: State<'_, AppState>,
) -> Result<Vec<xampp_toolbox::component_swap::OpenRecord>, String> {
    let work = state.work_root();
    tauri::async_runtime::spawn_blocking(move || xampp_toolbox::component_swap::open_records(&work))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn get_settings(state: State<AppState>) -> AppSettings {
    state.lock_settings().clone()
}

#[tauri::command]
pub fn get_operator_settings_status() -> xampp_toolbox::file_inventory::OperatorSettingsStatus {
    xampp_toolbox::file_inventory::operator_settings_status()
}

fn validate_staged_version(work_root: &str, version: &str) -> Result<(), String> {
    let version = version.trim();
    if version.is_empty() {
        return Err("choose a staged XAMPP version in settings".into());
    }
    if xampp_toolbox::release::by_version(Path::new(work_root), version).is_none() {
        return Err(format!(
            "staged version \"{version}\" is not a built-in or pinned release for this work folder; \
             refresh the version list or pin it before saving"
        ));
    }
    Ok(())
}

#[tauri::command]
pub fn set_settings(state: State<AppState>, settings: AppSettings) -> Result<(), String> {
    validate_staged_version(&settings.work_root, &settings.staged_version)?;
    xampp_toolbox::file_inventory::validate_htdocs_reconcile_settings(
        settings.htdocs_reconcile_depth,
        settings.htdocs_reconcile_max_files,
    )?;
    with_job_reserved(&state, || apply_settings(&state, settings))
}

/// The one way settings change (the settings page and the automatic mode's
/// inputs): refuses to move away from a work folder with unfinished
/// recovery, then saves, and on a folder change drops authorization and
/// moves the diagnostic log with it.
pub(crate) fn apply_settings(state: &AppState, settings: AppSettings) -> Result<(), String> {
    let previous = state.lock_settings().clone();
    guard_folder_change(&previous, &settings)?;
    // Saved first: values the store rejects (overlapping folders) must not
    // go live or cost the session its authorization.
    settings_store::save(&settings.work_root, &settings)?;
    settings_store::save_last_work_root(&settings.work_root)?;
    if xampp_root_setting_changed(&previous, &settings)
        || work_root_setting_changed(&previous, &settings)
    {
        state.logs.invalidate_and_wait();
    }
    *state.lock_settings() = settings.clone();
    crate::state::sync_operator_settings_from_settings(&settings);
    *state.lock_validated_autopilot() = None;
    if xampp_root_setting_changed(&previous, &settings)
        || work_root_setting_changed(&previous, &settings)
        || rollback_root_setting_changed(&previous, &settings)
    {
        *state.lock_authorization() = None;
    }
    if work_root_setting_changed(&previous, &settings) {
        xampp_toolbox::diagnostics::set_work_root(Path::new(&settings.work_root), "desktop");
    }
    Ok(())
}

/// While the current work folder holds an unfinished update, repair or
/// configuration change, its XAMPP, work and rollback folders stay as they
/// are: the open record belongs to them, and a later recovery, status or
/// launch prompt must still find and act on the same install.
fn guard_folder_change(previous: &AppSettings, next: &AppSettings) -> Result<(), String> {
    if !(xampp_root_setting_changed(previous, next)
        || work_root_setting_changed(previous, next)
        || rollback_root_setting_changed(previous, next))
    {
        return Ok(());
    }
    let open = xampp_toolbox::component_swap::open_records(Path::new(&previous.work_root));
    if open.is_empty() {
        return Ok(());
    }
    Err(format!(
        "{} has unfinished work: {}. Finish or recover it before changing the XAMPP, work or rollback folder; \
         nothing was changed",
        previous.work_root,
        open.iter().map(|r| format!("{} ({})", r.what, r.detail)).collect::<Vec<_>>().join("; ")
    ))
}

fn normalized_xampp_root_setting(value: &Option<String>) -> Option<String> {
    value
        .as_ref()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .and_then(|s| {
            xampp_toolbox::safety_io::normalized(std::path::Path::new(s))
                .ok()
                .map(|p| p.to_string_lossy().to_ascii_lowercase())
        })
}

fn xampp_root_setting_changed(previous: &AppSettings, next: &AppSettings) -> bool {
    normalized_xampp_root_setting(&previous.xampp_root)
        != normalized_xampp_root_setting(&next.xampp_root)
}

fn work_root_setting_changed(previous: &AppSettings, next: &AppSettings) -> bool {
    normalized_work_root_setting(&previous.work_root)
        != normalized_work_root_setting(&next.work_root)
}

fn rollback_root_setting_changed(previous: &AppSettings, next: &AppSettings) -> bool {
    normalized_rollback_root_setting(&previous.rollback_root)
        != normalized_rollback_root_setting(&next.rollback_root)
}

fn normalized_rollback_root_setting(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    xampp_toolbox::safety_io::normalized(Path::new(trimmed))
        .ok()
        .map(|p| p.to_string_lossy().to_ascii_lowercase())
}

fn normalized_work_root_setting(value: &str) -> Option<String> {
    xampp_toolbox::safety_io::normalized(Path::new(value.trim()))
        .ok()
        .map(|p| p.to_string_lossy().to_ascii_lowercase())
}

#[tauri::command]
pub async fn pick_folder(app: AppHandle) -> Result<Option<String>, String> {
    let chosen = app.dialog().file().blocking_pick_folder();
    Ok(chosen.map(|p| p.to_string()))
}

#[tauri::command]
pub async fn pick_zip_file(app: AppHandle) -> Result<Option<String>, String> {
    let chosen = app
        .dialog()
        .file()
        .add_filter("ZIP archive", &["zip"])
        .blocking_pick_file();
    Ok(chosen.map(|p| p.to_string()))
}

#[tauri::command]
pub async fn list_xampp_services(
    app: AppHandle,
    state: State<'_, AppState>,
    db_password: Option<String>,
) -> Result<serde_json::Value, String> {
    let xampp = explicit_xampp_root_setting(&state)?;
    let password = resolve_db_password(db_password);
    run_job(app, &state, move || {
        let install = discover_with_password(Some(&xampp), password.as_deref()).map_err(map_err)?;
        serde_json::to_value(&install.services).map_err(|e| e.to_string())
    })
    .await
}

#[derive(Serialize)]
pub struct PhaseRow {
    pub name: String,
    pub destructive: bool,
}

#[tauri::command]
pub fn list_phases() -> Vec<PhaseRow> {
    Phase::all()
        .iter()
        .map(|p| PhaseRow {
            name: p.label().to_string(),
            destructive: p.is_destructive(),
        })
        .collect()
}

#[tauri::command]
pub async fn detect_install(
    app: AppHandle,
    state: State<'_, AppState>,
    db_password: Option<String>,
) -> Result<serde_json::Value, String> {
    let xampp = state.xampp_root();
    let password = resolve_db_password(db_password);
    run_job(app, &state, move || {
        let install = match xampp.as_deref() {
            Some(p) => discover_with_password(Some(p), password.as_deref()).map_err(map_err)?,
            None => discover_with_password(None, password.as_deref()).map_err(map_err)?,
        };
        serde_json::to_value(&install).map_err(|e| e.to_string())
    })
    .await
}

#[derive(Serialize)]
pub struct AuditResult {
    pub report_path: String,
    pub findings: Vec<FindingRow>,
    pub blockers: Vec<String>,
}

#[derive(Serialize)]
pub struct FindingRow {
    pub severity: String,
    pub area: String,
    pub message: String,
}

fn build_audit_result(
    work: &Path,
    xampp: Option<PathBuf>,
    db_password: Option<String>,
) -> Result<AuditResult, String> {
    let password = resolve_db_password(db_password);
    let report = run_audit_with_password(xampp.as_deref(), work, password.as_deref())
        .map_err(|e| e.to_string())?;
    let path = write_audit_report(&report, work).map_err(|e| e.to_string())?;
    Ok(AuditResult {
        report_path: path.display().to_string(),
        findings: report
            .findings
            .iter()
            .map(|f| FindingRow {
                severity: format!("{:?}", f.severity),
                area: f.area.clone(),
                message: f.message.clone(),
            })
            .collect(),
        blockers: report.workflow.blockers.clone(),
    })
}

#[tauri::command]
pub async fn run_audit_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    db_password: Option<String>,
) -> Result<AuditResult, String> {
    let work = state.work_root();
    let xampp = explicit_xampp_root_setting(&state)?;
    run_job(app, &state, move || {
        build_audit_result(&work, Some(xampp), db_password)
    })
    .await
}

#[derive(Serialize)]
pub struct DiscoverAuditResult {
    pub install: serde_json::Value,
    pub audit: AuditResult,
}

#[tauri::command]
pub async fn run_discover_and_audit_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    db_password: Option<String>,
) -> Result<DiscoverAuditResult, String> {
    let work = state.work_root();
    let xampp = state.xampp_root();
    run_job(app, &state, move || {
        let audit_password = db_password.clone();
        let password = resolve_db_password(db_password);
        let install = match xampp.as_deref() {
            Some(p) => discover_with_password(Some(p), password.as_deref()).map_err(map_err)?,
            None => discover_with_password(None, password.as_deref()).map_err(map_err)?,
        };
        let install_json = serde_json::to_value(&install).map_err(|e| e.to_string())?;
        let audit = build_audit_result(&work, xampp.clone(), audit_password)?;
        Ok(DiscoverAuditResult {
            install: install_json,
            audit,
        })
    })
    .await
}

#[tauri::command]
pub async fn run_plan_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    db_password: Option<String>,
) -> Result<String, String> {
    let work = state.work_root();
    let xampp = explicit_xampp_root_setting(&state)?;
    let password = resolve_db_password(db_password);
    run_job(app, &state, move || {
        let install = discover_with_password(Some(&xampp), password.as_deref()).map_err(map_err)?;
        let plan = MigrationPlan::from_install(&install, &work);
        let path = plan.save(&work).map_err(|e| e.to_string())?;
        Ok(path.display().to_string())
    })
    .await
}

#[derive(Serialize)]
pub struct GatesResult {
    pub decision: String,
    pub report_path: String,
    pub checks: Vec<CheckRow>,
}

#[derive(Serialize)]
pub struct CheckRow {
    pub name: String,
    pub status: String,
    pub detail: String,
}

fn gates_from_rehearsal(report: xampp_toolbox::rehearse::RehearsalReport) -> GatesResult {
    GatesResult {
        decision: report.decision.clone(),
        report_path: report.report_path.display().to_string(),
        checks: report
            .checks
            .iter()
            .map(|c| CheckRow {
                name: c.name.clone(),
                status: format!("{:?}", c.status),
                detail: c.detail.clone(),
            })
            .collect(),
    }
}

#[tauri::command]
pub async fn run_cutover_gates(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<GatesResult, String> {
    let opts = cutover_opts(&state)?;
    run_job(app, &state, move || {
        let report = run_gates(&opts).map_err(map_err)?;
        Ok(GatesResult {
            decision: report.decision.clone(),
            report_path: report.report_path.display().to_string(),
            checks: report
                .checks
                .iter()
                .map(|c| CheckRow {
                    name: c.name.clone(),
                    status: format!("{:?}", c.status),
                    detail: c.detail.clone(),
                })
                .collect(),
        })
    })
    .await
}

#[tauri::command]
pub async fn run_cutover_plan(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<String, String> {
    let opts = cutover_opts(&state)?;
    run_job(app, &state, move || {
        let plan = build_plan(&opts).map_err(map_err)?;
        Ok(plan.report_path.display().to_string())
    })
    .await
}

#[tauri::command]
pub async fn run_rehearsal_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<GatesResult, String> {
    let s = state.lock_settings().clone();
    let production = production_root(&state)?;
    // Same resolution as cutover and the CLI: a blank setting means the
    // suggested sibling folder, not an empty path that never exists.
    let rollback = xampp_toolbox::resolve_rollback_root(Path::new(&s.rollback_root), &production)
        .map_err(map_err)?;
    run_job(app, &state, move || {
        let report = run_rehearsal(RehearseOptions {
            work_root: PathBuf::from(&s.work_root),
            production_root: production,
            staged_version: s.staged_version.clone(),
            rollback_root: rollback,
        })
        .map_err(map_err)?;
        Ok(gates_from_rehearsal(report))
    })
    .await
}

#[tauri::command]
pub async fn run_backup_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    db_password: Option<String>,
    include_mailpit_messages: Option<bool>,
) -> Result<serde_json::Value, String> {
    let s = state.lock_settings().clone();
    let xampp = explicit_xampp_root_setting(&state)?;
    run_job(app, &state, move || {
        let (backup_dir, manifest) = run_backup(BackupOptions {
            xampp_root: Some(xampp),
            work_root: PathBuf::from(&s.work_root),
            databases: s.backup_databases.clone(),
            exclude_databases: s.backup_exclude_databases.clone(),
            skip_file_copy: s.skip_file_copy,
            db_password: resolve_db_password(db_password),
            allow_partial_exports: s.allow_partial_backup,
            confirmed_corrupt_exclusions: vec![],
            include_mailpit_messages: include_mailpit_messages.unwrap_or(false),
        })
        .map_err(|e| e.to_string())?;
        let dir = backup_dir.display().to_string();
        let failed_exports = manifest.databases.iter().filter(|d| !d.success).count();
        // Mirrors the CLI's exit(2) on a failed export unless --allow-partial
        // is passed: without this, a GUI-only operator could easily miss a
        // failed dump buried in the JSON result instead of seeing it fail.
        // Reuses the existing allow_partial_backup setting (already the
        // stage gate's opt-in) rather than adding a second flag.
        if failed_exports > 0 && !s.allow_partial_backup {
            return Err(format!(
                "{} failed — see database-failures.json in {dir}. \
                 latest-backup.json was not updated.",
                xampp_toolbox::plural(failed_exports, "database export")
            ));
        }
        Ok(serde_json::json!({
            "backup_dir": dir,
            "summary": manifest.summary_label(),
            "failed_exports": failed_exports,
            "restore_guide": xampp_toolbox::manifest::BackupManifest::restore_guide_path(&backup_dir)
                .display()
                .to_string(),
        }))
    })
    .await
}

/// Opens a backup folder in Explorer, where its `HOW-TO-RESTORE.txt` is.
/// Only a folder inside the work folder that holds a backup manifest.
#[tauri::command]
pub fn open_backup_folder(
    app: AppHandle,
    state: State<'_, AppState>,
    dir: String,
) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let dir = PathBuf::from(dir.trim());
    let inside = xampp_toolbox::backup::backup_dir_within_work_root(&state.work_root(), &dir)
        .map_err(|e| format!("couldn't check {}: {e}", dir.display()))?;
    if !inside || !xampp_toolbox::manifest::BackupManifest::path_in(&dir).is_file() {
        return Err(format!(
            "{} isn't a backup in this work folder (it has no backup-manifest.json)",
            dir.display()
        ));
    }
    app.opener()
        .open_path(dir.to_string_lossy(), None::<&str>)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn run_latest_backup_path(app: AppHandle) -> Result<Option<String>, String> {
    off_ui_thread(&app, |state| {
        Ok(latest_backup_dir(&state.work_root())
            .map_err(|e| e.to_string())?
            .map(|p| p.display().to_string()))
    })
    .await?
}

#[tauri::command]
pub async fn run_verify_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    backup_path: Option<String>,
) -> Result<serde_json::Value, String> {
    let work = state.work_root();
    run_job(app, &state, move || {
        let dir = resolve_backup_dir(&work, backup_path)?;
        // The Verify button is the explicit action: read and hash every
        // backed-up file. Routine eligibility checks elsewhere quick-check.
        let report = verify_backup_full(&dir);
        serde_json::to_value(&report).map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub async fn run_stage_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    backup_path: Option<String>,
    force: bool,
) -> Result<serde_json::Value, String> {
    let s = state.lock_settings().clone();
    let backup = optional_path(backup_path);
    let archive = optional_path(Some(s.stage_archive_path.clone()));
    let production = state.xampp_root();
    run_job(app, &state, move || {
        let report = run_stage(StageOptions {
            work_root: PathBuf::from(&s.work_root),
            version: s.staged_version.clone(),
            archive_path: archive,
            backup_path: backup,
            skip_backup_check: s.skip_stage_backup_check,
            allow_partial_backup: s.allow_partial_backup,
            force,
            production_root: production,
        })
        .map_err(map_err)?;
        serde_json::to_value(&report).map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub async fn list_known_releases(app: AppHandle) -> Result<serde_json::Value, String> {
    off_ui_thread(&app, |state| {
        let releases = xampp_toolbox::release::load_known_releases(&state.work_root());
        serde_json::to_value(&releases).map_err(|e| e.to_string())
    })
    .await?
}

#[tauri::command]
pub async fn list_available_releases_online() -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let releases =
            xampp_toolbox::release_discovery::fetch_available_versions().map_err(map_err)?;
        serde_json::to_value(&releases).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn pin_release_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    version: String,
    approve: bool,
    without_feed_md5: bool,
    expected_sha256: Option<String>,
) -> Result<serde_json::Value, String> {
    let work_root = state.work_root();
    run_job(app, &state, move || {
        let report = xampp_toolbox::release_discovery::pin_version_expecting(
            &work_root,
            &version,
            approve,
            without_feed_md5,
            expected_sha256.as_deref(),
        )
        .map_err(map_err)?;
        serde_json::to_value(&report).map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub async fn run_isolate_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    let s = state.lock_settings().clone();
    let prod = production_root(&state)?;
    run_job(app, &state, move || {
        let report =
            run_isolate(&PathBuf::from(&s.work_root), &s.staged_version, &prod).map_err(map_err)?;
        serde_json::to_value(&report).map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub async fn run_validate_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    let s = state.lock_settings().clone();
    let prod = production_root(&state)?;
    run_job(app, &state, move || {
        let report = run_validate(&PathBuf::from(&s.work_root), &s.staged_version, &prod)
            .map_err(map_err)?;
        serde_json::to_value(&report).map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub async fn run_db_init_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    let s = state.lock_settings().clone();
    let prod = production_root(&state)?;
    run_job(app, &state, move || {
        let report = init_test_database(&PathBuf::from(&s.work_root), &s.staged_version, &prod)
            .map_err(map_err)?;
        serde_json::to_value(&report).map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub async fn run_db_start_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    let s = state.lock_settings().clone();
    run_job(app, &state, move || {
        let pid = start_test_database(&PathBuf::from(&s.work_root), &s.staged_version)
            .map_err(map_err)?;
        Ok(serde_json::json!({
            "pid": pid,
            "port": xampp_toolbox::test_db::TEST_DB_PORT,
        }))
    })
    .await
}

#[tauri::command]
pub async fn run_db_stop_cmd(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    let s = state.lock_settings().clone();
    run_job(app, &state, move || {
        stop_test_database(&PathBuf::from(&s.work_root), &s.staged_version).map_err(map_err)?;
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn run_db_import_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    backup_path: Option<String>,
    db_password: Option<String>,
) -> Result<serde_json::Value, String> {
    let s = state.lock_settings().clone();
    let db_password = resolve_db_password(db_password);
    run_job(app, &state, move || {
        let work = PathBuf::from(&s.work_root);
        let dir = resolve_backup_dir(&work, backup_path)?;
        let names = import_backup_sql(
            &work,
            &s.staged_version,
            &dir,
            db_password.as_deref(),
            s.allow_partial_backup,
        )
        .map_err(map_err)?;
        Ok(serde_json::json!({
            "backup_dir": dir.display().to_string(),
            "imported": names,
            "count": names.len(),
        }))
    })
    .await
}

#[tauri::command]
pub async fn run_apache_smoke_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    let s = state.lock_settings().clone();
    run_job(app, &state, move || {
        let work = PathBuf::from(&s.work_root);
        let result = apache_smoke_test(&work, &s.staged_version).map_err(map_err)?;
        if !result.body_matches {
            return Err("Apache smoke test failed (body mismatch)".to_string());
        }
        serde_json::to_value(&result).map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub async fn run_wordpress_scan(
    app: AppHandle,
    state: State<'_, AppState>,
    live: bool,
    db_password: Option<String>,
) -> Result<serde_json::Value, String> {
    let s = state.lock_settings().clone();
    let xampp = if live {
        Some(explicit_xampp_root_setting(&state)?)
    } else {
        None
    };
    let password = resolve_db_password(db_password);
    run_job(app, &state, move || {
        let work = PathBuf::from(&s.work_root);
        let htdocs = if live {
            let root = xampp.as_ref().ok_or_else(|| {
                "live WordPress scan requires a saved XAMPP root in settings".to_string()
            })?;
            discover_with_password(Some(root), password.as_deref())
                .map_err(map_err)?
                .htdocs
        } else {
            staged_xampp_root(&work, &s.staged_version).join("htdocs")
        };
        let blocked = blocked_from_plan(&work);
        let report = scan_wordpress_sites(&htdocs, &work, &blocked).map_err(map_err)?;
        serde_json::to_value(&report).map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub async fn run_wordpress_readiness(
    app: AppHandle,
    state: State<'_, AppState>,
    site: Option<String>,
    db_password: Option<String>,
) -> Result<serde_json::Value, String> {
    let s = state.lock_settings().clone();
    let db_password = resolve_db_password(db_password);
    run_job(app, &state, move || {
        let rows = rollout_readiness(
            &PathBuf::from(&s.work_root),
            &s.staged_version,
            site.as_deref(),
            db_password.as_deref(),
        )
        .map_err(map_err)?;
        serde_json::to_value(&rows).map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub async fn run_wordpress_init_catalog(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<String, String> {
    let work = state.work_root();
    run_job(app, &state, move || {
        let catalog = load_catalog(&work).map_err(|e| e.to_string())?;
        let path = work.join("wordpress-rollout-catalog.json");
        xampp_toolbox::wordpress_rollout::save_catalog(&work, &catalog)
            .map_err(|e| e.to_string())?;
        Ok(path.display().to_string())
    })
    .await
}

#[tauri::command]
pub async fn run_wordpress_configure_db(
    app: AppHandle,
    state: State<'_, AppState>,
    site: String,
    approve: bool,
    db_password: Option<String>,
) -> Result<serde_json::Value, String> {
    let site = site.trim().to_string();
    if site.is_empty() {
        return Err("site folder name is required".to_string());
    }
    let s = state.lock_settings().clone();
    let db_password = resolve_db_password(db_password);
    run_job(app, &state, move || {
        let report = configure_site_db(
            &PathBuf::from(&s.work_root),
            &s.staged_version,
            &site,
            approve,
            db_password.as_deref(),
        )
        .map_err(map_err)?;
        serde_json::to_value(&report).map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub async fn run_wordpress_prepare_http(
    app: AppHandle,
    state: State<'_, AppState>,
    site: String,
    approve: bool,
) -> Result<serde_json::Value, String> {
    let site = site.trim().to_string();
    if site.is_empty() {
        return Err("site folder name is required".to_string());
    }
    let s = state.lock_settings().clone();
    run_job(app, &state, move || {
        let report = prepare_rollout_http(
            &PathBuf::from(&s.work_root),
            &s.staged_version,
            &site,
            approve,
        )
        .map_err(map_err)?;
        serde_json::to_value(&report).map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub async fn run_config_package(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<String, String> {
    let s = state.lock_settings().clone();
    let prod = production_root(&state)?;
    run_job(app, &state, move || {
        let target = xampp_toolbox::default_config_target_root(&prod);
        let report = build_config_package(ConfigPackageOptions {
            work_root: PathBuf::from(&s.work_root),
            staged_version: s.staged_version.clone(),
            target_xampp_root: target,
        })
        .map_err(map_err)?;
        let mut out = report.package_dir.display().to_string();
        for w in &report.warnings {
            out.push_str("\nWarning: ");
            out.push_str(w);
        }
        Ok(out)
    })
    .await
}

#[tauri::command]
pub async fn run_service_backup(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    let s = state.lock_settings().clone();
    let work = state.work_root();
    let prod = production_root(&state).ok();
    run_job(app, &state, move || {
        let report = run_backup_services(&work, prod.as_deref(), s.service_backup_names.clone())
            .map_err(map_err)?;
        serde_json::to_value(&report).map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub async fn run_prepare_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    backup_path: Option<String>,
) -> Result<serde_json::Value, String> {
    let s = state.lock_settings().clone();
    let prod = production_root(&state)?;
    let backup = backup_path.and_then(|p| {
        let t = p.trim();
        if t.is_empty() {
            None
        } else {
            Some(PathBuf::from(t))
        }
    });
    run_job(app, &state, move || {
        let report = run_prepare(PrepareOptions {
            source_root: prod,
            work_root: PathBuf::from(&s.work_root),
            staged_version: s.staged_version.clone(),
            backup_path: backup,
        })
        .map_err(map_err)?;
        serde_json::to_value(&report).map_err(|e| e.to_string())
    })
    .await
}

#[derive(Serialize)]
pub struct PortStatus {
    pub port: u16,
    pub free: bool,
    pub label: String,
}

#[tauri::command]
pub fn run_port_check() -> Vec<PortStatus> {
    const PORTS: &[(u16, &str)] = &[
        (80, "HTTP (production)"),
        (443, "HTTPS (production)"),
        (3306, "MariaDB (production)"),
        (8080, "HTTP (isolated test)"),
        (8443, "HTTPS (isolated test)"),
        (3307, "MariaDB (isolated test)"),
    ];
    PORTS
        .iter()
        .map(|(port, label)| PortStatus {
            port: *port,
            free: is_port_free(*port),
            label: (*label).to_string(),
        })
        .collect()
}

#[derive(Serialize)]
pub struct CutoverPolicyResult {
    pub decision: String,
    pub blockers: u32,
    pub report_path: String,
    pub automation_message: String,
}

/// Read-only: cutover gates plus why full automated cutover is not offered.
/// A job like `run_cutover_gates`: the gates hash every database export.
#[tauri::command]
pub async fn cutover_automation_policy_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<CutoverPolicyResult, String> {
    let opts = cutover_opts(&state)?;
    run_job(app, &state, move || {
        let report = cutover_automation_policy(&opts).map_err(map_err)?;
        Ok(CutoverPolicyResult {
            decision: report.decision,
            blockers: report.blockers,
            report_path: report.report_path.display().to_string(),
            automation_message: "Production cutover is not automated in one click. Use the cutover wizard or automatic upgrade mode to run guarded steps, or follow cutover-plan.json manually.".into(),
        })
    })
    .await
}

/// Without a configured XAMPP folder this runs discovery (services, maybe the database).
#[tauri::command]
pub async fn suggest_rollback_path(
    app: AppHandle,
    install_root: Option<String>,
) -> Result<String, String> {
    off_ui_thread(&app, move |state| {
        // A caller that knows the install it means (an upgrade run's own
        // folder) passes it; the saved setting may since point elsewhere.
        let prod = match install_root.filter(|p| !p.trim().is_empty()) {
            Some(p) => std::path::PathBuf::from(p),
            None => production_root(state)?,
        };
        Ok(xampp_toolbox::default_rollback_root(&prod)
            .display()
            .to_string())
    })
    .await?
}

fn wizard_ctx_from_parts(
    s: &AppSettings,
    authorization: Option<ProductionAuthorization>,
    db_password: Option<String>,
) -> WizardContext {
    WizardContext {
        allow_production_writes: s.allow_production_cutover,
        allow_production_reads: s.allow_production_readonly_access,
        authorization,
        db_password,
    }
}

/// For callers that only need resolved access (writes/reads), never a
/// database connection — `db_password` is left unset. A step that actually
/// talks to MariaDB must build its own `WizardContext` with a resolved
/// password (`resolve_db_password`), not call this.
fn wizard_ctx(state: &AppState) -> WizardContext {
    let s = state.lock_settings().clone();
    let authorization = state.lock_authorization().clone();
    wizard_ctx_from_parts(&s, authorization, None)
}

fn production_install_root(state: &AppState) -> Option<PathBuf> {
    explicit_xampp_root_setting(state).ok()
}

pub(crate) fn resolve_production_authorization(
    state: &AppState,
    work_root: &Path,
    typed_path: &str,
) -> Result<ProductionAuthorization, String> {
    if let Some(session) = load_session(work_root) {
        return ProductionAuthorization::by_confirmation(typed_path, &session).map_err(map_err);
    }
    let prod = explicit_xampp_root_setting(state)?;
    let s = state.lock_settings().clone();
    let rollback = xampp_toolbox::resolve_rollback_root(Path::new(&s.rollback_root), &prod)
        .map_err(map_err)?;
    ProductionAuthorization::by_confirmation_for_install(typed_path, &prod, &rollback)
        .map_err(map_err)
}

/// Component, HTTPS and domain flows act on the configured install. A wizard
/// session in the work folder only supplies the authorization when it is for
/// that same install; one for another install must not block the typed-path
/// confirmation for this one (ENT F6).
fn resolve_component_authorization(
    state: &AppState,
    work_root: &Path,
    typed_path: &str,
) -> Result<ProductionAuthorization, String> {
    let prod = explicit_xampp_root_setting(state)?;
    if let Some(session) = load_session(work_root) {
        if session_is_for_install(&session.production_root, &prod) {
            return ProductionAuthorization::by_confirmation(typed_path, &session).map_err(map_err);
        }
    }
    let s = state.lock_settings().clone();
    let rollback = xampp_toolbox::resolve_rollback_root(Path::new(&s.rollback_root), &prod)
        .map_err(map_err)?;
    ProductionAuthorization::by_confirmation_for_install(typed_path, &prod, &rollback)
        .map_err(map_err)
}

/// Unresolvable paths count as the same install, so the stricter session
/// confirmation applies.
fn session_is_for_install(session_root: &Path, install: &Path) -> bool {
    match (
        xampp_toolbox::safety_io::normalized(session_root),
        xampp_toolbox::safety_io::normalized(install),
    ) {
        (Ok(a), Ok(b)) => a == b,
        _ => true,
    }
}

/// Production writes for component / Local HTTPS / Local domains flows:
/// settings + env, wizard authorization, or the same elevated typed-path
/// confirmation as automatic upgrade (checked per command, not stored).
pub(crate) fn component_allow_production_writes(
    state: &AppState,
    work_root: &Path,
    typed_path: &str,
    install_root: &Path,
) -> Result<bool, String> {
    install_root_matches_explicit_setting(state, install_root)?;
    xampp_toolbox::php_update::switch::confirm_typed_root(typed_path, install_root)
        .map_err(map_err)?;
    if component_production_writes_allowed(state) {
        return Ok(true);
    }
    resolve_component_authorization(state, work_root, typed_path)?;
    Ok(true)
}

/// Same as [`component_allow_production_writes`] when the install root is
/// resolved inside the job (phpMyAdmin IPC).
pub(crate) fn component_allow_production_writes_typed(
    state: &AppState,
    work_root: &Path,
    typed_path: &str,
) -> Result<bool, String> {
    let install_root = explicit_xampp_root_setting(state)?;
    xampp_toolbox::php_update::switch::confirm_typed_root(typed_path, &install_root)
        .map_err(map_err)?;
    if component_production_writes_allowed(state) {
        return Ok(true);
    }
    resolve_component_authorization(state, work_root, typed_path)?;
    Ok(true)
}

/// Same production-write gate as the cutover wizard (settings + env, or
/// in-session authorization). Test instances still bypass this in the library.
pub(crate) fn component_production_writes_allowed(state: &AppState) -> bool {
    if production_writes_allowed(state.lock_settings().allow_production_cutover) {
        return true;
    }
    let work_root = state.work_root();
    let settings = state.lock_settings().clone();
    let authorization = state.lock_authorization().clone();
    let ctx = wizard_ctx_from_parts(&settings, authorization.clone(), None);
    if let Some(session) = load_session(&work_root) {
        if ctx.resolve_access(&session).0 {
            return true;
        }
    }
    if let Some(auth) = authorization {
        if let Some(root) = production_install_root(state) {
            if auth.covers_install_root(&root) {
                return true;
            }
        }
    }
    false
}

/// Access for the current session if there is one; otherwise just the
/// settings + env path (an authorization is always tied to a session).
fn resolved_access(state: &AppState, ctx: &WizardContext) -> (bool, bool) {
    match load_session(&state.work_root()) {
        Some(session) => ctx.resolve_access(&session),
        None => (
            production_writes_allowed(ctx.allow_production_writes),
            production_reads_allowed(ctx.allow_production_reads),
        ),
    }
}

fn step_response(
    report: xampp_toolbox::cutover_wizard::StepRunReport,
    session: &xampp_toolbox::cutover_wizard::CutoverWizardSession,
    ctx: &WizardContext,
) -> serde_json::Value {
    let (writes, reads) = ctx.resolve_access(session);
    serde_json::json!({
        "step_report": report,
        "session": session,
        "production_writes_allowed": writes,
        "production_reads_allowed": reads,
    })
}

#[tauri::command]
pub async fn cutover_wizard_list_steps(
    app: AppHandle,
) -> Result<Vec<xampp_toolbox::cutover_wizard::StepDescription>, String> {
    off_ui_thread(&app, |state| {
        let ctx = wizard_ctx(state);
        let (writes, reads) = resolved_access(state, &ctx);
        list_step_descriptions(writes, reads)
    })
    .await
}

#[tauri::command]
pub async fn cutover_wizard_get_session(
    app: AppHandle,
) -> Result<Option<serde_json::Value>, String> {
    off_ui_thread(&app, |state| {
        xampp_toolbox::cutover_wizard::session_status(&state.work_root()).map_err(map_err)
    })
    .await?
}

#[tauri::command]
pub async fn cutover_wizard_start(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    let s = state.lock_settings().clone();
    let prod = explicit_xampp_root_setting(&state)?;
    let session = run_job(app, &state, move || {
        let rollback = xampp_toolbox::resolve_rollback_root(Path::new(&s.rollback_root), &prod)
            .map_err(map_err)?;
        let session = start_session(
            PathBuf::from(&s.work_root),
            prod,
            s.staged_version.clone(),
            rollback,
            s.preserve_promote_acls,
        )
        .map_err(map_err)?;
        serde_json::to_value(&session).map_err(|e| e.to_string())
    })
    .await?;
    *state.lock_authorization() = None;
    Ok(session)
}

// Async + run_job: wizard steps can run for minutes (copies, service
// waits); as sync commands they blocked the window for the whole time.
#[tauri::command]
pub async fn cutover_wizard_run_current(
    app: AppHandle,
    state: State<'_, AppState>,
    db_password: Option<String>,
    expected_step: String,
) -> Result<serde_json::Value, String> {
    let s = state.lock_settings().clone();
    let authorization = state.lock_authorization().clone();
    let work_root = state.work_root();
    let password = resolve_db_password(db_password);
    run_job(app, &state, move || {
        let ctx = wizard_ctx_from_parts(&s, authorization, password);
        let mut session = ensure_session(&work_root).map_err(map_err)?;
        let step = session.current_step;
        // The page confirmed one step (with that step's own dialog). If the
        // session has moved on since (a second click, another window),
        // running the new current step would skip its confirmation.
        current_step_matches(&step, &expected_step)?;
        let report = run_step(&mut session, step, &ctx).map_err(map_err)?;
        Ok(step_response(report, &session, &ctx))
    })
    .await
}

/// The session's current step is the one the page confirmed (by its id as
/// the page sees it, e.g. `health_check`).
fn current_step_matches<T: Serialize>(step: &T, expected: &str) -> Result<(), String> {
    let actual = serde_json::to_value(step)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default();
    if actual == expected {
        Ok(())
    } else {
        Err(format!(
            "The wizard's current step is now \"{actual}\", not \"{expected}\", which you confirmed; nothing was run. \
             Check the current step and run it again."
        ))
    }
}

/// Read-only: databases the latest backup's verify report flags with the
/// mysqldump 1932 corruption signature, for the `HandleCorruptDatabases`
/// wizard step's UI (shown before the operator picks repair/exclude/leave
/// per database).
#[tauri::command]
pub async fn cutover_wizard_repair_candidates(
    app: AppHandle,
) -> Result<Vec<xampp_toolbox::cutover_wizard::RepairCandidate>, String> {
    off_ui_thread(&app, |state| {
        let session = ensure_session(&state.work_root()).map_err(map_err)?;
        xampp_toolbox::cutover_wizard::repair_candidates(&session).map_err(map_err)
    })
    .await?
}

/// Read-only: whether the database server on the production port is
/// positively this install's, before the UI stages a repair. `verified`,
/// `mismatch` (another server answers; repair will refuse) or `unverifiable`
/// (the operator may override).
#[tauri::command]
pub async fn cutover_wizard_check_repair_target(
    app: AppHandle,
    db_password: Option<String>,
) -> Result<xampp_toolbox::cutover_wizard::RepairTargetStatus, String> {
    let password = resolve_db_password(db_password);
    off_ui_thread(&app, move |state| {
        let session = ensure_session(&state.work_root()).map_err(map_err)?;
        Ok(xampp_toolbox::cutover_wizard::repair_target_status(
            &session.production_root,
            password.as_deref(),
        ))
    })
    .await?
}

/// Stages the operator's per-database choice (repair/exclude/leave-failing)
/// ahead of running the `HandleCorruptDatabases` step itself
/// (`cutover_wizard_run_current`).
#[tauri::command]
pub fn cutover_wizard_stage_corrupt_db_actions(
    state: State<AppState>,
    actions: Vec<xampp_toolbox::cutover_wizard::CorruptDbActionEntry>,
) -> Result<(), String> {
    with_job_reserved(&state, || {
        let mut session = ensure_session(&state.work_root()).map_err(map_err)?;
        xampp_toolbox::cutover_wizard::stage_corrupt_db_actions(&mut session, actions)
            .map_err(map_err)
    })
}

/// Read-only: every registered Windows service whose image path references
/// the production root, for the `ReviewServiceRegistrations` wizard step's
/// UI.
#[tauri::command]
pub async fn cutover_wizard_list_service_registrations(
    app: AppHandle,
) -> Result<Vec<xampp_toolbox::discover::ServiceInfo>, String> {
    off_ui_thread(&app, |state| {
        let session = ensure_session(&state.work_root()).map_err(map_err)?;
        xampp_toolbox::cutover::list_production_service_registrations(&session.production_root)
            .map_err(map_err)
    })
    .await?
}

/// Confirms which listed service registrations are expected, ahead of
/// running the `ReviewServiceRegistrations` step itself.
#[tauri::command]
pub fn cutover_wizard_confirm_service_registrations(
    state: State<AppState>,
    confirmed: Vec<String>,
) -> Result<(), String> {
    with_job_reserved(&state, || {
        let mut session = ensure_session(&state.work_root()).map_err(map_err)?;
        xampp_toolbox::cutover_wizard::confirm_service_registrations(&mut session, confirmed)
            .map_err(map_err)
    })
}

/// Runs a named step regardless of the session's current step — the GUI
/// counterpart of the CLI's `cutover wizard run --step <name> --force-step`.
/// For sessions another flow (e.g. Autopilot) advanced past a step this
/// session never ran, such as `HandleCorruptDatabases`/
/// `ReviewServiceRegistrations`, which `RunGates` doesn't require anyway
/// (see `require_preflight_gates`). Does not change `current_step` tracking
/// beyond what `run_step_with_options`/`record_step` already do on their own
/// (advances on any outcome other than Failed, including skips and dry runs).
#[tauri::command]
pub async fn cutover_wizard_run_step_forced(
    app: AppHandle,
    state: State<'_, AppState>,
    step: String,
    db_password: Option<String>,
) -> Result<serde_json::Value, String> {
    let s = state.lock_settings().clone();
    let authorization = state.lock_authorization().clone();
    let work_root = state.work_root();
    let password = resolve_db_password(db_password);
    run_job(app, &state, move || {
        let ctx = wizard_ctx_from_parts(&s, authorization, password);
        let step_id = xampp_toolbox::cutover_wizard::parse_step_id(&step).map_err(map_err)?;
        let mut session = ensure_session(&work_root).map_err(map_err)?;
        let report = xampp_toolbox::cutover_wizard::run_step_with_options(
            &mut session,
            step_id,
            &ctx,
            xampp_toolbox::cutover_wizard::RunStepOptions {
                explicit_step: true,
                force_step: true,
            },
        )
        .map_err(map_err)?;
        Ok(step_response(report, &session, &ctx))
    })
    .await
}

#[tauri::command]
pub async fn cutover_wizard_rollback_production(
    app: AppHandle,
    state: State<'_, AppState>,
    db_password: Option<String>,
) -> Result<serde_json::Value, String> {
    let s = state.lock_settings().clone();
    let authorization = state.lock_authorization().clone();
    let work_root = state.work_root();
    let password = resolve_db_password(db_password);
    run_job(app, &state, move || {
        let ctx = wizard_ctx_from_parts(&s, authorization, password);
        let mut session = ensure_session(&work_root).map_err(map_err)?;
        let report = run_step(
            &mut session,
            xampp_toolbox::cutover_wizard::WizardStepId::RollbackProduction,
            &ctx,
        )
        .map_err(map_err)?;
        Ok(step_response(report, &session, &ctx))
    })
    .await
}

fn authorization_status(state: &AppState) -> serde_json::Value {
    let auth = state.lock_authorization().clone();
    let session = load_session(&state.work_root());
    let install_root = production_install_root(state);
    let covers = match &auth {
        Some(a) => match &session {
            Some(s) => a.covers(s),
            None => install_root
                .as_ref()
                .is_some_and(|r| a.covers_install_root(r)),
        },
        None => false,
    };
    serde_json::json!({
        "authorized": covers,
        "production_root": auth.as_ref().map(|a| a.production_root().display().to_string()),
        "granted_at": auth.as_ref().map(|a| a.granted_at()),
        "has_session": session.is_some(),
        "session_production_root": session.as_ref().map(|s| s.production_root.display().to_string()),
    })
}

#[tauri::command]
pub fn cutover_wizard_authorization_status(state: State<AppState>) -> serde_json::Value {
    authorization_status(&state)
}

#[tauri::command]
pub fn cutover_wizard_authorize(
    state: State<AppState>,
    typed_path: String,
) -> Result<serde_json::Value, String> {
    with_job_reserved(&state, || {
        let auth = resolve_production_authorization(&state, &state.work_root(), &typed_path)?;
        *state.lock_authorization() = Some(auth);
        Ok(authorization_status(&state))
    })
}

#[tauri::command]
pub fn cutover_wizard_revoke_authorization(state: State<AppState>) -> serde_json::Value {
    *state.lock_authorization() = None;
    authorization_status(&state)
}

#[tauri::command]
pub async fn cutover_wizard_get_health_probe_urls(app: AppHandle) -> Result<Vec<String>, String> {
    off_ui_thread(&app, |state| {
        xampp_toolbox::health::configured_health_probe_urls(&state.work_root())
    })
    .await
}

#[tauri::command]
pub fn cutover_wizard_set_health_probe_urls(
    state: State<AppState>,
    urls: Vec<String>,
) -> Result<(), String> {
    with_job_reserved(&state, || {
        xampp_toolbox::health::save_extra_health_urls(&state.work_root(), &urls)
            .map_err(|e| e.to_string())
    })
}

#[tauri::command]
pub async fn cutover_wizard_acknowledge_weak_baseline(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    let work = state.work_root();
    run_job(app, &state, move || {
        let mut session = ensure_session(&work).map_err(map_err)?;
        acknowledge_weak_health_baseline(&mut session).map_err(map_err)?;
        serde_json::to_value(&session).map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub fn get_elevation_status() -> bool {
    xampp_toolbox::elevation::process_is_elevated()
}

#[tauri::command]
pub fn relaunch_elevated(app: AppHandle, state: State<AppState>) -> Result<(), String> {
    // The relaunch exits this process, which would end the job mid-way.
    require_no_background_job(&state)?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    crate::elevated_launch::launch_elevated(&exe, &state.work_root())?;
    app.exit(0);
    Ok(())
}

/// Settings screen "apply on restart": relaunches with the given
/// `XAMPP_TOOLBOX_*` overrides applied. Any key outside
/// [`crate::elevated_launch::RELAUNCH_SETTABLE_ENV_VARS`] is rejected
/// outright rather than silently dropped, so a caller can't widen the
/// allow-list by surprise.
#[tauri::command]
pub fn relaunch_with_env_settings(
    app: AppHandle,
    state: State<AppState>,
    env: Vec<(String, String)>,
    elevated: bool,
) -> Result<(), String> {
    require_no_background_job(&state)?;
    if let Some((key, _)) = env
        .iter()
        .find(|(k, _)| !crate::elevated_launch::RELAUNCH_SETTABLE_ENV_VARS.contains(&k.as_str()))
    {
        return Err(format!("{key} cannot be set this way"));
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    crate::elevated_launch::relaunch_with_env(&exe, &state.work_root(), &env, elevated)?;
    app.exit(0);
    Ok(())
}

/// Settings screen "apply on restart" for the database password only:
/// never elevated, never passed as a command-line argument (see
/// [`crate::elevated_launch::relaunch_with_db_password`]).
#[tauri::command]
pub fn relaunch_with_db_password(
    app: AppHandle,
    state: State<AppState>,
    password: String,
) -> Result<(), String> {
    require_no_background_job(&state)?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    crate::elevated_launch::relaunch_with_db_password(&exe, &state.work_root(), &password)?;
    app.exit(0);
    Ok(())
}

#[tauri::command]
pub async fn cutover_wizard_write_profile(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<String, String> {
    let work = state.work_root();
    run_job(app, &state, move || {
        let path = write_default_profile(&work).map_err(map_err)?;
        Ok(path.display().to_string())
    })
    .await
}

#[tauri::command]
pub async fn work_root_lock_status(app: AppHandle) -> Result<serde_json::Value, String> {
    off_ui_thread(&app, |state| {
        let rows = xampp_toolbox::work_root_guard::work_root_lock_status(&state.work_root());
        serde_json::to_value(&rows).map_err(|e| e.to_string())
    })
    .await?
}

#[tauri::command]
pub fn break_work_root_lock_cmd(
    state: State<AppState>,
    lock_file: Option<String>,
) -> Result<serde_json::Value, String> {
    let removed = with_job_reserved(&state, || {
        xampp_toolbox::work_root_guard::break_work_root_lock(
            &state.work_root(),
            lock_file.as_deref(),
        )
        .map_err(map_err)
    })?;
    Ok(serde_json::json!({
        "removed": removed.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
    }))
}

#[cfg(test)]
mod tests {
    /// A step confirmed on the page runs only while it's still the current
    /// one: after a fast step moves on, a second click can't run the next
    /// step (Complete, say) without that step's own confirmation.
    #[test]
    fn the_wizard_runs_only_the_step_the_page_confirmed() {
        use xampp_toolbox::cutover_wizard::WizardStepId;
        assert!(super::current_step_matches(&WizardStepId::HealthCheck, "health_check").is_ok());
        let err = super::current_step_matches(&WizardStepId::Complete, "health_check").unwrap_err();
        assert!(
            err.contains("complete") && err.contains("nothing was run"),
            "{err}"
        );
        assert!(super::current_step_matches(&WizardStepId::Complete, "").is_err());
    }

    #[test]
    fn a_wizard_session_for_another_install_doesnt_decide_component_authorization() {
        let base = std::env::temp_dir().join(format!(
            "xampp-ent-f6-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let (a, b) = (base.join("xampp-a"), base.join("xampp-b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        assert!(!session_is_for_install(&a, &b));
        assert!(session_is_for_install(&a, &base.join("xampp-a").join(".")));
        assert!(
            session_is_for_install(Path::new(""), &b),
            "unresolvable keeps the stricter check"
        );
        std::fs::remove_dir_all(base).unwrap();
    }

    use super::*;

    #[test]
    fn an_entered_database_password_is_used_exactly_as_typed() {
        for typed in [" fixture password ", "   ", "\tpw"] {
            assert_eq!(
                resolve_db_password(Some(typed.into())).as_deref(),
                Some(typed)
            );
        }
    }

    #[test]
    fn xampp_root_setting_changed_when_path_differs() {
        let a = AppSettings {
            xampp_root: Some(r"D:\xampp".into()),
            ..AppSettings::default()
        };
        let b = AppSettings {
            xampp_root: Some(r"E:\other".into()),
            ..AppSettings::default()
        };
        assert!(xampp_root_setting_changed(&a, &b));
        let c = AppSettings {
            xampp_root: Some(r"d:/xampp/".into()),
            ..AppSettings::default()
        };
        assert!(!xampp_root_setting_changed(&a, &c));
        let none = AppSettings::default();
        assert!(xampp_root_setting_changed(&a, &none));
    }

    #[test]
    fn rollback_root_setting_changed_when_path_differs() {
        let a = AppSettings {
            rollback_root: r"D:\rollback-a".into(),
            ..AppSettings::default()
        };
        let b = AppSettings {
            rollback_root: r"D:\rollback-b".into(),
            ..AppSettings::default()
        };
        assert!(rollback_root_setting_changed(&a, &b));
        let c = AppSettings {
            rollback_root: r"d:/rollback-a/".into(),
            ..AppSettings::default()
        };
        assert!(!rollback_root_setting_changed(&a, &c));
        assert!(!rollback_root_setting_changed(
            &AppSettings::default(),
            &AppSettings::default()
        ));
    }

    #[test]
    fn validate_staged_version_accepts_builtin_release() {
        super::validate_staged_version(r"D:\work", "8.2.12").unwrap();
    }

    #[test]
    fn validate_staged_version_rejects_unknown_release() {
        let err = super::validate_staged_version(r"D:\work", "99.99.99").unwrap_err();
        assert!(err.contains("not a built-in or pinned"), "{err}");
    }

    #[test]
    fn validate_staged_version_rejects_blank() {
        let err = super::validate_staged_version(r"D:\work", "  ").unwrap_err();
        assert!(err.contains("choose a staged"), "{err}");
    }

    #[test]
    fn a_reserved_job_slot_blocks_other_work_and_is_released_after() {
        let state = AppState {
            logs: Default::default(),
            settings: std::sync::Mutex::new(AppSettings::default()),
            authorization: std::sync::Mutex::new(None),
            validated_autopilot_production: std::sync::Mutex::new(None),
            current_job: std::sync::Mutex::new(None),
        };
        let inner = with_job_reserved(&state, || {
            // While reserved, another change is refused.
            Ok(with_job_reserved(&state, || Ok(())).unwrap_err())
        })
        .unwrap();
        assert!(inner.contains("already running"), "{inner}");
        assert!(state.lock_current_job().is_none(), "released after");
        assert!(with_job_reserved(&state, || Err::<(), _>("failed".to_string())).is_err());
        assert!(
            state.lock_current_job().is_none(),
            "released after a failure too"
        );
    }

    #[test]
    fn folders_stay_put_while_the_work_folder_has_unfinished_recovery() {
        let work = std::env::temp_dir().join(format!(
            "xampp-settings-guard-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&work).unwrap();
        let current = AppSettings {
            work_root: work.display().to_string(),
            xampp_root: Some(r"D:\xampp".into()),
            ..AppSettings::default()
        };
        let moved = AppSettings {
            work_root: r"D:\other-work".into(),
            ..current.clone()
        };
        let other_install = AppSettings {
            xampp_root: Some(r"E:\xampp".into()),
            ..current.clone()
        };
        guard_folder_change(&current, &moved).unwrap();
        std::fs::write(
            work.join("mariadb-tablespace-repair.json"),
            br#"{"step":"files_out"}"#,
        )
        .unwrap();
        for next in [&moved, &other_install] {
            let refused = guard_folder_change(&current, next).unwrap_err();
            assert!(
                refused.contains("MariaDB tablespace repair")
                    && refused.contains("nothing was changed"),
                "{refused}"
            );
        }
        // Other settings can still change.
        let same_folders = AppSettings {
            staged_version: "9.9.9".into(),
            ..current.clone()
        };
        guard_folder_change(&current, &same_folders).unwrap();
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn work_root_setting_changed_when_path_differs() {
        let a = AppSettings {
            work_root: r"D:\work-a".into(),
            ..AppSettings::default()
        };
        let b = AppSettings {
            work_root: r"D:\work-b".into(),
            ..AppSettings::default()
        };
        assert!(work_root_setting_changed(&a, &b));
    }

    #[test]
    fn optional_path_none_for_missing_or_blank_input() {
        assert_eq!(optional_path(None), None);
        assert_eq!(optional_path(Some(String::new())), None);
        assert_eq!(optional_path(Some("   ".to_string())), None);
    }

    #[test]
    fn optional_path_trims_and_wraps_a_real_value() {
        assert_eq!(
            optional_path(Some("  D:\\xampp-toolbox-work  ".to_string())),
            Some(PathBuf::from("D:\\xampp-toolbox-work"))
        );
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("xampp-toolbox-gui-test-{tag}-{nanos}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn resolve_backup_dir_errors_clearly_when_an_explicit_path_does_not_exist() {
        let work_root = temp_dir("resolve-backup-missing");
        let err = resolve_backup_dir(&work_root, Some(r"D:\does-not-exist-at-all".to_string()))
            .expect_err("a nonexistent explicit backup path should error, not silently fall back");
        assert!(err.contains("not found"), "{err}");
        let _ = std::fs::remove_dir_all(&work_root);
    }

    #[test]
    fn resolve_backup_dir_uses_the_explicit_path_when_it_exists_under_work_root() {
        let work_root = temp_dir("resolve-backup-explicit");
        let explicit = work_root.join("some-backup-dir");
        std::fs::create_dir_all(&explicit).unwrap();
        let resolved =
            resolve_backup_dir(&work_root, Some(explicit.display().to_string())).unwrap();
        assert_eq!(resolved, explicit);
        let _ = std::fs::remove_dir_all(&work_root);
    }

    #[test]
    fn resolve_backup_dir_rejects_explicit_path_outside_work_root() {
        let work_root = temp_dir("resolve-backup-outside");
        let outside = std::env::temp_dir().join(format!(
            "xampp-toolbox-backup-outside-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&outside).unwrap();
        let err = resolve_backup_dir(&work_root, Some(outside.display().to_string()))
            .expect_err("backup outside work root must be rejected");
        assert!(err.contains("inside the work folder"), "{err}");
        let _ = std::fs::remove_dir_all(&work_root);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn resolve_backup_dir_falls_back_to_latest_when_path_is_blank_or_absent() {
        let work_root = temp_dir("resolve-backup-latest");
        let backup = work_root.join("backups").join("20260101-000000");
        std::fs::create_dir_all(backup.join("sql")).unwrap();
        std::fs::write(
            backup.join("backup-manifest.json"),
            r#"{"schema_version":2,"created_at":"2026-01-01T00:00:00Z","xampp_root":"C:\\xampp","install_snapshot":{"root":"C:\\xampp","apache":null,"mysql":null,"php":null,"htdocs":"C:\\xampp\\htdocs","services":[],"detected_databases":[]},"databases":[],"excluded_databases":[],"notes":[],"scope":"all_databases","file_copy":{"tool":"robocopy","exit_code":1,"log_path":"robocopy.log","dirs_copied":0,"files_copied":0,"files_skipped":0,"files_failed":0}}"#,
        )
        .unwrap();
        let resolved = resolve_backup_dir(&work_root, None).unwrap();
        assert_eq!(resolved, work_root.join("backups").join("20260101-000000"));

        let resolved_blank = resolve_backup_dir(&work_root, Some("  ".to_string())).unwrap();
        assert_eq!(
            resolved_blank,
            work_root.join("backups").join("20260101-000000")
        );

        let _ = std::fs::remove_dir_all(&work_root);
    }

    #[test]
    fn resolve_backup_dir_errors_clearly_when_nothing_to_fall_back_to() {
        let work_root = temp_dir("resolve-backup-none");
        let err = resolve_backup_dir(&work_root, None)
            .expect_err("no explicit path and no backups directory should error");
        assert!(err.contains("run backup first"), "{err}");
        let _ = std::fs::remove_dir_all(&work_root);
    }
}
