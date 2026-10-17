//! IPC for the automatic (installer-style) upgrade. Thin on purpose: the
//! work is in `xampp_migrate::autopilot`. See docs/AUTOMATED_MODE_PLAN.md.

use serde::Serialize;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, State};
use xampp_migrate::autopilot::{self, AutopilotInputs, AutopilotRun, Secrets};
use xampp_migrate::config_diff::ConfigDifferences;
use xampp_migrate::cutover_wizard::{ensure_session, ProductionAuthorization};

use crate::commands::{map_err, run_job};
use crate::settings_store;
use crate::state::AppState;

/// Blank = no password; the library then falls back to the env var.
fn secrets(db_password: Option<String>) -> Secrets {
    Secrets {
        db_password: db_password.filter(|p| !p.is_empty()),
    }
}

/// A rollback path that doesn't exist yet. The configured one is used
/// unless it's already taken (typically by an earlier upgrade).
fn suggest_rollback_root(configured: &Path, production_root: &Path) -> PathBuf {
    if !configured.as_os_str().is_empty() && !configured.exists() {
        return configured.to_path_buf();
    }
    let stamp = chrono::Local::now().format("%Y%m%d");
    let base = format!("{}-before-upgrade-{stamp}", production_root.display());
    let mut candidate = PathBuf::from(&base);
    let mut n = 2;
    while candidate.exists() {
        candidate = PathBuf::from(format!("{base}-{n}"));
        n += 1;
    }
    candidate
}

/// Starting values for the input pages, from the saved settings and
/// auto-detection.
#[tauri::command]
pub fn autopilot_suggest_inputs(state: State<AppState>) -> AutopilotInputs {
    let s = state.settings.lock().unwrap().clone();
    let production_root = s
        .xampp_root
        .clone()
        .map(PathBuf::from)
        .or_else(|| xampp_migrate::discover::auto_detect_root().ok())
        .unwrap_or_default();
    let rollback_root = suggest_rollback_root(Path::new(&s.rollback_root), &production_root);
    let archive = s.stage_archive_path.trim();
    AutopilotInputs {
        work_root: PathBuf::from(&s.work_root),
        production_root,
        rollback_root,
        staged_version: s.staged_version.clone(),
        archive_path: (!archive.is_empty()).then(|| PathBuf::from(archive)),
        databases: Vec::new(),
        exclude_databases: s.backup_exclude_databases.clone(),
        allow_partial_backup: s.allow_partial_backup,
        wordpress_sites: Vec::new(),
        preserve_acls: s.preserve_promote_acls,
        // Q5: on by default. Only a person can tell whether the sites work
        // on the new PHP version; the automated checks can't.
        keep_test_stack_running: true,
        rollback_on_http_regression: true,
        extra_health_urls: Vec::new(),
    }
}

/// Err if the folders can't work at all; Ok carries warnings.
#[tauri::command]
pub fn autopilot_validate_inputs(inputs: AutopilotInputs) -> Result<Vec<String>, String> {
    autopilot::validate_inputs(&inputs).map_err(map_err)?;
    if !xampp_migrate::discover::is_probable_xampp(&inputs.production_root) {
        return Err(format!(
            "{} doesn't look like an XAMPP folder (no Apache, MariaDB, or PHP in it)",
            inputs.production_root.display()
        ));
    }
    let mut warnings = Vec::new();
    if !xampp_migrate::disk::same_drive(&inputs.work_root, &inputs.production_root) {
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
    production_root: String,
    db_password: Option<String>,
) -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let password = secrets(db_password).db_password;
        xampp_migrate::discover::list_databases_with_password(Path::new(&production_root), password.as_deref())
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
    production_root: String,
    work_root: String,
) -> Result<Vec<WordPressSiteChoice>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let htdocs = Path::new(&production_root).join("htdocs");
        let sites = xampp_migrate::discover::scan_wordpress_sites(&htdocs);
        let catalog = xampp_migrate::wordpress_rollout::load_catalog(Path::new(&work_root));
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
        .map(|t| TaskTitle { id: *t, title: t.title() })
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
        .map(|t| CutoverTaskTitle { id: *t, title: t.title() })
        .collect()
}

