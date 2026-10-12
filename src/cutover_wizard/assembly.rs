use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::backup::latest_backup_dir;
use crate::error::{MigrateError, Result};
use crate::jobs::robocopy_mirror;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssemblyProfile {
    /// After mirroring staged XAMPP into promotion-preview, overlay `htdocs` from the latest backup `files/` tree.
    #[serde(default)]
    pub overlay_htdocs_from_latest_backup: bool,
}

impl Default for AssemblyProfile {
    fn default() -> Self {
        Self {
            overlay_htdocs_from_latest_backup: false,
        }
    }
}

pub fn profile_path(work_root: &Path) -> PathBuf {
    work_root.join("cutover-wizard").join("assembly-profile.json")
}

pub fn load_profile(work_root: &Path) -> AssemblyProfile {
    let path = profile_path(work_root);
    if !path.is_file() {
        return AssemblyProfile::default();
    }
    let raw = std::fs::read_to_string(&path).unwrap_or_default();
    serde_json::from_str(&raw).unwrap_or_default()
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
    let profile = load_profile(work_root);
    if !profile.overlay_htdocs_from_latest_backup {
        return Ok(None);
    }
    let backup = latest_backup_dir(work_root).ok_or_else(|| {
        MigrateError::GateBlocked("no backup folder for htdocs overlay".into())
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
    robocopy_mirror(&from, &to, &log)?;
    Ok(Some(log))
}
