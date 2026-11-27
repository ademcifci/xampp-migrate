//! Shared path identity, durable replacement, and operation ownership.
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

/// Only a missing file means absent state. Preserve all other read/parse errors.
pub fn read_optional_json<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{}: {e}", path.display()),
            )
        }),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io::Error::new(e.kind(), format!("{}: {e}", path.display()))),
    }
}

/// Resolve the existing ancestor as well as destinations not created yet.
pub fn normalized(path: &Path) -> io::Result<PathBuf> {
    if path.as_os_str().is_empty() {
        return Err(io::Error::other("empty filesystem path"));
    }
    let absolute = std::path::absolute(path)?;
    let mut lexical = PathBuf::new();
    for part in absolute.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                lexical.pop();
            }
            other => lexical.push(other.as_os_str()),
        }
    }
    let mut ancestor = lexical.as_path();
    let mut suffix = Vec::new();
    loop {
        match std::fs::canonicalize(ancestor) {
            Ok(mut base) => {
                for part in suffix.iter().rev() {
                    base.push(part);
                }
                #[cfg(windows)]
                {
                    return Ok(PathBuf::from(base.to_string_lossy().to_lowercase()));
                }
                #[cfg(not(windows))]
                {
                    return Ok(base);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                suffix.push(ancestor.file_name().ok_or(e)?.to_owned());
                ancestor = ancestor
                    .parent()
                    .ok_or_else(|| io::Error::other("path has no existing ancestor"))?;
            }
            Err(e) => return Err(e),
        }
    }
}

/// True when `child` is a strict subdirectory of `parent` (normalized paths).
pub fn path_is_strictly_nested(child: &Path, parent: &Path) -> io::Result<bool> {
    let child = normalized(child)?;
    let parent = normalized(parent)?;
    Ok(child.starts_with(&parent) && child != parent)
}

/// True when either path is a prefix of the other (including equal paths).
pub fn paths_overlap_by_prefix(a: &Path, b: &Path) -> io::Result<bool> {
    let a = normalized(a)?;
    let b = normalized(b)?;
    Ok(a.starts_with(&b) || b.starts_with(&a))
}