/// Runs the cutover with every production step as a dry run.
#[tauri::command]
pub async fn autopilot_rehearse_cutover(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<AutopilotRun, String> {
    let work_root = state.work_root();
    run_job(app, &state, move || {
        autopilot::start_cutover(&work_root, None, false, true).map_err(map_err)?;
        reload(&work_root)
    })
    .await
}

/// The real upgrade. The typed path (plus administrator rights) creates the
/// authorization here, and it's dropped when this call returns: never
/// stored in the app state or on disk, so every attempt confirms again.
#[tauri::command]
pub async fn autopilot_upgrade(
    app: AppHandle,
    state: State<'_, AppState>,
    typed_path: String,
    auto_rollback: bool,
    rollback_on_http_regression: bool,
) -> Result<AutopilotRun, String> {
    let work_root = state.work_root();
    let authorization = confirm(&work_root, &typed_path)?;
    run_job(app, &state, move || {
        autopilot::start_cutover(
            &work_root,
            Some(authorization),
            auto_rollback,
            rollback_on_http_regression,
        )
        .map_err(map_err)?;
        reload(&work_root)
    })
    .await
}

/// Same rules as `autopilot_upgrade`: typed path + administrator, used for
/// this one call.
fn confirm(work_root: &Path, typed_path: &str) -> Result<ProductionAuthorization, String> {
    let session = ensure_session(work_root).map_err(map_err)?;
    ProductionAuthorization::by_confirmation(typed_path, &session).map_err(map_err)
}

/// After an upgrade stopped part-way: puts the old install back, or just
/// restarts the services if production was never swapped.
#[tauri::command]
pub async fn autopilot_recover(
    app: AppHandle,
    state: State<'_, AppState>,
    typed_path: String,
) -> Result<AutopilotRun, String> {
    let work_root = state.work_root();
    let authorization = confirm(&work_root, &typed_path)?;
    run_job(app, &state, move || {
        autopilot::recover(&work_root, authorization).map_err(map_err)?;
        reload(&work_root)
    })
    .await
}

#[tauri::command]
pub async fn autopilot_finalize(
    app: AppHandle,
    state: State<'_, AppState>,
    delete_old_install: bool,
) -> Result<AutopilotRun, String> {
    let work_root = state.work_root();
    run_job(app, &state, move || {
        autopilot::finalize(&work_root, delete_old_install).map_err(map_err)?;
        reload(&work_root)
    })
    .await
}

/// The run in the current work folder, if any: drives the Resume page.
#[tauri::command]
pub fn autopilot_get_run(state: State<AppState>) -> Result<Option<AutopilotRun>, String> {
    autopilot::load_run(&state.work_root()).map_err(map_err)
}

/// Saves the run's folders and version as the app settings, so the next
/// launch finds the run and Advanced mode works on the same install.
fn remember_inputs(state: &AppState, inputs: &AutopilotInputs) -> Result<(), String> {
    let mut s = state.settings.lock().unwrap().clone();
    s.work_root = inputs.work_root.display().to_string();
    s.xampp_root = Some(inputs.production_root.display().to_string());
    s.rollback_root = inputs.rollback_root.display().to_string();
    s.staged_version = inputs.staged_version.clone();
    s.stage_archive_path = inputs
        .archive_path
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    s.backup_databases = inputs.databases.clone();
    s.backup_exclude_databases = inputs.exclude_databases.clone();
    s.allow_partial_backup = inputs.allow_partial_backup;
    s.preserve_promote_acls = inputs.preserve_acls;
    settings_store::save(&s.work_root, &s)?;
    settings_store::save_last_work_root(&s.work_root);
    *state.settings.lock().unwrap() = s;
    Ok(())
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
    remember_inputs(&state, &inputs)?;
    let work_root = inputs.work_root.clone();
    let secrets = secrets(db_password);
    run_job(app, &state, move || {
        autopilot::start_prepare(inputs, &secrets).map_err(map_err)?;
        reload(&work_root)
    })
    .await
}

#[tauri::command]
pub async fn autopilot_resume(
    app: AppHandle,
    state: State<'_, AppState>,
    db_password: Option<String>,
) -> Result<AutopilotRun, String> {
    let work_root = state.work_root();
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
pub async fn autopilot_start_test_site(state: State<'_, AppState>) -> Result<String, String> {
    let work_root = state.work_root();
    tauri::async_runtime::spawn_blocking(move || autopilot::start_test_site(&work_root).map_err(map_err))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn autopilot_continue_after_tests(
    app: AppHandle,
    state: State<'_, AppState>,
    db_password: Option<String>,
) -> Result<AutopilotRun, String> {
    let work_root = state.work_root();
    let secrets = secrets(db_password);
    run_job(app, &state, move || {
        autopilot::continue_after_tests(&work_root, &secrets).map_err(map_err)?;
        reload(&work_root)
    })
    .await
}

/// The report Assembly preview writes: what the new install won't carry
/// over from the current one.
#[tauri::command]
pub fn autopilot_config_differences(state: State<AppState>) -> Result<Option<serde_json::Value>, String> {
    let path = state
        .work_root()
        .join("cutover-wizard")
        .join("config-differences.json");
    if !path.is_file() {
        return Ok(None);
    }
    let raw = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let diff: ConfigDifferences = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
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
        assert_eq!(secrets(Some("pw".into())).db_password.as_deref(), Some("pw"));
    }

    #[test]
    fn rollback_suggestion_keeps_a_free_configured_path() {
        let free = std::env::temp_dir().join("xampp-migrate-no-such-rollback-dir");
        assert_eq!(suggest_rollback_root(&free, Path::new(r"D:\xampp")), free);
    }

    #[test]
    fn rollback_suggestion_avoids_an_existing_path() {
        let taken = std::env::temp_dir();
        let prod = std::env::temp_dir().join("xampp-migrate-fake-prod");
        let suggested = suggest_rollback_root(&taken, &prod);
        assert!(!suggested.exists());
        assert!(suggested.display().to_string().contains("-before-upgrade-"));
    }
}
