//! Junctions and directory symlinks inside `htdocs` that point to another
//! folder in the same `htdocs`.
//!
//! npm, Yarn and pnpm workspaces make these on Windows
//! (`node_modules\@scope\pkg` → `packages\pkg`), as do git worktrees that
//! share a `node_modules`. They hold no content of their own: what they point
//! to is a real folder in `htdocs`, which every copy already includes. So
//! they're safe to leave out of a copy and make again afterwards, which is
//! what the backup (records them), the promote (makes them again in the new
//! install) and the restore guide (lists the commands) do.
//!
//! Every other link is still refused: one pointing outside `htdocs` (its
//! content wouldn't be copied), one to `htdocs` itself or a folder holding
//! the link (a loop), one whose target isn't a folder, and any link outside
//! `htdocs`.

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{MigrateError, Result};

/// A link inside `htdocs` to a folder inside the same `htdocs`. Both paths
/// are relative to `htdocs`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HtdocsLink {
    pub path: PathBuf,
    pub target: PathBuf,
}

/// The `htdocs` a copy source holds: the source itself when it's named
/// `htdocs`, else its `htdocs` subfolder when there is one.
pub fn htdocs_of(source: &Path) -> Option<PathBuf> {
    let named = source
        .file_name()
        .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("htdocs"));
    if named {
        Some(source.to_path_buf())
    } else {
        let htdocs = source.join("htdocs");
        htdocs.is_dir().then_some(htdocs)
    }
}

/// For a link at `link`: the link, with its target, when it sits under
/// `htdocs` and resolves to a real folder elsewhere under the same `htdocs`
/// (not `htdocs` itself, and not a folder that holds the link). `None` for
/// anything else, including a path that isn't a link.
pub fn internal_link(htdocs: &Path, link: &Path) -> Option<HtdocsLink> {
    let meta = std::fs::symlink_metadata(link).ok()?;
    if !meta.file_type().is_symlink() {
        return None;
    }
    // A folder link only: following it must give a folder.
    if !std::fs::metadata(link).ok()?.is_dir() {
        return None;
    }
    let htdocs = std::fs::canonicalize(htdocs).ok()?;
    // The link's own place, through its (real) parent: canonicalising the
    // link itself would follow it.
    let parent = std::fs::canonicalize(link.parent()?).ok()?;
    let link_abs = parent.join(link.file_name()?);
    let path = link_abs.strip_prefix(&htdocs).ok()?.to_path_buf();
    let target_abs = std::fs::canonicalize(link).ok()?;
    let target = target_abs.strip_prefix(&htdocs).ok()?.to_path_buf();
    if target.as_os_str().is_empty() || link_abs.starts_with(&target_abs) {
        return None;
    }
    // canonicalize resolved every link on the way, so the target is a real
    // folder; it must not itself be a link either.
    if std::fs::symlink_metadata(&target_abs)
        .ok()?
        .file_type()
        .is_symlink()
    {
        return None;
    }
    Some(HtdocsLink { path, target })
}

/// Every link under `htdocs` (not followed): those this module can carry,
/// and the others, which still have to be refused.
pub fn scan(htdocs: &Path) -> Result<(Vec<HtdocsLink>, Vec<PathBuf>)> {
    let mut internal = Vec::new();
    let mut other = Vec::new();
    if !htdocs.is_dir() {
        return Ok((internal, other));
    }
    for entry in walkdir::WalkDir::new(htdocs).min_depth(1) {
        crate::jobs::check_cancelled()?;
        let entry = entry.map_err(|e| MigrateError::Other(e.to_string()))?;
        if !entry.path_is_symlink() {
            continue;
        }
        match internal_link(htdocs, entry.path()) {
            Some(link) => internal.push(link),
            None => other.push(entry.path().to_path_buf()),
        }
    }
    Ok((internal, other))
}

fn plain_relative(p: &Path) -> bool {
    !p.as_os_str().is_empty() && p.components().all(|c| matches!(c, Component::Normal(_)))
}