/// Same directory on disk (junction/reparse), when both exist as directories.
pub fn paths_same_physical_location(a: &Path, b: &Path) -> io::Result<bool> {
    if !a.is_dir() || !b.is_dir() {
        return Ok(false);
    }
    if let (Ok(id_a), Ok(id_b)) = (directory_id(a), directory_id(b)) {
        if id_a == id_b {
            return Ok(true);
        }
    }
    #[cfg(windows)]
    if let (Ok(fa), Ok(fb)) = (final_path(a), final_path(b)) {
        if fa == fb {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Layout validation: prefix overlap or same physical folder (Windows junctions).
pub fn paths_must_not_overlap(a: &Path, b: &Path) -> io::Result<()> {
    if paths_overlap_by_prefix(a, b)? {
        return Err(io::Error::other(
            "folders must not overlap (one cannot be inside the other)",
        ));
    }
    if paths_same_physical_location(a, b)? {
        return Err(io::Error::other(
            "folders must not overlap (junction or reparse point)",
        ));
    }
    Ok(())
}

pub fn separate(production: &Path, work: &Path) -> io::Result<()> {
    paths_must_not_overlap(production, work).map_err(|e| {
        io::Error::other(format!(
            "the work folder and production folder must not overlap: {}",
            e
        ))
    })
}

/// MariaDB 10.4 on Windows reports `@@datadir` in the ANSI code page and its
/// programs take arguments in it, so the checks that a server is this
/// install's can't be made for a path outside ASCII (STO S12; launch gate:
/// ASCII until non-ASCII paths are qualified). Refuses before anything runs.
pub fn require_supported_paths(install_root: &Path, work_root: &Path) -> crate::error::Result<()> {
    use crate::error::MigrateError::GateBlocked;
    let install = install_root.to_string_lossy();
    if !install.is_ascii() {
        return Err(GateBlocked(format!(
            "XAMPP Toolbox supports only XAMPP folders whose path is plain ASCII for now, and {install} isn't; nothing was changed. \
             Move XAMPP to a path without accented or non-Latin characters"
        )));
    }
    let data = crate::phpmyadmin_update::schema::expected_data_dir(install_root);
    if !data.is_ascii() {
        return Err(GateBlocked(format!(
            "XAMPP Toolbox supports only MariaDB data folders whose path is plain ASCII for now, and my.ini's datadir {data} isn't; nothing was changed. \
             Move the data folder to a path without accented or non-Latin characters"
        )));
    }
    require_ascii_work_root(work_root)
}

/// The work-folder half of [`require_supported_paths`], for operations that
/// have no install root (the recovery copy runs its own server under work).
pub fn require_ascii_work_root(work_root: &Path) -> crate::error::Result<()> {
    let work = work_root.to_string_lossy();
    if !work.is_ascii() {
        return Err(crate::error::MigrateError::GateBlocked(format!(
            "XAMPP Toolbox supports only work folders whose path is plain ASCII for now, and {work} isn't; nothing was changed. \
             Choose a work folder without accented or non-Latin characters"
        )));
    }
    Ok(())
}

/// Resolved target path for an existing directory (Windows: `GetFinalPathNameByHandle`).
#[cfg(windows)]
pub fn final_path(path: &Path) -> io::Result<PathBuf> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        GetFinalPathNameByHandleW, FILE_FLAG_BACKUP_SEMANTICS, VOLUME_NAME_DOS,
    };
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let handle = file.as_raw_handle();
    let mut size = 256u32;
    loop {
        let mut buf = vec![0u16; size as usize];
        let len =
            unsafe { GetFinalPathNameByHandleW(handle, buf.as_mut_ptr(), size, VOLUME_NAME_DOS) };
        if len == 0 {
            return Err(io::Error::last_os_error());
        }
        if len < size {
            let s = String::from_utf16_lossy(&buf[..len as usize]);
            // The longer UNC prefix first; it would otherwise match `\\?\`.
            let stripped = match s.strip_prefix(r"\\?\UNC\") {
                Some(share) => format!(r"\\{share}"),
                None => s.strip_prefix(r"\\?\").unwrap_or(&s).to_string(),
            };
            return Ok(PathBuf::from(stripped.to_lowercase()));
        }
        size = len + 1;
    }
}

#[cfg(not(windows))]
pub fn final_path(path: &Path) -> io::Result<PathBuf> {
    normalized(path)
}

/// Stable filesystem identity survives a directory rename on its volume.
#[cfg(windows)]
pub fn directory_id(path: &Path) -> io::Result<String> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS,
    };
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: the open directory handle and initialized output remain valid.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(format!(
        "{}:{}:{}",
        info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow
    ))
}

#[cfg(not(windows))]
pub fn directory_id(path: &Path) -> io::Result<String> {
    use std::os::unix::fs::MetadataExt;
    let metadata = std::fs::metadata(path)?;
    Ok(format!("{}:{}", metadata.dev(), metadata.ino()))
}

/// Largest release-metadata body (feed, JSON list, hash file) we will read.
pub const MAX_METADATA_BYTES: u64 = 8 * 1024 * 1024;

/// Reads at most `limit` bytes of `reader` as text; errors when there is more.
pub fn read_text_limited(reader: impl io::Read, limit: u64) -> io::Result<String> {
    use io::Read;
    let mut bytes = Vec::new();
    reader.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("the response is larger than {limit} bytes"),
        ));
    }
    String::from_utf8(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    atomic_write_with(path, bytes, false)
}

/// [`atomic_write`] for a secret (a private key): readable only by SYSTEM,
/// Administrators and the current account, never with the folder's
/// inherited permissions (XAMPP's folder often lets every signed-in user
/// modify it). The temp file is restricted before the secret is written into
/// it, and the rename keeps its permissions.
pub fn atomic_write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    atomic_write_with(path, bytes, true)
}

/// Replaces `path`'s permissions with full control for SYSTEM,
/// Administrators and the current account only (inheritance removed).
#[cfg(windows)]
pub fn restrict_to_owner_and_admins(path: &Path) -> io::Result<()> {
    restrict_with_inheritance(path, "")
}

/// [`restrict_to_owner_and_admins`] for a folder: the same three entries,
/// inherited by everything created or copied into it afterwards (robocopy
/// `/COPY:DAT` included), and applied to anything already inside. Call it
/// on a new, empty folder, before secrets are copied in.
///
/// On a drive without permissions at all (FAT32, exFAT: a USB disk chosen as
/// the work folder) there is nothing to set, so it does nothing rather than
/// refuse; any account can read such a drive whatever this does.
#[cfg(windows)]
pub fn restrict_dir_to_owner_and_admins(path: &Path) -> io::Result<()> {
    if volume_keeps_acls(path) == Some(false) {
        return Ok(());
    }
    restrict_with_inheritance(path, "OICI")
}

