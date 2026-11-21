//! Private, separate recovery attempts and bounded writes of recovery SQL.
use crate::{MigrateError, Result};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub(crate) const RESERVE: u64 = 1 << 30;

/// Never reuse an earlier attempt or a pre-existing output's permissions.
pub(crate) fn directory(parent: &Path, prefix: &str) -> Result<PathBuf> {
    std::fs::create_dir_all(parent)?;
    let path = parent.join(format!("{prefix}-{:016x}", rand::random::<u64>()));
    std::fs::create_dir(&path)?;
    if let Err(e) = crate::safety_io::restrict_dir_to_owner_and_admins(&path) {
        let _ = std::fs::remove_dir(&path);
        return Err(MigrateError::Other(format!(
            "couldn't make recovery output {} private: {e}; no database content was written",
            path.display()
        )));
    }
    Ok(path)
}

pub(crate) fn capacity(free: Option<u64>, bytes: u64) -> Result<()> {
    let needed = bytes.checked_add(RESERVE).ok_or_else(|| {
        MigrateError::GateBlocked("recovery output size exceeds available disk capacity".into())
    })?;
    match free {
        Some(free) if free >= needed => Ok(()),
        Some(free) => Err(MigrateError::GateBlocked(format!(
            "not enough free disk space for recovery output ({} MB needed including the reserve, {} MB free)",
            needed >> 20, free >> 20
        ))),
        None => Err(MigrateError::GateBlocked(
            "free disk space for recovery output can't be read".into(),
        )),
    }
}

/// Writes only a new private temporary file. Failure preserves any existing
/// destination; completed output is published by an atomic replacement.
pub(crate) struct Output {
    file: Option<std::fs::File>,
    partial: PathBuf,
    destination: PathBuf,
    budget: u64,
    space: fn(&Path) -> Option<u64>,
}

impl Output {
    pub(crate) fn new(destination: &Path) -> Result<Self> {
        Self::with_space(destination, crate::disk::free_space)
    }

    pub(crate) fn with_space(destination: &Path, space: fn(&Path) -> Option<u64>) -> Result<Self> {
        let free = space(destination.parent().unwrap_or(destination));
        capacity(free, 0)?;
        let partial = destination.with_extension(format!("{:016x}.partial", rand::random::<u64>()));
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&partial)?;
        let output = Self {
            file: Some(file),
            partial,
            destination: destination.to_owned(),
            budget: free.unwrap().saturating_sub(RESERVE),
            space,
        };
        crate::safety_io::restrict_to_owner_and_admins(&output.partial)?;
        Ok(output)
    }

    pub(crate) fn partial(&self) -> &Path {
        &self.partial
    }

    #[cfg(test)]
    pub(crate) fn limited_to(mut self, bytes: u64) -> Self {
        self.budget = bytes;
        self
    }

    pub(crate) fn finish(mut self) -> Result<()> {
        self.file.as_mut().unwrap().flush()?;
        self.file.as_mut().unwrap().sync_all()?;
        self.file.take();
        crate::safety_io::replace_with_retry(&self.partial, &self.destination)?;
        Ok(())
    }
}

impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        // Limit each write as well as total output: a fast dumper must not
        // consume the operating reserve between periodic capacity polls.
        let bytes = &bytes[..bytes.len().min(64 * 1024)];
        if bytes.len() as u64 > self.budget {
            return Err(io::Error::other(
                "recovery output exhausted its disk-space budget",
            ));
        }
        capacity(
            (self.space)(self.partial.parent().unwrap()),
            bytes.len() as u64,
        )
        .map_err(io::Error::other)?;
        let written = self.file.as_mut().unwrap().write(bytes)?;
        self.budget -= written as u64;
        Ok(written)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.as_mut().unwrap().flush()
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        self.file.take();
        if let Err(e) = std::fs::remove_file(&self.partial) {
            if e.kind() != io::ErrorKind::NotFound {
                crate::diagnostics::record(
                    "recovery_partial_cleanup_failed",
                    "recovery",
                    &format!("{}: {e}", self.partial.display()),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir()
                .join(format!("recovery-output-{:016x}", rand::random::<u64>()));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn recovery_capacity_preserves_reserve_and_refuses_unknown_or_overflow() {
        assert!(capacity(None, 0).is_err());
        assert!(capacity(Some(RESERVE - 1), 0).is_err());
        assert!(capacity(Some(RESERVE + 2), 3).is_err());
        capacity(Some(RESERVE + 3), 3).unwrap();
        assert!(capacity(Some(u64::MAX), u64::MAX).is_err());
    }

    #[test]
    fn failed_writes_remove_partials_and_preserve_completed_outputs() {
        let f = Fixture::new();
        let destination = f.0.join("complete.sql");
        std::fs::write(&destination, "completed recovery dump").unwrap();
        for budget_failure in [false, true] {
            let mut output = Output::new(&destination).unwrap();
            output.write_all(b"partial content").unwrap();
            let partial = output.partial().to_owned();
            assert!(partial.is_file());
            if budget_failure {
                output.budget = 0;
            } else {
                output.space = |_| Some(RESERVE);
            }
            assert!(output.write_all(b"one byte too many").is_err());
            drop(output);
            assert!(!partial.exists());
            assert_eq!(
                std::fs::read_to_string(&destination).unwrap(),
                "completed recovery dump"
            );
        }
        let mut output = Output::new(&destination).unwrap();
        output.space = |_| None;
        assert!(output.write_all(b"unmeasurable").is_err());
        drop(output);
        assert_eq!(std::fs::read_dir(&f.0).unwrap().count(), 1);
    }

    #[test]
    fn completed_output_is_published_without_a_partial_and_attempts_are_distinct() {
        let f = Fixture::new();
        let first = directory(&f.0, "rollback-").unwrap();
        let second = directory(&f.0, "rollback-").unwrap();
        assert_ne!(first, second);
        let destination = first.join("complete.sql");
        let mut output = Output::new(&destination).unwrap();
        output.write_all(&vec![b'x'; 150_000]).unwrap();
        assert!(!destination.exists());
        output.finish().unwrap();
        assert_eq!(std::fs::metadata(&destination).unwrap().len(), 150_000);
        assert_eq!(std::fs::read_dir(first).unwrap().count(), 1);
    }

    #[cfg(windows)]
    #[test]
    fn broad_parent_permissions_do_not_reach_recovery_files_or_partials() {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::{
            Foundation::LocalFree,
            Security::{
                Authorization::{
                    ConvertStringSecurityDescriptorToSecurityDescriptorW, SetNamedSecurityInfoW,
                    SDDL_REVISION_1, SE_FILE_OBJECT,
                },
                GetSecurityDescriptorDacl, DACL_SECURITY_INFORMATION,
                PROTECTED_DACL_SECURITY_INFORMATION,
            },
        };
        let f = Fixture::new();
        let sddl: Vec<u16> =
            "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;OW)(A;OICI;GRGX;;;BU)"
                .encode_utf16()
                .chain([0])
                .collect();
        let path: Vec<u16> = f.0.as_os_str().encode_wide().chain([0]).collect();
        // Test-only parent with explicit inherited Builtin Users access.
        unsafe {
            let mut descriptor = std::ptr::null_mut();
            assert_ne!(
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    sddl.as_ptr(),
                    SDDL_REVISION_1,
                    &mut descriptor,
                    std::ptr::null_mut()
                ),
                0
            );
            let mut dacl = std::ptr::null_mut();
            let (mut present, mut defaulted) = (0, 0);
            assert_ne!(
                GetSecurityDescriptorDacl(descriptor, &mut present, &mut dacl, &mut defaulted),
                0
            );
            let status = SetNamedSecurityInfoW(
                path.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                dacl,
                std::ptr::null_mut(),
            );
            LocalFree(descriptor);
            assert_eq!(status, 0);
        }
        assert!(crate::safety_io::tests::dacl_sddl(&f.0).contains(";;;BU)"));
        for prefix in ["", "mariadb-rollback-"] {
            let dir = directory(&f.0, prefix).unwrap();
            let destination = dir.join("secret.sql");
            let mut output = Output::new(&destination).unwrap();
            output.write_all(b"synthetic secret").unwrap();
            for path in [&dir, output.partial()] {
                let acl = crate::safety_io::tests::dacl_sddl(path);
                for broad in [";;;BU)", ";;;AU)", ";;;WD)", ";;;IU)"] {
                    assert!(!acl.contains(broad), "{acl}");
                }
            }
            output.finish().unwrap();
            assert!(!crate::safety_io::tests::dacl_sddl(&destination).contains(";;;BU)"));
            // Recovery-copy exports use the ordinary shared dump writer:
            // their directory must also protect files without a private writer.
            let inherited = dir.join("ordinary.sql.partial");
            std::fs::write(&inherited, "synthetic secret").unwrap();
            assert!(!crate::safety_io::tests::dacl_sddl(&inherited).contains(";;;BU)"));
        }
    }
}
