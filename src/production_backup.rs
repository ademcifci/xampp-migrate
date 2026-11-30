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
    #[serde(default)]
    sha256: Option<String>,
}

impl ProductionBackup {
    pub(crate) fn directory(&self) -> &Path {
        &self._snapshot_dir
    }

    pub(crate) fn load(directory: &Path, allowed: &[PathBuf]) -> Result<Self> {
        let manifest: SnapshotManifest =
            serde_json::from_slice(&std::fs::read(directory.join("manifest.json"))?)?;
        let mut entries = Vec::new();
        for file in manifest.files {
            let original = safety_io::normalized(&file.original)?;
            if !allowed
                .iter()
                .any(|p| safety_io::normalized(p).is_ok_and(|p| p == original))
                || Path::new(&file.snapshot).components().count() != 1
                || !matches!(
                    Path::new(&file.snapshot).components().next(),
                    Some(std::path::Component::Normal(_))
                )
            {
                return Err(MigrateError::GateBlocked(
                    "configuration recovery snapshot has an unsafe target".into(),
                ));
            }
            let bytes = if file.missing {
                None
            } else {
                let bytes = std::fs::read(directory.join(&file.snapshot))?;
                if file.sha256.as_deref() != Some(crate::hash::sha256_bytes(&bytes).as_str()) {
                    return Err(MigrateError::GateBlocked(
                        "configuration recovery snapshot failed verification".into(),
                    ));
                }
                Some(bytes)
            };
            entries.push(Entry {
                path: file.original,
                bytes,
            });
        }
        if entries.is_empty() {
            return Err(MigrateError::GateBlocked(
                "empty configuration recovery snapshot".into(),
            ));
        }
        Ok(Self {
            entries,
            _snapshot_dir: directory.to_owned(),
        })
    }