/// Creates `path` (with its parents) and makes it private, as
/// [`restrict_dir_to_owner_and_admins`] does: for a work-folder copy of
/// production data, before anything is copied in. Without it the copy takes
/// the work folder's permissions, which at a drive root let every account
/// read it. `what` names the folder in the error.
pub fn create_private_dir(path: &Path, what: &str) -> io::Result<()> {
    std::fs::create_dir_all(path)?;
    restrict_dir_to_owner_and_admins(path).map_err(|e| {
        io::Error::other(format!(
            "couldn't make {what} ({}) private ({e}); nothing was copied into it",
            path.display()
        ))
    })
}

/// Whether the volume holding `path` stores file permissions; `None` if
/// that can't be read (the caller then tries, and reports a failure).
#[cfg(windows)]
fn volume_keeps_acls(path: &Path) -> Option<bool> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{GetVolumeInformationW, GetVolumePathNameW};
    // winnt.h; its windows-sys module (`System_SystemServices`) isn't enabled.
    const FILE_PERSISTENT_ACLS: u32 = 0x0000_0008;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut volume = vec![0u16; 1024];
    let mut flags = 0u32;
    // SAFETY: NUL-terminated input; the output buffer's length is passed,
    // and every other out-pointer is either null (not wanted) or `flags`.
    unsafe {
        if GetVolumePathNameW(wide.as_ptr(), volume.as_mut_ptr(), volume.len() as u32) == 0 {
            return None;
        }
        if GetVolumeInformationW(
            volume.as_ptr(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut flags,
            std::ptr::null_mut(),
            0,
        ) == 0
        {
            return None;
        }
    }
    Some(flags & FILE_PERSISTENT_ACLS != 0)
}

#[cfg(not(windows))]
pub fn restrict_dir_to_owner_and_admins(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
}

/// `ace_flags` is SDDL: empty for a file, `OICI` for a folder's children.
#[cfg(windows)]
fn restrict_with_inheritance(path: &Path, ace_flags: &str) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        SetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        GetSecurityDescriptorDacl, GetTokenInformation, TokenUser, ACL, DACL_SECURITY_INFORMATION,
        PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, TOKEN_QUERY, TOKEN_USER,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    // SAFETY: Win32 calls on our own token and on a NUL-terminated path; the
    // token handle and every LocalAlloc'd result are freed on all paths, and
    // the TOKEN_USER buffer is sized (and 8-byte aligned) as the API reports.
    let user_sid = unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut needed = 0u32;
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
        let mut buf = vec![0u64; (needed as usize).div_ceil(8).max(1)];
        let ok = GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr().cast(),
            (buf.len() * 8) as u32,
            &mut needed,
        );
        let error = io::Error::last_os_error();
        CloseHandle(token);
        if ok == 0 {
            return Err(error);
        }
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut text: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(user.User.Sid, &mut text) == 0 {
            return Err(io::Error::last_os_error());
        }
        let len = (0..).take_while(|i| *text.add(*i) != 0).count();
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
        LocalFree(text.cast());
        sid
    };
    let f = ace_flags;
    let sddl: Vec<u16> = format!("D:P(A;{f};FA;;;SY)(A;{f};FA;;;BA)(A;{f};FA;;;{user_sid})")
        .encode_utf16()
        .chain([0])
        .collect();
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: as above; `descriptor` is freed after the DACL inside it is used.
    unsafe {
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            std::ptr::null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let (mut present, mut defaulted) = (0, 0);
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let result =
            if GetSecurityDescriptorDacl(descriptor, &mut present, &mut dacl, &mut defaulted) == 0
                || present == 0
            {
                Err(io::Error::last_os_error())
            } else {
                match SetNamedSecurityInfoW(
                    wide.as_ptr(),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    dacl,
                    std::ptr::null(),
                ) {
                    0 => Ok(()),
                    code => Err(io::Error::from_raw_os_error(code as i32)),
                }
            };
        LocalFree(descriptor);
        result
    }
}

#[cfg(not(windows))]
pub fn restrict_to_owner_and_admins(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
}

