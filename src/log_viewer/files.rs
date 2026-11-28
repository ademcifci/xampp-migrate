//! Validate discovered files without reading their contents. Approval is bound to
//! a canonical path and file identity; every subsequent open checks both again.
use std::fs::File;
use std::path::{Component, Path, PathBuf};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

thread_local! {
    static HANDLE_BUDGET: std::cell::RefCell<Option<HandleBudget>> = const { std::cell::RefCell::new(None) };
}

/// Share one budget across a viewer's serialized blocking requests. Retained
/// handles keep their permits even after a request returns or changes threads.
#[derive(Debug, Clone, Default)]
pub struct HandleBudget(Arc<AtomicUsize>);

impl HandleBudget {
    pub const LIMIT: usize = 32;

    pub(super) fn current_or_new() -> Self {
        HANDLE_BUDGET.with(|current| current.borrow().clone().unwrap_or_default())
    }

    pub fn run<T>(&self, request: impl FnOnce() -> T) -> T {
        struct Restore(Option<HandleBudget>);
        impl Drop for Restore {
            fn drop(&mut self) {
                HANDLE_BUDGET.with(|current| *current.borrow_mut() = self.0.take());
            }
        }
        // Nested helpers inherit the active request's budget.
        let previous = HANDLE_BUDGET.with(|current| {
            let mut current = current.borrow_mut();
            let previous = current.clone();
            if current.is_none() {
                *current = Some(self.clone());
            }
            previous
        });
        let _restore = Restore(previous);
        request()
    }

    pub fn live_handles(&self) -> usize {
        self.0.load(Ordering::Acquire)
    }
}

#[derive(Debug)]
struct HandlePermit(Option<HandleBudget>);

impl HandlePermit {
    fn acquire() -> Result<Self, FileError> {
        let budget = HANDLE_BUDGET.with(|current| current.borrow().clone());
        if let Some(budget) = &budget {
            let mut count = budget.live_handles();
            loop {
                if count >= HandleBudget::LIMIT {
                    return Err(FileError::HandleLimit);
                }
                match budget.0.compare_exchange_weak(
                    count,
                    count + 1,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) => break,
                    Err(current) => count = current,
                }
            }
        }
        Ok(Self(budget))
    }
}

