use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::backup::{resolve_latest_backup_migrate, LatestBackupPolicy};
use crate::error::{MigrateError, Result};
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssemblyProfile {
    /// After mirroring staged XAMPP into promotion-preview, overlay `htdocs` from the latest backup `files/` tree.
    #[serde(default)]
    pub overlay_htdocs_from_latest_backup: bool,
}

impl Default for AssemblyProfile {
    fn default() -> Self {
        Self {
            overlay_htdocs_from_latest_backup: true,
        }
    }
}

pub fn profile_path(work_root: &Path) -> PathBuf {
    work_root
        .join("cutover-wizard")
        .join("assembly-profile.json")
}

pub fn load_profile(work_root: &Path) -> Result<AssemblyProfile> {
    let path = profile_path(work_root);
    if !path.is_file() {
        return Ok(AssemblyProfile::default());
    }
    let raw = std::fs::read_to_string(&path).map_err(MigrateError::from)?;
    serde_json::from_str(&raw).map_err(|e| {
        MigrateError::GateBlocked(format!(
            "invalid assembly profile at {}: {e}",
            path.display()
        ))
    })
}

pub fn write_default_profile(work_root: &Path) -> Result<PathBuf> {
    let path = profile_path(work_root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let profile = AssemblyProfile {
        overlay_htdocs_from_latest_backup: true,
    };
    let json = serde_json::to_string_pretty(&profile)?;
    std::fs::write(&path, json)?;
    Ok(path)
}

pub fn apply_htdocs_overlay(work_root: &Path, preview_root: &Path) -> Result<Option<PathBuf>> {
    let profile = load_profile(work_root)?;
    if !profile.overlay_htdocs_from_latest_backup {
        return Ok(None);
    }
    let backup = resolve_latest_backup_migrate(work_root, LatestBackupPolicy::PointerOnly)?
        .ok_or_else(|| {
            MigrateError::GateBlocked(
                "no backup folder for htdocs overlay (run backup so latest-backup.json is written)"
                    .into(),
            )
        })?;
    let from = backup.join("files").join("htdocs");
    if !from.is_dir() {
        return Err(MigrateError::GateBlocked(format!(
            "backup has no files/htdocs at {}",
            from.display()
        )));
    }
    let to = preview_root.join("htdocs");
    std::fs::create_dir_all(&to)?;
    let log = work_root
        .join("cutover-wizard")
        .join("htdocs-overlay-robocopy.log");
    let copy = crate::jobs::robocopy_mirror_scoped(&from, &to, &log, Some(work_root))?;
    crate::jobs::require_robocopy_integrity(&copy, "htdocs overlay from backup")?;
    Ok(Some(log))
}
