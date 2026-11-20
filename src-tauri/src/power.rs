//! While an operation runs: keep Windows from sleeping, and ask it not to
//! shut down, restart or sign out. A switch or the full upgrade stopped
//! half-way leaves Apache or MariaDB down until the app is reopened and the
//! recovery screen is used. Closing the window is guarded separately
//! (`lib.rs`). A forced shutdown still ends the process; recovery covers that.

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

/// Shown on Windows' "apps are preventing shutdown" screen.
pub(crate) const SHUTDOWN_REASON: &str =
    "XAMPP Toolbox is still working. Shutting down now could leave \
Apache or MariaDB stopped or an update half-done.";

static JOB_RUNNING: AtomicBool = AtomicBool::new(false);
/// The main window's handle, once [`install`] has run.
static MAIN_WINDOW: AtomicIsize = AtomicIsize::new(0);

/// Held on the job's worker thread for as long as the job runs. The
/// execution state is per thread, and the worker pool reuses threads, so the
/// drop (which also runs on a panic) clears it again.
pub(crate) struct KeepAwake(());

impl KeepAwake {
    pub(crate) fn new() -> Self {
        #[cfg(windows)]
        {
            use windows_sys::Win32::System::Power::{
                SetThreadExecutionState, ES_CONTINUOUS, ES_SYSTEM_REQUIRED,
            };
            // SAFETY: plain flag call with no pointers.
            unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) };
        }
        KeepAwake(())
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            use windows_sys::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS};
            // SAFETY: plain flag call with no pointers.
            unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
        }
    }
}

/// Whether Windows' "may the session end?" query should get a no.
fn refuse_end_session(message: u32, job_running: bool) -> bool {
    #[cfg(windows)]
    {
        message == windows_sys::Win32::UI::WindowsAndMessaging::WM_QUERYENDSESSION && job_running
    }
    #[cfg(not(windows))]
    {
        let _ = (message, job_running);
        false
    }
}

/// Hooks the main window's messages. Call once, on the main thread (Tauri's
/// `setup`), which owns the window.
pub(crate) fn install(window: &tauri::WebviewWindow) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::Shell::SetWindowSubclass;
        let Ok(handle) = window.hwnd() else {
            xampp_toolbox::diagnostics::record(
                "shutdown_guard_unavailable",
                "window",
                "couldn't get the main window's handle",
            );
            return;
        };
        let hwnd = handle.0 as windows_sys::Win32::Foundation::HWND;
        MAIN_WINDOW.store(hwnd as isize, Ordering::SeqCst);
        // SAFETY: hwnd is the live main window, and this runs on its thread.
        if unsafe { SetWindowSubclass(hwnd, Some(subclass_proc), 1, 0) } == 0 {
            xampp_toolbox::diagnostics::record(
                "shutdown_guard_unavailable",
                "window",
                "couldn't hook the main window's messages",
            );
        }
    }
    #[cfg(not(windows))]
    let _ = window;
}

#[cfg(windows)]
unsafe extern "system" fn subclass_proc(
    hwnd: windows_sys::Win32::Foundation::HWND,
    message: u32,
    wparam: windows_sys::Win32::Foundation::WPARAM,
    lparam: windows_sys::Win32::Foundation::LPARAM,
    _id: usize,
    _data: usize,
) -> windows_sys::Win32::Foundation::LRESULT {
    if refuse_end_session(message, JOB_RUNNING.load(Ordering::SeqCst)) {
        xampp_toolbox::diagnostics::record(
            "shutdown_blocked",
            "window",
            "Windows asked to end the session while an operation was running",
        );
        return 0;
    }
    windows_sys::Win32::UI::Shell::DefSubclassProc(hwnd, message, wparam, lparam)
}

/// Marks a job as started or finished, and registers or removes the reason
/// Windows shows while it is held up. The reason calls must run on the
/// window's thread.
pub(crate) fn set_job_running(app: &tauri::AppHandle, running: bool) {
    JOB_RUNNING.store(running, Ordering::SeqCst);
    #[cfg(windows)]
    {
        let _ = app.run_on_main_thread(move || {
            use windows_sys::Win32::System::Shutdown::{
                ShutdownBlockReasonCreate, ShutdownBlockReasonDestroy,
            };
            let hwnd = MAIN_WINDOW.load(Ordering::SeqCst) as windows_sys::Win32::Foundation::HWND;
            if hwnd.is_null() {
                return;
            }
            // SAFETY: hwnd is the main window (this is its thread); the
            // reason buffer is NUL-terminated and outlives the call.
            unsafe {
                if running {
                    let reason: Vec<u16> = SHUTDOWN_REASON.encode_utf16().chain(Some(0)).collect();
                    ShutdownBlockReasonCreate(hwnd, reason.as_ptr());
                } else {
                    ShutdownBlockReasonDestroy(hwnd);
                }
            }
        });
    }
    #[cfg(not(windows))]
    let _ = app;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn only_the_end_session_query_is_refused_and_only_during_a_job() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            WM_CLOSE, WM_ENDSESSION, WM_QUERYENDSESSION,
        };
        assert!(refuse_end_session(WM_QUERYENDSESSION, true));
        assert!(!refuse_end_session(WM_QUERYENDSESSION, false));
        assert!(!refuse_end_session(WM_ENDSESSION, true));
        assert!(!refuse_end_session(WM_CLOSE, true));
    }

    #[test]
    fn keep_awake_can_be_taken_and_released_repeatedly() {
        for _ in 0..3 {
            let guard = KeepAwake::new();
            drop(guard);
        }
    }
}
