//! Shared path identity, durable replacement, and operation ownership.
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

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

pub fn separate(production: &Path, work: &Path) -> io::Result<()> {
    let production = normalized(production)?;
    let work = normalized(work)?;
    if production.starts_with(&work) || work.starts_with(&production) {
        return Err(io::Error::other(
            "the work folder and production folder must not overlap",
        ));
    }
    Ok(())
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

pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("output has no parent"))?;
    std::fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(
        ".{}-{}-{:016x}.tmp",
        path.file_name().unwrap().to_string_lossy(),
        std::process::id(),
        rand::random::<u64>()
    ));
    let result = (|| {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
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
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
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
        let path = std::env::temp_dir().join(format!("xampp-migrate-{key}.lock"));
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