impl Drop for HandlePermit {
    fn drop(&mut self) {
        if let Some(budget) = &self.0 {
            budget.0.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

/// The native file closes before its budget permit is released.
#[derive(Debug)]
pub struct ReadFile {
    file: File,
    _permit: HandlePermit,
}

impl ReadFile {
    pub fn metadata(&self) -> std::io::Result<std::fs::Metadata> {
        self.file.metadata()
    }
}

impl std::io::Read for ReadFile {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        std::io::Read::read(&mut self.file, buffer)
    }
}

impl std::io::Seek for ReadFile {
    fn seek(&mut self, position: std::io::SeekFrom) -> std::io::Result<u64> {
        std::io::Seek::seek(&mut self.file, position)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FileError {
    #[error("The log file is missing")]
    Missing,
    #[error("The log file cannot be read")]
    Unreadable,
    #[error("Only local regular files without redirected paths are supported")]
    UnsafePath,
    #[error("The discovered file changed; discover it again")]
    Changed,
    #[error("This external log file requires approval for this session")]
    ApprovalRequired,
    #[error("Log file identity checks require Windows")]
    Unsupported,
    #[error("The log viewer's open-file limit was reached")]
    HandleLimit,
}

fn io_error(error: std::io::Error) -> FileError {
    if error.kind() == std::io::ErrorKind::NotFound {
        FileError::Missing
    } else {
        FileError::Unreadable
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileIdentity {
    volume: u32,
    index: u64,
}

impl FileIdentity {
    pub(super) fn key(self) -> String {
        format!("{:08x}{:016x}", self.volume, self.index)
    }
}

/// A validated discovery result, never constructed from an IPC read request.
#[derive(Debug, Clone)]
pub struct Candidate {
    path: PathBuf,
    identity: FileIdentity,
}

impl Candidate {
    pub fn inspect(path: &Path) -> Result<Self, FileError> {
        let opened = open_checked(path, false)?;
        Ok(Self {
            path: opened.path,
            identity: opened.identity,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn identity(&self) -> FileIdentity {
        self.identity
    }
}

/// A destination chosen in a native Save dialog, bound to its observed identity.
#[derive(Debug)]
pub struct ExportTarget {
    path: PathBuf,
    parent: FileIdentity,
    stamp: Option<ExportStamp>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ExportStamp {
    identity: FileIdentity,
    length: u64,
    modified: std::time::SystemTime,
}

impl ExportTarget {
    pub fn inspect(path: &Path) -> Result<Self, FileError> {
        validate_path(path)?;
        let parent = checked_parent(path.parent().ok_or(FileError::UnsafePath)?)?;
        let path = parent
            .path
            .join(path.file_name().ok_or(FileError::UnsafePath)?);
        let stamp = export_stamp(&path)?;
        Ok(Self {
            path,
            parent: parent.identity,
            stamp,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn identity(&self) -> Option<FileIdentity> {
        self.stamp.map(|stamp| stamp.identity)
    }
    pub fn exists(&self) -> bool {
        self.stamp.is_some()
    }

    pub fn write_private(&self, bytes: &[u8]) -> Result<(), FileError> {
        #[cfg(windows)]
        {
            // Keep the parent and its ancestors fixed through temp creation and rename.
            let parent = checked(
                self.path.parent().ok_or(FileError::UnsafePath)?,
                true,
                false,
            )?;
            let stamp = export_stamp(&self.path)?;
            if parent.identity != self.parent || stamp != self.stamp {
                return Err(FileError::Changed);
            }
            let _output = HandlePermit::acquire()?;
            let staged = parent.path.join(format!(
                ".xampp-log-export-{:016x}.tmp",
                rand::random::<u64>()
            ));
            let result = (|| {
                crate::safety_io::atomic_write_private(&staged, bytes).map_err(io_error)?;
                if export_stamp(&self.path)? != self.stamp {
                    return Err(FileError::Changed);
                }
                // Without REPLACE_EXISTING, an arriving file cannot be overwritten
                // when the Save dialog selected a previously absent destination.
                use std::os::windows::ffi::OsStrExt;
                use windows_sys::Win32::Storage::FileSystem::{
                    MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
                };
                let from: Vec<u16> = staged.as_os_str().encode_wide().chain(Some(0)).collect();
                let to: Vec<u16> = self.path.as_os_str().encode_wide().chain(Some(0)).collect();
                let flags = MOVEFILE_WRITE_THROUGH
                    | if self.exists() {
                        MOVEFILE_REPLACE_EXISTING
                    } else {
                        0
                    };
                if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), flags) } == 0 {
                    return Err(FileError::Unreadable);
                }
                Ok(())
            })();
            if result.is_err() {
                let _ = std::fs::remove_file(&staged);
            }
            result
        }
        #[cfg(not(windows))]
        {
            let _ = bytes;
            Err(FileError::Unsupported)
        }
    }
}

#[cfg(windows)]
fn export_stamp(path: &Path) -> Result<Option<ExportStamp>, FileError> {
    match open_path(path, false, false) {
        Ok(opened) => {
            let metadata = opened.file.metadata().map_err(io_error)?;
            Ok(Some(ExportStamp {
                identity: opened.identity,
                length: metadata.len(),
                modified: metadata.modified().map_err(io_error)?,
            }))
        }
        Err(FileError::Missing) => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(not(windows))]
fn export_stamp(_path: &Path) -> Result<Option<ExportStamp>, FileError> {
    Err(FileError::Unsupported)
}

#[cfg(windows)]
fn checked_parent(path: &Path) -> Result<Opened, FileError> {
    checked(path, true, false)
}
#[cfg(not(windows))]
fn checked_parent(_path: &Path) -> Result<Opened, FileError> {
    Err(FileError::Unsupported)
}

/// Session roots are checked without following junctions or symbolic links.
#[derive(Debug)]
pub struct Roots {
    install: PathBuf,
    work: PathBuf,
}

impl Roots {
    pub fn new(install: &Path, work: &Path) -> Result<Self, FileError> {
        Ok(Self {
            install: checked_directory(install)?,
            work: checked_directory(work)?,
        })
    }

    pub fn install(&self) -> &Path {
        &self.install
    }

    pub fn work(&self) -> &Path {
        &self.work
    }

    /// External approvals must refer to an already discovered candidate. Keep
    /// these objects only in the viewer session, never in persisted settings.
    pub fn authorize(&self, candidate: &Candidate) -> Result<AuthorizedFile, FileError> {
        if candidate.path.starts_with(&self.install) || candidate.path.starts_with(&self.work) {
            Ok(AuthorizedFile(candidate.clone()))
        } else {
            Err(FileError::ApprovalRequired)
        }
    }
}

#[derive(Debug, Clone)]
pub struct AuthorizedFile(Candidate);

impl AuthorizedFile {
    /// Call only after the operator approves this exact discovered candidate.
    pub fn approve_external(candidate: &Candidate) -> Self {
        Self(candidate.clone())
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }

    pub fn identity(&self) -> FileIdentity {
        self.0.identity()
    }

    pub fn open(&self) -> Result<ReadFile, FileError> {
        let opened = open_checked(&self.0.path, true)?;
        if opened.identity != self.0.identity || opened.path != self.0.path {
            return Err(FileError::Changed);
        }
        Ok(opened.file)
    }
}

struct Opened {
    file: ReadFile,
    path: PathBuf,
    identity: FileIdentity,
    // Keep every ancestor fixed until path-based directory enumeration ends.
    ancestors: Vec<ReadFile>,
}

/// Enumerate names only while the directory and its ancestors cannot be moved.
/// The bound counts all entries, including names the caller will reject.
pub fn directory_entries(path: &Path, limit: usize) -> Result<(Vec<PathBuf>, bool), FileError> {
    #[cfg(windows)]
    {
        let opened = checked(path, true, false)?;
        let _enumeration_permit = HandlePermit::acquire()?;
        let mut entries = std::fs::read_dir(&opened.path).map_err(io_error)?;
        let mut result = Vec::new();
        for _ in 0..limit {
            match entries.next() {
                Some(entry) => result.push(entry.map_err(io_error)?.path()),
                None => return Ok((result, false)),
            }
        }
        let capped = entries.next().transpose().map_err(io_error)?.is_some();
        Ok((result, capped))
    }
    #[cfg(not(windows))]
    {
        let _ = (path, limit);
        Err(FileError::Unsupported)
    }
}

pub(super) fn validate_path(path: &Path) -> Result<(), FileError> {
    let text = path.to_str().ok_or(FileError::UnsafePath)?;
    if !path.is_absolute()
        || text.starts_with(['\\', '/'])
        || text.chars().any(char::is_control)
        || path.components().count() > 24
    {
        return Err(FileError::UnsafePath);
    }
    for part in path.components() {
        match part {
            Component::ParentDir => return Err(FileError::UnsafePath),
            Component::Normal(name) => {
                let name = name.to_str().ok_or(FileError::UnsafePath)?;
                let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
                if name.contains([':', '*', '?', '"', '<', '>', '|'])
                    || name.ends_with([' ', '.'])
                    || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                    || (stem.len() == 4
                        && (stem.starts_with("COM") || stem.starts_with("LPT"))
                        && stem.as_bytes()[3].is_ascii_digit())
                {
                    return Err(FileError::UnsafePath);
                }
            }
            #[cfg(windows)]
            Component::Prefix(prefix) if !matches!(prefix.kind(), std::path::Prefix::Disk(_)) => {
                return Err(FileError::UnsafePath);
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(windows)]
fn same_path(a: &Path, b: &Path) -> bool {
    a.components().count() == b.components().count()
        && a.components().zip(b.components()).all(|(a, b)| {
            a.as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
        })
}

#[cfg(windows)]
fn handle_path(file: &File) -> Result<PathBuf, FileError> {
    use std::os::windows::{ffi::OsStringExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{GetFinalPathNameByHandleW, VOLUME_NAME_DOS};
    // Bounded by Windows' maximum extended path length.
    let mut buffer = vec![0u16; 32768];
    let len = unsafe {
        GetFinalPathNameByHandleW(
            file.as_raw_handle(),
            buffer.as_mut_ptr(),
            buffer.len() as u32,
            VOLUME_NAME_DOS,
        )
    } as usize;
    if len == 0 || len >= buffer.len() {
        return Err(FileError::Unreadable);
    }
    let value = std::ffi::OsString::from_wide(&buffer[..len]);
    let text = value.to_str().ok_or(FileError::UnsafePath)?;
    let path = PathBuf::from(text.strip_prefix(r"\\?\").ok_or(FileError::UnsafePath)?);
    validate_path(&path)?;
    Ok(path)
}

#[cfg(windows)]
fn open_path(path: &Path, directory: bool, read: bool) -> Result<Opened, FileError> {
    use std::os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Foundation::GENERIC_READ;
    use windows_sys::Win32::Storage::FileSystem::*;
    validate_path(path)?;
    let root = path.ancestors().last().ok_or(FileError::UnsafePath)?;
    let wide: Vec<u16> = root.as_os_str().encode_wide().chain(Some(0)).collect();
    if !matches!(unsafe { GetDriveTypeW(wide.as_ptr()) }, 2 | 3) {
        return Err(FileError::UnsafePath);
    }
    let permit = HandlePermit::acquire()?;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .access_mode(if read {
            GENERIC_READ
        } else {
            FILE_READ_ATTRIBUTES
        })
        // Hold directory names fixed while checking descendants. Log files
        // retain delete sharing so a writer can rotate an open generation.
        .share_mode(
            FILE_SHARE_READ | FILE_SHARE_WRITE | if directory { 0 } else { FILE_SHARE_DELETE },
        )
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .map_err(io_error)?;
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(FileError::Unreadable);
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) != directory
        || unsafe { GetFileType(file.as_raw_handle()) } != FILE_TYPE_DISK
    {
        return Err(FileError::UnsafePath);
    }
    let final_path = handle_path(&file)?;
    if !same_path(path, &final_path) {
        return Err(FileError::Changed);
    }
    Ok(Opened {
        file: ReadFile {
            file,
            _permit: permit,
        },
        path: final_path,
        identity: FileIdentity {
            volume: info.dwVolumeSerialNumber,
            index: ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64,
        },
        ancestors: Vec::new(),
    })
}

#[cfg(windows)]
fn checked(path: &Path, directory: bool, read: bool) -> Result<Opened, FileError> {
    validate_path(path)?;
    let mut ancestors: Vec<_> = path.ancestors().skip(1).collect();
    ancestors.reverse();
    let mut guards = Vec::with_capacity(ancestors.len());
    for ancestor in ancestors {
        guards.push(open_path(ancestor, true, false)?.file);
    }
    let mut opened = open_path(path, directory, read)?;
    opened.ancestors = guards;
    Ok(opened)
}

#[cfg(windows)]
fn checked_directory(path: &Path) -> Result<PathBuf, FileError> {
    checked(path, true, false).map(|opened| opened.path)
}

#[cfg(windows)]
fn open_checked(path: &Path, read: bool) -> Result<Opened, FileError> {
    checked(path, false, read)
}

#[cfg(not(windows))]
fn checked_directory(_path: &Path) -> Result<PathBuf, FileError> {
    Err(FileError::Unsupported)
}

#[cfg(not(windows))]
fn open_checked(_path: &Path, _read: bool) -> Result<Opened, FileError> {
    Err(FileError::Unsupported)
}

#[cfg(all(test, windows))]
mod tests;
