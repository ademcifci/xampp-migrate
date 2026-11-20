//! Keeps Windows from sleeping while an operation runs. Shared by the
//! desktop app (each job's worker thread) and the CLI (each command that
//! changes something). Sleep only suspends the process, but a long switch or
//! full upgrade suspended half-way leaves Apache or MariaDB down until the
//! machine wakes; a laptop's default sleep timeout can fall inside one.

/// Held for as long as the work runs. The execution state is per thread, so
/// hold it on the thread doing the work; the drop (which also runs on a
/// panic) clears it again, so a reused worker thread doesn't keep it.
pub struct KeepAwake(());

impl KeepAwake {
    pub fn new() -> Self {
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

impl Default for KeepAwake {
    fn default() -> Self {
        Self::new()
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

/// Name of the mutex that exists while an operation runs, in this session's
/// namespace. The Inno Setup installer names it in `AppMutex`, so it refuses
/// to replace the app mid-switch. Keep the two in step.
pub const OPERATION_MUTEX: &str = "XAMPPToolbox.OperationRunning";

/// Keeps [`OPERATION_MUTEX`] in existence while held. Several holders (the
/// desktop app and the CLI) can hold it at once; it disappears when the last
/// one drops. Best effort: if it can't be created, nothing else changes.
pub struct OperationRunning {
    #[cfg(windows)]
    handle: windows_sys::Win32::Foundation::HANDLE,
}

impl OperationRunning {
    #[cfg(windows)]
    pub fn new() -> Self {
        use windows_sys::Win32::System::Threading::CreateMutexW;
        let name: Vec<u16> = OPERATION_MUTEX.encode_utf16().chain(Some(0)).collect();
        // SAFETY: the name is NUL-terminated and outlives the call; no
        // security attributes; not taking ownership.
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        OperationRunning { handle }
    }

    #[cfg(not(windows))]
    pub fn new() -> Self {
        OperationRunning {}
    }
}

impl Default for OperationRunning {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for OperationRunning {
    fn drop(&mut self) {
        #[cfg(windows)]
        if !self.handle.is_null() {
            // SAFETY: a handle this value opened and nothing else closes.
            unsafe { windows_sys::Win32::Foundation::CloseHandle(self.handle) };
        }
    }
}

/// Both guards an operation holds: no sleep, and installers wait.
pub struct OperationGuard {
    _awake: KeepAwake,
    _running: OperationRunning,
}

impl OperationGuard {
    pub fn new() -> Self {
        OperationGuard {
            _awake: KeepAwake::new(),
            _running: OperationRunning::new(),
        }
    }
}

impl Default for OperationGuard {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_installer_waits_on_the_same_mutex_name() {
        let iss = include_str!("../installer/xampp-toolbox.iss");
        assert!(
            iss.lines()
                .any(|l| l.trim() == format!("AppMutex={OPERATION_MUTEX}")),
            "installer/xampp-toolbox.iss must name AppMutex={OPERATION_MUTEX}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn the_operation_mutex_exists_while_an_operation_is_held() {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};
        let open = || {
            let name: Vec<u16> = OPERATION_MUTEX.encode_utf16().chain(Some(0)).collect();
            // SAFETY: NUL-terminated name; the handle is closed right away.
            let h = unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, 0, name.as_ptr()) };
            let found = !h.is_null();
            if found {
                unsafe { CloseHandle(h) };
            }
            found
        };
        let guard = OperationGuard::new();
        assert!(open(), "Inno's AppMutex check would find it");
        drop(guard);
    }

    #[test]
    fn keep_awake_can_be_taken_and_released_repeatedly() {
        for _ in 0..3 {
            let guard = KeepAwake::new();
            drop(guard);
        }
    }
}
