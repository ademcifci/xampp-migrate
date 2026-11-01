use std::sync::{Mutex, MutexGuard};

fn record_mutex_poison(label: &str) {
    xampp_toolbox::diagnostics::record(
        "mutex_poison_recovered",
        "desktop",
        label,
    );
}

/// Resets the guarded value after poison (volatile grants/jobs).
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
