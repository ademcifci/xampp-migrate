//! IPC for the guided move from FileZilla 0.9 to 1.x. Thin on purpose: the work
//! is in `xampp_toolbox::filezilla_update`. Nothing here downloads, installs
//! or configures FileZilla 1.x; saving the settings copy only reads the
//! install and writes into the work folder.

use serde::Serialize;
use xampp_toolbox::filezilla_update::{self, guide::GuideStep, verify::CheckItem, FileZillaCheck};

use crate::commands::{explicit_xampp_root_setting, map_err};
use crate::state::AppState;
use tauri::State;

#[derive(Serialize)]
pub struct GuideView {
    /// False when there are no users, nothing running, no service and no
    /// Autostart: turning FileZilla off is enough then.
    pub in_use: bool,
    pub check: FileZillaCheck,
    pub steps: Vec<GuideStep>,
}

#[derive(Serialize)]
pub struct VerifyView {
    pub items: Vec<CheckItem>,
    pub migrated: bool,
    pub summary: String,
}

/// Read-only: FileZilla 0.9, any 1.x service, and what answers on the FTP port.
#[tauri::command]
pub async fn filezilla_check(state: State<'_, AppState>) -> Result<FileZillaCheck, String> {
    let root = explicit_xampp_root_setting(&state)?;
    let work_root = state.work_root();
    tauri::async_runtime::spawn_blocking(move || {
        filezilla_update::check(&root, &work_root).map_err(map_err)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The guide, written from a fresh check.
#[tauri::command]
pub async fn filezilla_guide(state: State<'_, AppState>) -> Result<GuideView, String> {
    let root = explicit_xampp_root_setting(&state)?;
    let work_root = state.work_root();
    tauri::async_runtime::spawn_blocking(move || {
        let check = filezilla_update::check(&root, &work_root).map_err(map_err)?;
        Ok(GuideView {
            in_use: check.in_use(),
            steps: filezilla_update::guide::guide(&check).steps,
            check,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Copies 0.9's settings into a private folder in the work folder; returns it.
#[tauri::command]
pub async fn filezilla_save_copy(state: State<'_, AppState>) -> Result<String, String> {
    let root = explicit_xampp_root_setting(&state)?;
    let work_root = state.work_root();
    tauri::async_runtime::spawn_blocking(move || {
        filezilla_update::save_settings_copy(&root, &work_root)
            .map(|p| p.display().to_string())
            .map_err(map_err)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The check after the move.
#[tauri::command]
pub async fn filezilla_verify(state: State<'_, AppState>) -> Result<VerifyView, String> {
    let root = explicit_xampp_root_setting(&state)?;
    let work_root = state.work_root();
    tauri::async_runtime::spawn_blocking(move || {
        let check = filezilla_update::check(&root, &work_root).map_err(map_err)?;
        let items = filezilla_update::verify::after_check(&check);
        Ok(VerifyView {
            migrated: filezilla_update::verify::is_migrated(&items),
            summary: filezilla_update::verify::overall_line(&check, &items),
            items,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}
