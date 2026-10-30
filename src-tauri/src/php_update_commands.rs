//! IPC for the PHP-only update. Thin on purpose: the work is in
//! `xampp_migrate::php_update`. See docs/PHP_ONLY_MODE_PLAN.md.

use tauri::State;
use xampp_migrate::php_update::inventory::{run_php_check, write_php_check_report, PhpCheckReport};

use crate::commands::map_err;
use crate::state::AppState;

/// The read-only check (plan §4.1 page 1). Runs php.exe and asks the local
/// website for its PHP version, so it runs off the UI thread. It changes
/// nothing except writing `reports/php-check.json` in the work folder.
#[tauri::command]
pub async fn php_check(state: State<'_, AppState>) -> Result<PhpCheckReport, String> {
    let root = state.xampp_root();
    let work_root = state.work_root();
    tauri::async_runtime::spawn_blocking(move || {
        let report = run_php_check(root.as_deref(), &work_root).map_err(map_err)?;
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
    let root = state.xampp_root();
    let work_root = state.work_root();
    tauri::async_runtime::spawn_blocking(move || {
        let root = root.or_else(|| xampp_migrate::discover::auto_detect_root().ok())?;
        let version = xampp_migrate::php_update::inventory::installed_php_version(&root)?;
        xampp_migrate::php_update::support::security_note(
            &version,
            &work_root,
            chrono::Local::now().date_naive(),
        )
    })
    .await
    .map_err(|e| e.to_string())
}