fn atomic_write_with(path: &Path, bytes: &[u8], private: bool) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("output has no parent"))?;
    std::fs::create_dir_all(parent)?;
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("output has no file name"))?;
    let tmp = parent.join(format!(
        ".{}-{}-{:016x}.tmp",
        name.to_string_lossy(),
        std::process::id(),
        rand::random::<u64>()
    ));
    let result = (|| {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        if private {
            restrict_to_owner_and_admins(&tmp)?;
        }
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        replace_with_retry(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Antivirus or the search indexer can hold the target open for a moment,
/// and replacing it fails until they let go. A journal write giving up on
/// that would stop a switch half-way for nothing.
pub(crate) fn replace_with_retry(from: &Path, to: &Path) -> io::Result<()> {
    // About three seconds; tests that hold a file to make writes fail don't
    // wait that long each time.
    const ATTEMPTS: u32 = if cfg!(test) { 5 } else { 30 };
    let mut attempt = 1;
    loop {
        match std::fs::rename(from, to) {
            Err(e) if attempt < ATTEMPTS && is_transient_lock(&e, to) => {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            result => return result,
        }
    }
}

/// A sharing or lock violation, or access denied on a writable file that
/// another process has open. Not a folder or a read-only file in the way:
/// waiting doesn't change those.
fn is_transient_lock(e: &io::Error, target: &Path) -> bool {
    (cfg!(windows) && matches!(e.raw_os_error(), Some(32) | Some(33)))
        || (e.kind() == io::ErrorKind::PermissionDenied
            && std::fs::symlink_metadata(target)
                .is_ok_and(|m| m.is_file() && !m.permissions().readonly()))
}

thread_local! {
    static OWNED: RefCell<HashMap<String, std::rc::Weak<NativeLock>>> = RefCell::new(HashMap::new());
}

/// Nested library calls on this thread share ownership; independent threads
/// and processes must acquire the OS lock themselves. Never serialized.
#[derive(Debug)]
pub struct OperationGuard {
    key: String,
    _lock: std::rc::Rc<NativeLock>,
}

#[derive(Debug)]
struct NativeLock {
    #[cfg(windows)]
    handle: windows_sys::Win32::Foundation::HANDLE,
    #[cfg(not(windows))]
    file: Option<std::fs::File>,
}

/// A lock created by an elevated process can't be opened by a standard one
/// (error 5). That means an administrator copy of the app or CLI is working on
/// the folder, so name that instead of the raw "Access is denied".
fn lock_open_error(root: &Path, error: io::Error) -> io::Error {
    if error.raw_os_error() == Some(5) {
        return io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "{} is in use by XAMPP Toolbox running as administrator (another window or a command prompt), or another Windows account holds this lock; \
                 wait for it to finish, close it, or sign the other account out before retrying",
                root.display()
            ),
        );
    }
    error
}

pub fn operation_lock(root: &Path) -> io::Result<OperationGuard> {
    use sha2::{Digest, Sha256};
    let identity = normalized(root)?;
    let key = hex::encode(Sha256::digest(identity.to_string_lossy().as_bytes()));
    if let Some(lock) =
        OWNED.with(|owned| owned.borrow().get(&key).and_then(std::rc::Weak::upgrade))
    {
        return Ok(OperationGuard { key, _lock: lock });
    }
    #[cfg(windows)]
    let handle = {
        use windows_sys::Win32::{
            Foundation::{CloseHandle, WAIT_ABANDONED, WAIT_OBJECT_0},
            System::Threading::{CreateMutexW, WaitForSingleObject},
        };
        let name: Vec<u16> = format!("Global\\XamppMigrate-{key}")
            .encode_utf16()
            .chain(Some(0))
            .collect();
        // SAFETY: name is terminated and remains valid for the call. The
        // handle is owned here and closed either on failure or guard drop.
        let sid = current_user_sid()?;
        let sddl: Vec<u16> = format!("O:{sid}D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;{sid})")
            .encode_utf16()
            .chain([0])
            .collect();
        use windows_sys::Win32::Foundation::{GetLastError, LocalFree, ERROR_ALREADY_EXISTS};
        use windows_sys::Win32::Security::Authorization::{
            ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
        };
        use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                std::ptr::null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let handle = unsafe { CreateMutexW(&attributes, 0, name.as_ptr()) };
        let error = unsafe { GetLastError() };
        unsafe {
            LocalFree(descriptor);
        }
        if handle.is_null() {
            return Err(lock_open_error(
                root,
                io::Error::from_raw_os_error(error as i32),
            ));
        }
        if error == ERROR_ALREADY_EXISTS {
            if let Err(error) = check_mutex_owner(handle, &sid) {
                unsafe {
                    CloseHandle(handle);
                }
                return Err(error);
            }
        }
        let status = unsafe { WaitForSingleObject(handle, 0) };
        if status != WAIT_OBJECT_0 && status != WAIT_ABANDONED {
            unsafe {
                CloseHandle(handle);
            }
            return Err(io::Error::other(
                "another migration operation owns this folder",
            ));
        }
        handle
    };
    #[cfg(not(windows))]
    let file = {
        let path = std::env::temp_dir().join(format!("xampp-toolbox-{key}.lock"));
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        file.try_lock().map_err(io::Error::other)?;
        Some(file)
    };
    let lock = std::rc::Rc::new(NativeLock {
        #[cfg(windows)]
        handle,
        #[cfg(not(windows))]
        file,
    });
    OWNED.with(|owned| {
        owned
            .borrow_mut()
            .insert(key.clone(), std::rc::Rc::downgrade(&lock));
    });
    Ok(OperationGuard { key, _lock: lock })
}

#[cfg(windows)]
fn current_user_sid() -> io::Result<String> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE},
        Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER},
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut needed = 0;
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
        let mut buf = vec![0u64; (needed as usize).div_ceil(8).max(1)];
        let ok = GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr().cast(),
            (buf.len() * 8) as u32,
            &mut needed,
        );
        let error = io::Error::last_os_error();
        CloseHandle(token);
        if ok == 0 {
            return Err(error);
        }
        sid_text((*(buf.as_ptr() as *const TOKEN_USER)).User.Sid)
    }
}

