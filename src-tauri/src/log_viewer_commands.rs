use crate::{
    log_viewer_state::{Opened, SelectedRoots, ViewerError},
    state::AppState,
};
use tauri::{AppHandle, Manager};
use xampp_toolbox::log_viewer::snapshot::{Copied, Page, PollSummary, Query, Selection};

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
