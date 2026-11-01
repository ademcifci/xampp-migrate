use std::sync::{Mutex, MutexGuard};

fn record_mutex_poison(label: &str) {
    xampp_toolbox::diagnostics::record(
        "mutex_poison_recovered",
        "desktop",
        label,
    );
}

/// Recover from a poisoned mutex so a prior panic does not brick the desktop shell.
pub(crate) fn lock_unpoison<'a, T>(mutex: &'a Mutex<T>) -> MutexGuard<'a, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poison) => {
            record_mutex_poison("shared state");
            poison.into_inner()
        }
    }
}

/// Like [`lock_unpoison`], but resets the guarded value after poison (volatile grants/jobs).
pub(crate) fn lock_cleared_on_poison<'a, T: Default>(mutex: &'a Mutex<T>) -> MutexGuard<'a, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poison) => {
            record_mutex_poison("volatile state");
            let mut guard = poison.into_inner();
            *guard = T::default();
            guard
        }
    }
}
