//! Durable transactions for Local HTTPS/domains, including their work-folder
//! state. Recovery runs under install, work, and hosts locks before mutation.
use crate::php_update::test_instance::ApacheControl;
use crate::{
    error::{MigrateError, Result},
    production_backup::ProductionBackup,
};
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    collections::HashSet,
    path::{Path, PathBuf},
};

const PENDING: &str = "local-config-pending.json";
thread_local! { static ACTIVE: RefCell<HashSet<PathBuf>> = RefCell::new(HashSet::new()); }

#[derive(Serialize, Deserialize)]
struct Intent {
    schema_version: u32,
    root: PathBuf,
    snapshot: PathBuf,
}

pub fn pending(work: &Path) -> bool {
    work.join(PENDING).try_exists().unwrap_or(true)
}

pub fn ensure_no_pending(work: &Path) -> Result<()> {
    if pending(work) {
        return Err(MigrateError::GateBlocked("Local HTTPS/domains has an interrupted configuration change; retry that action to restore it before other updates".into()));
    }
    Ok(())
}

pub fn failed_change(error: impl std::fmt::Display, restored: Result<()>) -> MigrateError {
    MigrateError::GateBlocked(match restored {
        Ok(()) => format!("{error}; the previous configuration and management state were restored and Apache restarted"),
        Err(e) => format!("{error}; recovery remains pending: {e}. Retry the action to restore the saved configuration before making other changes"),
    })
}