    pub(crate) fn restore_configuration(
        &self,
        hosts: &Path,
        root: &Path,
        work: &Path,
    ) -> Result<()> {
        let hosts_id = safety_io::normalized(hosts)?;
        let mut entries = Vec::new();
        let state_path = work.join(crate::local_sites::STATE_FILE);
        let legacy = self
            .entries
            .iter()
            .find(|e| e.path == state_path)
            .and_then(|e| e.bytes.as_ref())
            .and_then(|b| serde_json::from_slice::<crate::local_sites::SitesState>(b).ok())
            .map(|s| s.sites.into_iter().map(|s| s.domain).collect::<Vec<_>>())
            .unwrap_or_default();
        let mut hosts_before = None;
        for entry in &self.entries {
            if safety_io::normalized(&entry.path)? == hosts_id {
                // None: no hosts file was modified by this transaction.
                hosts_before = entry.bytes.as_deref();
                continue;
            }
            entries.push(Entry {
                path: entry.path.clone(),
                bytes: entry.bytes.clone(),
            });
        }
        // Apache's files and the state first, each attempted even if another
        // fails; then hosts, which a protection tool may have made read-only.
        let files = Self {
            entries,
            _snapshot_dir: self._snapshot_dir.clone(),
        }
        .restore();
        let hosts_result = match hosts_before {
            None => Ok(()),
            Some(before) => (|| {
                let (before, _) = crate::local_sites::hosts::decode_hosts_bytes(before)?;
                let (current, encoding) = crate::local_sites::hosts::read_hosts(hosts)?;
                let restored = crate::local_sites::hosts::restore_owned_domains(
                    &current, &before, root, &legacy,
                )?;
                // Unchanged: leave the file (and a read-only flag) alone.
                if restored != current {
                    crate::local_sites::hosts::write_hosts(hosts, &restored, encoding).map_err(
                        |e| {
                            MigrateError::GateBlocked(format!(
                                "couldn't restore {}: {e}",
                                hosts.display()
                            ))
                        },
                    )?;
                }
                Ok(())
            })(),
        };
        match (files, hosts_result) {
            (Ok(()), Ok(())) => Ok(()),
            (Err(e), Ok(())) | (Ok(()), Err(e)) => Err(e),
            (Err(a), Err(b)) => Err(MigrateError::GateBlocked(format!("{a}; {b}"))),
        }
    }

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
                // A copy of a private key is as secret as the key: never
                // with the work folder's inherited permissions.
                if crate::local_https::is_private_key(path) {
                    safety_io::atomic_write_private(&snap, b)
                } else {
                    safety_io::atomic_write(&snap, b)
                }
                .map_err(MigrateError::from)?;
            }
            manifest_files.push(SnapshotFile {
                original: path.to_path_buf(),
                snapshot: snapshot_name,
                missing: bytes.is_none(),
                sha256: bytes.as_ref().map(|b| crate::hash::sha256_bytes(b)),
            });
            entries.push(Entry {
                path: path.to_path_buf(),
                bytes,
            });
        }
        let manifest = SnapshotManifest {
            label: label.to_string(),
            files: manifest_files,
        };
        safety_io::atomic_write(
            &snapshot_dir.join("manifest.json"),
            &serde_json::to_vec_pretty(&manifest)
                .map_err(|e| MigrateError::Other(e.to_string()))?,
        )
        .map_err(MigrateError::from)?;
        Ok(Self {
            entries,
            _snapshot_dir: snapshot_dir,
        })
    }

    /// Restore byte changes only, leaving unchanged files that a process may lock alone.
    pub(crate) fn restore_changed_files(&self) -> Result<()> {
        let entries = self
            .entries
            .iter()
            .filter(|entry| match std::fs::read(&entry.path) {
                Ok(current) => entry.bytes.as_deref() != Some(current.as_slice()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => entry.bytes.is_some(),
                Err(_) => true,
            })
            .map(|entry| Entry {
                path: entry.path.clone(),
                bytes: entry.bytes.clone(),
            })
            .collect();
        Self {
            entries,
            _snapshot_dir: self._snapshot_dir.clone(),
        }
        .restore()
    }

    /// Puts every captured path back; removes files that were absent at take time.
    pub fn restore(&self) -> Result<()> {
        let mut errors = Vec::new();
        for entry in &self.entries {
            let path = &entry.path;
            let result = match &entry.bytes {
                Some(bytes) if crate::local_https::is_private_key(path) => {
                    safety_io::atomic_write_private(path, bytes)
                }
                Some(bytes) => safety_io::atomic_write(path, bytes),
                None => match std::fs::remove_file(path) {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                    result => result,
                },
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
        let work =
            std::env::temp_dir().join(format!("xampp-prod-backup-{:016x}", rand::random::<u64>()));
        let file = work.join("target.txt");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(&file, b"before").unwrap();
        let backup = ProductionBackup::take(&work, "test", &[&file]).unwrap();
        std::fs::write(&file, b"after").unwrap();
        backup.restore().unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"before");
        let _ = std::fs::remove_dir_all(&work);
    }

    /// Audit 2026-11-07 (HTTPS7-4): the snapshot of Local HTTPS's private
    /// key was written with the work folder's inherited permissions.
    #[cfg(windows)]
    #[test]
    fn a_private_key_snapshot_is_readable_only_by_admins_and_this_account() {
        let base = std::env::temp_dir().join(format!(
            "xampp-prod-backup-key-{:016x}",
            rand::random::<u64>()
        ));
        let certs = base
            .join("xampp/apache/conf")
            .join(crate::local_https::CERT_DIR);
        let key = certs.join("server.key");
        let crt = certs.join("server.crt");
        std::fs::create_dir_all(&certs).unwrap();
        std::fs::write(&key, b"fake key").unwrap();
        std::fs::write(&crt, b"fake certificate").unwrap();
        let backup = ProductionBackup::take(&base.join("work"), "test", &[&key, &crt]).unwrap();
        let sddl = |i: usize| {
            crate::safety_io::tests::dacl_sddl(&backup.directory().join(format!("file-{i:04}")))
        };
        let key_copy = sddl(0);
        assert!(
            key_copy.starts_with("D:P"),
            "inheritance removed: {key_copy}"
        );
        for broad in [";;;AU)", ";;;BU)", ";;;WD)", ";;;IU)"] {
            assert!(!key_copy.contains(broad), "{broad} in {key_copy}");
        }
        assert!(!sddl(1).starts_with("D:P"), "the certificate is public");
        std::fs::write(&key, b"changed").unwrap();
        backup.restore().unwrap();
        assert_eq!(std::fs::read(&key).unwrap(), b"fake key");
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn missing_file_restore_deletes() {
        let work = std::env::temp_dir().join(format!(
            "xampp-prod-backup-missing-{:016x}",
            rand::random::<u64>()
        ));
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
