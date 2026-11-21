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

/// XAMPP's own start pages under `htdocs`: vendor content that names the
/// version it shipped with ("Welcome to XAMPP for Windows 7.4.1").
pub const DASHBOARD_DIR: &str = "dashboard";

/// What Assembly preview decided about `htdocs\dashboard`, saved beside the
/// preview so Promote's resync and check follow the same decision even if
/// the setting changes in between.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DashboardDecision {
    /// The preview holds the new version's dashboard; the current one is
    /// not copied over it.
    pub from_new_install: bool,
    /// Files only the current dashboard has (relative to it), which the new
    /// install therefore won't have. They stay in the backup and in the
    /// rollback folder.
    #[serde(default)]
    pub only_in_current: Vec<PathBuf>,
}

pub fn dashboard_decision_path(work_root: &Path) -> PathBuf {
    work_root
        .join("cutover-wizard")
        .join("preview-dashboard.json")
}

/// The saved decision; a preview built before this existed (no file) kept
/// the current dashboard.
pub fn load_dashboard_decision(work_root: &Path) -> DashboardDecision {
    std::fs::read(dashboard_decision_path(work_root))
        .ok()
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .unwrap_or_default()
}

fn save_dashboard_decision(work_root: &Path, decision: &DashboardDecision) -> Result<()> {
    crate::safety_io::atomic_write(
        &dashboard_decision_path(work_root),
        &serde_json::to_vec_pretty(decision)?,
    )?;
    Ok(())
}

/// The new dashboard replaces the current one only when both exist: a
/// dashboard the operator deleted stays deleted, and a new install without
/// one keeps what production has.
pub fn replaces_dashboard(current_htdocs: &Path, preview_htdocs: &Path, keep_old: bool) -> bool {
    !keep_old
        && current_htdocs.join(DASHBOARD_DIR).is_dir()
        && preview_htdocs.join(DASHBOARD_DIR).is_dir()
}

/// Files under `current` that `new` doesn't have, compared by path without
/// regard to case.
fn only_in_current_dashboard(current: &Path, new: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = walkdir::WalkDir::new(current)
        .min_depth(1)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
        .filter_map(|e| e.path().strip_prefix(current).ok().map(Path::to_owned))
        .filter(|rel| !new.join(rel).is_file())
        .collect();
    out.sort();
    out
}

/// Both spellings of the dashboard folder a mirror into the preview has to
/// leave alone: the source's (not copied) and the preview's (not replaced).
///
/// Full paths, never the bare name: robocopy would then skip every folder
/// called `dashboard` at any depth, and sites have those. Written with
/// backslashes only, because robocopy matches the text of the path and a
/// root typed as `C:/xampp` would otherwise not match (the old dashboard
/// would be copied after all).
pub fn dashboard_exclusions(source_htdocs: &Path, preview_htdocs: &Path) -> Vec<PathBuf> {
    [source_htdocs, preview_htdocs]
        .iter()
        .map(|htdocs| {
            PathBuf::from(
                htdocs
                    .join(DASHBOARD_DIR)
                    .to_string_lossy()
                    .replace('/', "\\"),
            )
        })
        .collect()
}

pub struct HtdocsOverlay {
    pub log: Option<PathBuf>,
    pub dashboard: DashboardDecision,
}

