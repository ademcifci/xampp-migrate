use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};
use xampp_migrate::jobs::{with_job, JobControl};
use tauri_plugin_dialog::DialogExt;

use crate::settings_store;
use crate::state::{AppSettings, AppState};
use xampp_migrate::audit::{run_audit, write_audit_report};
use xampp_migrate::backup::{run_backup, BackupOptions, latest_backup_dir};
use xampp_migrate::config_pack::{build_config_package, ConfigPackageOptions};
use xampp_migrate::cutover::{
    build_plan, execute_cutover, run_backup_services, run_gates, CutoverOptions,
};
use xampp_migrate::cutover_wizard::{
    ensure_session, list_step_descriptions, load_session, production_reads_allowed,
    production_writes_allowed, run_step, start_session, write_default_profile,
    ProductionAuthorization, WizardContext,
};
use xampp_migrate::prepare::{run_prepare, PrepareOptions};
use xampp_migrate::ports::is_port_free;
use xampp_migrate::discover::discover;
use xampp_migrate::isolate::{run_isolate, run_validate};
use xampp_migrate::phase::Phase;
use xampp_migrate::plan::MigrationPlan;
use xampp_migrate::rehearse::{run_rehearsal, RehearseOptions};
use xampp_migrate::stage::{run_stage, StageOptions};
use xampp_migrate::apache_smoke::apache_smoke_test;
use xampp_migrate::test_db::{
    import_backup_sql, init_test_database, start_test_database, stop_test_database,
};
use xampp_migrate::verify::verify_backup;
use xampp_migrate::wordpress::{blocked_from_plan, scan_wordpress_sites};
use xampp_migrate::wordpress_rollout::{
    configure_site_db, load_catalog, prepare_rollout_http, rollout_readiness,
};
use xampp_migrate::stage::staged_xampp_root;

pub(crate) fn map_err(e: xampp_migrate::MigrateError) -> String {
    e.to_string()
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
    let emitter = app.clone();
    let ctrl = JobControl::new(Some(Arc::new(move |message: &str| {
        let _ = emitter.emit(JOB_PROGRESS_EVENT, message.to_string());
    })));
    let flag = ctrl.cancel_flag();
    {
        let mut current = state.current_job.lock().unwrap();
        if current.is_some() { return Err("another operation is already running".into()); }
        *current = Some(flag.clone());
    }
    let result = tauri::async_runtime::spawn_blocking(move || with_job(ctrl, f))
        .await
        .map_err(|e| e.to_string());
    let mut current = state.current_job.lock().unwrap();
    if current.as_ref().is_some_and(|c| Arc::ptr_eq(c, &flag)) {
        *current = None;
    }
    result?
}

/// True if a running job was asked to stop. It stops at its next
/// cancellation point; work past a point of no return ignores this.
#[tauri::command]
pub fn cancel_job(state: State<AppState>) -> bool {
    match state.current_job.lock().unwrap().as_ref() {
        Some(flag) => {
            flag.store(true, Ordering::SeqCst);
            true
        }
        None => false,
    }
}

fn production_root(state: &AppState) -> Result<PathBuf, String> {
    state
        .xampp_root()
        .or_else(|| discover(None).ok().map(|i| i.root))
        .ok_or_else(|| "Set XAMPP root or ensure auto-detect works".to_string())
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
            return Ok(pb);
        }
    }
    latest_backup_dir(work_root)
        .ok_or_else(|| "no backup folder; pick a backup path or run backup first".to_string())
}

fn cutover_opts(state: &AppState) -> Result<CutoverOptions, String> {
    let s = state.settings.lock().unwrap().clone();
    Ok(CutoverOptions {
        work_root: PathBuf::from(&s.work_root),
        production_root: production_root(state)?,
        staged_version: s.staged_version.clone(),
        rollback_root: PathBuf::from(&s.rollback_root),
    })
}

