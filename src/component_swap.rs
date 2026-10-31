//! Shared mechanics only. Each component retains its own journal steps,
//! service handling, health checks and rollback policy.
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::error::{MigrateError, Result};
use crate::file_inventory::FileInventory;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Component {
    Php,
    PhpMyAdmin,
    MariaDb,
    StorageRepair,
}

impl Component {
    pub fn journal_file(self) -> &'static str {
        match self {
            Self::Php => "php-update-journal.json",
            Self::PhpMyAdmin => "phpmyadmin-update-journal.json",
            Self::MariaDb => "mariadb-update-journal.json",
            Self::StorageRepair => crate::phpmyadmin_update::storage_repair::JOURNAL,
        }
    }
}

/// Call while holding both operation locks. Invalid journals block rather
/// than disappear; another mode must not overwrite recovery evidence.
pub fn ensure_no_other_update(work: &Path, component: Component) -> Result<()> {
    for other in [Component::Php, Component::PhpMyAdmin, Component::MariaDb, Component::StorageRepair] {
        let path = work.join(other.journal_file());
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| {
            MigrateError::GateBlocked(format!(
                "{} is unreadable; recover that update first",
                other.journal_file()
            ))
        })?;
        let step = value.get("step").and_then(|v| v.as_str()).ok_or_else(|| {
            MigrateError::GateBlocked(format!("{} has no recovery step", other.journal_file()))
        })?;
        let closed = if other == Component::StorageRepair { step == "complete" } else { step == "rolled_back" };
        if other != component && !closed {
            return Err(MigrateError::GateBlocked(format!(
                "{} is still open; finalize or recover that component first",
                other.journal_file()
            )));
        }
    }
    Ok(())
}

pub fn previous_dirs(root: &Path, prefix: &str) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        if entry.path().is_dir()
            && entry
                .file_name()
                .to_string_lossy()
                .to_ascii_lowercase()
                .starts_with(&prefix.to_ascii_lowercase())
        {
            out.push(entry.path());
        }
    }
    out.sort();
    Ok(out)
}

pub fn confirm_typed_root(typed: &str, root: &Path) -> Result<()> {
    let typed = crate::cutover_wizard::normalize_typed_path(typed);
    if typed.is_empty()
        || typed != crate::cutover_wizard::normalize_typed_path(&root.to_string_lossy())
    {
        return Err(MigrateError::GateBlocked(format!(
            "the typed folder doesn't match the XAMPP folder ({})",
            root.display()
        )));
    }
    Ok(())
}

pub fn save_journal<T: serde::Serialize>(path: &Path, journal: &T) -> Result<()> {
    crate::safety_io::atomic_write(path, &serde_json::to_vec_pretty(journal)?)?;
    Ok(())
}

/// Folder renames can briefly fail while Apache holds a PHP file open.
/// No cancellation here: the caller may already have moved the old tree.
pub fn rename_with_retry(from: &Path, to: &Path, timeout: Duration) -> Result<()> {
    let start = Instant::now();
    loop {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e)
                if (matches!(
                    e.kind(),
                    std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::WouldBlock
                ) || (cfg!(windows) && matches!(e.raw_os_error(), Some(32) | Some(33))))
                    && start.elapsed() < timeout =>
            {
                std::thread::sleep(Duration::from_millis(100))
            }
            Err(e) => return Err(e.into()),
        }
    }
}

pub fn copy_verified(from: &Path, to: &Path, inventory: &FileInventory) -> Result<()> {
    crate::safety_io::separate(from, to)?;
    if inventory.schema_version != 1 || inventory.files.is_empty() {
        return Err(MigrateError::GateBlocked(
            "incoming components require a complete file-hash inventory".into(),
        ));
    }
    if to.exists() {
        return Err(MigrateError::GateBlocked(
            "incoming component folder already exists".into(),
        ));
    }
    inventory.verify(from)?;
    crate::php_update::prepare::copy_tree(from, to)?;
    inventory.verify(to)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_component_or_corrupt_journal_blocks_the_switch() {
        let root = std::env::temp_dir().join(format!(
            "xampp-component-gate-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let journal = root.join(Component::PhpMyAdmin.journal_file());
        std::fs::write(&journal, br#"{"step":"switched"}"#).unwrap();
        assert!(ensure_no_other_update(&root, Component::Php).is_err());
        std::fs::write(&journal, br#"{"step":"rolled_back"}"#).unwrap();
        assert!(ensure_no_other_update(&root, Component::Php).is_ok());
        std::fs::write(&journal, b"broken").unwrap();
        assert!(ensure_no_other_update(&root, Component::Php).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}