pub fn apply_htdocs_overlay(
    work_root: &Path,
    production_root: &Path,
    preview_root: &Path,
) -> Result<HtdocsOverlay> {
    let keep_old = crate::file_inventory::keep_old_dashboard_requested();
    let profile = load_profile(work_root)?;
    if !profile.overlay_htdocs_from_latest_backup {
        // Nothing is copied now; Promote's resync brings production's htdocs
        // in, and follows this decision when it does.
        let current = production_root.join("htdocs");
        let to = preview_root.join("htdocs");
        let dashboard = if replaces_dashboard(&current, &to, keep_old) {
            DashboardDecision {
                from_new_install: true,
                only_in_current: only_in_current_dashboard(
                    &current.join(DASHBOARD_DIR),
                    &to.join(DASHBOARD_DIR),
                ),
            }
        } else {
            DashboardDecision::default()
        };
        save_dashboard_decision(work_root, &dashboard)?;
        return Ok(HtdocsOverlay {
            log: None,
            dashboard,
        });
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
    // Decided before the copy, while the preview's dashboard is still the
    // new version's own.
    let dashboard = if replaces_dashboard(&from, &to, keep_old) {
        DashboardDecision {
            from_new_install: true,
            only_in_current: only_in_current_dashboard(
                &from.join(DASHBOARD_DIR),
                &to.join(DASHBOARD_DIR),
            ),
        }
    } else {
        DashboardDecision::default()
    };
    let exclude = if dashboard.from_new_install {
        crate::jobs::report_progress(
            "Keeping the new version's XAMPP dashboard (htdocs\\dashboard) instead of the current one",
        );
        dashboard_exclusions(&from, &to)
    } else {
        Vec::new()
    };
    let copy = crate::jobs::robocopy_mirror_excluding_scoped(
        &from,
        &to,
        &log,
        &exclude,
        false,
        Some(work_root),
    )?;
    crate::jobs::require_robocopy_integrity(&copy, "htdocs overlay from backup")?;
    save_dashboard_decision(work_root, &dashboard)?;
    Ok(HtdocsOverlay {
        log: Some(log),
        dashboard,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, body: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }

    /// A work folder whose latest backup holds `htdocs` with an old
    /// dashboard and a site, and a preview that came from the new version.
    fn fixture(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!(
            "xampp-dashboard-{tag}-{:016x}",
            rand::random::<u64>()
        ));
        let work = base.join("work");
        let backup = work.join("backups").join("b1");
        let old = backup.join("files").join("htdocs");
        write(&old.join("dashboard/index.html"), "Welcome to XAMPP 7.4.1");
        write(&old.join("dashboard/mine/notes.txt"), "my own file");
        write(&old.join("shop/index.php"), "<?php // shop");
        write(&old.join("index.php"), "<?php // my redirect");
        std::fs::create_dir_all(backup.join("sql")).unwrap();
        std::fs::create_dir_all(work.join("cutover-wizard")).unwrap();
        std::fs::write(
            backup.join("backup-manifest.json"),
            crate::backup::EMPTY_MANIFEST_FOR_TESTS,
        )
        .unwrap();
        std::fs::write(
            work.join("latest-backup.json"),
            serde_json::to_vec(
                &serde_json::json!({ "path": backup, "created_at": chrono::Utc::now() }),
            )
            .unwrap(),
        )
        .unwrap();
        let preview = base.join("preview");
        write(
            &preview.join("htdocs/dashboard/index.html"),
            "Welcome to XAMPP 8.2.0",
        );
        write(&preview.join("htdocs/dashboard/new-page.html"), "new");
        write(&preview.join("htdocs/index.php"), "<?php // stock");
        (base, work, preview)
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    #[test]
    fn the_new_dashboard_survives_the_htdocs_overlay_and_the_rest_is_the_operators() {
        let (base, work, preview) = fixture("replace");
        let overlay =
            apply_htdocs_overlay(&work, &base.join("unused-production"), &preview).unwrap();
        let htdocs = preview.join("htdocs");
        assert_eq!(
            read(&htdocs.join("dashboard/index.html")),
            "Welcome to XAMPP 8.2.0"
        );
        assert!(htdocs.join("dashboard/new-page.html").is_file());
        assert!(!htdocs.join("dashboard/mine/notes.txt").exists());
        // Everything else under htdocs is still the operator's.
        assert_eq!(read(&htdocs.join("index.php")), "<?php // my redirect");
        assert!(htdocs.join("shop/index.php").is_file());
        assert!(overlay.dashboard.from_new_install);
        assert_eq!(
            overlay.dashboard.only_in_current,
            [Path::new("mine").join("notes.txt")]
        );
        // Promote reads the same decision back.
        let saved = load_dashboard_decision(&work);
        assert!(saved.from_new_install);
        assert_eq!(saved.only_in_current, overlay.dashboard.only_in_current);

        // Promote's resync from the stopped production, as it calls it: the
        // rest of htdocs follows production (new files in, deleted files
        // out) and the new dashboard still stays.
        // Spelled with forward slashes, as a typed root can be.
        let production = work.join("backups/b1/files/htdocs");
        write(
            &production.join("shop/added.php"),
            "<?php // added since the backup",
        );
        std::fs::remove_file(production.join("index.php")).unwrap();
        let copy = crate::jobs::robocopy_mirror_excluding_scoped(
            &production,
            &htdocs,
            &base.join("resync.log"),
            &dashboard_exclusions(&production, &htdocs),
            false,
            None,
        )
        .unwrap();
        crate::jobs::require_robocopy_integrity(&copy, "test resync").unwrap();
        assert!(htdocs.join("shop/added.php").is_file());
        assert!(!htdocs.join("index.php").exists());
        assert_eq!(
            read(&htdocs.join("dashboard/index.html")),
            "Welcome to XAMPP 8.2.0"
        );
        assert!(htdocs.join("dashboard/new-page.html").is_file());
        assert!(!htdocs.join("dashboard/mine").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_dashboard_is_only_replaced_when_both_sides_have_one_and_it_wasnt_kept() {
        let (base, work, preview) = fixture("rules");
        let old = work.join("backups/b1/files/htdocs");
        let new = preview.join("htdocs");
        assert!(replaces_dashboard(&old, &new, false));
        assert!(
            !replaces_dashboard(&old, &new, true),
            "the setting keeps the current one"
        );
        // Deleted in production: it stays deleted (the mirror removes the new one).
        std::fs::remove_dir_all(old.join("dashboard")).unwrap();
        assert!(!replaces_dashboard(&old, &new, false));
        let overlay =
            apply_htdocs_overlay(&work, &base.join("unused-production"), &preview).unwrap();
        assert!(!overlay.dashboard.from_new_install);
        assert!(!new.join("dashboard").exists());
        assert!(!load_dashboard_decision(&work).from_new_install);
        // No decision file (a preview from an older version): the current one was kept.
        std::fs::remove_file(dashboard_decision_path(&work)).unwrap();
        assert!(!load_dashboard_decision(&work).from_new_install);
        let _ = std::fs::remove_dir_all(&base);
    }
}
