//! Drive letters, free space, and folder sizes, for the automatic
//! upgrade's pre-flight checks.

use std::path::{Component, Path};

/// The drive (or UNC share) a path is on, lowercased; None for a relative
/// path with no prefix.
pub fn drive_of(path: &Path) -> Option<String> {
    match path.components().next() {
        Some(Component::Prefix(p)) => Some(p.as_os_str().to_string_lossy().to_lowercase()),
        _ => None,
    }
}

/// False only when both paths name a drive and the drives differ.
pub fn same_drive(a: &Path, b: &Path) -> bool {
    match (drive_of(a), drive_of(b)) {
        (Some(x), Some(y)) => x == y,
        _ => true,
    }
}

/// Bytes available to this user on the drive holding `path`. The path
/// itself needn't exist yet: the nearest existing ancestor is used.
#[cfg(windows)]
pub fn free_space(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let existing = path.ancestors().find(|p| p.exists())?;
    let wide: Vec<u16> = existing
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut available = 0u64;
    // SAFETY: `wide` is a NUL-terminated UTF-16 path that outlives the
    // call; the two unused outputs are documented as optional (null).
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(available)
}

#[cfg(not(windows))]
pub fn free_space(_path: &Path) -> Option<u64> {
    None
}

/// Total size of the files under `path` (0 if it doesn't exist).
pub fn dir_size(path: &Path) -> u64 {
    walkdir::WalkDir::new(path)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
        .filter_map(|e| e.metadata().ok())
        .map(|m| m.len())
        .sum()
}

/// Space gates must not treat an unreadable entry as zero bytes.
pub fn checked_dir_size(path: &Path) -> std::io::Result<u64> {
    let mut bytes = 0u64;
    for entry in walkdir::WalkDir::new(path) {
        crate::jobs::check_cancelled().map_err(std::io::Error::other)?;
        let entry = entry?;
        if entry.path_is_symlink() {
            return Err(std::io::Error::other(format!(
                "cannot size a linked tree safely: {}",
                entry.path().display()
            )));
        }
        if entry.file_type().is_file() {
            bytes = bytes
                .checked_add(entry.metadata()?.len())
                .ok_or_else(|| std::io::Error::other("folder size overflow"))?;
        }
    }
    Ok(bytes)
}

pub(crate) fn require_free_space(path: &Path, needed: u64, action: &str) -> crate::Result<()> {
    check_free_space(free_space(path), needed, action)
}

/// [`require_free_space`] with the free space already read (`None`: unknown).
pub(crate) fn check_free_space(free: Option<u64>, needed: u64, action: &str) -> crate::Result<()> {
    let free = free.ok_or_else(|| {
        crate::MigrateError::GateBlocked(format!(
            "couldn't read free disk space for {action}; nothing was stopped"
        ))
    })?;
    if free < needed {
        return Err(crate::MigrateError::GateBlocked(format!("not enough free disk space for {action} ({} MB needed, {} MB free); nothing was stopped", needed >> 20, free >> 20)));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_space_gates_refuse_unknown_and_insufficient_capacity() {
        let needed = 300 << 20;
        assert!(check_free_space(None, needed, "test copy")
            .unwrap_err()
            .to_string()
            .contains("nothing was stopped"));
        assert!(check_free_space(Some(needed - 1), needed, "test copy").is_err());
        check_free_space(Some(needed), needed, "test copy").unwrap();
    }

    #[test]
    fn a_missing_tree_cannot_silently_count_as_zero_bytes() {
        let base =
            std::env::temp_dir().join(format!("xampp-size-check-{:016x}", rand::random::<u64>()));
        assert!(checked_dir_size(&base).is_err());
        std::fs::create_dir_all(base.join("nested")).unwrap();
        std::fs::write(base.join("a"), b"123").unwrap();
        std::fs::write(base.join("nested/b"), b"4567").unwrap();
        assert_eq!(checked_dir_size(&base).unwrap(), 7);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn same_drive_compares_drive_letters_case_insensitively() {
        assert!(same_drive(
            Path::new(r"D:\xampp"),
            Path::new(r"d:\xampp-original")
        ));
        assert!(!same_drive(
            Path::new(r"D:\xampp"),
            Path::new(r"E:\xampp-original")
        ));
    }

    #[test]
    fn same_drive_gives_the_benefit_of_the_doubt_without_a_prefix() {
        assert!(same_drive(Path::new("relative"), Path::new(r"E:\x")));
    }

    #[test]
    fn free_space_uses_the_nearest_existing_ancestor() {
        let missing = std::env::temp_dir()
            .join("xampp-toolbox-no-such-dir")
            .join("deeper");
        if cfg!(windows) {
            assert!(free_space(&missing).is_some_and(|b| b > 0));
        }
    }
}
