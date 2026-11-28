use crate::{
    log_viewer_state::{Opened, SelectedRoots, ViewerError},
    state::AppState,
};
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons};
use xampp_toolbox::log_viewer::snapshot::{
    Copied, ExportError, ExportFormat, Page, PollSummary, Query, Selection,
};

fn selected(state: &AppState) -> Result<SelectedRoots, ViewerError> {
    let settings = state.lock_settings();
    let install = settings
        .xampp_root
        .as_deref()
        .map(str::trim)
        .filter(|root| !root.is_empty())
        .ok_or(ViewerError::NoRoot)?;
    Ok(SelectedRoots {
        install: install.into(),
        work: settings.work_root.trim().into(),
    })
}

fn validate(state: &AppState, expected: &SelectedRoots) -> Result<(), ViewerError> {
    if state.lock_current_job().is_some() {
        return Err(ViewerError::Busy);
    }
    if selected(state)? != *expected {
        return Err(ViewerError::StaleRoots);
    }
    Ok(())
}

#[tauri::command]
pub async fn logs_open(app: AppHandle, selection: Selection) -> Result<Opened, ViewerError> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let roots = selected(&state)?;
        state
            .logs
            .open(roots.clone(), selection, || validate(&state, &roots))
    })
    .await
    .map_err(|_| ViewerError::StaleSession)?
}

#[tauri::command]
pub async fn logs_query(
    app: AppHandle,
    session: String,
    query: Query,
) -> Result<Page, ViewerError> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let roots = selected(&state)?;
        state
            .logs
            .query(&session, roots.clone(), query, || validate(&state, &roots))
    })
    .await
    .map_err(|_| ViewerError::StaleSession)?
}

#[tauri::command]
pub async fn logs_copy(
    app: AppHandle,
    session: String,
    query: Query,
) -> Result<Copied, ViewerError> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let roots = selected(&state)?;
        state
            .logs
            .copy_filtered(&session, roots.clone(), query, || validate(&state, &roots))
    })
    .await
    .map_err(|_| ViewerError::StaleSession)?
}

#[tauri::command]
pub async fn logs_export(
    app: AppHandle,
    session: String,
    query: Query,
    format: ExportFormat,
) -> Result<Option<usize>, ViewerError> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let roots = selected(&state)?;
        state.logs.query(&session, roots.clone(), query.clone(), || {
            validate(&state, &roots)
        })?;
        let (extension, description) = match format {
            ExportFormat::Text => ("txt", "UTF-8 text"),
            ExportFormat::Json => ("json", "JSON"),
        };
        let mut dialog = app.dialog().file()
            .set_title("Export filtered logs")
            .add_filter(description, &[extension])
            .set_file_name(format!("xampp-logs.{extension}"));
        if let Some(window) = app.get_webview_window("main") {
            dialog = dialog.set_parent(&window);
        }
        let Some(path) = dialog.blocking_save_file() else {
            return Ok(None);
        };
        let path = path.into_path()
            .map_err(|_| ViewerError::Export(ExportError::Destination))?;
        let target = state.logs.export_target(&session, roots.clone(), &query, &path, || {
            validate(&state, &roots)
        })?;
        if target.exists() {
            let mut confirm = app.dialog().message(format!("Replace this file with the filtered log result?\n\n{}\n\nLogs can contain private operational details.", xampp_toolbox::diagnostics::sanitize(&target.path().display().to_string())))
                .title("Replace export file?")
                .buttons(MessageDialogButtons::OkCancelCustom("Replace".into(), "Cancel".into()));
            if let Some(window) = app.get_webview_window("main") {
                confirm = confirm.parent(&window);
            }
            if !confirm.blocking_show() {
                return Ok(None);
            }
        }
        state.logs.export(&session, roots.clone(), &query, format, &target, || {
            validate(&state, &roots)
        }).map(Some)
    })
    .await
    .map_err(|_| ViewerError::StaleSession)?
}

#[tauri::command]
pub async fn logs_poll(app: AppHandle, session: String) -> Result<PollSummary, ViewerError> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let roots = selected(&state)?;
        state
            .logs
            .poll(&session, roots.clone(), || validate(&state, &roots))
    })
    .await
    .map_err(|_| ViewerError::StaleSession)?
}

#[tauri::command]
pub async fn logs_approve(
    app: AppHandle,
    session: String,
    approval: String,
) -> Result<PollSummary, ViewerError> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let roots = selected(&state)?;
        state.logs.approve(&session, roots.clone(), &approval, || {
            validate(&state, &roots)
        })
    })
    .await
    .map_err(|_| ViewerError::StaleSession)?
}

#[tauri::command]
pub async fn logs_close(app: AppHandle, session: String) -> Result<bool, ViewerError> {
    tauri::async_runtime::spawn_blocking(move || app.state::<AppState>().logs.close(&session))
        .await
        .map_err(|_| ViewerError::StaleSession)
}