/// Makes each link again under `htdocs` (as a junction, which needs no
/// special rights), pointing at the same folder relative to `htdocs`. A link
/// already there and pointing to the right folder is left alone; anything
/// else at the link's place is an error, as is a missing target.
pub fn recreate(htdocs: &Path, links: &[HtdocsLink]) -> Result<()> {
    for link in links {
        if !plain_relative(&link.path) || !plain_relative(&link.target) {
            return Err(MigrateError::GateBlocked(format!(
                "an htdocs link record isn't a plain relative path ({} -> {})",
                link.path.display(),
                link.target.display()
            )));
        }
        let at = htdocs.join(&link.path);
        let target = htdocs.join(&link.target);
        if !target.is_dir() {
            return Err(MigrateError::GateBlocked(format!(
                "can't make the link {} again: its folder {} isn't there",
                at.display(),
                target.display()
            )));
        }
        if std::fs::symlink_metadata(&at).is_ok() {
            if internal_link(htdocs, &at).is_some_and(|l| l.target == link.target) {
                continue;
            }
            return Err(MigrateError::GateBlocked(format!(
                "can't make the link {} again: something else is already there",
                at.display()
            )));
        }
        if let Some(parent) = at.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // Backslashes only: mklink reads a forward slash as a switch.
        let output = crate::platform::output_with_timeout(
            crate::platform::command("cmd.exe")
                .args(["/C", "mklink", "/J"])
                .arg(&at)
                .arg(&target),
            crate::platform::SHORT_TIMEOUT,
        )
        .map_err(|e| MigrateError::ToolMissing(e.to_string()))?;
        if !output.status.success()
            || internal_link(htdocs, &at).is_none_or(|l| l.target != link.target)
        {
            return Err(MigrateError::GateBlocked(format!(
                "couldn't make the link {} -> {} again: {}",
                at.display(),
                target.display(),
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
    }
    Ok(())
}

/// The `mklink` line that makes `link` again inside the XAMPP folder at
/// `xampp_root`, for the restore guide.
pub fn mklink_line(xampp_root: &Path, link: &HtdocsLink) -> String {
    let htdocs = xampp_root.join("htdocs");
    format!(
        "mklink /J \"{}\" \"{}\"",
        htdocs.join(&link.path).display(),
        htdocs.join(&link.target).display()
    )
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "xampp-toolbox-htdocs-links-{name}-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn junction(at: &Path, target: &Path) {
        let ok = std::process::Command::new("cmd.exe")
            .args(["/C", "mklink", "/J"])
            .arg(at)
            .arg(target)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "junction fixture {}", at.display());
    }

    #[test]
    fn a_workspace_junction_inside_htdocs_is_carried_and_others_are_not() {
        let base = temp("scan");
        let htdocs = base.join("htdocs");
        let pkg = htdocs.join("app").join("packages").join("shared");
        std::fs::create_dir_all(&pkg).unwrap();
        std::fs::write(pkg.join("index.js"), "x").unwrap();
        let scope = htdocs.join("app").join("node_modules").join("@me");
        std::fs::create_dir_all(&scope).unwrap();
        junction(&scope.join("shared"), &pkg);
        // Out of htdocs: still refused.
        let outside = base.join("elsewhere");
        std::fs::create_dir_all(&outside).unwrap();
        junction(&htdocs.join("app").join("ext"), &outside);
        // A loop back to a folder holding the link: refused.
        junction(&htdocs.join("app").join("node_modules").join("loop"), &htdocs.join("app"));

        let (internal, other) = scan(&htdocs).unwrap();
        assert_eq!(
            internal,
            vec![HtdocsLink {
                path: PathBuf::from(r"app\node_modules\@me\shared"),
                target: PathBuf::from(r"app\packages\shared"),
            }]
        );
        let mut other: Vec<String> = other
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        other.sort();
        assert_eq!(other, vec!["ext", "loop"]);
        assert_eq!(htdocs_of(&base), Some(htdocs.clone()));
        assert_eq!(htdocs_of(&htdocs), Some(htdocs.clone()));
        assert_eq!(htdocs_of(&outside), None);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn links_are_made_again_in_a_copy_and_a_second_run_changes_nothing() {
        let base = temp("recreate");
        let htdocs = base.join("htdocs");
        std::fs::create_dir_all(htdocs.join(r"app\packages\shared")).unwrap();
        std::fs::write(htdocs.join(r"app\packages\shared\index.js"), "x").unwrap();
        let links = vec![HtdocsLink {
            path: PathBuf::from(r"app\node_modules\@me\shared"),
            target: PathBuf::from(r"app\packages\shared"),
        }];
        recreate(&htdocs, &links).unwrap();
        assert!(htdocs.join(r"app\node_modules\@me\shared\index.js").is_file());
        recreate(&htdocs, &links).unwrap();
        // Something else in the way: refused, not replaced.
        let blocked = vec![HtdocsLink {
            path: PathBuf::from(r"app\packages"),
            target: PathBuf::from(r"app\packages\shared"),
        }];
        assert!(recreate(&htdocs, &blocked).is_err());
        // A record that climbs out of htdocs: refused.
        let escape = vec![HtdocsLink {
            path: PathBuf::from(r"..\x"),
            target: PathBuf::from(r"app\packages\shared"),
        }];
        assert!(recreate(&htdocs, &escape).is_err());
        // Deleting the folder removes the link, never what it points to.
        std::fs::remove_dir_all(htdocs.join(r"app\node_modules")).unwrap();
        assert!(htdocs.join(r"app\packages\shared\index.js").is_file());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn the_restore_line_names_the_link_and_its_folder() {
        let line = mklink_line(
            Path::new(r"C:\xampp"),
            &HtdocsLink {
                path: PathBuf::from(r"app\node_modules\@me\shared"),
                target: PathBuf::from(r"app\packages\shared"),
            },
        );
        assert_eq!(
            line,
            r#"mklink /J "C:\xampp\htdocs\app\node_modules\@me\shared" "C:\xampp\htdocs\app\packages\shared""#
        );
    }
}