#[tauri::command]
pub fn get_settings(state: State<AppState>) -> AppSettings {
    let current = state.settings.lock().unwrap().clone();
    if let Some(from_disk) = settings_store::load(&current.work_root) {
        *state.settings.lock().unwrap() = from_disk.clone();
        return from_disk;
    }
    current
}

#[tauri::command]
pub fn set_settings(state: State<AppState>, settings: AppSettings) -> Result<(), String> {
    *state.settings.lock().unwrap() = settings.clone();
    settings_store::save(&settings.work_root, &settings)?;
    settings_store::save_last_work_root(&settings.work_root);
    Ok(())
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
pub fn list_xampp_services(state: State<AppState>) -> Result<serde_json::Value, String> {
    let install = discover(state.xampp_root().as_deref()).map_err(map_err)?;
    serde_json::to_value(&install.services).map_err(|e| e.to_string())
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
pub fn detect_install(state: State<AppState>) -> Result<serde_json::Value, String> {
    let xampp = state.xampp_root();
    let install = match xampp.as_deref() {
        Some(p) => discover(Some(p)).map_err(map_err)?,
        None => discover(None).map_err(map_err)?,
    };
    serde_json::to_value(&install).map_err(|e| e.to_string())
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

#[tauri::command]
pub fn run_audit_cmd(state: State<AppState>) -> Result<AuditResult, String> {
    let work = state.work_root();
    let xampp = state.xampp_root();
    let report = run_audit(xampp.as_deref(), &work).map_err(|e| e.to_string())?;
    let path = write_audit_report(&report, &work).map_err(|e| e.to_string())?;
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
pub fn run_plan_cmd(state: State<AppState>) -> Result<String, String> {
    let work = state.work_root();
    let install = discover(state.xampp_root().as_deref()).map_err(map_err)?;
    let plan = MigrationPlan::from_install(&install, &work);
    let path = plan.save(&work).map_err(|e| e.to_string())?;
    Ok(path.display().to_string())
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

fn gates_from_rehearsal(report: xampp_migrate::rehearse::RehearsalReport) -> GatesResult {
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
pub fn run_cutover_gates(state: State<AppState>) -> Result<GatesResult, String> {
    let report = run_gates(&cutover_opts(&state)?).map_err(map_err)?;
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
}

#[tauri::command]
pub fn run_cutover_plan(state: State<AppState>) -> Result<String, String> {
    let plan = build_plan(&cutover_opts(&state)?).map_err(map_err)?;
    Ok(plan.report_path.display().to_string())
}

#[tauri::command]
pub fn run_rehearsal_cmd(state: State<AppState>) -> Result<GatesResult, String> {
    let s = state.settings.lock().unwrap().clone();
    let report = run_rehearsal(RehearseOptions {
        work_root: PathBuf::from(&s.work_root),
        production_root: production_root(&state)?,
        staged_version: s.staged_version.clone(),
        rollback_root: PathBuf::from(&s.rollback_root),
    })
    .map_err(map_err)?;
    Ok(gates_from_rehearsal(report))
}

#[tauri::command]
pub async fn run_backup_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    db_password: Option<String>,
) -> Result<serde_json::Value, String> {
    let s = state.settings.lock().unwrap().clone();
    let xampp = state.xampp_root();
    run_job(app, &state, move || {
        let manifest = run_backup(BackupOptions {
            xampp_root: xampp,
            work_root: PathBuf::from(&s.work_root),
            databases: s.backup_databases.clone(),
            exclude_databases: s.backup_exclude_databases.clone(),
            skip_file_copy: s.skip_file_copy,
            db_password,
        })
        .map_err(|e| e.to_string())?;
        let dir = latest_backup_dir(&PathBuf::from(&s.work_root))
            .map(|d| d.display().to_string())
            .unwrap_or_default();
        let failed_exports = manifest.databases.iter().filter(|d| !d.success).count();
        // Mirrors the CLI's exit(2) on a failed export unless --allow-partial
        // is passed: without this, a GUI-only operator could easily miss a
        // failed dump buried in the JSON result instead of seeing it fail.
        // Reuses the existing allow_partial_backup setting (already the
        // stage gate's opt-in) rather than adding a second flag.
        if failed_exports > 0 && !s.allow_partial_backup {
            return Err(format!(
                "{failed_exports} database export(s) failed — see database-failures.json in {dir}"
            ));
        }
        Ok(serde_json::json!({
            "backup_dir": dir,
            "summary": manifest.summary_label(),
            "failed_exports": failed_exports,
        }))
    })
    .await
}

#[tauri::command]
pub fn run_latest_backup_path(state: State<AppState>) -> Result<Option<String>, String> {
    Ok(latest_backup_dir(&state.work_root()).map(|p| p.display().to_string()))
}

#[tauri::command]
pub fn run_verify_cmd(
    state: State<AppState>,
    backup_path: Option<String>,
) -> Result<serde_json::Value, String> {
    let work = state.work_root();
    let dir = resolve_backup_dir(&work, backup_path)?;
    let report = verify_backup(&dir);
    serde_json::to_value(&report).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn run_stage_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    backup_path: Option<String>,
    force: bool,
) -> Result<serde_json::Value, String> {
    let s = state.settings.lock().unwrap().clone();
    let backup = optional_path(backup_path);
    let archive = optional_path(Some(s.stage_archive_path.clone()));
    run_job(app, &state, move || {
        let report = run_stage(StageOptions {
            work_root: PathBuf::from(&s.work_root),
            version: s.staged_version.clone(),
            archive_path: archive,
            backup_path: backup,
            skip_backup_check: s.skip_stage_backup_check,
            allow_partial_backup: s.allow_partial_backup,
            force,
        })
        .map_err(map_err)?;
        serde_json::to_value(&report).map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub fn list_known_releases(state: State<AppState>) -> Result<serde_json::Value, String> {
    let releases = xampp_migrate::release::load_known_releases(&state.work_root());
    serde_json::to_value(&releases).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn list_available_releases_online() -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let releases =
            xampp_migrate::release_discovery::fetch_available_versions().map_err(map_err)?;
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
) -> Result<serde_json::Value, String> {
    let work_root = state.work_root();
    run_job(app, &state, move || {
        let report = xampp_migrate::release_discovery::pin_version(&work_root, &version, approve)
            .map_err(map_err)?;
        serde_json::to_value(&report).map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
pub fn run_isolate_cmd(state: State<AppState>) -> Result<serde_json::Value, String> {
    let s = state.settings.lock().unwrap().clone();
    let prod = production_root(&state)?;
    let report = run_isolate(
        &PathBuf::from(&s.work_root),
        &s.staged_version,
        &prod,
    )
    .map_err(map_err)?;
    serde_json::to_value(&report).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn run_validate_cmd(state: State<AppState>) -> Result<serde_json::Value, String> {
    let s = state.settings.lock().unwrap().clone();
    let prod = production_root(&state)?;
    let report = run_validate(
        &PathBuf::from(&s.work_root),
        &s.staged_version,
        &prod,
    )
    .map_err(map_err)?;
    serde_json::to_value(&report).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn run_db_init_cmd(state: State<AppState>) -> Result<serde_json::Value, String> {
    let s = state.settings.lock().unwrap().clone();
    let prod = production_root(&state)?;
    let report = init_test_database(
        &PathBuf::from(&s.work_root),
        &s.staged_version,
        &prod,
    )
    .map_err(map_err)?;
    serde_json::to_value(&report).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn run_db_start_cmd(state: State<AppState>) -> Result<serde_json::Value, String> {
    let s = state.settings.lock().unwrap().clone();
    let pid = start_test_database(&PathBuf::from(&s.work_root), &s.staged_version).map_err(map_err)?;
    Ok(serde_json::json!({
        "pid": pid,
        "port": xampp_migrate::test_db::TEST_DB_PORT,
    }))
}

#[tauri::command]
pub fn run_db_stop_cmd(state: State<AppState>) -> Result<(), String> {
    let s = state.settings.lock().unwrap().clone();
    stop_test_database(&PathBuf::from(&s.work_root), &s.staged_version).map_err(map_err)?;
    Ok(())
}

#[tauri::command]
pub async fn run_db_import_cmd(
    state: State<'_, AppState>,
    backup_path: Option<String>,
    db_password: Option<String>,
) -> Result<serde_json::Value, String> {
    let s = state.settings.lock().unwrap().clone();
    let db_password = db_password.or_else(|| std::env::var("XAMPP_MIGRATE_DB_PASSWORD").ok());
    tauri::async_runtime::spawn_blocking(move || {
        let work = PathBuf::from(&s.work_root);
        let dir = resolve_backup_dir(&work, backup_path)?;
        let names = import_backup_sql(&work, &s.staged_version, &dir, db_password.as_deref())
            .map_err(map_err)?;
        Ok(serde_json::json!({
            "backup_dir": dir.display().to_string(),
            "imported": names,
            "count": names.len(),
        }))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn run_apache_smoke_cmd(state: State<'_, AppState>) -> Result<serde_json::Value, String> {
    let s = state.settings.lock().unwrap().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let work = PathBuf::from(&s.work_root);
        let result = apache_smoke_test(&work, &s.staged_version).map_err(map_err)?;
        if !result.body_matches {
            return Err("Apache smoke test failed (body mismatch)".to_string());
        }
        serde_json::to_value(&result).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn run_wordpress_scan(state: State<AppState>, live: bool) -> Result<serde_json::Value, String> {
    let s = state.settings.lock().unwrap().clone();
    let work = PathBuf::from(&s.work_root);
    let htdocs = if live {
        discover(state.xampp_root().as_deref())
            .map_err(map_err)?
            .htdocs
    } else {
        staged_xampp_root(&work, &s.staged_version).join("htdocs")
    };
    let blocked = blocked_from_plan(&work);
    let report = scan_wordpress_sites(&htdocs, &work, &blocked).map_err(map_err)?;
    serde_json::to_value(&report).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn run_wordpress_readiness(
    state: State<AppState>,
    site: Option<String>,
    db_password: Option<String>,
) -> Result<serde_json::Value, String> {
    let s = state.settings.lock().unwrap().clone();
    let db_password = db_password.or_else(|| std::env::var("XAMPP_MIGRATE_DB_PASSWORD").ok());
    let rows = rollout_readiness(
        &PathBuf::from(&s.work_root),
        &s.staged_version,
        site.as_deref(),
        db_password.as_deref(),
    )
    .map_err(map_err)?;
    serde_json::to_value(&rows).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn run_wordpress_init_catalog(state: State<AppState>) -> Result<String, String> {
    let work = state.work_root();
    let catalog = load_catalog(&work);
    let path = work.join("wordpress-rollout-catalog.json");
    let json = serde_json::to_string_pretty(&catalog).map_err(|e| e.to_string())?;
    std::fs::write(&path, json).map_err(|e| e.to_string())?;
    Ok(path.display().to_string())
}

#[tauri::command]
pub fn run_wordpress_configure_db(
    state: State<AppState>,
    site: String,
    approve: bool,
    db_password: Option<String>,
) -> Result<serde_json::Value, String> {
    let site = site.trim();
    if site.is_empty() {
        return Err("site folder name is required".to_string());
    }
    let s = state.settings.lock().unwrap().clone();
    let db_password = db_password.or_else(|| std::env::var("XAMPP_MIGRATE_DB_PASSWORD").ok());
    let report = configure_site_db(
        &PathBuf::from(&s.work_root),
        &s.staged_version,
        site,
        approve,
        db_password.as_deref(),
    )
    .map_err(map_err)?;
    serde_json::to_value(&report).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn run_wordpress_prepare_http(
    state: State<AppState>,
    site: String,
    approve: bool,
) -> Result<serde_json::Value, String> {
    let site = site.trim();
    if site.is_empty() {
        return Err("site folder name is required".to_string());
    }
    let s = state.settings.lock().unwrap().clone();
    let report = prepare_rollout_http(
        &PathBuf::from(&s.work_root),
        &s.staged_version,
        site,
        approve,
    )
    .map_err(map_err)?;
    serde_json::to_value(&report).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn run_config_package(state: State<AppState>) -> Result<String, String> {
    let s = state.settings.lock().unwrap().clone();
    let prod = production_root(&state)?;
    let target = prod.to_string_lossy().replace('\\', "/");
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
}

#[tauri::command]
pub fn run_service_backup(state: State<AppState>) -> Result<serde_json::Value, String> {
    let s = state.settings.lock().unwrap().clone();
    let work = state.work_root();
    let prod = production_root(&state).ok();
    let report = run_backup_services(&work, prod.as_deref(), s.service_backup_names.clone())
        .map_err(map_err)?;
    serde_json::to_value(&report).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn run_prepare_cmd(
    state: State<'_, AppState>,
    backup_path: Option<String>,
) -> Result<serde_json::Value, String> {
    let s = state.settings.lock().unwrap().clone();
    let prod = production_root(&state)?;
    let backup = backup_path.and_then(|p| {
        let t = p.trim();
        if t.is_empty() {
            None
        } else {
            Some(PathBuf::from(t))
        }
    });
    tauri::async_runtime::spawn_blocking(move || {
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
    .map_err(|e| e.to_string())?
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

#[tauri::command]
pub fn run_cutover_execute(state: State<AppState>, approve: bool) -> Result<(), String> {
    execute_cutover(&cutover_opts(&state)?, approve).map_err(map_err)
}

fn wizard_ctx(state: &AppState) -> WizardContext {
    let s = state.settings.lock().unwrap();
    WizardContext {
        allow_production_writes: s.allow_production_cutover,
        allow_production_reads: s.allow_production_readonly_access,
        authorization: state.authorization.lock().unwrap().clone(),
    }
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
    report: xampp_migrate::cutover_wizard::StepRunReport,
    session: &xampp_migrate::cutover_wizard::CutoverWizardSession,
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
pub fn cutover_wizard_list_steps(state: State<AppState>) -> Vec<xampp_migrate::cutover_wizard::StepDescription> {
    let ctx = wizard_ctx(&state);
    let (writes, reads) = resolved_access(&state, &ctx);
    list_step_descriptions(writes, reads)
}

#[tauri::command]
pub fn cutover_wizard_get_session(
    state: State<AppState>,
) -> Result<Option<serde_json::Value>, String> {
    let work = state.work_root();
    Ok(load_session(&work).map(|s| {
        serde_json::to_value(&s).unwrap_or(serde_json::Value::Null)
    }))
}

#[tauri::command]
pub fn cutover_wizard_start(state: State<AppState>) -> Result<serde_json::Value, String> {
    let s = state.settings.lock().unwrap().clone();
    let prod = production_root(&state)?;
    let session = start_session(
        PathBuf::from(&s.work_root),
        prod,
        s.staged_version.clone(),
        PathBuf::from(&s.rollback_root),
        s.allow_production_cutover,
        s.preserve_promote_acls,
    )
    .map_err(map_err)?;
    // A new session invalidates any authorization (it's bound to the old
    // session's creation time anyway); clear it so the UI says so.
    *state.authorization.lock().unwrap() = None;
    serde_json::to_value(&session).map_err(|e| e.to_string())
}

// Async + run_job: wizard steps can run for minutes (copies, service
// waits); as sync commands they blocked the window for the whole time.
#[tauri::command]
pub async fn cutover_wizard_run_current(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    let ctx = wizard_ctx(&state);
    let work_root = state.work_root();
    run_job(app, &state, move || {
        let mut session = ensure_session(&work_root).map_err(map_err)?;
        let step = session.current_step;
        let report = run_step(&mut session, step, &ctx).map_err(map_err)?;
        Ok(step_response(report, &session, &ctx))
    })
    .await
}

#[tauri::command]
pub async fn cutover_wizard_rollback_production(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    let ctx = wizard_ctx(&state);
    let work_root = state.work_root();
    run_job(app, &state, move || {
        let mut session = ensure_session(&work_root).map_err(map_err)?;
        let report = run_step(
            &mut session,
            xampp_migrate::cutover_wizard::WizardStepId::RollbackProduction,
            &ctx,
        )
        .map_err(map_err)?;
        Ok(step_response(report, &session, &ctx))
    })
    .await
}

fn authorization_status(state: &AppState) -> serde_json::Value {
    let auth = state.authorization.lock().unwrap().clone();
    let session = load_session(&state.work_root());
    let covers = match (&auth, &session) {
        (Some(a), Some(s)) => a.covers(s),
        _ => false,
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
    let session = ensure_session(&state.work_root()).map_err(map_err)?;
    let auth = ProductionAuthorization::by_confirmation(&typed_path, &session).map_err(map_err)?;
    *state.authorization.lock().unwrap() = Some(auth);
    Ok(authorization_status(&state))
}

#[tauri::command]
pub fn cutover_wizard_revoke_authorization(state: State<AppState>) -> serde_json::Value {
    *state.authorization.lock().unwrap() = None;
    authorization_status(&state)
}

#[tauri::command]
pub fn get_elevation_status() -> bool {
    xampp_migrate::elevation::process_is_elevated()
}

#[tauri::command]
pub fn relaunch_elevated(app: AppHandle) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    crate::elevated_launch::launch_elevated(&exe)?;
    app.exit(0);
    Ok(())
}

#[tauri::command]
pub fn cutover_wizard_write_profile(state: State<AppState>) -> Result<String, String> {
    let work = state.work_root();
    let path = write_default_profile(&work).map_err(map_err)?;
    Ok(path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optional_path_none_for_missing_or_blank_input() {
        assert_eq!(optional_path(None), None);
        assert_eq!(optional_path(Some(String::new())), None);
        assert_eq!(optional_path(Some("   ".to_string())), None);
    }

    #[test]
    fn optional_path_trims_and_wraps_a_real_value() {
        assert_eq!(
            optional_path(Some("  D:\\xampp-migrate-work  ".to_string())),
            Some(PathBuf::from("D:\\xampp-migrate-work"))
        );
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("xampp-migrate-gui-test-{tag}-{nanos}"));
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
    fn resolve_backup_dir_uses_the_explicit_path_when_it_exists() {
        let work_root = temp_dir("resolve-backup-explicit");
        let explicit = work_root.join("some-backup-dir");
        std::fs::create_dir_all(&explicit).unwrap();
        let resolved = resolve_backup_dir(&work_root, Some(explicit.display().to_string())).unwrap();
        assert_eq!(resolved, explicit);
        let _ = std::fs::remove_dir_all(&work_root);
    }

    #[test]
    fn resolve_backup_dir_falls_back_to_latest_when_path_is_blank_or_absent() {
        let work_root = temp_dir("resolve-backup-latest");
        std::fs::create_dir_all(work_root.join("backups").join("20260101-000000")).unwrap();
        let resolved = resolve_backup_dir(&work_root, None).unwrap();
        assert_eq!(resolved, work_root.join("backups").join("20260101-000000"));

        let resolved_blank = resolve_backup_dir(&work_root, Some("  ".to_string())).unwrap();
        assert_eq!(resolved_blank, work_root.join("backups").join("20260101-000000"));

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
