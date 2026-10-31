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
    let wide: Vec<u16> = existing.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut available = 0u64;
    // SAFETY: `wide` is a NUL-terminated UTF-16 path that outlives the
    // call; the two unused outputs are documented as optional (null).
    let ok = unsafe {
        GetDiskFreeSpaceExW(wide.as_ptr(), &mut available, std::ptr::null_mut(), std::ptr::null_mut())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_drive_compares_drive_letters_case_insensitively() {
        assert!(same_drive(Path::new(r"D:\xampp"), Path::new(r"d:\xampp-original")));
        assert!(!same_drive(Path::new(r"D:\xampp"), Path::new(r"E:\xampp-original")));
    }

    #[test]
    fn same_drive_gives_the_benefit_of_the_doubt_without_a_prefix() {
        assert!(same_drive(Path::new("relative"), Path::new(r"E:\x")));
    }

    #[test]
    fn free_space_uses_the_nearest_existing_ancestor() {
        let missing = std::env::temp_dir().join("xampp-toolbox-no-such-dir").join("deeper");
        if cfg!(windows) {
            assert!(free_space(&missing).is_some_and(|b| b > 0));
        }
    }
}
