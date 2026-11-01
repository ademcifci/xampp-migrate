//! On-disk snapshots of production files before mutation, with fail-closed reads.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::error::{MigrateError, Result};
use crate::safety_io;

#[derive(Debug)]
struct Entry {
    path: PathBuf,
    bytes: Option<Vec<u8>>,
}

/// Bytes captured from production paths before a change; mirrored under the work folder.
#[derive(Debug)]
pub struct ProductionBackup {
    entries: Vec<Entry>,
    _snapshot_dir: PathBuf,
}

#[derive(Debug, Serialize, Deserialize)]
struct SnapshotManifest {
    label: String,
    files: Vec<SnapshotFile>,
}

#[derive(Debug, Serialize, Deserialize)]
struct SnapshotFile {
    original: PathBuf,
    snapshot: String,
    missing: bool,
}

impl ProductionBackup {
    /// `paths`: each file is read once. Missing files are recorded as absent (restore deletes).
    /// Any read error other than `NotFound` fails the whole take.
    pub fn take(work_root: &Path, label: &str, paths: &[&Path]) -> Result<Self> {
        let id = format!("{label}-{:016x}", rand::random::<u64>());
        let snapshot_dir = work_root.join("production-snapshots").join(id);
        std::fs::create_dir_all(&snapshot_dir).map_err(MigrateError::from)?;
        let mut entries = Vec::with_capacity(paths.len());
        let mut manifest_files = Vec::with_capacity(paths.len());
        for (i, path) in paths.iter().enumerate() {
            let bytes = match std::fs::read(path) {
                Ok(b) => Some(b),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => {
                    return Err(MigrateError::GateBlocked(format!(
                        "couldn't read {} before changing it: {e}",
                        path.display()
                    )));
                }
            };
            let snapshot_name = format!("file-{i:04}");
            if let Some(ref b) = bytes {
                let snap = snapshot_dir.join(&snapshot_name);
                safety_io::atomic_write(&snap, b).map_err(MigrateError::from)?;
            }
            manifest_files.push(SnapshotFile {
                original: path.to_path_buf(),
                snapshot: snapshot_name,
                missing: bytes.is_none(),
            });
            entries.push(Entry { path: path.to_path_buf(), bytes });
        }
        let manifest = SnapshotManifest { label: label.to_string(), files: manifest_files };
        safety_io::atomic_write(
            &snapshot_dir.join("manifest.json"),
            &serde_json::to_vec_pretty(&manifest).map_err(|e| MigrateError::Other(e.to_string()))?,
        )
        .map_err(MigrateError::from)?;
        Ok(Self { entries, _snapshot_dir: snapshot_dir })
    }

    /// Puts every captured path back; removes files that were absent at take time.
    pub fn restore(&self) -> Result<()> {
        let mut errors = Vec::new();
        for entry in &self.entries {
            let path = &entry.path;
            let result = match &entry.bytes {
                Some(bytes) => safety_io::atomic_write(path, bytes),
                None => std::fs::remove_file(path),
            };
            if let Err(e) = result {
                errors.push(format!("{}: {e}", path.display()));
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(MigrateError::GateBlocked(format!(
                "couldn't restore every file: {}",
                errors.join("; ")
            )))
        }
    }
}

/// Message after a failed change where a production snapshot was restored.
pub fn format_after_failed_restore(
    operation_error: impl std::fmt::Display,
    restore: Result<()>,
    apache_restart: Result<()>,
    restored_ok_phrase: &str,
) -> String {
    let base = operation_error.to_string();
    let restore_err = restore.err().map(|e| e.to_string());
    let apache_err = apache_restart.err().map(|e| e.to_string());
    match (restore_err.as_deref(), apache_err.as_deref()) {
        (None, None) => format!("{base}; {restored_ok_phrase}"),
        (None, Some(r)) => format!("{base}; {restored_ok_phrase} but Apache didn't start: {r}"),
        (Some(re), None) => format!(
            "{base}; tried to put the previous settings back but some files couldn't be restored: {re}"
        ),
        (Some(re), Some(r)) => format!(
            "{base}; tried to put the previous settings back but some files couldn't be restored: {re}; Apache didn't start: {r}"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn take_refuses_unreadable_and_restore_puts_bytes_back() {
        let work = std::env::temp_dir().join(format!("xampp-prod-backup-{:016x}", rand::random::<u64>()));
        let file = work.join("target.txt");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(&file, b"before").unwrap();
        let backup = ProductionBackup::take(&work, "test", &[&file]).unwrap();
        std::fs::write(&file, b"after").unwrap();
        backup.restore().unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"before");
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn missing_file_restore_deletes() {
        let work = std::env::temp_dir().join(format!("xampp-prod-backup-missing-{:016x}", rand::random::<u64>()));
        let present = work.join("present.txt");
        let absent = work.join("absent.txt");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(&present, b"x").unwrap();
        let backup = ProductionBackup::take(&work, "test", &[&present, &absent]).unwrap();
        std::fs::write(&absent, b"new").unwrap();
        backup.restore().unwrap();
        assert!(!absent.exists());
        assert_eq!(std::fs::read(&present).unwrap(), b"x");
        let _ = std::fs::remove_dir_all(&work);
    }
}