pub fn paths(root: &Path, work: &Path, hosts: &Path) -> Vec<PathBuf> {
    let mut paths = crate::local_https::production_apply_paths(root);
    // Include absent configs as well, so recovery can remove newly created ones.
    for rel in crate::local_https::apache_conf::SSL_CONFIGS {
        let path = root.join("apache/conf").join(rel);
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    paths.extend([
        root.join("apache/conf/httpd.conf"),
        root.join("apache/conf")
            .join(crate::local_sites::conf::SITES_CONF),
        hosts.to_owned(),
        work.join(crate::local_sites::STATE_FILE),
        work.join(crate::local_https::STATE_FILE),
    ]);
    paths
}

pub struct Transaction {
    work: PathBuf,
    root: PathBuf,
    hosts: PathBuf,
    backup: ProductionBackup,
    owner: bool,
}

impl Transaction {
    pub fn is_outer(&self) -> bool {
        self.owner
    }
    pub fn begin(root: &Path, work: &Path, hosts: &Path) -> Result<Self> {
        Self::begin_scoped(root, work, hosts, true)
    }

    /// HTTPS does not edit hosts. In particular its test-instance recovery
    /// must not acquire write responsibility for the system hosts file.
    pub fn begin_without_hosts(root: &Path, work: &Path, hosts: &Path) -> Result<Self> {
        Self::begin_scoped(root, work, hosts, false)
    }

    fn begin_scoped(root: &Path, work: &Path, hosts: &Path, include_hosts: bool) -> Result<Self> {
        let key = crate::safety_io::normalized(work)?;
        let nested = ACTIVE.with(|a| a.borrow().contains(&key));
        if !nested {
            ensure_no_pending(work)?;
        }
        let mut paths = paths(root, work, hosts);
        if !include_hosts { paths.retain(|path| path != hosts); }
        let refs: Vec<_> = paths.iter().map(PathBuf::as_path).collect();
        let backup = ProductionBackup::take(work, "local-config", &refs)?;
        if !nested {
            let intent = Intent {
                schema_version: 1,
                root: crate::safety_io::normalized(root)?,
                snapshot: backup.directory().to_owned(),
            };
            crate::safety_io::atomic_write(
                &work.join(PENDING),
                &serde_json::to_vec_pretty(&intent)?,
            )?;
            ACTIVE.with(|a| a.borrow_mut().insert(key));
        }
        Ok(Self {
            work: work.to_owned(),
            root: root.to_owned(),
            hosts: hosts.to_owned(),
            backup,
            owner: !nested,
        })
    }

    pub fn commit(&self) -> Result<()> {
        if self.owner {
            std::fs::remove_file(self.work.join(PENDING))?;
        }
        Ok(())
    }

    pub fn rollback(&self, control: &dyn ApacheControl) -> Result<()> {
        self.backup
            .restore_configuration(&self.hosts, &self.root, &self.work)?;
        control.config_test()?;
        control.stop()?;
        control.start()?;
        self.commit()
    }
}

impl Drop for Transaction {
    fn drop(&mut self) {
        if self.owner {
            if let Ok(key) = crate::safety_io::normalized(&self.work) {
                ACTIVE.with(|a| a.borrow_mut().remove(&key));
            }
        }
    }
}

/// A nested HTTPS apply belongs to the encompassing site transaction.
/// Otherwise restore an interrupted transaction, and require a fresh retry
/// so no caller continues using state read before restoration.
pub fn recover(root: &Path, work: &Path, hosts: &Path, control: &dyn ApacheControl) -> Result<()> {
    if restore_pending(root, work, hosts, control)? {
        return Err(MigrateError::GateBlocked("The interrupted configuration change was restored and Apache restarted. Reload this page and retry your action.".into()));
    }
    Ok(())
}

pub fn restore_pending(
    root: &Path,
    work: &Path,
    hosts: &Path,
    control: &dyn ApacheControl,
) -> Result<bool> {
    let key = crate::safety_io::normalized(work)?;
    if ACTIVE.with(|a| a.borrow().contains(&key)) {
        return Ok(false);
    }
    let bytes = match std::fs::read(work.join(PENDING)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    let intent: Intent = serde_json::from_slice(&bytes).map_err(|_| {
        MigrateError::GateBlocked(
            "configuration recovery record is unreadable; preserve the snapshots".into(),
        )
    })?;
    let snapshot = crate::safety_io::normalized(&intent.snapshot)?;
    if intent.schema_version != 1
        || intent.root != crate::safety_io::normalized(root)?
        || snapshot.parent()
            != Some(crate::safety_io::normalized(&work.join("production-snapshots"))?.as_path())
    {
        return Err(MigrateError::GateBlocked(
            "configuration recovery belongs to another installation or has an unsafe snapshot"
                .into(),
        ));
    }
    let backup = ProductionBackup::load(&snapshot, &paths(root, work, hosts))?;
    backup.restore_configuration(hosts, root, work)?;
    control.config_test()?;
    control.stop()?;
    control.start()?;
    std::fs::remove_file(work.join(PENDING))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[derive(Default)]
    struct Apache {
        starts: Cell<usize>,
        fail: Cell<bool>,
    }
    impl ApacheControl for Apache {
        fn config_test(&self) -> Result<()> {
            Ok(())
        }
        fn stop(&self) -> Result<()> {
            Ok(())
        }
        fn start(&self) -> Result<()> {
            if self.fail.get() {
                return Err(MigrateError::Other("injected restart failure".into()));
            }
            self.starts.set(self.starts.get() + 1);
            Ok(())
        }
        fn describe(&self) -> String {
            "disposable fixture".into()
        }
    }

    struct Fixture {
        base: PathBuf,
        root: PathBuf,
        work: PathBuf,
        hosts: PathBuf,
    }
    impl Fixture {
        fn new() -> Self {
            let base = std::env::temp_dir()
                .join(format!("local-config-txn-{:016x}", rand::random::<u64>()));
            let root = base.join("xampp");
            let work = base.join("work");
            let hosts = base.join("hosts");
            std::fs::create_dir_all(root.join("apache/conf")).unwrap();
            std::fs::create_dir_all(&work).unwrap();
            std::fs::write(root.join("apache/conf/httpd.conf"), "old Apache").unwrap();
            std::fs::write(work.join(crate::local_sites::STATE_FILE), "old state").unwrap();
            std::fs::write(&hosts, "127.0.0.1 localhost\n").unwrap();
            Self {
                base,
                root,
                work,
                hosts,
            }
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.base);
        }
    }

    #[test]
    fn failed_metadata_commit_and_failed_restore_leave_recoverable_state() {
        let f = Fixture::new();
        let transaction = Transaction::begin(&f.root, &f.work, &f.hosts).unwrap();
        std::fs::write(f.root.join("apache/conf/httpd.conf"), "new Apache").unwrap();
        let state = f.work.join(crate::local_sites::STATE_FILE);
        std::fs::remove_file(&state).unwrap();
        std::fs::create_dir(&state).unwrap();
        assert!(crate::safety_io::atomic_write(&state, b"new state").is_err());
        assert!(transaction.rollback(&Apache::default()).is_err());
        assert!(pending(&f.work));
        assert!(crate::component_swap::ensure_no_component_update_open(&f.work).is_err());
        drop(transaction); // Process interruption: only durable snapshots remain.
        std::fs::remove_dir(&state).unwrap();
        let apache = Apache::default();
        let error = recover(&f.root, &f.work, &f.hosts, &apache).unwrap_err();
        assert!(error.to_string().contains("was restored"));
        assert_eq!(std::fs::read_to_string(state).unwrap(), "old state");
        assert_eq!(
            std::fs::read_to_string(f.root.join("apache/conf/httpd.conf")).unwrap(),
            "old Apache"
        );
        assert!(!pending(&f.work));
        assert_eq!(apache.starts.get(), 1);
    }

    #[test]
    fn restart_failure_keeps_intent_and_recovery_preserves_another_hosts_owner() {
        let f = Fixture::new();
        let transaction = Transaction::begin(&f.root, &f.work, &f.hosts).unwrap();
        let changed = crate::local_sites::hosts::with_owned_domains(
            "127.0.0.1 localhost\n",
            &f.root,
            &["new.test".into()],
            &[],
        )
        .unwrap();
        std::fs::write(&f.hosts, &changed).unwrap();
        let apache = Apache {
            fail: Cell::new(true),
            ..Apache::default()
        };
        assert!(transaction.rollback(&apache).is_err());
        assert!(pending(&f.work));
        drop(transaction);
        let changed = crate::local_sites::hosts::with_owned_domains(
            &std::fs::read_to_string(&f.hosts).unwrap(),
            &f.base.join("other-install"),
            &["other.test".into()],
            &[],
        )
        .unwrap();
        std::fs::write(&f.hosts, changed).unwrap();
        apache.fail.set(false);
        assert!(recover(&f.root, &f.work, &f.hosts, &apache)
            .unwrap_err()
            .to_string()
            .contains("was restored"));
        let hosts = std::fs::read_to_string(&f.hosts).unwrap();
        assert!(hosts.contains("other.test") && !hosts.contains("new.test"));
        assert!(!pending(&f.work));
    }

    #[test]
    fn nested_https_commit_cannot_clear_the_enclosing_site_intent() {
        let f = Fixture::new();
        let outer = Transaction::begin(&f.root, &f.work, &f.hosts).unwrap();
        let inner = Transaction::begin(&f.root, &f.work, &f.hosts).unwrap();
        assert!(!inner.is_outer());
        inner.commit().unwrap();
        drop(inner);
        assert!(pending(&f.work));
        outer.rollback(&Apache::default()).unwrap();
        assert!(!pending(&f.work));
    }

    #[test]
    fn corrupt_snapshot_or_different_install_never_mutates_production() {
        let f = Fixture::new();
        let transaction = Transaction::begin(&f.root, &f.work, &f.hosts).unwrap();
        let snapshot = transaction.backup.directory().to_owned();
        drop(transaction);
        std::fs::write(f.root.join("apache/conf/httpd.conf"), "new Apache").unwrap();
        assert!(
            restore_pending(&f.base.join("other"), &f.work, &f.hosts, &Apache::default()).is_err()
        );
        let file = std::fs::read_dir(&snapshot)
            .unwrap()
            .find(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with("file-")
            })
            .unwrap()
            .unwrap()
            .path();
        std::fs::write(file, "tampered snapshot").unwrap();
        assert!(restore_pending(&f.root, &f.work, &f.hosts, &Apache::default()).is_err());
        assert_eq!(
            std::fs::read_to_string(f.root.join("apache/conf/httpd.conf")).unwrap(),
            "new Apache"
        );
        assert!(pending(&f.work));
    }

    #[test]
    fn standalone_https_recovery_never_reads_or_writes_hosts() {
        let f = Fixture::new();
        std::fs::remove_file(&f.hosts).unwrap();
        std::fs::create_dir(&f.hosts).unwrap(); // Neither readable nor writable as a hosts file.
        let transaction = Transaction::begin_without_hosts(&f.root, &f.work, &f.hosts).unwrap();
        std::fs::write(f.root.join("apache/conf/httpd.conf"), "new Apache").unwrap();
        drop(transaction);
        assert!(restore_pending(&f.root, &f.work, &f.hosts, &Apache::default()).unwrap());
        assert_eq!(std::fs::read_to_string(f.root.join("apache/conf/httpd.conf")).unwrap(), "old Apache");
        assert!(f.hosts.is_dir());
    }
}