#[cfg(windows)]
unsafe fn sid_text(sid: windows_sys::Win32::Security::PSID) -> io::Result<String> {
    use windows_sys::Win32::{
        Foundation::LocalFree, Security::Authorization::ConvertSidToStringSidW,
    };
    let mut text = std::ptr::null_mut();
    if ConvertSidToStringSidW(sid, &mut text) == 0 {
        return Err(io::Error::last_os_error());
    }
    let len = (0..).take_while(|i| *text.add(*i) != 0).count();
    let result = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
    LocalFree(text.cast());
    Ok(result)
}

#[cfg(windows)]
fn check_mutex_owner(
    handle: windows_sys::Win32::Foundation::HANDLE,
    current_sid: &str,
) -> io::Result<()> {
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::{
            Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT},
            OWNER_SECURITY_INFORMATION,
        },
    };
    unsafe {
        let mut owner = std::ptr::null_mut();
        let mut descriptor = std::ptr::null_mut();
        let code = GetSecurityInfo(
            handle,
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut descriptor,
        );
        if code != 0 {
            return Err(io::Error::from_raw_os_error(code as i32));
        }
        let sid = sid_text(owner);
        LocalFree(descriptor);
        let sid = sid?;
        if sid != current_sid && sid != "S-1-5-18" && sid != "S-1-5-32-544" {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "another Windows account holds this lock; sign that account out and retry recovery",
            ));
        }
    }
    Ok(())
}

impl Drop for OperationGuard {
    fn drop(&mut self) {
        if std::rc::Rc::strong_count(&self._lock) == 1 {
            OWNED.with(|owned| {
                owned.borrow_mut().remove(&self.key);
            });
        }
    }
}

