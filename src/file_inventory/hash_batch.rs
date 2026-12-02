use super::InventoryEntry;
use crate::jobs;
use std::{
    io,
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Mutex,
    },
};

// Keep traversal, limits and recovery on the caller; only a small batch is read
// concurrently. No worker outlives its batch, including cancellation or failure.
pub(super) const BATCH_FILES: usize = 64;
const READERS: usize = 4;

pub(super) fn fill_hashes(root: &Path, entries: &mut [InventoryEntry]) -> io::Result<()> {
    if entries.is_empty() {
        return Ok(());
    }
    let next = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let failure = Mutex::new(None);
    let control = jobs::worker_control();
    let pending = &*entries;
    let (results, panicked) = std::thread::scope(|scope| {
        let mut workers = Vec::new();
        for _ in 0..READERS.min(pending.len()) {
            let control = control.clone();
            let (next, stop, failure) = (&next, &stop, &failure);
            workers.push(scope.spawn(move || {
                jobs::with_job(control, || {
                    struct StopOnPanic<'a>(&'a AtomicBool, bool);
                    impl Drop for StopOnPanic<'_> {
                        fn drop(&mut self) {
                            if self.1 {
                                self.0.store(true, Ordering::Release);
                            }
                        }
                    }
                    let mut guard = StopOnPanic(stop, true);
                    let mut results = Vec::new();
                    while !stop.load(Ordering::Acquire) {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        if i >= pending.len() {
                            break;
                        }
                        match crate::hash::scan_sha256(&root.join(&pending[i].path), stop, false) {
                            Ok((hash, _)) => results.push((i, hash)),
                            Err(error) => {
                                // Publish the real error before siblings see the abort.
                                failure.lock().unwrap().get_or_insert(error);
                                stop.store(true, Ordering::Release);
                                break;
                            }
                        }
                    }
                    guard.1 = false;
                    results
                })
            }));
        }
        let mut results = Vec::new();
        let mut panicked = false;
        for worker in workers {
            match worker.join() {
                Ok(batch) => results.extend(batch),
                Err(_) => panicked = true,
            }
        }
        (results, panicked)
    });
    if panicked {
        return Err(io::Error::other("site file hash worker panicked"));
    }
    if let Some(error) = failure.into_inner().unwrap() {
        return Err(error);
    }
    jobs::check_cancelled().map_err(io::Error::other)?;
    if results.len() != entries.len() {
        return Err(io::Error::other("site file hash batch stopped early"));
    }
    for (i, hash) in results {
        entries[i].sha256 = hash;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_inventory::FileInventory;
    use std::path::PathBuf;

    #[test]
    fn parallel_htdocs_inventory_matches_serial_across_batches_and_buffer_boundaries() {
        let root =
            std::env::temp_dir().join(format!("hash-batches-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&root).unwrap();
        for i in 0..BATCH_FILES * 2 + 3 {
            let size = if i == BATCH_FILES {
                256 * 1024 + 1
            } else if i == BATCH_FILES + 1 {
                17 * 1024 * 1024 + 7
            } else {
                i
            };
            std::fs::write(root.join(format!("file-{i}")), vec![(i % 251) as u8; size]).unwrap();
        }
        let serial = FileInventory::capture_limited(&root, 12, 1000).unwrap();
        let parallel =
            FileInventory::capture_walk(&root, 12, 1000, false, Some((1, "test"))).unwrap();
        assert_eq!(
            serde_json::to_value(&serial).unwrap(),
            serde_json::to_value(&parallel).unwrap()
        );
        assert!(
            FileInventory::capture_walk(&root, 12, BATCH_FILES, false, Some((1, "test"))).is_err()
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn failure_keeps_every_digest_unpublished_and_workers_joined() {
        let root =
            std::env::temp_dir().join(format!("hash-batch-fail-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("present"), b"contents").unwrap();
        let mut entries: Vec<_> = ["missing", "present"]
            .into_iter()
            .map(|name| InventoryEntry {
                path: PathBuf::from(name),
                bytes: 8,
                sha256: String::new(),
            })
            .collect();
        let failed_job = jobs::JobControl::default();
        assert!(jobs::with_job(failed_job.clone(), || fill_hashes(&root, &mut entries)).is_err());
        assert!(!failed_job.cancel_flag().load(Ordering::Acquire));
        assert!(entries.iter().all(|entry| entry.sha256.is_empty()));
        let control = jobs::JobControl::default();
        control.cancel_flag().store(true, Ordering::Release);
        let mut entries = vec![InventoryEntry {
            path: "present".into(),
            bytes: 8,
            sha256: String::new(),
        }];
        assert!(jobs::with_job(control.clone(), || fill_hashes(&root, &mut entries)).is_err());
        assert!(
            jobs::with_job(control, || jobs::uncancellable(|| fill_hashes(
                &root,
                &mut entries
            )))
            .is_ok()
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn cancelling_a_batch_during_a_lock_retry_joins_workers_before_returning() {
        use std::os::windows::fs::OpenOptionsExt;
        let root =
            std::env::temp_dir().join(format!("hash-batch-lock-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("locked");
        std::fs::write(&path, b"contents").unwrap();
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        let control = jobs::JobControl::default();
        let cancel = control.cancel_flag();
        let trigger = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(150));
            cancel.store(true, Ordering::Release);
        });
        let mut entries = vec![InventoryEntry {
            path: "locked".into(),
            bytes: 8,
            sha256: String::new(),
        }];
        let result = jobs::with_job(control.clone(), || fill_hashes(&root, &mut entries));
        trigger.join().unwrap();
        assert!(result.unwrap_err().to_string().contains("cancel"));
        assert!(control.retry_totals().0 > 0);
        assert!(entries[0].sha256.is_empty());
        drop(held);
        std::fs::remove_dir_all(root).unwrap();
    }
}
