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
        // Made through the file system, not `cmd /C mklink`: cmd would read
        // `&`, `^` or `%NAME%` in a folder name as its own syntax.
        let made = make_junction(&at, &target);
        if made.is_err() || internal_link(htdocs, &at).is_none_or(|l| l.target != link.target) {
            let detail = match made {
                Err(e) => e.to_string(),
                Ok(()) => "it points somewhere else".into(),
            };
            return Err(MigrateError::GateBlocked(format!(
                "couldn't make the link {} -> {} again: {detail}",
                at.display(),
                target.display(),
            )));
        }
    }
    Ok(())
}

/// The name a junction stores for `target`: `\??\` and the absolute DOS
/// path (`\??\D:\xampp\htdocs\app`). A `\\?\` prefix is swapped for
/// `\??\`; a network path is refused (a junction can't point at a share).
fn junction_substitute(target: &Path) -> std::io::Result<(String, String)> {
    let absolute = std::path::absolute(target)?;
    let text = absolute.to_string_lossy().into_owned();
    let print = text.strip_prefix(r"\\?\").unwrap_or(&text).to_string();
    let bytes = print.as_bytes();
    let drive_rooted =
        bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\';
    if !drive_rooted {
        return Err(std::io::Error::other(format!(
            "a junction needs a folder on a local drive, not {print}"
        )));
    }
    Ok((format!(r"\??\{print}"), print))
}

/// The `REPARSE_DATA_BUFFER` for a mount point (junction) to `target`.
fn junction_buffer(target: &Path) -> std::io::Result<Vec<u8>> {
    let (substitute, print) = junction_substitute(target)?;
    let sub: Vec<u16> = substitute.encode_utf16().collect();
    let prn: Vec<u16> = print.encode_utf16().collect();
    let sub_bytes = sub.len() * 2;
    let prn_bytes = prn.len() * 2;
    // Both names, each followed by a NUL.
    let path_bytes = sub_bytes + 2 + prn_bytes + 2;
    // Offsets and lengths (4 × u16) come before the names.
    let data_len = 8 + path_bytes;
    if data_len > u16::MAX as usize || 8 + data_len > 16 * 1024 {
        return Err(std::io::Error::other(
            "the folder path is too long for a junction",
        ));
    }
    const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
    let mut buf = Vec::with_capacity(8 + data_len);
    buf.extend_from_slice(&IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    buf.extend_from_slice(&(data_len as u16).to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes()); // substitute name offset
    buf.extend_from_slice(&(sub_bytes as u16).to_le_bytes());
    buf.extend_from_slice(&((sub_bytes + 2) as u16).to_le_bytes()); // print name offset
    buf.extend_from_slice(&(prn_bytes as u16).to_le_bytes());
    for unit in sub.iter().chain(&[0]).chain(&prn).chain(&[0]) {
        buf.extend_from_slice(&unit.to_le_bytes());
    }
    Ok(buf)
}

/// Makes a junction at `at` (which mustn't exist) pointing to `target`. A
/// junction needs no special rights, unlike a directory symlink.
#[cfg(windows)]
pub fn make_junction(at: &Path, target: &Path) -> std::io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;
    // From winioctl.h (Win32_System_Ioctl isn't otherwise needed).
    const FSCTL_SET_REPARSE_POINT: u32 = 0x0009_00A4;

    let buffer = junction_buffer(target)?;
    std::fs::create_dir(at)?;
    let result = (|| {
        let dir = std::fs::OpenOptions::new()
            .write(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(at)?;
        let mut returned = 0u32;
        // SAFETY: the handle is open for writing; the buffer is a complete
        // REPARSE_DATA_BUFFER and its length is passed; no output buffer.
        let ok = unsafe {
            DeviceIoControl(
                dir.as_raw_handle() as _,
                FSCTL_SET_REPARSE_POINT,
                buffer.as_ptr().cast(),
                buffer.len() as u32,
                std::ptr::null_mut(),
                0,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    })();
    if result.is_err() {
        // The empty folder made above, never anything else.
        let _ = std::fs::remove_dir(at);
    }
    result
}

#[cfg(not(windows))]
pub fn make_junction(_at: &Path, _target: &Path) -> std::io::Result<()> {
    Err(std::io::Error::other(
        "junctions are only available on Windows",
    ))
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
        junction(
            &htdocs.join("app").join("node_modules").join("loop"),
            &htdocs.join("app"),
        );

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
        assert!(htdocs
            .join(r"app\node_modules\@me\shared\index.js")
            .is_file());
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

    /// cmd syntax in a folder name (`&`, `^`, `%NAME%`) and no space to
    /// make anything quote it: the link is still made, at the right place.
    #[test]
    fn links_under_folders_with_cmd_characters_are_made_again() {
        let base = temp("cmdchars");
        let htdocs = base.join("htdocs");
        for odd in ["R&D", "100%PATH%", "a^b", "caf\u{e9}"] {
            let pkg = htdocs.join(odd).join(r"packages\shared");
            std::fs::create_dir_all(&pkg).unwrap();
            std::fs::write(pkg.join("index.js"), "x").unwrap();
            let links = vec![HtdocsLink {
                path: PathBuf::from(odd).join(r"node_modules\@me\shared"),
                target: PathBuf::from(odd).join(r"packages\shared"),
            }];
            recreate(&htdocs, &links).unwrap();
            let made = htdocs.join(odd).join(r"node_modules\@me\shared");
            assert!(made.join("index.js").is_file(), "{odd}");
            assert_eq!(
                internal_link(&htdocs, &made).unwrap().target,
                links[0].target,
                "{odd}"
            );
        }
        // Nothing stray was made beside them.
        let mut names: Vec<String> = std::fs::read_dir(&htdocs)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, vec!["100%PATH%", "R&D", "a^b", "caf\u{e9}"]);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_failed_junction_leaves_no_folder_behind() {
        let base = temp("unc");
        let at = base.join("link");
        assert!(make_junction(&at, Path::new(r"\\server\share\x")).is_err());
        assert!(!at.exists());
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