impl Drop for NativeLock {
    fn drop(&mut self) {
        #[cfg(windows)]
        if !self.handle.is_null() {
            // SAFETY: Rc keeps this handle alive until the final guard on
            // the acquiring thread is dropped, even out of lexical order.
            unsafe {
                windows_sys::Win32::System::Threading::ReleaseMutex(self.handle);
                windows_sys::Win32::Foundation::CloseHandle(self.handle);
            }
        }
        #[cfg(not(windows))]
        if let Some(file) = &self.file {
            let _ = file.unlock();
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    /// The file's DACL as SDDL, e.g. `D:P(A;;FA;;;SY)...`.
    #[cfg(windows)]
    pub(crate) fn dacl_sddl(path: &Path) -> String {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW,
            SDDL_REVISION_1, SE_FILE_OBJECT,
        };
        use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: test-only Win32 reads; both LocalAlloc'd results are freed.
        unsafe {
            let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
            let (n, o) = (std::ptr::null_mut(), std::ptr::null_mut());
            assert_eq!(
                GetNamedSecurityInfoW(
                    wide.as_ptr(),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION,
                    n,
                    o,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut sd
                ),
                0
            );
            let mut text: *mut u16 = std::ptr::null_mut();
            assert_ne!(
                ConvertSecurityDescriptorToStringSecurityDescriptorW(
                    sd,
                    SDDL_REVISION_1,
                    DACL_SECURITY_INFORMATION,
                    &mut text,
                    std::ptr::null_mut()
                ),
                0
            );
            let len = (0..).take_while(|i| *text.add(*i) != 0).count();
            let sddl = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
            LocalFree(text.cast());
            LocalFree(sd);
            sddl
        }
    }

    /// Compare trustee identities, not SDDL's account-dependent spellings.
    /// Windows may serialize the built-in Administrator's SID as `LA`.
    #[cfg(windows)]
    fn private_file_trustees(sddl: &str) -> Vec<String> {
        use windows_sys::Win32::{
            Foundation::LocalFree,
            Security::{
                Authorization::{
                    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
                },
                GetAce, GetSecurityDescriptorDacl, ACCESS_ALLOWED_ACE, ACL, PSECURITY_DESCRIPTOR,
            },
            Storage::FileSystem::FILE_ALL_ACCESS,
        };
        let wide: Vec<u16> = sddl.encode_utf16().chain([0]).collect();
        // SAFETY: Windows allocates the descriptor. Each ACE and SID is read
        // while it remains allocated, then the descriptor is freed.
        unsafe {
            let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
            assert_ne!(
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    wide.as_ptr(),
                    SDDL_REVISION_1,
                    &mut descriptor,
                    std::ptr::null_mut(),
                ),
                0,
                "{sddl}"
            );
            let (mut present, mut defaulted) = (0, 0);
            let mut dacl: *mut ACL = std::ptr::null_mut();
            assert_ne!(
                GetSecurityDescriptorDacl(descriptor, &mut present, &mut dacl, &mut defaulted),
                0
            );
            assert!(present != 0 && !dacl.is_null(), "{sddl}");
            let mut trustees = Vec::new();
            for index in 0..u32::from((*dacl).AceCount) {
                let mut entry = std::ptr::null_mut();
                assert_ne!(GetAce(dacl, index, &mut entry), 0);
                let ace = entry.cast::<ACCESS_ALLOWED_ACE>();
                assert_eq!(
                    (*ace).Header.AceType,
                    0,
                    "must be ACCESS_ALLOWED_ACE_TYPE: {sddl}"
                );
                assert_eq!((*ace).Header.AceFlags, 0, "no inherited ACEs: {sddl}");
                assert_eq!((*ace).Mask, FILE_ALL_ACCESS, "{sddl}");
                trustees.push(sid_text(std::ptr::addr_of_mut!((*ace).SidStart).cast()).unwrap());
            }
            LocalFree(descriptor);
            trustees.sort();
            trustees
        }
    }

    #[cfg(windows)]
    #[test]
    fn private_file_acl_checks_accept_the_ci_administrator_alias() {
        let alias = private_file_trustees("D:PAI(A;;FA;;;SY)(A;;FA;;;BA)(A;;FA;;;LA)");
        let administrator = alias
            .iter()
            .find(|sid| sid.starts_with("S-1-5-21-") && sid.ends_with("-500"))
            .expect("LA resolves to the built-in Administrator account");
        let numeric = private_file_trustees(&format!(
            "D:P(A;;FA;;;S-1-5-18)(A;;FA;;;S-1-5-32-544)(A;;FA;;;{administrator})"
        ));
        assert_eq!(alias, numeric);
        assert_eq!(alias.len(), 3);
    }

    #[test]
    fn limited_text_reads_refuse_oversized_bodies() {
        assert_eq!(read_text_limited(&b"abc"[..], 3).unwrap(), "abc");
        assert!(read_text_limited(&b"abcd"[..], 3).is_err());
    }

    /// Gives the local Users group inheritable read access to `dir`, as a
    /// drive root's default permissions do, and checks it took.
    #[cfg(windows)]
    pub(crate) fn grant_users_read(dir: &Path) {
        let out = std::process::Command::new("icacls")
            .arg(dir)
            .args(["/grant", "*S-1-5-32-545:(OI)(CI)R"])
            .output()
            .unwrap();
        assert!(out.status.success(), "icacls: {out:?}");
        let probe = dir.join(format!("probe-{:016x}", rand::random::<u64>()));
        std::fs::write(&probe, b"x").unwrap();
        assert!(
            dacl_sddl(&probe).contains(";;;BU)"),
            "the setup must let Users read: {}",
            dacl_sddl(&probe)
        );
        std::fs::remove_file(probe).unwrap();
    }

    #[cfg(windows)]
    pub(crate) fn assert_private(path: &Path) {
        let sddl = dacl_sddl(path);
        for broad in [";;;AU)", ";;;BU)", ";;;WD)", ";;;IU)"] {
            assert!(
                !sddl.contains(broad),
                "{broad} in {sddl} ({})",
                path.display()
            );
        }
        assert!(sddl.contains(";;;SY)") && sddl.contains(";;;BA)"), "{sddl}");
    }

    /// Pass 16 L1: a private folder passes its permissions to what's created
    /// in it later, and to what was already inside (a resumed backup).
    #[cfg(windows)]
    #[test]
    fn a_private_folder_keeps_new_and_existing_contents_private() {
        let base =
            std::env::temp_dir().join(format!("xampp-private-dir-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&base).unwrap();
        grant_users_read(&base);
        let dir = base.join("backup");
        std::fs::create_dir_all(dir.join("sql")).unwrap();
        std::fs::write(dir.join("sql/early.sql"), b"before").unwrap();
        restrict_dir_to_owner_and_admins(&dir).unwrap();
        let sddl = dacl_sddl(&dir);
        assert!(
            sddl.starts_with("D:P"),
            "inheritance from the drive removed: {sddl}"
        );
        assert_eq!(sddl.matches("(A;OICI;FA;;;").count(), 3, "{sddl}");
        std::fs::create_dir_all(dir.join("files/deep")).unwrap();
        std::fs::write(dir.join("files/deep/later.key"), b"after").unwrap();
        for path in ["sql/early.sql", "files", "files/deep/later.key"] {
            assert_private(&dir.join(path));
        }
        std::fs::remove_dir_all(base).unwrap();
    }

    /// Pass 18 L1: the work folder's other copies of production data (storage
    /// repair, rehearsal, tablespace repair, the isolated test MariaDB) are
    /// made private when they're created, like backups.
    #[cfg(windows)]
    #[test]
    fn a_new_private_copy_folder_is_private_with_its_contents() {
        let base =
            std::env::temp_dir().join(format!("xampp-private-copy-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&base).unwrap();
        grant_users_read(&base);
        let dir = base.join("mariadb-rehearsal").join("mariadb-10.11.9");
        create_private_dir(&dir, "the rehearsal copy").unwrap();
        std::fs::create_dir_all(dir.join("data/mysql")).unwrap();
        std::fs::write(dir.join("data/mysql/user.MAD"), b"hashes").unwrap();
        for path in [dir.as_path(), &dir.join("data/mysql/user.MAD")] {
            assert_private(path);
        }
        // Calling it on an existing folder is fine (a resumed run).
        create_private_dir(&dir, "the rehearsal copy").unwrap();
        std::fs::remove_dir_all(base).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn the_volume_of_a_temp_folder_is_known_to_keep_permissions() {
        // The CI and build machines use NTFS for %TEMP%; FAT can't be made here.
        assert_eq!(volume_keeps_acls(&std::env::temp_dir()), Some(true));
    }

    /// Audit 2026-11-06: server.key took the install folder's inherited
    /// permissions (often "Authenticated Users: Modify").
    #[test]
    fn a_private_write_is_readable_only_by_system_admins_and_this_account() {
        let dir =
            std::env::temp_dir().join(format!("xampp-private-{:016x}", rand::random::<u64>()));
        let key = dir.join("server.key");
        atomic_write(&key, b"old").unwrap();
        assert!(
            !dacl_sddl(&key).starts_with("D:P"),
            "ordinary writes keep inherited permissions"
        );
        atomic_write_private(&key, b"secret").unwrap();
        assert_eq!(std::fs::read(&key).unwrap(), b"secret");
        let sddl = dacl_sddl(&key);
        assert!(sddl.starts_with("D:P"), "inheritance removed: {sddl}");
        assert_eq!(sddl.matches("(A;").count(), 3, "{sddl}");
        let mut expected = vec![
            "S-1-5-18".to_owned(),
            "S-1-5-32-544".to_owned(),
            current_user_sid().unwrap(),
        ];
        expected.sort();
        assert_eq!(private_file_trustees(&sddl), expected, "{sddl}");
        for broad in [";;;AU)", ";;;BU)", ";;;WD)", ";;;IU)"] {
            assert!(!sddl.contains(broad), "{broad} in {sddl}");
        }
        assert!(
            std::fs::read_dir(&dir).unwrap().count() == 1,
            "no temp file left behind"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[cfg(windows)]
    fn operation_mutex_has_an_explicit_owner_and_rejects_foreign_owners() {
        let root = std::env::temp_dir().join(format!("xt-mutex-{:016x}", rand::random::<u64>()));
        let guard = operation_lock(&root).unwrap();
        check_mutex_owner(guard._lock.handle, &current_user_sid().unwrap()).unwrap();
        let error = check_mutex_owner(guard._lock.handle, "S-1-0-0")
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("another Windows account holds this lock"),
            "{error}"
        );
    }

    #[test]
    fn a_lock_held_by_an_elevated_process_is_named_not_raw() {
        let named =
            lock_open_error(Path::new(r"D:\xampp"), io::Error::from_raw_os_error(5)).to_string();
        assert!(
            named.contains("running as administrator") && named.contains(r"D:\xampp"),
            "{named}"
        );
        let other = lock_open_error(Path::new(r"D:\xampp"), io::Error::from_raw_os_error(2));
        assert_eq!(other.raw_os_error(), Some(2));
    }

    use super::*;

    #[test]
    fn prefix_overlap_detects_nested_and_equal() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("xampp-toolbox-overlap-{nanos}"));
        let child = base.join("backups");
        std::fs::create_dir_all(&child).unwrap();
        assert!(paths_overlap_by_prefix(&base, &child).unwrap());
        assert!(paths_overlap_by_prefix(&child, &base).unwrap());
        assert!(paths_overlap_by_prefix(&base, &base).unwrap());
        let other = std::env::temp_dir().join(format!("xampp-toolbox-other-{nanos}"));
        std::fs::create_dir_all(&other).unwrap();
        assert!(!paths_overlap_by_prefix(&base, &other).unwrap());
        let _ = std::fs::remove_dir_all(&base);
        let _ = std::fs::remove_dir_all(&other);
    }

    #[test]
    fn strictly_nested_excludes_equal_paths() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let parent = std::env::temp_dir().join(format!("xampp-toolbox-nest-{nanos}"));
        let child = parent.join("htdocs");
        std::fs::create_dir_all(&child).unwrap();
        assert!(path_is_strictly_nested(&child, &parent).unwrap());
        assert!(!path_is_strictly_nested(&parent, &parent).unwrap());
        let _ = std::fs::remove_dir_all(&parent);
    }

    #[cfg(windows)]
    #[test]
    fn atomic_write_waits_for_a_briefly_locked_target() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = std::env::temp_dir().join(format!(
            "xampp-toolbox-locked-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("journal.json");
        std::fs::write(&path, "old").unwrap();
        // As a scanner opens it: no delete sharing, so it can't be replaced.
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&path)
            .unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            drop(held);
        });
        atomic_write(&path, b"new").unwrap();
        release.join().unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn junction_to_parent_is_same_physical_location() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("xampp-toolbox-junction-{nanos}"));
        let inner = base.join("production");
        std::fs::create_dir_all(&inner).unwrap();
        let link = base.join("work-link");
        crate::platform::command("cmd.exe")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&inner)
            .status()
            .expect("mklink /J");
        assert!(paths_same_physical_location(&link, &inner).unwrap());
        assert!(paths_must_not_overlap(&link, &inner).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn unsupported_paths_refuse_with_the_real_reason() {
        let base = std::env::temp_dir().join(format!("xt-ascii-{:016x}", rand::random::<u64>()));
        let work = base.join("work");
        let ascii = base.join("xampp");
        std::fs::create_dir_all(ascii.join("mysql").join("bin")).unwrap();
        require_supported_paths(&ascii, &work).unwrap();

        let accented = base.join("Développement").join("xampp");
        std::fs::create_dir_all(accented.join("mysql").join("bin")).unwrap();
        let error = require_supported_paths(&accented, &work)
            .unwrap_err()
            .to_string();
        assert!(error.contains("XAMPP folders") && error.contains("nothing was changed"));

        std::fs::write(
            ascii.join("mysql").join("bin").join("my.ini"),
            "[mysqld]\ndatadir=\"E:/Données/data\"\n",
        )
        .unwrap();
        let error = require_supported_paths(&ascii, &work)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("data folders") && error.contains("Données"),
            "{error}"
        );

        std::fs::remove_file(ascii.join("mysql").join("bin").join("my.ini")).unwrap();
        let error = require_supported_paths(&ascii, &base.join("Trabajo-é"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("work folders") && error.contains("Choose a work folder"));
        let _ = std::fs::remove_dir_all(&base);
    }
}
